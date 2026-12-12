use crate::{
    net_iface::{
        disable_udp_connreset, enumerate_physical_interfaces, is_transient_udp_recv_error,
        default_ipv4_gateway, V4IfaceAddr, V6IfaceAddr,
    },
    SocketBinder,
};
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    sync::Arc,
};

#[async_trait::async_trait]
pub trait UdpSocketLike: Send + Sync + 'static {
    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> io::Result<usize>;
    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)>;
    fn local_addr(&self) -> io::Result<SocketAddr>;
    fn set_ttl_v4(&self, ttl: u32) -> io::Result<()>;
}

pub struct OsUdpSocket(pub tokio::net::UdpSocket);

#[async_trait::async_trait]
impl UdpSocketLike for OsUdpSocket {
    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> io::Result<usize> {
        self.0.send_to(buf, target).await
    }

    async fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        loop {
            match self.0.recv_from(buf).await {
                Ok(pair) => return Ok(pair),
                Err(err) if is_transient_udp_recv_error(&err) => continue,
                Err(err) => return Err(err),
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }

    fn set_ttl_v4(&self, ttl: u32) -> io::Result<()> {
        if self.0.local_addr()?.is_ipv4() {
            self.0.set_ttl(ttl)
        } else {
            Ok(())
        }
    }
}

pub trait UdpSocketFactory: Send + Sync + 'static {
    fn bind_v4(&self, ip: Ipv4Addr, port: u16, if_index: u32)
        -> io::Result<Arc<dyn UdpSocketLike>>;
    fn bind_v6(&self, ip: Ipv6Addr, port: u16, if_index: u32)
        -> io::Result<Arc<dyn UdpSocketLike>>;
    fn bind_ephemeral_v4_many(
        &self,
        ip: Ipv4Addr,
        count: usize,
        if_index: u32,
    ) -> Vec<Arc<dyn UdpSocketLike>>;
    fn local_v4_ifaces(&self) -> Vec<V4IfaceAddr>;
    fn local_v6_ifaces(&self) -> Vec<V6IfaceAddr>;
    fn default_gateway_v4(&self) -> Option<Ipv4Addr>;
    fn is_simulated(&self) -> bool {
        false
    }
    fn try_sim_upnp_map(&self, _local_ip: Ipv4Addr, _local_port: u16) -> Option<SocketAddr> {
        None
    }
}

pub struct OsSocketFactory {
    bound_iface: Option<String>,
    #[allow(dead_code)]
    binder: Option<Arc<SocketBinder>>,
}

impl OsSocketFactory {
    pub fn new(bound: Option<(String, Arc<SocketBinder>)>) -> Self {
        match bound {
            Some((iface, binder)) => Self {
                bound_iface: Some(iface),
                binder: Some(binder),
            },
            None => Self {
                bound_iface: None,
                binder: None,
            },
        }
    }

    fn apply_binder_or_iface_v4(&self, sock: &std::net::UdpSocket, if_index: u32) -> io::Result<()> {
        #[cfg(unix)]
        if let Some(ref binder) = self.binder {
            use std::os::fd::AsRawFd;
            binder(sock.as_raw_fd())?;
        }
        #[cfg(windows)]
        crate::net_iface::set_windows_unicast_if_v4(sock, if_index);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if self.binder.is_none() {
            use std::os::fd::AsRawFd;
            crate::net_iface::set_apple_bound_if_v4(sock.as_raw_fd(), if_index);
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "ios")))]
        let _ = if_index;
        Ok(())
    }

    fn apply_binder_or_iface_v6(&self, sock: &socket2::Socket, if_index: u32) -> io::Result<()> {
        #[cfg(unix)]
        if let Some(ref binder) = self.binder {
            use std::os::fd::AsRawFd;
            binder(sock.as_raw_fd())?;
        }
        #[cfg(windows)]
        crate::net_iface::set_windows_unicast_if_v6(sock, if_index);
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if self.binder.is_none() {
            use std::os::fd::AsRawFd;
            crate::net_iface::set_apple_bound_if_v6(sock.as_raw_fd(), if_index);
        }
        #[cfg(not(any(windows, target_os = "macos", target_os = "ios")))]
        let _ = if_index;
        Ok(())
    }
}

impl UdpSocketFactory for OsSocketFactory {
    fn bind_v4(
        &self,
        ip: Ipv4Addr,
        port: u16,
        if_index: u32,
    ) -> io::Result<Arc<dyn UdpSocketLike>> {
        let std_sock = std::net::UdpSocket::bind(SocketAddr::from((ip, port)))?;
        self.apply_binder_or_iface_v4(&std_sock, if_index)?;
        disable_udp_connreset(&std_sock);
        std_sock.set_nonblocking(true)?;
        let tokio_sock = tokio::net::UdpSocket::from_std(std_sock)?;
        Ok(Arc::new(OsUdpSocket(tokio_sock)))
    }

    fn bind_v6(
        &self,
        ip: Ipv6Addr,
        port: u16,
        if_index: u32,
    ) -> io::Result<Arc<dyn UdpSocketLike>> {
        let sock = socket2::Socket::new(
            socket2::Domain::IPV6,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::UDP),
        )?;
        let _ = sock.set_only_v6(true);
        let bind_addr = SocketAddr::V6(SocketAddrV6::new(ip, port, 0, 0));
        sock.bind(&socket2::SockAddr::from(bind_addr))?;
        self.apply_binder_or_iface_v6(&sock, if_index)?;
        sock.set_nonblocking(true)?;
        let std_sock: std::net::UdpSocket = sock.into();
        disable_udp_connreset(&std_sock);
        let tokio_sock = tokio::net::UdpSocket::from_std(std_sock)?;
        Ok(Arc::new(OsUdpSocket(tokio_sock)))
    }

    fn bind_ephemeral_v4_many(
        &self,
        ip: Ipv4Addr,
        count: usize,
        if_index: u32,
    ) -> Vec<Arc<dyn UdpSocketLike>> {
        let mut out = Vec::with_capacity(count);
        for _ in 0..count {
            match self.bind_v4(ip, 0, if_index) {
                Ok(sock) => out.push(sock),
                Err(_) => break,
            }
        }
        out
    }

    fn local_v4_ifaces(&self) -> Vec<V4IfaceAddr> {
        let all = enumerate_physical_interfaces().ipv4;
        if let Some(ref bound) = self.bound_iface {
            let filtered: Vec<_> = all.into_iter().filter(|i| &i.name == bound).collect();
            if !filtered.is_empty() {
                return filtered;
            }
            return vec![V4IfaceAddr {
                name: bound.clone(),
                ip: Ipv4Addr::UNSPECIFIED,
                if_index: 0,
            }];
        }
        if all.is_empty() {
            return vec![V4IfaceAddr {
                name: "default".into(),
                ip: Ipv4Addr::UNSPECIFIED,
                if_index: 0,
            }];
        }
        all
    }

    fn local_v6_ifaces(&self) -> Vec<V6IfaceAddr> {
        let all = enumerate_physical_interfaces().ipv6;
        if let Some(ref bound) = self.bound_iface {
            let filtered: Vec<_> = all.into_iter().filter(|i| &i.name == bound).collect();
            if !filtered.is_empty() {
                return filtered;
            }
            return vec![V6IfaceAddr {
                name: bound.clone(),
                ip: Ipv6Addr::UNSPECIFIED,
                if_index: 0,
            }];
        }
        all
    }

    fn default_gateway_v4(&self) -> Option<Ipv4Addr> {
        default_ipv4_gateway()
    }
}
