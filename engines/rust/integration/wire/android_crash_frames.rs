//! Minimal parser for the few fields used from Android debuggerd tombstones.
const MAX_TOMBSTONE: usize = 2 * 1024 * 1024;
const MAX_FRAMES: usize = 16;
const LIBRARIES: [&[u8]; 6] = [
    b"libmoonlight-core.so",
    b"libgojni.so",
    b"libc.so",
    b"libart.so",
    b"libmediandk.so",
    b"libstagefright.so",
];

struct Message<'a>(&'a [u8]);

impl<'a> Message<'a> {
    fn varint(&mut self) -> Option<u64> {
        let mut value = 0;
        for index in 0..10 {
            let (&byte, rest) = self.0.split_first()?;
            self.0 = rest;
            if index == 9 && byte > 1 {
                return None;
            }
            value |= u64::from(byte & 0x7f) << (index * 7);
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    }

    fn tag(&mut self) -> Option<(u32, u32)> {
        let tag = u32::try_from(self.varint()?).ok()?;
        (tag >> 3 != 0).then_some((tag >> 3, tag & 7))
    }

    fn take(&mut self, size: usize) -> Option<&'a [u8]> {
        let (value, rest) = self.0.split_at_checked(size)?;
        self.0 = rest;
        Some(value)
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let size = usize::try_from(self.varint()?).ok()?;
        self.take(size)
    }

    fn skip(&mut self, field: u32, wire_type: u32, depth: u8) -> Option<()> {
        match wire_type {
            0 => {
                self.varint()?;
            }
            1 => {
                self.take(8)?;
            }
            2 => {
                self.bytes()?;
            }
            3 if depth < 32 => loop {
                let (nested, wire) = self.tag()?;
                if wire == 4 {
                    if field != nested {
                        return None;
                    }
                    break;
                }
                self.skip(nested, wire, depth + 1)?;
            },
            5 => {
                self.take(4)?;
            }
            _ => return None,
        }
        Some(())
    }
}

fn faulting_tid(input: &[u8]) -> Option<u32> {
    let mut message = Message(input);
    while !message.0.is_empty() {
        let (field, wire) = message.tag()?;
        if (field, wire) == (6, 0) {
            let tid = message.varint()? as u32;
            return (tid != 0).then_some(tid);
        }
        message.skip(field, wire, 0)?;
    }
    None
}

fn thread_entry(input: &[u8]) -> Option<(u32, Option<&[u8]>)> {
    let mut message = Message(input);
    let mut tid = 0;
    let mut thread = None;
    while !message.0.is_empty() {
        let (field, wire) = message.tag()?;
        match (field, wire) {
            (1, 0) => tid = message.varint()? as u32,
            (2, 2) => thread = Some(message.bytes()?),
            _ => message.skip(field, wire, 0)?,
        }
    }
    Some((tid, thread))
}

fn known_frame(input: &[u8]) -> Option<Option<u64>> {
    let mut frame = Message(input);
    let mut pc = 0;
    let mut path = &[][..];
    while !frame.0.is_empty() {
        let (field, wire) = frame.tag()?;
        match (field, wire) {
            (1, 0) => pc = frame.varint()?,
            (6, 2) => {
                path = frame.bytes()?;
                std::str::from_utf8(path).ok()?;
            }
            _ => frame.skip(field, wire, 0)?,
        }
    }
    let library = path.rsplit(|&byte| byte == b'/').next()?;
    let known = LIBRARIES.iter().position(|&name| name == library);
    Some(
        known
            .filter(|_| pc <= i32::MAX as u64)
            .map(|lib| (lib as u64) << 32 | pc),
    )
}

fn frames(input: &[u8], output: &mut [u64; MAX_FRAMES]) -> Option<usize> {
    let tid = faulting_tid(input)?;
    let mut message = Message(input);
    while !message.0.is_empty() {
        let (field, wire) = message.tag()?;
        if (field, wire) != (16, 2) {
            message.skip(field, wire, 0)?;
            continue;
        }
        let (entry_tid, thread) = thread_entry(message.bytes()?)?;
        if entry_tid != tid {
            continue;
        }
        let Some(thread) = thread else { continue };
        let mut message = Message(thread);
        let mut used = 0;
        while used < MAX_FRAMES && !message.0.is_empty() {
            let (field, wire) = message.tag()?;
            if (field, wire) == (4, 2) {
                if let Some(frame) = known_frame(message.bytes()?)? {
                    output[used] = frame;
                    used += 1;
                }
            } else {
                message.skip(field, wire, 0)?;
            }
        }
        return Some(used);
    }
    Some(0)
}

/// Returns packed library indexes and relative offsets. Paths and absolute PCs never leave Rust.
///
/// # Safety
/// The input points to size readable bytes, and output points to 16 writable u64 values.
/// Input and output do not overlap.
#[no_mangle]
pub unsafe extern "C" fn pl_android_crash_frames(
    input: *const u8,
    size: usize,
    output: *mut [u64; MAX_FRAMES],
) -> i32 {
    if input.is_null() || output.is_null() || size == 0 || size > MAX_TOMBSTONE {
        return 0;
    }
    frames(std::slice::from_raw_parts(input, size), &mut *output).unwrap_or(0) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(mut n: u64) -> Vec<u8> {
        let mut bytes = Vec::new();
        while n >= 0x80 {
            bytes.push(n as u8 | 0x80);
            n >>= 7;
        }
        bytes.push(n as u8);
        bytes
    }

    fn number(field: u8, value: u64) -> Vec<u8> {
        [v(u64::from(field) << 3), v(value)].concat()
    }

    fn bytes(field: u8, value: &[u8]) -> Vec<u8> {
        [
            v(u64::from(field) << 3 | 2),
            v(value.len() as u64),
            value.to_vec(),
        ]
        .concat()
    }

    fn thread(tid: u64, frames: &[u8]) -> Vec<u8> {
        bytes(16, &[number(1, tid), bytes(2, frames)].concat())
    }

    #[test]
    fn keeps_only_known_relative_frames_from_the_faulting_thread() {
        let frame = [
            number(1, 1_234_567),
            number(2, 87_654_321),
            bytes(4, b"private-function"),
            bytes(6, b"/private/path/libmoonlight-core.so"),
        ]
        .concat();
        let unknown = bytes(4, &bytes(6, b"/private/unknown.so"));
        let input = [
            bytes(14, b"private-abort-message"),
            thread(42, &bytes(4, &frame)),
            thread(43, &[unknown, bytes(4, &frame)].concat()),
            number(6, 43),
        ]
        .concat();
        let mut out = [0; MAX_FRAMES];
        assert_eq!(frames(&input, &mut out), Some(1));
        assert_eq!(out[0], 1_234_567);
    }

    #[test]
    fn validates_lengths_and_bounds_output() {
        let mut out = [0; MAX_FRAMES];
        assert!(frames(&[0x30, 0x81], &mut out).is_none());
        let good = bytes(4, &[number(1, 99), bytes(6, b"/path/libc.so")].concat());
        let huge = bytes(
            4,
            &[number(1, i32::MAX as u64 + 1), bytes(6, b"libart.so")].concat(),
        );
        let input = [number(6, 1), thread(1, &[huge, good.repeat(20)].concat())].concat();
        assert_eq!(frames(&input, &mut out), Some(16));
        assert!(out.iter().all(|&value| value == (2u64 << 32 | 99)));
    }
}
