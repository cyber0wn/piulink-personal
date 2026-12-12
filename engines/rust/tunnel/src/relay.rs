use crate::Role;
use serde::{Deserialize, Serialize};
use std::{
    io,
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{
        tcp::{OwnedReadHalf, OwnedWriteHalf},
        TcpStream,
    },
    sync::Mutex as AsyncMutex,
};
use webrtc_util::Conn;

const RELAY_MAGIC: [u8; 4] = *b"PLR1";
const RELAY_HANDSHAKE_LEN: usize = 4 + 1 + 32 + 32;
const RELAY_MAX_FRAME_BYTES: usize = 65535;
const RELAY_WAIT_TIMEOUT: Duration = Duration::from_secs(18);

pub struct Path {
    pub connection: Arc<dyn Conn + Send + Sync>,
    pub local: SocketAddr,
    pub peer: SocketAddr,
    pub fingerprint: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RelayTicketRequest<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    fingerprint: &'a str,
    wait_ms: u32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelayTicketResponse {
    relay_addr: String,
    relay_token: String,
    #[serde(default)]
    host_fingerprint: String,
    #[serde(default)]
    relay_enabled: bool,
}

struct RelayConn {
    reader: AsyncMutex<OwnedReadHalf>,
    writer: AsyncMutex<OwnedWriteHalf>,
    local: SocketAddr,
    peer: SocketAddr,
}

#[async_trait::async_trait]
impl Conn for RelayConn {
    async fn connect(&self, _addr: SocketAddr) -> webrtc_util::Result<()> {
        Ok(())
    }

    /// 从中继 TCP 连接读取一帧完整的长度前缀密文数据报
    /// 参数：buf - 接收缓冲区
    /// 返回：实际读取的载荷字节数
    async fn recv(&self, buf: &mut [u8]) -> webrtc_util::Result<usize> {
        let mut reader = self.reader.lock().await;
        loop {
            // 1. 读取 2 字节大端帧长度
            let mut len_buf = [0u8; 2];
            reader.read_exact(&mut len_buf).await?;
            let frame_len = u16::from_be_bytes(len_buf) as usize;
            if frame_len == 0 {
                // 跳过零长度保活帧
                continue;
            }
            if frame_len > buf.len() {
                // 2. 缓冲区不足时丢弃该超长帧并返回错误
                let mut discard = vec![0u8; frame_len];
                reader.read_exact(&mut discard).await?;
                return Err(webrtc_util::Error::Io(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "relay frame exceeds receive buffer",
                )));
            }
            // 3. 读取完整帧载荷并返回
            reader.read_exact(&mut buf[..frame_len]).await?;
            return Ok(frame_len);
        }
    }

    async fn recv_from(&self, buf: &mut [u8]) -> webrtc_util::Result<(usize, SocketAddr)> {
        let n = self.recv(buf).await?;
        Ok((n, self.peer))
    }

    /// 将单帧密文数据报封装为 2 字节大端长度头并写入中继 TCP 连接
    /// 参数：buf - 待发送的密文载荷
    /// 返回：已发送的载荷字节数
    async fn send(&self, buf: &[u8]) -> webrtc_util::Result<usize> {
        if buf.len() > RELAY_MAX_FRAME_BYTES {
            return Err(webrtc_util::Error::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "relay frame exceeds 65535 bytes",
            )));
        }
        // 1. 组装 2 字节长度头与载荷
        let mut framed = Vec::with_capacity(2 + buf.len());
        framed.extend_from_slice(&(buf.len() as u16).to_be_bytes());
        framed.extend_from_slice(buf);

        // 2. 加锁按帧顺序写出，防止并发写入交错破坏帧边界
        let mut writer = self.writer.lock().await;
        writer.write_all(&framed).await?;
        Ok(buf.len())
    }

    async fn send_to(&self, buf: &[u8], _target: SocketAddr) -> webrtc_util::Result<usize> {
        self.send(buf).await
    }

    fn local_addr(&self) -> webrtc_util::Result<SocketAddr> {
        Ok(self.local)
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        Some(self.peer)
    }

    async fn close(&self) -> webrtc_util::Result<()> {
        let mut writer = self.writer.lock().await;
        let _ = writer.shutdown().await;
        Ok(())
    }

    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }
}

/// 将 64 位十六进制令牌解码为 32 字节原始数组
/// 参数：hex_str - 64 字符十六进制字符串
/// 返回：32 字节数组或格式错误说明
fn decode_hex32(hex_str: &str) -> Result<[u8; 32], String> {
    let bytes = hex_str.as_bytes();
    if bytes.len() != 64 {
        return Err("invalid relay token length".into());
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2]).ok_or_else(|| "invalid relay token hex".to_string())?;
        let lo =
            hex_nibble(bytes[i * 2 + 1]).ok_or_else(|| "invalid relay token hex".to_string())?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

