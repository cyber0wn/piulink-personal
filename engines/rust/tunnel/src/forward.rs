use crate::{raw, Config, Role, DESKTOP_FILE_RECEIVE_PORT, FILE_TRANSFER_PORT};
use quinn::{Connection, RecvStream, SendStream, VarInt};
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    collections::{HashMap, HashSet},
    io,
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream, UdpSocket},
    sync::{mpsc, Semaphore},
};

const STREAM_ERROR: VarInt = VarInt::from_u32(0x5049);
const MAX_ACTIVE_STREAMS: usize = 64;
const TCP_SETUP_TIMEOUT: Duration = Duration::from_secs(5);

pub struct StartedForwarders {
    pub file_transfer_port: u16,
    pub tcp_streams: Arc<AtomicU64>,
}

struct SourceUdpProxy {
    socket: UdpSocket,
    client: Mutex<Option<SocketAddr>>,
}

pub async fn start_forwarders(
    cfg: &Config,
    connection: &Connection,
    reverse_transfer: bool,
    sender: raw::Sender,
    receiver: raw::Receiver,
    raw_in: mpsc::Receiver<Vec<u8>>,
    raw_out: mpsc::Sender<Vec<u8>>,
) -> io::Result<StartedForwarders> {
    let listen_ip: IpAddr = cfg
        .listen_host
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid listenHost"))?;
    let forward_ip: IpAddr = cfg
        .forward_host
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid forwardHost"))?;
    let tcp_streams = Arc::new(AtomicU64::new(0));
    let limit = Arc::new(Semaphore::new(MAX_ACTIVE_STREAMS));

    match cfg.role {
        Role::Source => {
            let mut tcp_listeners = Vec::with_capacity(cfg.tcp_ports.len());
            let mut file_port = 0u16;
            for &port in &cfg.tcp_ports {
                let listener = if port == FILE_TRANSFER_PORT && cfg.ephemeral_file_port {
                    let mut reserved = Vec::new();
                    loop {
                        let candidate = TcpListener::bind((listen_ip, 0)).await?;
                        let allocated = candidate.local_addr()?.port();
                        if allocated != FILE_TRANSFER_PORT
                            && allocated != cfg.reverse_file_target_port
                        {
                            file_port = allocated;
                            break candidate;
                        }
                        reserved.push(candidate);
                    }
                } else {
                    let bound = TcpListener::bind((listen_ip, port)).await?;
                    if port == FILE_TRANSFER_PORT {
                        file_port = bound.local_addr()?.port();
                    }
                    bound
                };
                tcp_listeners.push((port, listener));
            }

            let mut udp_proxies = HashMap::with_capacity(cfg.udp_ports.len());
            for &port in &cfg.udp_ports {
                let domain = if listen_ip.is_ipv4() {
                    Domain::IPV4
                } else {
                    Domain::IPV6
                };
                let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
                let _ = sock.set_recv_buffer_size(4 << 20);
                let _ = sock.set_send_buffer_size(4 << 20);
                sock.set_nonblocking(true)?;
                sock.bind(&SocketAddr::new(listen_ip, port).into())?;
                let udp = UdpSocket::from_std(sock.into())?;
                udp_proxies.insert(
                    port,
                    Arc::new(SourceUdpProxy {
                        socket: udp,
                        client: Mutex::new(None),
                    }),
                );
            }

            for (port, listener) in tcp_listeners {
                tokio::spawn(accept_local_tcp(
                    listener,
                    port,
                    connection.clone(),
                    limit.clone(),
                    tcp_streams.clone(),
                ));
            }
            if reverse_transfer {
                let mut allowed = HashSet::new();
                allowed.insert(FILE_TRANSFER_PORT);
                let target_override = if cfg.reverse_file_target_port != 0 {
                    cfg.reverse_file_target_port
                } else {
                    DESKTOP_FILE_RECEIVE_PORT
                };
                tokio::spawn(accept_remote_tcp(
                    connection.clone(),
                    forward_ip,
                    allowed,
                    [(FILE_TRANSFER_PORT, target_override)]
                        .into_iter()
                        .collect(),
                    limit.clone(),
                    tcp_streams.clone(),
                ));
            }

            let sender = Arc::new(sender);
            for (&port, proxy) in &udp_proxies {
                tokio::spawn(read_source_udp(
                    port,
                    proxy.clone(),
                    sender.clone(),
                    raw_out.clone(),
                ));
            }
            tokio::spawn(write_source_udp(udp_proxies, receiver, raw_in));

            Ok(StartedForwarders {
                file_transfer_port: file_port,
                tcp_streams,
            })
        }
        Role::Host => {
            let mut file_port = 0u16;
            if reverse_transfer {
                let reverse_listener = TcpListener::bind((listen_ip, 0)).await?;
                file_port = reverse_listener.local_addr()?.port();
                tokio::spawn(accept_local_tcp(
                    reverse_listener,
                    FILE_TRANSFER_PORT,
                    connection.clone(),
                    limit.clone(),
                    tcp_streams.clone(),
                ));
            }

            let allowed: HashSet<u16> = cfg.tcp_ports.iter().copied().collect();
            tokio::spawn(accept_remote_tcp(
                connection.clone(),
                forward_ip,
                allowed,
                cfg.host_tcp_mappings().collect(),
                limit.clone(),
                tcp_streams.clone(),
            ));

            let mut host_udp = HashMap::with_capacity(cfg.udp_ports.len());
            let bind_unspec: IpAddr = if forward_ip.is_ipv4() {
                IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
            } else {
                IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
            };
            for &port in &cfg.udp_ports {
                let domain = if forward_ip.is_ipv4() {
                    Domain::IPV4
                } else {
                    Domain::IPV6
                };
                let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
                let _ = sock.set_recv_buffer_size(4 << 20);
                let _ = sock.set_send_buffer_size(4 << 20);
                sock.set_nonblocking(true)?;
                sock.bind(&SocketAddr::new(bind_unspec, 0).into())?;
                sock.connect(&SocketAddr::new(forward_ip, port).into())?;
                let udp = Arc::new(UdpSocket::from_std(sock.into())?);
                host_udp.insert(port, udp);
            }

            let sender = Arc::new(sender);
            for (&port, sock) in &host_udp {
                tokio::spawn(read_host_udp(
                    port,
                    sock.clone(),
                    sender.clone(),
                    raw_out.clone(),
                ));
            }
            tokio::spawn(write_host_udp(host_udp, receiver, raw_in));

            Ok(StartedForwarders {
                file_transfer_port: file_port,
                tcp_streams,
            })
        }
    }
}

