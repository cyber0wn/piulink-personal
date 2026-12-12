#[cfg(windows)]
use std::mem::size_of;

pub(crate) const PIPE_PREFIX: &str = r"\\.\pipe\PiuLinkSecureInput-";
pub(crate) const MAX_BATCH_EVENTS: usize = 64;
pub(crate) const OP_INJECT_BATCH: u8 = 1;
pub(crate) const OP_SEND_SAS: u8 = 2;
pub(crate) const OP_WAKE_DISPLAY: u8 = 3;
pub(crate) const OP_INJECT_WINLOGON: u8 = 4;

pub(crate) const KIND_MOUSE: u8 = 1;
pub(crate) const KIND_KEYBOARD: u8 = 2;
pub(crate) const WIRE_EVENT_BYTES: usize = 24;
#[allow(dead_code)]
pub(crate) const MAX_REQUEST_BYTES: usize = 9 + 2 + MAX_BATCH_EVENTS * WIRE_EVENT_BYTES;
const SEQUENCED: u8 = 5;
pub(crate) const OP_QUERY_SEQUENCED: u8 = 6;

pub(crate) fn sequenced(id: u64, message: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(9 + message.len());
    bytes.push(SEQUENCED);
    bytes.extend_from_slice(&id.to_le_bytes());
    bytes.extend_from_slice(message);
    bytes
}

#[derive(Default)]
pub(crate) struct LastReply(Option<(u64, [u8; REPLY_BYTES])>);

impl LastReply {
    pub(crate) fn dispatch(&mut self, bytes: &[u8], handle: impl FnOnce(Request) -> [u8; REPLY_BYTES]) -> [u8; REPLY_BYTES] {
        if bytes == [OP_QUERY_SEQUENCED] { return [STATUS_OK, 1]; }
        let (sequence, payload) = if bytes.first() == Some(&SEQUENCED) {
            let Some(header) = bytes.get(1..9) else { return [STATUS_ERROR, 0] };
            let id = u64::from_le_bytes(header.try_into().unwrap());
            if let Some((last, reply)) = self.0 {
                if id == last { return reply; }
                if id < last { return [STATUS_ERROR, 0]; }
            }
            (Some(id), &bytes[9..])
        } else {
            // A local worker from the preceding version can still use the original message.
            (None, bytes)
        };
        let reply = decode_request(payload).map_or([STATUS_ERROR, 0], handle);
        if let Some(id) = sequence { self.0 = Some((id, reply)); }
        reply
    }
}
pub(crate) const REPLY_BYTES: usize = 2;

pub(crate) const STATUS_OK: u8 = 0;
#[allow(dead_code)]
pub(crate) const STATUS_ERROR: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WireInput {
    pub kind: u8,
    pub vk: u16,
    pub scan: u16,
    pub flags: u32,
    pub dx: i32,
    pub dy: i32,
    pub data: u32,
}

impl WireInput {
    pub(crate) fn encode(self, dst: &mut [u8; WIRE_EVENT_BYTES]) {
        dst[0] = self.kind;
        dst[1] = 0;
        dst[2..4].copy_from_slice(&self.vk.to_le_bytes());
        dst[4..6].copy_from_slice(&self.scan.to_le_bytes());
        dst[6..8].copy_from_slice(&0u16.to_le_bytes());
        dst[8..12].copy_from_slice(&self.flags.to_le_bytes());
        dst[12..16].copy_from_slice(&self.dx.to_le_bytes());
        dst[16..20].copy_from_slice(&self.dy.to_le_bytes());
        dst[20..24].copy_from_slice(&self.data.to_le_bytes());
    }

    pub(crate) fn decode(src: &[u8]) -> Option<Self> {
        if src.len() != WIRE_EVENT_BYTES {
            return None;
        }
        let kind = src[0];
        if kind != KIND_MOUSE && kind != KIND_KEYBOARD {
            return None;
        }
        Some(Self {
            kind,
            vk: u16::from_le_bytes(src[2..4].try_into().ok()?),
            scan: u16::from_le_bytes(src[4..6].try_into().ok()?),
            flags: u32::from_le_bytes(src[8..12].try_into().ok()?),
            dx: i32::from_le_bytes(src[12..16].try_into().ok()?),
            dy: i32::from_le_bytes(src[16..20].try_into().ok()?),
            data: u32::from_le_bytes(src[20..24].try_into().ok()?),
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Request {
    Inject { events: Vec<WireInput>, winlogon_only: bool },
    SendSas,
    WakeDisplay,
}

pub(crate) fn encode_batch(events: &[WireInput], winlogon_only: bool) -> Option<Vec<u8>> {
    if events.is_empty() || events.len() > MAX_BATCH_EVENTS {
        return None;
    }
    let mut out = vec![0u8; 2 + events.len() * WIRE_EVENT_BYTES];
    out[0] = if winlogon_only { OP_INJECT_WINLOGON } else { OP_INJECT_BATCH };
    out[1] = events.len() as u8;
    for (idx, event) in events.iter().enumerate() {
        let start = 2 + idx * WIRE_EVENT_BYTES;
        let slot: &mut [u8; WIRE_EVENT_BYTES] =
            (&mut out[start..start + WIRE_EVENT_BYTES]).try_into().ok()?;
        event.encode(slot);
    }
    Some(out)
}

pub(crate) fn decode_request(bytes: &[u8]) -> Option<Request> {
    let (&op, rest) = bytes.split_first()?;
    match op {
        OP_INJECT_BATCH | OP_INJECT_WINLOGON => {
            let (&count, payload) = rest.split_first()?;
            let count = usize::from(count);
            if count == 0 || count > MAX_BATCH_EVENTS || payload.len() != count * WIRE_EVENT_BYTES {
                return None;
            }
            let mut events = Vec::with_capacity(count);
            for chunk in payload.chunks_exact(WIRE_EVENT_BYTES) {
                events.push(WireInput::decode(chunk)?);
            }
            Some(Request::Inject { events, winlogon_only: op == OP_INJECT_WINLOGON })
        }
        OP_SEND_SAS if rest.is_empty() => Some(Request::SendSas),
        OP_WAKE_DISPLAY if rest.is_empty() => Some(Request::WakeDisplay),
        _ => None,
    }
}

#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn from_win32_input(
    input: &windows::Win32::UI::Input::KeyboardAndMouse::INPUT,
) -> Option<WireInput> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT_KEYBOARD, INPUT_MOUSE};
    match input.r#type {
        INPUT_MOUSE => {
            let mi = unsafe { input.Anonymous.mi };
            Some(WireInput {
                kind: KIND_MOUSE,
                vk: 0,
                scan: 0,
                flags: mi.dwFlags.0,
                dx: mi.dx,
                dy: mi.dy,
                data: mi.mouseData,
            })
        }
        INPUT_KEYBOARD => {
            let ki = unsafe { input.Anonymous.ki };
            Some(WireInput {
                kind: KIND_KEYBOARD,
                vk: ki.wVk.0,
                scan: ki.wScan,
                flags: ki.dwFlags.0,
                dx: 0,
                dy: 0,
                data: 0,
            })
        }
        _ => None,
    }
}

