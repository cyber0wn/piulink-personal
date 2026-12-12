use crate::listener::HostAddress;
use std::{
    borrow::Cow,
    fmt::Write,
    mem::{align_of, size_of},
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS},
    NetworkManagement::IpHelper::{
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH as Adapter,
        IP_ADAPTER_UNICAST_ADDRESS_LH as Unicast,
    },
    Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_IN, SOCKADDR_IN6, SOCKET_ADDRESS,
    },
};

const ZERO_MAC: &str = "00:00:00:00:00:00";
const INITIAL_BUFFER: u32 = 15_000;
const MAX_BUFFER: u32 = 1_048_576;
const MAX_ATTEMPTS: usize = 3;

pub(crate) fn server_info_mac(authenticated: bool, local: HostAddress) -> Cow<'static, str> {
    if !authenticated || local.ip().is_loopback() || local.ip().is_unspecified() {
        return Cow::Borrowed(ZERO_MAC);
    }
    mac_address(local).map_or(Cow::Borrowed(ZERO_MAC), Cow::Owned)
}

fn mac_address(local: HostAddress) -> Option<String> {
    // The SDK structures contain 64-bit alignment unions. Keep the allocation
    // aligned independently of the API's byte count.
    const { assert!(align_of::<u64>() >= align_of::<Adapter>()) };
    let mut capacity = INITIAL_BUFFER;
    for _ in 0..MAX_ATTEMPTS {
        let mut storage = vec![0u64; (capacity as usize).div_ceil(size_of::<u64>())];
        let mut bytes = capacity;
        let status = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                0,
                ptr::null(),
                storage.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        match status {
            ERROR_SUCCESS if bytes <= capacity => {
                return AdapterBuffer {
                    storage: &storage,
                    bytes: bytes as usize,
                }
                .find_mac(local);
            }
            ERROR_BUFFER_OVERFLOW if bytes > capacity && bytes <= MAX_BUFFER => capacity = bytes,
            _ => return None,
        }
    }
    None
}

fn format_mac(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 3 - 1);
    for byte in bytes {
        if !text.is_empty() {
            text.push(':');
        }
        let _ = write!(text, "{byte:02x}");
    }
    text
}

struct AdapterBuffer<'a> {
    storage: &'a [u64],
    bytes: usize,
}

impl AdapterBuffer<'_> {
    fn offset(&self, pointer: *const u8, bytes: usize) -> Option<usize> {
        let offset = pointer.addr().checked_sub(self.storage.as_ptr().addr())?;
        (offset.checked_add(bytes)? <= self.bytes).then_some(offset)
    }

    /// The caller supplies the matching SDK type for initialized data returned by Windows.
    unsafe fn read<T: Copy>(&self, pointer: *const T, bytes: usize) -> Option<T> {
        if bytes < size_of::<T>() || !pointer.is_aligned() {
            return None;
        }
        let offset = self.offset(pointer.cast(), bytes)?;
        // Derive the pointer from the allocation after validating the address range.
        Some(unsafe {
            self.storage
                .as_ptr()
                .cast::<u8>()
                .add(offset)
                .cast::<T>()
                .read()
        })
    }

    fn find_mac(&self, local: HostAddress) -> Option<String> {
        let mut adapter_ptr = self.storage.as_ptr().cast::<Adapter>();
        // Every loop consumes one native record. This also bounds a malformed
        // list that contains a cycle.
        let mut remaining = self.bytes / size_of::<Unicast>();
        while !adapter_ptr.is_null() {
            remaining = remaining.checked_sub(1)?;
            let adapter = unsafe { self.read(adapter_ptr, size_of::<Adapter>()) }?;
            let length = unsafe { adapter.Anonymous1.Anonymous.Length } as usize;
            if length < size_of::<Adapter>() {
                return None;
            }
            self.offset(adapter_ptr.cast(), length)?;
            adapter_ptr = adapter.Next;
            let mac = adapter
                .PhysicalAddress
                .get(..adapter.PhysicalAddressLength as usize);
            let Some(mac) = mac.filter(|mac| !mac.is_empty() && mac.iter().any(|&b| b != 0)) else {
                continue;
            };
            let mut unicast_ptr = adapter.FirstUnicastAddress;
            while !unicast_ptr.is_null() {
                remaining = remaining.checked_sub(1)?;
                let address = unsafe { self.read(unicast_ptr, size_of::<Unicast>()) }?;
                let length = unsafe { address.Anonymous.Anonymous.Length } as usize;
                if length < size_of::<Unicast>() {
                    return None;
                }
                self.offset(unicast_ptr.cast(), length)?;
                unicast_ptr = address.Next;
                if self
                    .socket_address(address.Address)
                    .is_some_and(|address| matches_address(local, address, adapter.Ipv6IfIndex))
                {
                    return Some(format_mac(mac));
                }
            }
        }
        None
    }

    fn socket_address(&self, address: SOCKET_ADDRESS) -> Option<SocketAddr> {
        let bytes = usize::try_from(address.iSockaddrLength).ok()?;
        let pointer = address.lpSockaddr;
        match unsafe { self.read(pointer.cast::<u16>(), bytes) }? {
            AF_INET => {
                let address = unsafe { self.read(pointer.cast::<SOCKADDR_IN>(), bytes) }?;
                let ip = Ipv4Addr::from(unsafe { address.sin_addr.S_un.S_addr }.to_ne_bytes());
                Some(SocketAddr::from((ip, 0)))
            }
            AF_INET6 => {
                let address = unsafe { self.read(pointer.cast::<SOCKADDR_IN6>(), bytes) }?;
                let ip = Ipv6Addr::from(unsafe { address.sin6_addr.u.Byte });
                let scope = unsafe { address.Anonymous.sin6_scope_id };
                Some(SocketAddrV6::new(ip, 0, 0, scope).into())
            }
            _ => None,
        }
    }
}

