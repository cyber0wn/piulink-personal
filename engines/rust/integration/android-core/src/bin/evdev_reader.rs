#[cfg(any(target_os = "linux", target_os = "android"))]
mod imp {
    #[cfg(target_os = "android")]
    use std::os::android::net::SocketAddrExt;
    #[cfg(target_os = "linux")]
    use std::os::linux::net::SocketAddrExt;
    use std::{
        collections::HashMap,
        env, fs,
        io::{Read, Write},
        os::{fd::RawFd, unix::net::{SocketAddr, UnixStream}},
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        },
        thread,
        time::Duration,
    };

    const EV_REL: libc::c_ulong = 0x02;
    const EV_KEY: libc::c_ulong = 0x01;
    const REL_MAX: usize = 0x0f;
    const KEY_MAX: usize = 0x2ff;
    const EVIOCGRAB: libc::c_ulong = 0x4004_4590;

    const fn eviocgbit(ev: libc::c_ulong, len: usize) -> libc::c_ulong {
        (2 << 30) | ((len as libc::c_ulong) << 16) | ((b'E' as libc::c_ulong) << 8) | (0x20 + ev)
    }

    fn test_bit(bit: usize, arr: &[u8]) -> bool {
        arr.get(bit / 8)
            .is_some_and(|b| (b & (1 << (bit % 8))) != 0)
    }

    fn eligible_device(fd: RawFd) -> bool {
        let mut rel = [0u8; (REL_MAX + 1).div_ceil(8)];
        let mut key = [0u8; (KEY_MAX + 1).div_ceil(8)];
        unsafe {
            libc::ioctl(fd, eviocgbit(EV_REL, rel.len()) as _, rel.as_mut_ptr());
            libc::ioctl(fd, eviocgbit(EV_KEY, key.len()) as _, key.as_mut_ptr());
        }
        let is_mouse = test_bit(0x00, &rel) && test_bit(0x01, &rel) && test_bit(0x110, &key);
        let is_kbd = test_bit(16, &key);
        let is_pad = test_bit(0x130, &key);
        (is_mouse || is_kbd) && !is_pad
    }

    pub fn run() -> i32 {
        let Some(name) = env::args().nth(1) else { return -1 };
        let Ok(address) = SocketAddr::from_abstract_name(name.as_bytes()) else { return -1 };
        let Ok(stream) = UnixStream::connect_addr(&address) else { return -1 };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
        let writer = Arc::new(Mutex::new(
            stream.try_clone().expect("clone evdev loopback socket"),
        ));
        let grabbing = Arc::new(AtomicBool::new(true));
        let devices: Arc<Mutex<HashMap<String, RawFd>>> = Arc::new(Mutex::new(HashMap::new()));

        let scan = |devices: &Arc<Mutex<HashMap<String, RawFd>>>,
                    grabbing: &Arc<AtomicBool>,
                    writer: &Arc<Mutex<UnixStream>>| {
            let Ok(entries) = fs::read_dir("/dev/input") else {
                return;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !name.contains("event") {
                    continue;
                }
                if devices.lock().unwrap().contains_key(&name) {
                    continue;
                }
                let Ok(cpath) = std::ffi::CString::new(format!("/dev/input/{name}")) else {
                    continue;
                };
                let fd = unsafe { libc::open(cpath.as_ptr(), libc::O_RDWR) };
                if fd < 0 {
                    continue;
                }
                if !eligible_device(fd) {
                    unsafe { libc::close(fd) };
                    continue;
                }
                devices.lock().unwrap().insert(name.clone(), fd);
                let devs_cl = Arc::clone(devices);
                let grab_cl = Arc::clone(grabbing);
                let wrt_cl = Arc::clone(writer);
                thread::spawn(move || {
                    if grab_cl.load(Ordering::Acquire) {
                        unsafe { libc::ioctl(fd, EVIOCGRAB as _, 1) };
                    }
                    let mut buf = [0u8; 24];
                    loop {
                        let mut pfd = libc::pollfd {
                            fd,
                            events: libc::POLLIN,
                            revents: 0,
                        };
                        let rc = unsafe { libc::poll(&mut pfd, 1, 250) };
                        if rc == 0 {
                            continue;
                        }
                        if rc < 0 || (pfd.revents & libc::POLLIN) == 0 {
                            break;
                        }
                        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
                        if n <= 0 {
                            break;
                        }
                        if grab_cl.load(Ordering::Acquire) {
                            let len = n as i32;
                            let mut pkt = Vec::with_capacity(4 + n as usize);
                            pkt.extend_from_slice(&len.to_ne_bytes());
                            pkt.extend_from_slice(&buf[..n as usize]);
                            if let Ok(mut w) = wrt_cl.lock() {
                                let _ = w.write_all(&pkt);
                            }
                        }
                    }
                    devs_cl.lock().unwrap().remove(&name);
                    unsafe {
                        libc::ioctl(fd, EVIOCGRAB as _, 0);
                        libc::close(fd);
                    }
                });
            }
        };

        scan(&devices, &grabbing, &writer);
        let mut reader = stream;
        let mut req = [0u8; 1];
        loop {
            match reader.read(&mut req) {
                Ok(1) => {
                    let enable = match req[0] {
                        1 => false,
                        2 => true,
                        other => return i32::from(other),
                    };
                    grabbing.store(enable, Ordering::Release);
                    for &fd in devices.lock().unwrap().values() {
                        unsafe { libc::ioctl(fd, EVIOCGRAB as _, i32::from(enable)) };
                    }
                }
                Ok(0) => return 0,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    scan(&devices, &grabbing, &writer);
                }
                _ => return -1,
            }
        }
    }
}

fn main() {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    std::process::exit(imp::run());
}
