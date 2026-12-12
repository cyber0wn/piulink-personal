use crate::upnp_gateway::{self, REQUEST_TIMEOUT};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    io::{self, Read, Write},
    net::{SocketAddrV6, TcpStream},
    time::{Duration, Instant},
};
use ureq::{
    config::Config,
    http::Uri,
    unversioned::{
        resolver::{ResolvedSocketAddrs, Resolver},
        transport::{Buffers, ConnectionDetails, Connector, LazyBuffers, NextTimeout, Transport},
    },
    Agent, Error,
};

/// Do not resolve names or accept an interface index supplied by the gateway.
/// The local source is also the address we request in every pinhole.
#[derive(Clone, Copy, Debug)]
struct Route {
    source: SocketAddrV6,
    responder: SocketAddrV6,
}

pub fn agent(source: SocketAddrV6, responder: SocketAddrV6) -> Agent {
    let route = Route { source, responder };
    Agent::with_parts(upnp_gateway::config(), route, route)
}

impl Resolver for Route {
    fn resolve(&self, uri: &Uri, _: &Config, _: NextTimeout) -> Result<ResolvedSocketAddrs, Error> {
        let authority = uri.authority().ok_or(Error::HostNotFound)?;
        let literal = format!("[{}]", self.responder.ip());
        if uri.scheme_str() != Some("http") || authority.host() != literal {
            return Err(Error::HostNotFound);
        }
        let port = match authority.as_str().strip_prefix(&literal) {
            Some("") => 80,
            Some(suffix) if suffix.starts_with(':') => suffix[1..]
                .parse()
                .ok()
                .filter(|&value| value != 0)
                .ok_or(Error::HostNotFound)?,
            _ => return Err(Error::HostNotFound),
        };
        let mut peer = self.responder;
        peer.set_port(port);
        let mut addresses = self.empty();
        addresses.push(peer.into());
        Ok(addresses)
    }
}

impl Connector for Route {
    type Out = BoundTcp;

    fn connect(
        &self,
        details: &ConnectionDetails,
        _: Option<()>,
    ) -> Result<Option<Self::Out>, Error> {
        let target = details.addrs.first().ok_or(Error::HostNotFound)?;
        let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
        socket.bind(&self.source.into())?;
        socket.connect_timeout(&(*target).into(), duration(details.timeout)?)?;
        Ok(Some(BoundTcp {
            stream: socket.into(),
            buffers: LazyBuffers::new(
                details.config.input_buffer_size(),
                details.config.output_buffer_size(),
            ),
        }))
    }
}

fn duration(timeout: NextTimeout) -> Result<Duration, Error> {
    if timeout.after == ureq::unversioned::transport::time::Duration::from_secs(0) {
        return Err(Error::Timeout(timeout.reason));
    }
    Ok(timeout.not_zero().map_or(REQUEST_TIMEOUT, |value| *value))
}

fn io_error(error: io::Error, timeout: NextTimeout) -> Error {
    match error.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => Error::Timeout(timeout.reason),
        _ => error.into(),
    }
}

#[derive(Debug)]
struct BoundTcp {
    stream: TcpStream,
    buffers: LazyBuffers,
}

impl Transport for BoundTcp {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        let timeout = timeout.for_write();
        let deadline = Instant::now() + duration(timeout)?;
        let mut data = &self.buffers.output()[..amount];
        while !data.is_empty() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(Error::Timeout(timeout.reason));
            }
            self.stream.set_write_timeout(Some(remaining))?;
            let bytes = self
                .stream
                .write(data)
                .map_err(|error| io_error(error, timeout))?;
            if bytes == 0 {
                return Err(io::Error::from(io::ErrorKind::WriteZero).into());
            }
            data = &data[bytes..];
        }
        Ok(())
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        let timeout = timeout.for_read();
        self.stream.set_read_timeout(Some(duration(timeout)?))?;
        let bytes = self
            .stream
            .read(self.buffers.input_append_buf())
            .map_err(|error| io_error(error, timeout))?;
        self.buffers.input_appended(bytes);
        Ok(bytes != 0)
    }

    fn is_open(&mut self) -> bool {
        // Every action can reconnect. No pooled connection outlives a scope change.
        false
    }
}
