use std::slice;

/// Borrowed Qt UTF-16, valid for the duration of the FFI call.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostText {
    data: *const u16,
    len: usize,
}

impl HostText {
    unsafe fn units(&self) -> &[u16] {
        if self.len == 0 { &[] } else { slice::from_raw_parts(self.data, self.len) }
    }
}

#[repr(C)]
pub struct HostAddress {
    text: HostText,
    port: u16,
}

const MAX_ROUTES: usize = 5;

/// Keep the first occurrence of each nonempty (host, port), in Qt's route priority order.
#[no_mangle]
pub unsafe extern "C" fn pl_client_host_route_mask(routes: *const HostAddress, count: usize) -> u32 {
    if routes.is_null() || count > MAX_ROUTES { return 0; }
    let routes = slice::from_raw_parts(routes, count);
    let mut mask = 0;
    for (i, route) in routes.iter().enumerate() {
        let host = route.text.units();
        if !host.is_empty() && !routes[..i].iter().any(|r| r.port == route.port && r.text.units() == host) {
            mask |= 1 << i;
        }
    }
    mask
}

const NO_MATCH: u8 = 0;
const UUID: u8 = 1;
const NAME: u8 = 2;
const FIRST_ROUTE: u8 = 3;
const OTHER_ROUTE: u8 = 4;

/// Qt supplies its Unicode-lowercased name, UUID and address spellings. The first
/// two aliases are UUID and name; each subsequent route has a bare host and an authority.
#[no_mangle]
pub unsafe extern "C" fn pl_client_host_match(query: HostText, aliases: *const HostText, count: usize) -> u8 {
    if aliases.is_null() || !(2..=2 + MAX_ROUTES * 2).contains(&count) { return NO_MATCH; }
    let query = query.units();
    if query.is_empty() { return NO_MATCH; }
    match slice::from_raw_parts(aliases, count).iter().position(|alias| alias.units() == query) {
        Some(0) => UUID,
        Some(1) => NAME,
        Some(2 | 3) => FIRST_ROUTE,
        Some(_) => OTHER_ROUTE,
        None => NO_MATCH,
    }
}

/// Allow the pinned poll a head start only when it already probes this endpoint
/// first, or the manual lookup would be looking up the saved UUID as a hostname.
#[no_mangle]
pub extern "C" fn pl_client_host_defer_manual(pinned_matches: usize, kind: u8) -> bool {
    pinned_matches == 1 && matches!(kind, UUID | FIRST_ROUTE)
}

/// A saved, unambiguous pairing follows its online UUID across an address change.
#[no_mangle]
pub unsafe extern "C" fn pl_client_host_accept(expected: HostText, observed: HostText, kind: u8, online: bool) -> bool {
    online && if expected.len != 0 { expected.units() == observed.units() } else { kind != NO_MATCH }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn text(s: &[u16]) -> HostText { HostText { data: s.as_ptr(), len: s.len() } }
    fn utf(s: &str) -> Vec<u16> { s.encode_utf16().collect() }

    #[test]
    fn routes_preserve_first_spelling_port_and_interface_scope() {
        let a = utf("fe80::1%7");
        let b = utf("fe80::1%8");
        let routes = [(&[][..], 7), (&a, 7), (&a, 7), (&a, 8), (&b, 7)]
            .map(|(s, port)| HostAddress { text: text(s), port });
        unsafe { assert_eq!(pl_client_host_route_mask(routes.as_ptr(), routes.len()), 0b11010); }
    }

    #[test]
    fn online_pairing_follows_uuid_and_rejects_reused_addresses() {
        let words = ["uuid-a", "电脑", "fe80::1%7", "[fe80::1%7]:53419", "10.0.0.2", "10.0.0.2:47989"].map(utf);
        let aliases = words.each_ref().map(|w| text(w));
        let kind = |s: &[u16]| unsafe { pl_client_host_match(text(s), aliases.as_ptr(), aliases.len()) };
        for (value, expected) in words.iter().zip([UUID, NAME, FIRST_ROUTE, FIRST_ROUTE, OTHER_ROUTE, OTHER_ROUTE]) {
            assert_eq!(kind(value), expected);
        }
        let other = utf("uuid-b");
        assert_eq!(kind(&other), NO_MATCH);
        unsafe {
            assert!(pl_client_host_accept(aliases[0], aliases[0], NO_MATCH, true));
            assert!(!pl_client_host_accept(aliases[0], text(&other), FIRST_ROUTE, true));
            assert!(!pl_client_host_accept(aliases[0], aliases[0], UUID, false));
            assert!(pl_client_host_accept(text(&[]), text(&other), NAME, true));
        }
        assert!(pl_client_host_defer_manual(1, UUID) && pl_client_host_defer_manual(1, FIRST_ROUTE));
        for (count, matched) in [(0, FIRST_ROUTE), (2, FIRST_ROUTE), (1, NAME), (1, OTHER_ROUTE), (1, NO_MATCH)] {
            assert!(!pl_client_host_defer_manual(count, matched));
        }
    }
}
