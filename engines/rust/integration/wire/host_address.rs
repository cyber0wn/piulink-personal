use std::{
    net::{AddrParseError, IpAddr, Ipv4Addr, SocketAddr, SocketAddrV6},
    str::FromStr,
};

/// Address used for admission and reply routing, without the remote transport port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostAddress(SocketAddr);

impl From<SocketAddr> for HostAddress {
    fn from(address: SocketAddr) -> Self {
        let address = match address {
            SocketAddr::V4(address) => SocketAddr::new((*address.ip()).into(), 0),
            SocketAddr::V6(address) => match address.ip().to_ipv4_mapped() {
                Some(mapped) => SocketAddr::new(mapped.into(), 0),
                None => SocketAddrV6::new(*address.ip(), 0, 0, address.scope_id()).into(),
            },
        };
        Self(address)
    }
}

impl FromStr for HostAddress {
    type Err = AddrParseError;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        parse_address(value).map(Self::from)
    }
}

impl HostAddress {
    pub fn ip(self) -> IpAddr {
        self.0.ip()
    }

    pub fn with_port(self, port: u16) -> SocketAddr {
        let mut address = self.0;
        address.set_port(port);
        address
    }

    /// Moonlight stores its discovered IPv6 address independently of LocalIP.
    pub fn advertised_ipv4(self) -> Ipv4Addr {
        match self.ip() {
            IpAddr::V4(address) => address,
            IpAddr::V6(_) => Ipv4Addr::LOCALHOST,
        }
    }
}

pub(crate) fn parse_address(value: &str) -> std::result::Result<SocketAddr, AddrParseError> {
    if let Ok(address) = value.parse::<IpAddr>() {
        return Ok(SocketAddr::new(address, 0));
    }
    // SocketAddrV6 also accepts a numeric Windows interface scope.
    format!("[{value}]:0")
        .parse::<SocketAddrV6>()
        .map(Into::into)
}
