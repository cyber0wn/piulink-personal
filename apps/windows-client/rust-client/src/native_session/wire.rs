use piulink_client_core::{ipv6_address, Endpoint as CoreEndpoint};
#[cfg(test)]
use piulink_client_core::GAMESTREAM_PORT;
use rustls::pki_types::ServerName;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream, ToSocketAddrs},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const HEADER_LIMIT: usize = 32 * 1024;

pub(super) struct Endpoint {
    pub host: String,
    pub port: u16,
}

impl Endpoint {
    pub fn parse(input: &str) -> Result<Self, String> {
        let parsed = CoreEndpoint::parse(input)?;
        Ok(Self {
            host: parsed.host,
            port: parsed.port,
        })
    }

    pub fn authority(&self, port: u16) -> String {
        CoreEndpoint {
            host: self.host.clone(),
            port: self.port,
        }
        .authority(port)
    }

    pub fn server_name(&self) -> Result<ServerName<'static>, String> {
        CoreEndpoint {
            host: self.host.clone(),
            port: self.port,
        }
        .server_name()
    }

    pub fn connect(&self, deadline: Instant) -> Result<DeadlineSocket<'static>, String> {
        if let Some(addr) = ipv6_address(&self.host, self.port) {
            return DeadlineSocket::connect(addr, deadline);
        }
        let mut last_error = "找不到此主机的网络地址。".to_owned();
        for address in (self.host.as_str(), self.port)
            .to_socket_addrs()
            .map_err(io_error)?
        {
            match DeadlineSocket::connect(address, deadline) {
                Ok(stream) => return Ok(stream),
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
    }
}

pub(crate) struct DeadlineSocket<'a> {
    socket: TcpStream,
    deadline: Instant,
    cancel: Option<&'a AtomicBool>,
}

impl<'a> DeadlineSocket<'a> {
    pub fn connect(addr: SocketAddr, deadline: Instant) -> Result<Self, String> {
        let socket = TcpStream::connect_timeout(&addr, remaining(deadline).map_err(io_error)?)
            .map_err(io_error)?;
        Ok(Self {
            socket,
            deadline,
            cancel: None,
        })
    }

    pub(crate) fn with_cancel<'b>(self, cancel: Option<&'b AtomicBool>) -> DeadlineSocket<'b> {
        DeadlineSocket {
            socket: self.socket,
            deadline: self.deadline,
            cancel,
        }
    }

    pub fn peer_addr(&self) -> Result<SocketAddr, String> {
        self.socket.peer_addr().map_err(io_error)
    }

    pub(crate) fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    pub fn set_deadline(&mut self, deadline: Instant) {
        self.deadline = deadline;
    }

    pub fn into_inner(self) -> TcpStream {
        self.socket
    }

    fn io<T>(
        &mut self,
        mut op: impl FnMut(&mut TcpStream, Duration) -> io::Result<T>,
    ) -> io::Result<T> {
        let Some(cancel) = self.cancel else {
            return op(&mut self.socket, remaining(self.deadline)?);
        };
        loop {
            if cancel.load(Ordering::Acquire) {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            let timeout = remaining(self.deadline)?.min(Duration::from_millis(125));
            match op(&mut self.socket, timeout) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) => {}
                result => return result,
            }
        }
    }
}

impl Read for DeadlineSocket<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.io(|socket, timeout| {
            socket.set_read_timeout(Some(timeout))?;
            socket.read(buffer)
        })
    }
}

impl Write for DeadlineSocket<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.io(|socket, timeout| {
            socket.set_write_timeout(Some(timeout))?;
            socket.write(buffer)
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn remaining(deadline: Instant) -> io::Result<std::time::Duration> {
    let timeout = deadline.saturating_duration_since(Instant::now());
    if timeout.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(timeout)
    }
}

pub(super) fn io_error(error: io::Error) -> String {
    match error.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "等待 Host 响应超时。".into(),
        io::ErrorKind::ConnectionRefused => "Host 拒绝了连接，请确认对方已开启 PiuLink。".into(),
        io::ErrorKind::UnexpectedEof => "Host 提前关闭了连接。".into(),
        _ => format!("无法连接 Host（{}）。", error.kind()),
    }
}

pub(crate) struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

pub(super) fn request(
    stream: &mut (impl Read + Write),
    host: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
    max_body: usize,
) -> Result<HttpResponse, String> {
    if !matches!(method, "GET" | "POST" | "PUT" | "DELETE")
        || !path.starts_with('/')
        || path.starts_with("//")
        || !path.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err("Host 请求参数无效。".into());
    }

    let mut request = Zeroizing::new(format!(
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n"
    ));
    for &(name, value) in headers {
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            || ["Content-Length", "Connection", "Host", "Transfer-Encoding"]
                .iter()
                .any(|reserved| name.eq_ignore_ascii_case(reserved))
            || !value
                .bytes()
                .all(|byte| byte == b' ' || byte.is_ascii_graphic())
        {
            return Err("Host 请求头无效。".into());
        }
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    if !body.is_empty() || matches!(method, "POST" | "PUT") {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).map_err(io_error)?;
    stream.write_all(body).map_err(io_error)?;
    stream.flush().map_err(io_error)?;
    response(&mut BufReader::new(stream), max_body)
}