async fn accept_local_tcp(
    listener: TcpListener,
    port: u16,
    connection: Connection,
    limit: Arc<Semaphore>,
    tcp_streams: Arc<AtomicU64>,
) {
    while let Ok((tcp, client)) = listener.accept().await {
        if !client.ip().is_loopback() {
            continue;
        }
        let Ok(admission) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let conn = connection.clone();
        let streams = tcp_streams.clone();
        tokio::spawn(async move {
            let _admission = admission;
            if let Ok(Ok((mut send, recv))) =
                tokio::time::timeout(TCP_SETUP_TIMEOUT, conn.open_bi()).await
            {
                streams.fetch_add(1, Ordering::Relaxed);
                let [high, low] = port.to_be_bytes();
                if let Ok(Ok(())) = tokio::time::timeout(
                    TCP_SETUP_TIMEOUT,
                    send.write_all(&[b'P', b'T', 1, high, low]),
                )
                .await
                {
                    let _ = proxy_tcp(tcp, send, recv).await;
                    return;
                }
                let _ = send.reset(STREAM_ERROR);
            }
        });
    }
}

async fn accept_remote_tcp(
    connection: Connection,
    forward_ip: IpAddr,
    allowed: HashSet<u16>,
    remap: HashMap<u16, u16>,
    limit: Arc<Semaphore>,
    tcp_streams: Arc<AtomicU64>,
) {
    let remap = Arc::new(remap);
    while let Ok((mut send, mut recv)) = connection.accept_bi().await {
        let Ok(admission) = limit.clone().try_acquire_owned() else {
            let _ = send.reset(STREAM_ERROR);
            let _ = recv.stop(STREAM_ERROR);
            continue;
        };
        let allowed = allowed.clone();
        let remap = remap.clone();
        let streams = tcp_streams.clone();
        tokio::spawn(async move {
            let _admission = admission;
            let mut header = [0u8; 5];
            let observed =
                tokio::time::timeout(TCP_SETUP_TIMEOUT, recv.read_exact(&mut header)).await;
            if matches!(observed, Ok(Ok(()))) && header[..3] == [b'P', b'T', 1] {
                let requested = u16::from_be_bytes([header[3], header[4]]);
                if allowed.contains(&requested) {
                    let actual_port = remap.get(&requested).copied().unwrap_or(requested);
                    if let Ok(Ok(tcp)) = tokio::time::timeout(
                        TCP_SETUP_TIMEOUT,
                        TcpStream::connect((forward_ip, actual_port)),
                    )
                    .await
                    {
                        streams.fetch_add(1, Ordering::Relaxed);
                        let _ = proxy_tcp(tcp, send, recv).await;
                        return;
                    }
                }
            }
            let _ = send.reset(STREAM_ERROR);
            let _ = recv.stop(STREAM_ERROR);
        });
    }
}

