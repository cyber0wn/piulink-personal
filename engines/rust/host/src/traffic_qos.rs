use std::{
    io,
    mem::size_of,
    net::{SocketAddr, UdpSocket},
    os::windows::io::AsRawSocket,
    ptr,
};
use windows_sys::{
    core::BOOL,
    Win32::{
        Foundation::{FreeLibrary, HANDLE, HMODULE},
        NetworkManagement::QoS::{
            QOSTrafficTypeAudioVideo, QOSTrafficTypeControl, QOSTrafficTypeVoice,
            QOS_NON_ADAPTIVE_FLOW, QOS_TRAFFIC_TYPE, QOS_VERSION,
        },
        Networking::WinSock::{
            connect, WSAGetLastError, AF_INET, AF_INET6, IN6_ADDR, IN6_ADDR_0, IN_ADDR, IN_ADDR_0,
            SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_IN6_0, SOCKET,
        },
        System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
    },
};

#[derive(Clone, Copy, Debug)]
pub enum Traffic {
    Audio,
    Video,
    Control,
}

type Create = unsafe extern "system" fn(*const QOS_VERSION, *mut HANDLE) -> BOOL;
type Close = unsafe extern "system" fn(HANDLE) -> BOOL;
type Add = unsafe extern "system" fn(
    HANDLE,
    SOCKET,
    *const SOCKADDR,
    QOS_TRAFFIC_TYPE,
    u32,
    *mut u32,
) -> BOOL;
type Remove = unsafe extern "system" fn(HANDLE, SOCKET, u32, u32) -> BOOL;

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

struct Qwave {
    _library: Library,
    close: Close,
    add: Add,
    remove: Remove,
    handle: HANDLE,
}

impl Qwave {
    fn open() -> io::Result<Self> {
        // qWAVE is optional on Windows Server. Search the system directory only.
        let module = unsafe {
            LoadLibraryExW(
                windows_sys::w!("qwave.dll"),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return Err(io::Error::last_os_error());
        }
        Self::from_library(Library(module))
    }

    fn from_library(library: Library) -> io::Result<Self> {
        let symbol = |name: &std::ffi::CStr| {
            unsafe { GetProcAddress(library.0, name.as_ptr().cast()) }
                .ok_or_else(io::Error::last_os_error)
        };
        let create: Create = unsafe { std::mem::transmute(symbol(c"QOSCreateHandle")?) };
        let close: Close = unsafe { std::mem::transmute(symbol(c"QOSCloseHandle")?) };
        let add: Add = unsafe { std::mem::transmute(symbol(c"QOSAddSocketToFlow")?) };
        let remove: Remove = unsafe { std::mem::transmute(symbol(c"QOSRemoveSocketFromFlow")?) };
        let version = QOS_VERSION {
            MajorVersion: 1,
            MinorVersion: 0,
        };
        let mut handle = ptr::null_mut();
        if unsafe { create(&version, &mut handle) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            _library: library,
            close,
            add,
            remove,
            handle,
        })
    }
}

impl Drop for Qwave {
    fn drop(&mut self) {
        if unsafe { (self.close)(self.handle) } == 0 {
            eprintln!("qWAVE handle close failed: {}", io::Error::last_os_error());
        }
    }
}

pub struct Flow<'a> {
    _socket: &'a UdpSocket,
    api: Qwave,
    id: u32,
    traffic: Traffic,
}

impl<'a> Flow<'a> {
    pub fn enable(
        socket: &'a UdpSocket,
        peer: SocketAddr,
        traffic: Traffic,
        requested: bool,
    ) -> Option<Self> {
        if !requested {
            return None;
        }
        match Qwave::open().and_then(|api| Self::register(socket, peer, traffic, api)) {
            Ok(flow) => {
                eprintln!("qWAVE {traffic:?} flow registered");
                Some(flow)
            }
            Err(error) => {
                eprintln!("qWAVE {traffic:?} unavailable: {error}");
                None
            }
        }
    }

