use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use rand::RngCore;
use socket2::{Domain, Protocol, Socket, Type};

pub const STAGE_NONE: i32 = 0;
pub const STAGE_PLATFORM_INIT: i32 = 1;
pub const STAGE_NAME_RESOLUTION: i32 = 2;
pub const STAGE_AUDIO_STREAM_INIT: i32 = 3;
pub const STAGE_RTSP_HANDSHAKE: i32 = 4;
pub const STAGE_CONTROL_STREAM_INIT: i32 = 5;
pub const STAGE_VIDEO_STREAM_INIT: i32 = 6;
pub const STAGE_INPUT_STREAM_INIT: i32 = 7;
pub const STAGE_CONTROL_STREAM_START: i32 = 8;
pub const STAGE_VIDEO_STREAM_START: i32 = 9;
pub const STAGE_AUDIO_STREAM_START: i32 = 10;
pub const STAGE_INPUT_STREAM_START: i32 = 11;

pub const ML_PORT_FLAG_TCP_47984: u32 = 0x0001;
pub const ML_PORT_FLAG_TCP_47989: u32 = 0x0002;
pub const ML_PORT_FLAG_TCP_48010: u32 = 0x0004;
pub const ML_PORT_FLAG_UDP_47998: u32 = 0x0100;
pub const ML_PORT_FLAG_UDP_47999: u32 = 0x0200;
pub const ML_PORT_FLAG_UDP_48000: u32 = 0x0400;
pub const ML_PORT_FLAG_UDP_48010: u32 = 0x0800;
pub const VALID_PORT_FLAG_MASK: u32 = ML_PORT_FLAG_TCP_47984
    | ML_PORT_FLAG_TCP_47989
    | ML_PORT_FLAG_TCP_48010
    | ML_PORT_FLAG_UDP_47998
    | ML_PORT_FLAG_UDP_47999
    | ML_PORT_FLAG_UDP_48000
    | ML_PORT_FLAG_UDP_48010;
pub const ML_TEST_RESULT_INCONCLUSIVE: u32 = 0xFFFF_FFFF;

pub const LI_CTYPE_UNKNOWN: i8 = 0x00;
pub const LI_CTYPE_XBOX: i8 = 0x01;
pub const LI_CTYPE_PS: i8 = 0x02;
pub const LI_CTYPE_NINTENDO: i8 = 0x03;

pub fn stage_name(stage: i32) -> &'static str {
    match stage {
        STAGE_PLATFORM_INIT => "platform initialization",
        STAGE_NAME_RESOLUTION => "name resolution",
        STAGE_AUDIO_STREAM_INIT => "audio stream initialization",
        STAGE_RTSP_HANDSHAKE => "RTSP handshake",
        STAGE_CONTROL_STREAM_INIT => "control stream initialization",
        STAGE_VIDEO_STREAM_INIT => "video stream initialization",
        STAGE_INPUT_STREAM_INIT => "input stream initialization",
        STAGE_CONTROL_STREAM_START => "control stream establishment",
        STAGE_VIDEO_STREAM_START => "video stream establishment",
        STAGE_AUDIO_STREAM_START => "audio stream establishment",
        STAGE_INPUT_STREAM_START => "input stream establishment",
        _ => "none",
    }
}

pub fn port_flags_from_stage(stage: i32) -> u32 {
    match stage {
        STAGE_RTSP_HANDSHAKE => {
            ML_PORT_FLAG_TCP_48010 | ML_PORT_FLAG_UDP_48010 | ML_PORT_FLAG_UDP_48000
        }
        STAGE_CONTROL_STREAM_START => ML_PORT_FLAG_UDP_47999,
        _ => 0,
    }
}

pub fn port_flags_from_termination_error(error_code: i32) -> u32 {
    if error_code == -100 {
        ML_PORT_FLAG_UDP_47998 | ML_PORT_FLAG_UDP_48000
    } else {
        0
    }
}

