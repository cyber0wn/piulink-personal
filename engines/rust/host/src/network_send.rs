use anyhow::{ensure, Context, Result};
pub use crate::windows_timer::Timer;
use std::{
    io,
    net::{IpAddr, SocketAddr, UdpSocket},
    thread,
    time::{Duration, Instant},
};

pub struct LinkPacing {
    pub batch_size: usize,
    pub interval: Duration,
}

impl LinkPacing {
    pub fn new(wire_bytes: usize, shards: u32, kbps: u32, fps: u32) -> Self {
        // The negotiated rate is an average. Leave half the frame period
        // for encoding, repair, scheduling jitter and scene changes.
        let wire_ns = wire_bytes as u64 * 8_000_000 / (2 * u64::from(kbps.max(1)));
        // A keyframe may greatly exceed a frame's usual byte budget. Give
        // it up to two frame periods before the next frame can begin.
        let frame_ns = 2_000_000_000 / u64::from(fps.max(1));
        let interval_ns = wire_ns.min(frame_ns / u64::from(shards.max(1))).max(1);
        Self {
            batch_size: (1_000_000 / interval_ns).clamp(1, 32) as usize,
            interval: Duration::from_nanos(interval_ns),
        }
    }
}

#[cfg(test)]
mod pacing_tests {
    use super::*;

    #[test]
    fn spaces_ordinary_frames_and_bounds_keyframe_delay() {
        let normal = LinkPacing::new(1400, 100, 75_000, 60);
        assert_eq!(normal.interval.as_nanos(), 74666);
        assert_eq!(normal.batch_size, 13);
        let keyframe = LinkPacing::new(1400, 800, 75_000, 60);
        assert!(keyframe.interval * 800 <= Duration::from_secs(1) / 30);
        assert!(keyframe.interval * 800 >= Duration::from_millis(33));
        assert_eq!(LinkPacing::new(1400, 1, 1000, 30).batch_size, 1);
    }

    #[test]
    #[ignore = "run Windows socket integration explicitly in Sandbox"]
    fn windows_sandbox_ipv6_video_batch_preserves_source_packets_and_fallback() {
        assert_eq!(
            std::env::var("USERNAME").as_deref(),
            Ok("WDAGUtilityAccount")
        );
        let tx = UdpSocket::bind("[::]:0").unwrap();
        let rx = UdpSocket::bind("[::1]:0").unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let source = "::1".parse().unwrap();
        let target = rx.local_addr().unwrap();
        let verify = |packets: &[Vec<u8>]| {
            for packet in packets {
                let mut received = [0; 1500];
                let (count, sender) = rx.recv_from(&mut received).unwrap();
                assert_eq!(sender.ip(), source);
                assert_eq!(sender.port(), tx.local_addr().unwrap().port());
                assert_eq!(&received[..count], packet);
            }
        };

        let single = [vec![9; 1200]];
        assert!(crate::udp::send_datagrams(&tx, source, target, &single));
        verify(&single);

        let batch = [vec![1; 1200], vec![2; 1200], vec![3; 1200]];
        let segmented = crate::udp::send_datagrams(&tx, source, target, &batch);
        println!("Windows accepted IPv6 UDP segmentation: {segmented}");
        if segmented {
            verify(&batch);
        }
        send(&tx, source, target, &batch).unwrap();
        verify(&batch);

        let unequal = [vec![4; 1200], vec![5; 1299]];
        assert!(!crate::udp::send_datagrams(&tx, source, target, &unequal));
        send(&tx, source, target, &unequal).unwrap();
        verify(&unequal);
    }
}
pub fn send_one(
    socket: &UdpSocket,
    source: IpAddr,
    target: SocketAddr,
    packet: &[u8],
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(50);
    loop {
        if crate::udp::send_datagram(socket, source, target, packet) {
            return Ok(());
        }
        let wsa = unsafe { windows_sys::Win32::Networking::WinSock::WSAGetLastError() };
        if wsa == windows_sys::Win32::Networking::WinSock::WSAEWOULDBLOCK
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        match socket.send_to(packet, target) {
            Ok(n) => {
                ensure!(n == packet.len(), "incomplete video datagram");
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(1))
            }
            Err(e) => return Err(e).context("sending video datagram"),
        }
    }
}

pub fn send_slab(
    socket: &UdpSocket,
    source: IpAddr,
    target: SocketAddr,
    slab: &[u8],
    stride: usize,
    lengths: &[usize],
    uso_supported: &mut Option<bool>,
) -> Result<()> {
    if lengths.is_empty() {
        return Ok(());
    }
    let first = lengths[0];
    let uniform = first > 0 && lengths.len() <= 64 && lengths.iter().all(|&l| l == first);
    if uniform && *uso_supported != Some(false) {
        if lengths.len() == 1 {
            if crate::udp::send_datagram(socket, source, target, &slab[..first]) {
                return Ok(());
            }
        } else if first == stride {
            if crate::udp::send_slab_datagrams(socket, source, target, slab, first, lengths.len()) {
                *uso_supported = Some(true);
                return Ok(());
            }
            let wsa = unsafe { windows_sys::Win32::Networking::WinSock::WSAGetLastError() };
            if matches!(
                wsa,
                windows_sys::Win32::Networking::WinSock::WSAEOPNOTSUPP
                    | windows_sys::Win32::Networking::WinSock::WSAEINVAL
                    | windows_sys::Win32::Networking::WinSock::WSAENOPROTOOPT
            ) {
                *uso_supported = Some(false);
            }
        }
    }
    for (i, &len) in lengths.iter().enumerate() {
        let start = i * stride;
        send_one(socket, source, target, &slab[start..start + len])?;
    }
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn send(
    socket: &UdpSocket,
    source: IpAddr,
    target: SocketAddr,
    packets: &[Vec<u8>],
) -> Result<()> {
    if crate::udp::send_datagrams(socket, source, target, packets) {
        return Ok(());
    }
    // If the adapter rejects segmented sends, preserve the sealed bytes, sequence, and source IP.
    for packet in packets {
        send_one(socket, source, target, packet)?;
    }
    Ok(())
}