fn response(reader: &mut impl BufRead, max_body: usize) -> Result<HttpResponse, String> {
    let mut header_bytes = Vec::new();
    loop {
        let start = header_bytes.len();
        if read_line(reader, &mut header_bytes, HEADER_LIMIT - start)? == 2 {
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    if !matches!(
        response.parse(&header_bytes),
        Ok(httparse::Status::Complete(_))
    ) {
        return Err("Host 返回了无效的 HTTP 响应。".into());
    }
    let status = response.code.ok_or("Host 未返回 HTTP 状态。")?;
    let mut length = None;
    let mut chunked = false;
    for header in response.headers {
        if header.name.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() {
                return Err("Host 返回了重复的 HTTP 长度。".into());
            }
            length = Some(
                std::str::from_utf8(header.value)
                    .ok()
                    .and_then(|value| value.parse::<usize>().ok())
                    .ok_or("Host 返回了无效的 HTTP 长度。")?,
            );
        } else if header.name.eq_ignore_ascii_case("Transfer-Encoding") {
            if chunked || !header.value.eq_ignore_ascii_case(b"chunked") {
                return Err("Host 返回了不受支持的 HTTP 编码。".into());
            }
            chunked = true;
        }
    }
    let body = match (chunked, length) {
        (true, Some(_)) => return Err("Host 返回了冲突的 HTTP 长度。".into()),
        (true, None) => read_chunked(reader, max_body)?,
        (false, Some(length)) if length <= max_body => {
            let mut body = vec![0; length];
            reader.read_exact(&mut body).map_err(io_error)?;
            body
        }
        (false, Some(_)) => return Err("Host 响应的数据过大。".into()),
        (false, None) if status == 204 || status == 304 => Vec::new(),
        (false, None) => {
            let max = u64::try_from(max_body).unwrap_or(u64::MAX);
            let mut body = Vec::new();
            reader
                .take(max.saturating_add(1))
                .read_to_end(&mut body)
                .map_err(io_error)?;
            if body.len() > max_body {
                return Err("Host 响应的数据过大。".into());
            }
            body
        }
    };
    Ok(HttpResponse { status, body })
}

fn read_chunked(reader: &mut impl BufRead, limit: usize) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        read_line(reader, &mut line, 1024)?;
        let size = line[..line.len() - 2]
            .split(|&byte| byte == b';')
            .next()
            .unwrap_or_default();
        let size = std::str::from_utf8(size)
            .ok()
            .and_then(|text| usize::from_str_radix(text, 16).ok())
            .ok_or("Host 返回了无效的 HTTP 分块。")?;
        if size == 0 {
            let mut trailer_limit = HEADER_LIMIT;
            loop {
                line.clear();
                let count = read_line(reader, &mut line, trailer_limit)?;
                if count == 2 {
                    return Ok(body);
                }
                trailer_limit -= count;
            }
        }
        let start = body.len();
        let end = start
            .checked_add(size)
            .filter(|end| *end <= limit)
            .ok_or("Host 响应的数据过大。")?;
        body.resize(end, 0);
        reader.read_exact(&mut body[start..end]).map_err(io_error)?;
        let mut delimiter = [0u8; 2];
        reader.read_exact(&mut delimiter).map_err(io_error)?;
        if &delimiter != b"\r\n" {
            return Err("Host 返回了无效的 HTTP 分块。".into());
        }
    }
}

fn read_line(
    reader: &mut impl BufRead,
    buffer: &mut Vec<u8>,
    limit: usize,
) -> Result<usize, String> {
    let count = reader
        .take(limit as u64)
        .read_until(b'\n', buffer)
        .map_err(io_error)?;
    if count < 2 || !buffer.ends_with(b"\r\n") {
        return Err("Host 返回了超长或不完整的 HTTP 响应。".into());
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_interrupts_a_peer_that_accepts_but_never_replies() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let cancel = AtomicBool::new(false);
        let (ready, waiting) = std::sync::mpsc::channel();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut client = DeadlineSocket::connect(address, deadline)
            .unwrap()
            .with_cancel(Some(&cancel));
        std::thread::scope(|scope| {
            let peer = scope.spawn(|| {
                let (socket, _) = listener.accept().unwrap();
                ready.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(50));
                cancel.store(true, Ordering::Release);
                // Keep the connection open so EOF cannot be mistaken for cancellation.
                std::thread::sleep(Duration::from_millis(500));
                drop(socket);
            });
            waiting.recv_timeout(Duration::from_secs(1)).unwrap();
            let started = Instant::now();
            let error = client.read(&mut [0]).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
            assert!(started.elapsed() < Duration::from_millis(450));
            peer.join().unwrap();
        });
    }

    #[test]
    fn parses_direct_endpoints() {
        let host = Endpoint::parse(" pc.my-tailnet.ts.net:48089 ").unwrap();
        assert_eq!(host.authority(host.port), "pc.my-tailnet.ts.net:48089");
        assert_eq!(
            Endpoint::parse("2001:db8::1").unwrap().port,
            GAMESTREAM_PORT
        );
        assert_eq!(
            Endpoint::parse("[fe80::1%8]:47990")
                .unwrap()
                .authority(47990),
            "[fe80::1]:47990"
        );
        for invalid in [
            "https://example.org",
            "example.org/host",
            "example.org:0",
            "[example.org]:80",
            "pc\r\nhost",
        ] {
            assert!(Endpoint::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn supports_bounded_chunked_and_length_framing() {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nAB\r\n1;name=yes\r\nC\r\n0\r\n\r\n";
        assert_eq!(response(&mut &chunked[..], 3).unwrap().body, b"ABC");
        assert!(response(&mut &chunked[..], 2).is_err());
        let contrast =
            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
        assert!(response(&mut &contrast[..], 10).is_err());
        let shortened = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n";
        assert!(response(&mut &shortened[..], 4).is_err());
    }
}
