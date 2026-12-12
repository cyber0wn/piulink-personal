use crate::{
    upnp_gateway::{self, Gateway},
    upnp_policy::{self, Mapping, Outcome},
};
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4, SocketAddrV6},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
        Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub struct Worker {
    stopping: Arc<AtomicBool>,
    wake: Sender<()>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Worker {
    pub fn start(source: Ipv4Addr, base: u16) -> io::Result<Self> {
        Self::start_at(
            source,
            base,
            upnp_gateway::SSDP,
            Duration::from_secs(upnp_policy::REFRESH_SECONDS),
        )
    }

    fn start_at(
        source: Ipv4Addr,
        base: u16,
        ssdp: SocketAddrV4,
        refresh: Duration,
    ) -> io::Result<Self> {
        Self::spawn("piulink-upnp", move |stop, wait| {
            let mappings = upnp_policy::mappings(base);
            let agent = upnp_gateway::agent();
            let mut owned = None::<Lease>;
            while !stop.load(Ordering::Acquire) {
                match Gateway::discover(&agent, source, ssdp) {
                    Ok(gateway) if !stop.load(Ordering::Acquire) => {
                        if !owned
                            .as_ref()
                            .is_some_and(|lease| lease.gateway.same_target(&gateway))
                        {
                            if let Some(old) = owned.take() {
                                old.release(&mappings);
                            }
                            owned = Some(Lease {
                                gateway,
                                owned: [false; 6],
                            });
                        }
                        owned.as_mut().unwrap().refresh(&mappings, stop);
                    }
                    Err(error) if !stop.load(Ordering::Acquire) => {
                        eprintln!("UPnP unavailable: {error}")
                    }
                    _ => break,
                }
                if !matches!(wait.recv_timeout(refresh), Err(RecvTimeoutError::Timeout)) {
                    break;
                }
            }
            if let Some(lease) = owned {
                lease.release(&mappings);
            }
        })
    }

    pub fn start_ipv6(source: SocketAddrV6, base: u16) -> io::Result<Self> {
        Self::spawn("piulink-upnp-v6", move |stop, wait| {
            let mappings = upnp_policy::mappings(base);
            let refresh = Duration::from_secs(upnp_policy::REFRESH_SECONDS);
            while !stop.load(Ordering::Acquire) {
                let result = crate::upnp_v6::refresh(source, &mappings, stop);
                if stop.load(Ordering::Acquire) {
                    break;
                }
                match result {
                    Ok(count) => {
                        eprintln!("UPnP IPv6 pinholes available: {count}/{}", mappings.len())
                    }
                    Err(error) => eprintln!("UPnP IPv6 unavailable: {error}"),
                }
                if !matches!(wait.recv_timeout(refresh), Err(RecvTimeoutError::Timeout)) {
                    break;
                }
            }
            // No ID-based mutation after rediscovery. The IPv6 rule leases expire.
        })
    }

    fn spawn(
        name: &str,
        run: impl FnOnce(&AtomicBool, Receiver<()>) + Send + 'static,
    ) -> io::Result<Self> {
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        let (wake, wait) = mpsc::channel();
        let thread = thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || run(&stop, wait))?;
        Ok(Self {
            stopping,
            wake,
            thread: Mutex::new(Some(thread)),
        })
    }

    pub fn request_stop(&self) {
        if !self.stopping.swap(true, Ordering::AcqRel) {
            let _ = self.wake.send(());
        }
    }

    pub fn stop(&self) {
        self.request_stop();
        if let Some(thread) = self.thread.lock().unwrap().take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Lease {
    gateway: Gateway,
    owned: [bool; 6],
}

#[cfg(test)]
#[path = "tests/upnp_loopback.rs"]
mod tests;

impl Lease {
    fn refresh(&mut self, mappings: &[Mapping; 6], stop: &AtomicBool) {
        let mut available = 0;
        for (mapping, owned) in mappings.iter().zip(&mut self.owned) {
            if stop.load(Ordering::Acquire) {
                break;
            }
            match upnp_policy::update(&self.gateway, *mapping, self.gateway.local) {
                Outcome::Written => {
                    *owned = true;
                    available += 1;
                }
                Outcome::Existing => available += 1,
                Outcome::Unavailable => {}
            }
        }
        if !stop.load(Ordering::Acquire) {
            eprintln!(
                "UPnP stream mappings available: {available}/{}",
                mappings.len()
            );
        }
    }

    fn release(self, mappings: &[Mapping; 6]) {
        for (mapping, owned) in mappings.iter().zip(self.owned) {
            if owned && !upnp_policy::release(&self.gateway, *mapping, self.gateway.local) {
                eprintln!(
                    "UPnP mapping cleanup failed: {} {}",
                    mapping.protocol, mapping.port
                );
            }
        }
    }
}