async fn proxy_tcp(tcp: TcpStream, mut send: SendStream, mut recv: RecvStream) -> io::Result<()> {
    let (mut local_read, mut local_write) = tcp.into_split();
    let result = tokio::try_join!(
        async {
            tokio::io::copy(&mut local_read, &mut send).await?;
            send.finish().map_err(io::Error::other)
        },
        async {
            tokio::io::copy(&mut recv, &mut local_write).await?;
            local_write.shutdown().await
        }
    );
    if result.is_err() {
        let _ = send.reset(STREAM_ERROR);
        let _ = recv.stop(STREAM_ERROR);
    }
    result.map(|_| ())
}

async fn read_source_udp(
    port: u16,
    proxy: Arc<SourceUdpProxy>,
    sender: Arc<raw::Sender>,
    raw_out: mpsc::Sender<Vec<u8>>,
) {
    let mut packet = vec![0u8; 65535];
    while let Ok((len, origin)) = proxy.socket.recv_from(&mut packet).await {
        if !origin.ip().is_loopback() {
            continue;
        }
        if let Ok(mut guard) = proxy.client.lock() {
            *guard = Some(origin);
        }
        sender.enqueue(&raw_out, port, &packet[..len]);
    }
}

async fn write_source_udp(
    proxies: HashMap<u16, Arc<SourceUdpProxy>>,
    mut receiver: raw::Receiver,
    mut raw_in: mpsc::Receiver<Vec<u8>>,
) {
    while let Some(packet) = raw_in.recv().await {
        let Some((port, payload)) = receiver.decode(&packet) else {
            continue;
        };
        if let Some(proxy) = proxies.get(&port) {
            let client = proxy.client.lock().ok().and_then(|v| *v);
            if let Some(dest) = client {
                let _ = proxy.socket.send_to(&payload, dest).await;
            }
        }
    }
}

async fn read_host_udp(
    port: u16,
    sock: Arc<UdpSocket>,
    sender: Arc<raw::Sender>,
    raw_out: mpsc::Sender<Vec<u8>>,
) {
    let mut packet = vec![0u8; 65535];
    loop {
        let len = match sock.recv(&mut packet).await {
            Ok(len) => len,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset
                ) =>
            {
                continue
            }
            Err(_) => break,
        };
        sender.enqueue(&raw_out, port, &packet[..len]);
    }
}

async fn write_host_udp(
    sockets: HashMap<u16, Arc<UdpSocket>>,
    mut receiver: raw::Receiver,
    mut raw_in: mpsc::Receiver<Vec<u8>>,
) {
    while let Some(packet) = raw_in.recv().await {
        let Some((port, payload)) = receiver.decode(&packet) else {
            continue;
        };
        if let Some(sock) = sockets.get(&port) {
            let _ = sock.send(&payload).await;
        }
    }
}
