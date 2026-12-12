use std::slice;

struct BridgeFields<'a> {
    command: &'a [u8],
    value: Option<i64>,
    data: Option<&'a [u8]>,
    has_version: bool,
}

fn parse_fields(line: &[u8]) -> Option<BridgeFields<'_>> {
    let mut p = Parser { s: line, i: 0 };
    p.ws();
    if !p.take(b'{') {
        return None;
    }
    let (mut command, mut value, mut data, mut has_version) = (None, None, None, false);
    loop {
        p.ws();
        if p.take(b'}') {
            break;
        }
        let key = p.string()?;
        p.ws();
        if !p.take(b':') {
            return None;
        }
        p.ws();
        match key {
            b"command" if command.is_none() => command = Some(p.string()?),
            b"value" if value.is_none() => value = Some(p.integer()?),
            b"data" if data.is_none() => data = Some(p.string()?),
            b"protocolVersion" if !has_version && p.integer() == Some(1) => has_version = true,
            _ => return None,
        }
        p.ws();
        if p.take(b'}') {
            break;
        }
        if !p.take(b',') {
            return None;
        }
        p.ws();
        if p.s.get(p.i) == Some(&b'}') {
            return None;
        }
    }
    p.ws();
    if p.i != line.len() {
        return None;
    }
    Some(BridgeFields {
        command: command?,
        value,
        data,
        has_version,
    })
}

/// Returns 1 for bitrate, 2 for content-adaptive, 3 for display result, or 0 for invalid input.
fn parse_command(line: &[u8], ceiling_kbps: i32) -> (i32, i32) {
    let Some(BridgeFields {
        command,
        value: Some(value),
        data: None,
        has_version,
    }) = parse_fields(line)
    else {
        return (0, 0);
    };
    match command {
        b"setBitrateKbps" if (500..=500_000).contains(&value) && ceiling_kbps >= 500 => {
            (1, (value as i32).min(ceiling_kbps))
        }
        b"setContentAdaptive" if value == 0 || value == 1 => (2, value as i32),
        b"displayModeResult"
            if has_version && (matches!(value, -1 | 0) || (15..=240).contains(&value)) =>
        {
            (3, value as i32)
        }
        _ => (0, 0),
    }
}

#[cfg(windows)]
pub(crate) fn display_menu_payload(line: &[u8]) -> Option<&[u8]> {
    let BridgeFields {
        command,
        value: None,
        data: Some(data),
        has_version: true,
    } = parse_fields(line)?
    else {
        return None;
    };
    (command == b"displayMenuSnapshot" && data.len() <= 55_000).then_some(data)
}

const GAMEPAD_MARKER: &[u8] = b"\"command\":\"setVirtualGamepad\"";
const GAMEPAD_FIELDS: [&[u8]; 7] = [
    b"\"buttons\":",
    b"\"leftX\":",
    b"\"leftY\":",
    b"\"rightX\":",
    b"\"rightY\":",
    b"\"leftTrigger\":",
    b"\"rightTrigger\":",
];

