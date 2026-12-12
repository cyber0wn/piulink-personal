//! WebRTC enumerates ICE addresses through nix's getifaddrs. Bionic only
//! exports the pair from API 24, while the root APK also runs on API 21–23.
use getifs::InterfaceSnapshot;
use socket2::SockAddr;
use std::ffi::CString;
use std::net::{IpAddr, SocketAddr, SocketAddrV6};
use std::ptr;
use std::sync::OnceLock;

type Get = unsafe extern "C" fn(*mut *mut libc::ifaddrs) -> libc::c_int;
type Free = unsafe extern "C" fn(*mut libc::ifaddrs);

fn platform() -> Option<(Get, Free)> {
    static PLATFORM: OnceLock<Option<(Get, Free)>> = OnceLock::new();
    *PLATFORM.get_or_init(|| unsafe {
        let get = libc::dlsym(libc::RTLD_DEFAULT, c"getifaddrs".as_ptr());
        let free = libc::dlsym(libc::RTLD_DEFAULT, c"freeifaddrs".as_ptr());
        if get.is_null() || free.is_null() {
            None
        } else {
            Some((
                std::mem::transmute::<*mut libc::c_void, Get>(get),
                std::mem::transmute::<*mut libc::c_void, Free>(free),
            ))
        }
    })
}

// The header is the first field so freeifaddrs can recover its owning Box.
#[repr(C)]
struct AddressNode {
    header: libc::ifaddrs,
    name: CString,
    address: SockAddr,
    netmask: SockAddr,
}

#[no_mangle]
unsafe extern "C" fn __wrap_getifaddrs(out: *mut *mut libc::ifaddrs) -> libc::c_int {
    if let Some((get, _)) = platform() {
        return get(out);
    }
    *out = ptr::null_mut();
    let snapshot = match InterfaceSnapshot::capture() {
        Ok(snapshot) => snapshot,
        Err(error) => {
            *libc::__errno() = error.raw_os_error().unwrap_or(libc::EIO);
            return -1;
        }
    };
    for entry in snapshot.iter() {
        let Ok(name) = CString::new(entry.name().as_bytes()) else {
            continue;
        };
        let address = match entry.addr() {
            IpAddr::V6(ip) if ip.is_unicast_link_local() => {
                SocketAddr::V6(SocketAddrV6::new(ip, 0, 0, entry.index()))
            }
            ip => SocketAddr::new(ip, 0),
        };
        let mut node = Box::new(AddressNode {
            header: std::mem::zeroed(),
            name,
            address: address.into(),
            netmask: SocketAddr::new(entry.network().net().netmask(), 0).into(),
        });
        node.header.ifa_name = node.name.as_ptr().cast_mut();
        node.header.ifa_flags = entry.interface().flags().bits() as libc::c_uint;
        node.header.ifa_addr = node.address.as_ptr().cast_mut().cast();
        node.header.ifa_netmask = node.netmask.as_ptr().cast_mut().cast();
        node.header.ifa_next = *out;
        *out = Box::into_raw(node).cast();
    }
    0
}

#[no_mangle]
unsafe extern "C" fn __wrap_freeifaddrs(mut addr: *mut libc::ifaddrs) {
    if let Some((_, free)) = platform() {
        free(addr);
        return;
    }
    while !addr.is_null() {
        let node = Box::from_raw(addr.cast::<AddressNode>());
        addr = node.header.ifa_next;
    }
}