/// 将单个十六进制 ASCII 字符转换为 4 位数值
/// 参数：b - ASCII 字节
/// 返回：0..=15 数值或 None
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 向信令服务申请当前会话的一次性令牌中继参数（含 Host 证书指纹同步）
/// 参数：base - 信令服务基础 URL；lease_id - 32 位会话 ID；ticket - 角色票据；role - 当前角色；host_fingerprint - Host 端临时证书指纹；stopping - 取消标志
/// 返回：服务端下发的中继地址、令牌和 Host 证书指纹
async fn request_relay_ticket(
    base: &str,
    lease_id: &str,
    ticket: &str,
    role: Role,
    host_fingerprint: Option<&str>,
    stopping: &Arc<AtomicBool>,
) -> Result<RelayTicketResponse, String> {
    let endpoint = format!("{base}v3/relay");
    let fp = host_fingerprint.unwrap_or("").to_owned();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);

    loop {
        if stopping.load(Ordering::Acquire) {
            return Err("cancelled".into());
        }
        let ep = endpoint.clone();
        let lid = lease_id.to_owned();
        let tk = ticket.to_owned();
        let fp_req = fp.clone();

        // 1. 通过阻塞线程池发起 HTTP POST /piulink/v3/relay 请求
        let res = tokio::task::spawn_blocking(move || -> Result<RelayTicketResponse, String> {
            let agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(6)))
                .http_status_as_error(false)
                .build()
                .new_agent();
            let body = RelayTicketRequest {
                id: &lid,
                fingerprint: &fp_req,
                wait_ms: if role == Role::Source { 3000 } else { 0 },
            };
            let mut resp = agent
                .post(&ep)
                .header("Authorization", &format!("Bearer {tk}"))
                .send_json(&body)
                .map_err(|e| format!("request relay ticket: {e}"))?;
            let status = resp.status().as_u16();
            if status == 503 {
                return Err("relay disabled on server".into());
            }
            if status != 200 {
                return Err(format!("relay ticket rejected with HTTP {status}"));
            }
            resp.body_mut()
                .read_json::<RelayTicketResponse>()
                .map_err(|e| format!("decode relay ticket response: {e}"))
        })
        .await
        .map_err(|e| format!("relay ticket task failed: {e}"))??;

        if !res.relay_enabled || res.relay_addr.is_empty() || res.relay_token.is_empty() {
            return Err("relay disabled on server".into());
        }
        // 2. Host 端直接返回；Source 端需等到 Host 上报证书指纹以确保端到端 TLS 固定校验
        if role == Role::Host || !res.host_fingerprint.is_empty() {
            return Ok(res);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("timed out waiting for host fingerprint over relay".into());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// 通过方案三令牌中继建立双端密文透传连接，用于 P2P 打洞失败后的自动降级
/// 参数：base - 信令服务基础 URL；lease_id - 会话 ID；ticket - 角色票据；role - 当前角色；host_fingerprint - Host 临时证书指纹；stopping - 取消标志
/// 返回：封装为 webrtc_util::Conn 的中继 Path，供上层 QUIC 复用
pub async fn connect(
    base: &str,
    lease_id: &str,
    ticket: &str,
    role: Role,
    host_fingerprint: Option<&str>,
    stopping: Arc<AtomicBool>,
) -> Result<Path, String> {
    if lease_id.len() != 32 {
        return Err("invalid lease ID length for relay".into());
    }

    // 1. 向信令服务申请中继地址、一次性令牌及 Host 证书指纹
    let info = request_relay_ticket(base, lease_id, ticket, role, host_fingerprint, &stopping).await?;
    let token_bytes = decode_hex32(&info.relay_token)?;

    // 2. 建立到中继节点的 TCP 连接并禁用 Nagle 算法以降低串流延迟
    let mut stream = tokio::time::timeout(
        Duration::from_secs(6),
        TcpStream::connect(&info.relay_addr),
    )
    .await
    .map_err(|_| format!("connect relay {} timed out", info.relay_addr))?
    .map_err(|e| format!("connect relay {}: {e}", info.relay_addr))?;
    let _ = stream.set_nodelay(true);
    let local = stream
        .local_addr()
        .map_err(|e| format!("relay local addr: {e}"))?;
    let peer = stream
        .peer_addr()
        .map_err(|e| format!("relay peer addr: {e}"))?;

    // 3. 发送 69 字节中继握手头：PLR1 + role + lease_id(32B) + token(32B)
    let mut handshake = [0u8; RELAY_HANDSHAKE_LEN];
    handshake[0..4].copy_from_slice(&RELAY_MAGIC);
    handshake[4] = match role {
        Role::Source => 0,
        Role::Host => 1,
    };
    handshake[5..37].copy_from_slice(lease_id.as_bytes());
    handshake[37..69].copy_from_slice(&token_bytes);
    stream
        .write_all(&handshake)
        .await
        .map_err(|e| format!("write relay handshake: {e}"))?;

    // 4. 等待服务端完成双端配对并返回 0x00 就绪字节
    let mut ack = [0u8; 1];
    tokio::time::timeout(RELAY_WAIT_TIMEOUT, stream.read_exact(&mut ack))
        .await
        .map_err(|_| "waiting for peer on relay timed out".to_string())?
        .map_err(|e| format!("read relay ready ack: {e}"))?;
    if ack[0] != 0x00 {
        return Err(format!("relay handshake rejected with code {}", ack[0]));
    }

    // 5. 拆分读写半部并构造统一的 Conn 接口返回给 QUIC 层
    let (read_half, write_half) = stream.into_split();
    let conn = Arc::new(RelayConn {
        reader: AsyncMutex::new(read_half),
        writer: AsyncMutex::new(write_half),
        local,
        peer,
    });
    let final_fp = match role {
        Role::Host => host_fingerprint.unwrap_or("").to_owned(),
        Role::Source => info.host_fingerprint,
    };
    Ok(Path {
        connection: conn,
        local,
        peer,
        fingerprint: final_fp,
    })
}