/// Mirrors the original Qt bridge's substring + `strtol(..., 10)` command
/// parser. In particular, it accepts a numeric prefix and uses the first
/// matching field, because older bridge clients may rely on that behavior.
fn parse_virtual_gamepad(line: &[u8]) -> Option<[i32; 7]> {
    if find_subslice(line, GAMEPAD_MARKER).is_none() {
        return None;
    }
    let mut values = [0; 7];
    for (slot, marker) in values.iter_mut().zip(GAMEPAD_FIELDS) {
        let position = find_subslice(line, marker)? + marker.len();
        *slot = parse_c_long32(&line[position..])?;
    }

    let [buttons, left_x, left_y, right_x, right_y, left_trigger, right_trigger] = values;
    if !(0..=0x00FF_FFFF).contains(&buttons)
        || !(i16::MIN as i32..=i16::MAX as i32).contains(&left_x)
        || !(i16::MIN as i32..=i16::MAX as i32).contains(&left_y)
        || !(i16::MIN as i32..=i16::MAX as i32).contains(&right_x)
        || !(i16::MIN as i32..=i16::MAX as i32).contains(&right_y)
        || !(0..=u8::MAX as i32).contains(&left_trigger)
        || !(0..=u8::MAX as i32).contains(&right_trigger)
    {
        return None;
    }
    Some(values)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Emulates Windows' 32-bit `long` used by the original MSVC build of
/// `strtol(..., 10)`, including leading C whitespace and saturation on range
/// overflow. Input ends at the first NUL as `std::string::c_str()` does.
fn parse_c_long32(input: &[u8]) -> Option<i32> {
    let end = input.iter().position(|&byte| byte == 0).unwrap_or(input.len());
    let input = &input[..end];
    let mut index = 0;
    while input
        .get(index)
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C))
    {
        index += 1;
    }
    let negative = match input.get(index) {
        Some(b'-') => {
            index += 1;
            true
        }
        Some(b'+') => {
            index += 1;
            false
        }
        _ => false,
    };
    let digits_start = index;
    let limit = if negative { 2_147_483_648u64 } else { i32::MAX as u64 };
    let mut magnitude = 0u64;
    while let Some(&byte @ b'0'..=b'9') = input.get(index) {
        magnitude = magnitude
            .saturating_mul(10)
            .saturating_add(u64::from(byte - b'0'))
            .min(limit);
        index += 1;
    }
    if index == digits_start {
        return None;
    }
    Some(if negative {
        if magnitude == 2_147_483_648 {
            i32::MIN
        } else {
            -(magnitude as i32)
        }
    } else {
        magnitude as i32
    })
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}
impl<'a> Parser<'a> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }
    fn take(&mut self, b: u8) -> bool {
        if self.s.get(self.i) == Some(&b) {
            self.i += 1;
            true
        } else {
            false
        }
    }
    fn string(&mut self) -> Option<&'a [u8]> {
        if !self.take(b'"') {
            return None;
        }
        let start = self.i;
        while let Some(&b) = self.s.get(self.i) {
            if b == b'"' {
                let end = self.i;
                self.i += 1;
                return Some(&self.s[start..end]);
            }
            if b == b'\\' || b < 0x20 {
                return None;
            }
            self.i += 1;
        }
        None
    }
    fn integer(&mut self) -> Option<i64> {
        let start = self.i;
        if self.take(b'-') {};
        let digits = self.i;
        while self.s.get(self.i).is_some_and(u8::is_ascii_digit) {
            self.i += 1;
        }
        if self.i == digits || (self.i - digits > 1 && self.s[digits] == b'0') {
            return None;
        }
        std::str::from_utf8(&self.s[start..self.i])
            .ok()?
            .parse()
            .ok()
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_client_bridge_command(
    data: *const u8,
    len: usize,
    ceiling_kbps: i32,
    out_value: *mut i32,
) -> i32 {
    if data.is_null() || out_value.is_null() || len == 0 || len > 65_536 {
        return 0;
    }
    let (kind, value) = parse_command(slice::from_raw_parts(data, len), ceiling_kbps);
    if kind != 0 {
        *out_value = value;
    }
    kind
}

/// Returns one when the line contains a valid virtual-gamepad command and
/// writes buttons, four axes, and two triggers to `out_values` in that order.
#[no_mangle]
pub unsafe extern "C" fn pl_client_bridge_virtual_gamepad(
    data: *const u8,
    len: usize,
    out_values: *mut i32,
) -> i32 {
    if data.is_null() || out_values.is_null() || len == 0 {
        return 0;
    }
    let Some(values) = parse_virtual_gamepad(slice::from_raw_parts(data, len)) else {
        return 0;
    };
    std::ptr::copy_nonoverlapping(values.as_ptr(), out_values, values.len());
    1
}

#[cfg(test)]
mod tests {
    use super::{parse_command, parse_virtual_gamepad, pl_client_bridge_virtual_gamepad};

    #[test]
    fn accepts_valid_bitrate_and_applies_negotiated_ceiling() {
        assert_eq!(
            parse_command(br#"{"command":"setBitrateKbps","value":42000}"#, 20_000),
            (1, 20_000)
        );
    }

    #[test]
    fn accepts_field_order_and_content_adaptive_values() {
        assert_eq!(
            parse_command(br#"{"value":1,"command":"setContentAdaptive"}"#, 30_000),
            (2, 1)
        );
        assert_eq!(
            parse_command(br#"{"command":"setContentAdaptive","value":0}"#, 30_000),
            (2, 0)
        );
    }

    #[test]
    fn validates_reply_to_live_display_request() {
        assert_eq!(parse_command(br#"{"protocolVersion":1,"command":"displayModeResult","value":120}"#, 0), (3, 120));
        assert_eq!(parse_command(br#"{"protocolVersion":1,"command":"displayModeResult","value":0}"#, 0), (3, 0));
        assert_eq!(parse_command(br#"{"protocolVersion":1,"command":"displayModeResult","value":241}"#, 0), (0, 0));
        assert_eq!(parse_command(br#"{"command":"displayModeResult","value":60}"#, 0), (0, 0));
    }

    #[test]
    fn accepts_version_one_commands_from_the_wpf_pipe() {
        assert_eq!(
            parse_command(br#"{"protocolVersion":1,"command":"setBitrateKbps","value":45000}"#, 45_000),
            (1, 45_000)
        );
        assert_eq!(
            parse_command(br#"{"value":0,"protocolVersion":1,"command":"setContentAdaptive"}"#, 45_000),
            (2, 0)
        );
    }

    #[test]
    fn rejects_malformed_ambiguous_and_out_of_range_commands() {
        for line in [
            &br#"{"command":"setBitrateKbps","value":499}"#[..],
            &br#"{"command":"setContentAdaptive","value":2}"#[..],
            &br#"{"command":"setContentAdaptive","value":1,}"#[..],
            &br#"{"command":"setBitrateKbps","value":1000,"extra":true}"#[..],
            &br#"{"command":"setBitrateKbps","value":"1000"}"#[..],
            &br#"{"command":"setBitrateKbps","value":1000,"value":2000}"#[..],
            &br#"{"protocolVersion":2,"command":"setBitrateKbps","value":1000}"#[..],
            &br#"{"protocolVersion":1,"protocolVersion":1,"command":"setBitrateKbps","value":1000}"#[..],
            &br#"{"protocolVersion":"1","command":"setBitrateKbps","value":1000}"#[..],
            &b"not-json"[..],
        ] {
            assert_eq!(parse_command(line, 30_000), (0, 0), "{line:?}");
        }
        assert_eq!(
            parse_command(br#"{"command":"setBitrateKbps","value":1000}"#, 400),
            (0, 0)
        );
    }

    fn gamepad_line(values: &str) -> Vec<u8> {
        format!(r#"{{"command":"setVirtualGamepad",{values}}}"#).into_bytes()
    }

    #[test]
    fn accepts_gamepad_fields_and_preserves_strtol_prefix_semantics() {
        let line = gamepad_line(
            r#""buttons":16777215,"leftX":-32768,"leftY":32767,"rightX":1.8,"rightY":  -2tail,"leftTrigger":+255,"rightTrigger":0"#,
        );
        assert_eq!(
            parse_virtual_gamepad(&line),
            Some([0x00FF_FFFF, -32768, 32767, 1, -2, 255, 0])
        );
    }

    #[test]
    fn gamepad_uses_first_substring_occurrence_for_each_field() {
        let line = gamepad_line(
            r#""buttons":1,"buttons":16777216,"leftX":2,"leftY":3,"rightX":4,"rightY":5,"leftTrigger":6,"rightTrigger":7"#,
        );
        assert_eq!(parse_virtual_gamepad(&line), Some([1, 2, 3, 4, 5, 6, 7]));
    }

    #[test]
    fn rejects_missing_or_invalid_fields_and_range_overflow() {
        for fields in [
            r#""buttons":0,"leftX":0,"leftY":0,"rightX":0,"rightY":0,"leftTrigger":0"#,
            r#""buttons":x,"leftX":0,"leftY":0,"rightX":0,"rightY":0,"leftTrigger":0,"rightTrigger":0"#,
            r#""buttons":-1,"leftX":0,"leftY":0,"rightX":0,"rightY":0,"leftTrigger":0,"rightTrigger":0"#,
            r#""buttons":16777216,"leftX":0,"leftY":0,"rightX":0,"rightY":0,"leftTrigger":0,"rightTrigger":0"#,
            r#""buttons":0,"leftX":-32769,"leftY":0,"rightX":0,"rightY":0,"leftTrigger":0,"rightTrigger":0"#,
            r#""buttons":0,"leftX":0,"leftY":0,"rightX":0,"rightY":0,"leftTrigger":256,"rightTrigger":0"#,
            r#""buttons":0,"leftX":2147483648,"leftY":0,"rightX":0,"rightY":0,"leftTrigger":0,"rightTrigger":0"#,
        ] {
            assert_eq!(parse_virtual_gamepad(&gamepad_line(fields)), None, "{fields}");
        }
        assert_eq!(parse_virtual_gamepad(br#"{"command":"other"}"#), None);
    }

    #[test]
    fn ffi_writes_only_after_a_valid_gamepad_parse() {
        let valid = gamepad_line(
            r#""buttons":3,"leftX":-4,"leftY":5,"rightX":-6,"rightY":7,"leftTrigger":8,"rightTrigger":9"#,
        );
        let mut out = [99; 7];
        assert_eq!(unsafe {
            pl_client_bridge_virtual_gamepad(valid.as_ptr(), valid.len(), out.as_mut_ptr())
        }, 1);
        assert_eq!(out, [3, -4, 5, -6, 7, 8, 9]);

        let invalid = gamepad_line(r#""buttons":0"#);
        out = [99; 7];
        assert_eq!(unsafe {
            pl_client_bridge_virtual_gamepad(invalid.as_ptr(), invalid.len(), out.as_mut_ptr())
        }, 0);
        assert_eq!(out, [99; 7]);
        assert_eq!(unsafe { pl_client_bridge_virtual_gamepad(std::ptr::null(), 1, out.as_mut_ptr()) }, 0);
    }
}