    fn register(
        socket: &'a UdpSocket,
        peer: SocketAddr,
        traffic: Traffic,
        api: Qwave,
    ) -> io::Result<Self> {
        let class = match traffic {
            Traffic::Audio => QOSTrafficTypeVoice,
            Traffic::Video => QOSTrafficTypeAudioVideo,
            Traffic::Control => QOSTrafficTypeControl,
        };
        let mut id = 0;
        let add = |address, id| {
            let result = unsafe {
                (api.add)(
                    api.handle,
                    socket.as_raw_socket() as SOCKET,
                    address,
                    class,
                    QOS_NON_ADAPTIVE_FLOW,
                    id,
                )
            };
            if result == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        };
        match peer {
            SocketAddr::V4(peer) => {
                let address = SOCKADDR_IN {
                    sin_family: AF_INET,
                    sin_port: peer.port().to_be(),
                    sin_addr: IN_ADDR {
                        S_un: IN_ADDR_0 {
                            S_addr: u32::from_ne_bytes(peer.ip().octets()),
                        },
                    },
                    ..Default::default()
                };
                add(ptr::from_ref(&address).cast(), &mut id)?;
            }
            SocketAddr::V6(peer) => {
                let address = SOCKADDR_IN6 {
                    sin6_family: AF_INET6,
                    sin6_port: peer.port().to_be(),
                    sin6_flowinfo: peer.flowinfo().to_be(),
                    sin6_addr: IN6_ADDR {
                        u: IN6_ADDR_0 {
                            Byte: peer.ip().octets(),
                        },
                    },
                    Anonymous: SOCKADDR_IN6_0 {
                        sin6_scope_id: peer.scope_id(),
                    },
                };
                let mut destination = ptr::from_ref(&address).cast();
                let mut restore_connectionless = false;
                if peer.ip().to_ipv4_mapped().is_some() {
                    // qWAVE rejects a mapped destination address. On a dual-mode UDP
                    // socket it can use the default peer while the socket is connected.
                    match socket.peer_addr() {
                        Ok(current) if current == peer.into() => destination = ptr::null(),
                        Ok(_) => {} // Preserve another caller's existing UDP connection.
                        Err(_) => match socket.connect(peer) {
                            Ok(()) => {
                                destination = ptr::null();
                                restore_connectionless = true;
                            }
                            Err(error) => eprintln!("qWAVE mapped-peer connect failed: {error}"),
                        },
                    }
                }

                // Save the qWAVE error before Winsock can overwrite the thread's error.
                let registration = add(destination, &mut id);
                if restore_connectionless {
                    let empty = SOCKADDR_IN6 {
                        sin6_family: AF_INET6,
                        ..Default::default()
                    };
                    let restored = unsafe {
                        connect(
                            socket.as_raw_socket() as SOCKET,
                            ptr::from_ref(&empty).cast(),
                            size_of::<SOCKADDR_IN6>() as i32,
                        )
                    };
                    if restored != 0 {
                        let error = io::Error::from_raw_os_error(unsafe { WSAGetLastError() });
                        return Err(io::Error::new(
                            error.kind(),
                            format!("restoring UDP: {error}"),
                        ));
                    }
                }
                registration?;
            }
        }
        Ok(Self {
            _socket: socket,
            api,
            id,
            traffic,
        })
    }
}

impl Drop for Flow<'_> {
    fn drop(&mut self) {
        // Each flow belongs to one media socket. Zero removes the entire flow.
        if unsafe { (self.api.remove)(self.api.handle, 0, self.id, 0) } == 0 {
            eprintln!(
                "qWAVE {:?} flow removal failed: {}",
                self.traffic,
                io::Error::last_os_error()
            );
        } else {
            eprintln!("qWAVE {:?} flow removed", self.traffic);
        }
    }
}