#[cfg(windows)]
#[allow(dead_code)]
pub(crate) fn to_win32_input(
    wire: WireInput,
) -> Option<windows::Win32::UI::Input::KeyboardAndMouse::INPUT> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS, MOUSEINPUT,
        MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
    };
    let _ = size_of::<INPUT>();
    match wire.kind {
        KIND_MOUSE => Some(INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: wire.dx,
                    dy: wire.dy,
                    mouseData: wire.data,
                    dwFlags: MOUSE_EVENT_FLAGS(wire.flags),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }),
        KIND_KEYBOARD => Some(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(wire.vk),
                    wScan: wire.scan,
                    dwFlags: KEYBD_EVENT_FLAGS(wire.flags),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_reuses_the_reply_without_repeating_the_input() {
        let mut last = LastReply::default();
        assert_eq!(last.dispatch(&[OP_QUERY_SEQUENCED], |_| panic!("query is read-only")), [STATUS_OK, 1]);
        assert_eq!(last.dispatch(&[OP_WAKE_DISPLAY], |_| [STATUS_OK, 1]), [STATUS_OK, 1]);
        let first = sequenced(1, &[OP_WAKE_DISPLAY]);
        assert_eq!(last.dispatch(&first, |_| [STATUS_OK, 1]), [STATUS_OK, 1]);
        assert_eq!(last.dispatch(&first, |_| panic!("already dispatched")), [STATUS_OK, 1]);
        let next = sequenced(2, &[OP_WAKE_DISPLAY]);
        assert_eq!(last.dispatch(&next, |_| [STATUS_ERROR, 0]), [STATUS_ERROR, 0]);
        assert_eq!(last.dispatch(&next, |_| panic!("already rejected")), [STATUS_ERROR, 0]);
        assert_eq!(last.dispatch(&first, |_| panic!("stale request")), [STATUS_ERROR, 0]);
    }

    #[test]
    fn round_trips_mouse_and_keyboard_batches() {
        let batch = vec![
            WireInput {
                kind: KIND_MOUSE,
                vk: 0,
                scan: 0,
                flags: 0x8001,
                dx: 32768,
                dy: 16384,
                data: 120,
            },
            WireInput {
                kind: KIND_KEYBOARD,
                vk: 0x41,
                scan: 0x1E,
                flags: 0x0008,
                dx: 0,
                dy: 0,
                data: 0,
            },
        ];
        for winlogon_only in [false, true] {
            let encoded = encode_batch(&batch, winlogon_only).unwrap();
            assert_eq!(decode_request(&encoded), Some(Request::Inject { events: batch.clone(), winlogon_only }));
        }
        assert_eq!(decode_request(&[OP_SEND_SAS]), Some(Request::SendSas));
        assert_eq!(decode_request(&[OP_WAKE_DISPLAY]), Some(Request::WakeDisplay));
    }

    #[test]
    fn rejects_empty_oversized_or_malformed_requests() {
        assert!(encode_batch(&[], true).is_none());
        assert!(decode_request(&[]).is_none());
        assert!(decode_request(&[OP_INJECT_BATCH, 0]).is_none());
        assert!(decode_request(&[OP_INJECT_BATCH, 1, 0, 1, 2]).is_none());
        assert!(decode_request(&[OP_SEND_SAS, 0]).is_none());
        assert!(decode_request(&[OP_WAKE_DISPLAY, 0]).is_none());
        let mut bad_kind = vec![0u8; 2 + WIRE_EVENT_BYTES];
        bad_kind[0] = OP_INJECT_BATCH;
        bad_kind[1] = 1;
        bad_kind[2] = 99;
        assert!(decode_request(&bad_kind).is_none());
    }
}