fn port_from_index(idx: u32) -> Option<(&'static str, u16)> {
    match idx {
        0 => Some(("TCP", 47984)),
        1 => Some(("TCP", 47989)),
        2 => Some(("TCP", 48010)),
        8 => Some(("UDP", 47998)),
        9 => Some(("UDP", 47999)),
        10 => Some(("UDP", 48000)),
        11 => Some(("UDP", 48010)),
        _ => None,
    }
}

pub fn stringify_port_flags(port_flags: u32, separator: &str) -> String {
    let mut parts = Vec::new();
    for idx in 0..32 {
        if port_flags & (1u32 << idx) != 0 {
            if let Some((proto, port)) = port_from_index(idx) {
                parts.push(format!("{proto} {port}"));
            }
        }
    }
    parts.join(separator)
}

pub fn find_external_address_ip4(
    stun_host: &str,
    stun_port: u16,
    network_handle: u64,
) -> Option<Ipv4Addr> {
    let addrs: Vec<SocketAddr> = (stun_host, stun_port)
        .to_socket_addrs()
        .ok()?
        .filter(|a| a.is_ipv4())
        .collect();
    if addrs.is_empty() {
        return None;
    }

    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).ok()?;
    let _ = crate::bind_socket_to_network(&sock, network_handle);
    sock.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)).into())
        .ok()?;
    let udp: UdpSocket = sock.into();
    udp.set_read_timeout(Some(Duration::from_millis(250))).ok()?;

    const COOKIE: u32 = 0x2112_A442;
    let mut tx_id = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut tx_id);
    let mut req = [0u8; 20];
    req[0..2].copy_from_slice(&0x0001u16.to_be_bytes());
    req[2..4].copy_from_slice(&0u16.to_be_bytes());
    req[4..8].copy_from_slice(&COOKIE.to_be_bytes());
    req[8..20].copy_from_slice(&tx_id);

    let mut resp = [0u8; 1024];
    for attempt in 0..12 {
        if attempt % 4 == 0 {
            for target in &addrs {
                let _ = udp.send_to(&req, target);
            }
        }
        let Ok((n, _)) = udp.recv_from(&mut resp) else {
            continue;
        };
        if n < 20 {
            continue;
        }
        let msg_type = u16::from_be_bytes([resp[0], resp[1]]);
        let cookie = u32::from_be_bytes([resp[4], resp[5], resp[6], resp[7]]);
        if msg_type != 0x0101 || cookie != COOKIE || resp[8..20] != tx_id {
            continue;
        }
        let mut cursor = 20usize;
        while cursor + 4 <= n {
            let attr_type = u16::from_be_bytes([resp[cursor], resp[cursor + 1]]) & 0x7FFF;
            let attr_len = u16::from_be_bytes([resp[cursor + 2], resp[cursor + 3]]) as usize;
            let val_start = cursor + 4;
            if val_start + attr_len > n {
                break;
            }
            if (attr_type == 0x0020 || attr_type == 0x0001) && attr_len == 8 {
                let family = resp[val_start + 1];
                if family == 1 {
                    let raw = u32::from_be_bytes([
                        resp[val_start + 4],
                        resp[val_start + 5],
                        resp[val_start + 6],
                        resp[val_start + 7],
                    ]);
                    let ip_u32 = if attr_type == 0x0020 {
                        raw ^ COOKIE
                    } else {
                        raw
                    };
                    return Some(Ipv4Addr::from(ip_u32));
                }
            }
            let padded = (attr_len + 3) & !3;
            cursor = val_start + padded;
        }
    }
    None
}