fn matches_address(local: HostAddress, address: SocketAddr, adapter_index: u32) -> bool {
    let address = HostAddress::from(address);
    if local.ip() != address.ip() {
        return false;
    }
    match (local.with_port(0), address.with_port(0)) {
        (SocketAddr::V6(local), SocketAddr::V6(address)) if local.scope_id() != 0 => {
            let native_scope = address.scope_id();
            local.scope_id()
                == if native_scope == 0 {
                    adapter_index
                } else {
                    native_scope
                }
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_info_keeps_unpaired_loopback_and_unspecified_mac_private() {
        assert_eq!(
            server_info_mac(false, "192.0.2.8".parse().unwrap()),
            ZERO_MAC
        );
        for local in ["127.0.0.1", "::1", "::ffff:127.0.0.1", "0.0.0.0", "::"] {
            assert_eq!(server_info_mac(true, local.parse().unwrap()), ZERO_MAC);
        }
    }

    #[test]
    fn matches_mapped_ipv4_and_preserves_a_known_ipv6_scope() {
        let socket = |ip: &str| ip.parse::<SocketAddr>().unwrap();
        let mapped = HostAddress::from(socket("[::ffff:192.0.2.8]:47984"));
        assert!(matches_address(mapped, socket("192.0.2.8:0"), 7));
        assert!(!matches_address(mapped, socket("192.0.2.9:0"), 7));

        let link_local = HostAddress::from(socket("[fe80::1%7]:47984"));
        assert!(matches_address(link_local, socket("[fe80::1%7]:0"), 9));
        assert!(matches_address(link_local, socket("[fe80::1]:0"), 7));
        assert!(!matches_address(link_local, socket("[fe80::1%9]:0"), 7));
        assert!(!matches_address(link_local, socket("[fe80::1]:0"), 9));
    }

    #[repr(C)]
    struct Record {
        adapter: Adapter,
        unicast: Unicast,
        socket: SOCKADDR_IN,
    }

    #[test]
    fn finds_the_first_valid_match_in_native_order() {
        const COUNT: usize = 5;
        const BYTES: usize = size_of::<[Record; COUNT]>();
        let mut storage = [0u64; BYTES.div_ceil(size_of::<u64>())];
        let records = storage.as_mut_ptr().cast::<Record>();
        for (index, length) in [0, 9, 6, 8, 6].into_iter().enumerate() {
            // The zeroed, aligned fixture uses the same Win32 structs as the OS buffer.
            let record = unsafe { &mut *records.add(index) };
            record.adapter.Anonymous1.Anonymous.Length = size_of::<Adapter>() as u32;
            if index + 1 < COUNT {
                record.adapter.Next = records.wrapping_add(index + 1).cast();
            }
            record.adapter.FirstUnicastAddress = &mut record.unicast;
            record.adapter.PhysicalAddressLength = length;
            record.adapter.PhysicalAddress = [index as u8, 0xab, 2, 3, 4, 5, 6, 7];
            record.unicast.Anonymous.Anonymous.Length = size_of::<Unicast>() as u32;
            record.unicast.Address.lpSockaddr = ptr::from_mut(&mut record.socket).cast();
            let sockaddr_length = size_of::<SOCKADDR_IN>() as i32;
            record.unicast.Address.iSockaddrLength = if index == 2 {
                sockaddr_length - 1
            } else {
                sockaddr_length
            };
            record.socket.sin_family = AF_INET;
            record.socket.sin_addr.S_un.S_addr = u32::from_ne_bytes([192, 0, 2, 8]);
        }
        let local = "192.0.2.8".parse().unwrap();
        let buffer = AdapterBuffer {
            storage: &storage,
            bytes: BYTES,
        };
        assert_eq!(
            buffer.find_mac(local).as_deref(),
            Some("03:ab:02:03:04:05:06:07")
        );
        assert!(buffer.find_mac("192.0.2.9".parse().unwrap()).is_none());

        // A self-cycle and a pointer beyond the declared buffer both fail closed.
        unsafe { (*records).adapter.Next = records.cast() };
        let buffer = AdapterBuffer {
            storage: &storage,
            bytes: BYTES,
        };
        assert!(buffer.find_mac(local).is_none());
        unsafe { (*records).adapter.Next = records.wrapping_add(COUNT).cast() };
        let buffer = AdapterBuffer {
            storage: &storage,
            bytes: BYTES,
        };
        assert!(buffer.find_mac(local).is_none());
    }
}