pub fn test_client_connectivity(
    test_server: &str,
    reference_port: u16,
    test_flags: u32,
) -> u32 {
    let flags = test_flags & VALID_PORT_FLAG_MASK;
    if flags == 0 {
        return 0;
    }
    let Some(base_addr) = (test_server, reference_port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut it| it.next())
    else {
        return ML_TEST_RESULT_INCONCLUSIVE;
    };
    if TcpStream::connect_timeout(&base_addr, Duration::from_secs(3)).is_err() {
        return ML_TEST_RESULT_INCONCLUSIVE;
    }

    let ip = base_addr.ip();
    let mut failing = flags;
    for idx in 0..32 {
        if flags & (1u32 << idx) == 0 {
            continue;
        }
        let Some((proto, port)) = port_from_index(idx) else {
            continue;
        };
        let target = SocketAddr::new(ip, port);
        if proto == "TCP" {
            if TcpStream::connect_timeout(&target, Duration::from_secs(3)).is_ok() {
                failing &= !(1u32 << idx);
            }
        } else if let Ok(udp) = UdpSocket::bind(match ip {
            IpAddr::V4(_) => SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)),
            IpAddr::V6(_) => SocketAddr::from(([0u16; 8], 0)),
        }) {
            let _ = udp.set_read_timeout(Some(Duration::from_millis(800)));
            let mut probe = [0u8; 1040];
            probe[..15].copy_from_slice(b"moonlight-ctest");
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut reply = [0u8; 1500];
            while Instant::now() < deadline {
                let _ = udp.send_to(&probe, target);
                if let Ok((n, _)) = udp.recv_from(&mut reply) {
                    if n >= 15 {
                        failing &= !(1u32 << idx);
                        break;
                    }
                }
            }
        }
    }
    failing
}

pub fn guess_controller_type(vendor_id: u16, product_id: u16) -> i8 {
    match vendor_id {
        0x054c => LI_CTYPE_PS, // Sony
        0x057e => LI_CTYPE_NINTENDO, // Nintendo
        0x045e | 0x24c6 | 0x20d6 | 0x0e6f | 0x10f5 | 0x2dc8 | 0x3537 | 0x28de => LI_CTYPE_XBOX,
        0x1532 => match product_id {
            // Razer PS controllers (Raiju, Panthera, Wolverine V2 Pro PS5)
            0x0401 | 0x1000 | 0x1004 | 0x1007 | 0x1008 | 0x1009 | 0x100a | 0x100b | 0x100c => {
                LI_CTYPE_PS
            }
            _ => LI_CTYPE_XBOX,
        },
        0x0f0d => match product_id {
            // Hori PS / Switch vs Xbox
            0x011c | 0x0184 | 0x00ee | 0x009c => LI_CTYPE_PS,
            0x00c1 | 0x00f6 | 0x0149 => LI_CTYPE_NINTENDO,
            _ => LI_CTYPE_XBOX,
        },
        0x358a => {
            if product_id == 0x0104 {
                LI_CTYPE_PS
            } else {
                LI_CTYPE_XBOX
            }
        }
        _ => LI_CTYPE_UNKNOWN,
    }
}

pub fn guess_controller_has_paddles(vendor_id: u16, product_id: u16) -> bool {
    let xbox_elite = vendor_id == 0x045e
        && matches!(product_id, 0x02e3 | 0x0b00 | 0x0b05 | 0x0b22);
    let dualsense_edge = vendor_id == 0x054c && product_id == 0x0df2;
    xbox_elite || dualsense_edge
}

pub fn guess_controller_has_share_button(vendor_id: u16, product_id: u16) -> bool {
    match vendor_id {
        0x045e => matches!(product_id, 0x0b12 | 0x0b13),
        0x0e6f => matches!(product_id, 0x02d6 | 0x02d9 | 0x02da),
        0x20d6 => {
            (0x2001..=0x201a).contains(&product_id)
                || matches!(product_id, 0x4001 | 0x890b | 0x4002)
        }
        0x0f0d => matches!(product_id, 0x0150 | 0x014f),
        0x1532 => matches!(product_id, 0x0a29 | 0x0a2e),
        0x044f => product_id == 0xd012,
        0x10f5 => matches!(product_id, 0x7013 | 0x7009),
        0x2dc8 => product_id == 0x2002,
        0x3537 => product_id == 0x1001,
        _ => false,
    }
}
