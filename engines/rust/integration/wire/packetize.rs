use core::slice;

// Return the exact allocation size. Zero also denotes invalid geometry.
#[no_mangle]
pub extern "C" fn pl_packetized_size(
    header: usize,
    frame: usize,
    prefix: usize,
    capacity: usize,
) -> usize {
    if capacity == 0 {
        return 0;
    }
    let Some(data) = header.checked_add(frame) else {
        return 0;
    };
    data.div_ceil(capacity)
        .checked_mul(prefix)
        .and_then(|p| data.checked_add(p))
        .filter(|&n| n <= isize::MAX as usize)
        .unwrap_or(0)
}

// The caller owns the output allocation. Source slices must not alias it.
#[no_mangle]
pub unsafe extern "C" fn pl_packetize(
    out: *mut u8,
    size: usize,
    header: *const u8,
    header_len: usize,
    frame: *const u8,
    frame_len: usize,
    prefix: usize,
    capacity: usize,
) -> bool {
    if size == 0
        || size != pl_packetized_size(header_len, frame_len, prefix, capacity)
        || out.is_null()
        || (header_len > 0 && header.is_null())
        || (frame_len > 0 && frame.is_null())
    {
        return false;
    }
    let mut h = if header_len == 0 {
        &[][..]
    } else {
        slice::from_raw_parts(header, header_len)
    };
    let mut f = if frame_len == 0 {
        &[][..]
    } else {
        slice::from_raw_parts(frame, frame_len)
    };
    let mut ptr = out;
    while !h.is_empty() {
        if prefix != 0 {
            core::ptr::write_bytes(ptr, 0, prefix);
            ptr = ptr.add(prefix);
        }
        let hlen = h.len().min(capacity);
        core::ptr::copy_nonoverlapping(h.as_ptr(), ptr, hlen);
        ptr = ptr.add(hlen);
        h = &h[hlen..];
        let flen = f.len().min(capacity - hlen);
        if flen != 0 {
            core::ptr::copy_nonoverlapping(f.as_ptr(), ptr, flen);
            ptr = ptr.add(flen);
            f = &f[flen..];
        }
    }
    let full = f.len() / capacity;
    let src = f.as_ptr();
    for i in 0..full {
        if prefix != 0 {
            core::ptr::write_bytes(ptr, 0, prefix);
            ptr = ptr.add(prefix);
        }
        core::ptr::copy_nonoverlapping(src.add(i * capacity), ptr, capacity);
        ptr = ptr.add(capacity);
    }
    let tail = f.len() - full * capacity;
    if tail != 0 {
        if prefix != 0 {
            core::ptr::write_bytes(ptr, 0, prefix);
            ptr = ptr.add(prefix);
        }
        core::ptr::copy_nonoverlapping(src.add(full * capacity), ptr, tail);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byte_layout_matches_concatenate_then_split() {
        for cap in [1, 2, 7, 8, 9, 16, 1024, 1392] {
            for prefix in [0, 4, 32] {
                for h in [0, 1, 8, 17] {
                    for f in [0, 1, cap - 1, cap, cap + 1, 3 * cap + 9] {
                        let header = vec![0xcd; h];
                        let frame = (0..f).map(|n| (n % 251) as u8).collect::<Vec<_>>();
                        let concatenated = [header.as_slice(), frame.as_slice()].concat();
                        let mut expected = Vec::new();
                        for chunk in concatenated.chunks(cap) {
                            expected.resize(expected.len() + prefix, 0);
                            expected.extend_from_slice(chunk);
                        }
                        let size = pl_packetized_size(h, f, prefix, cap);
                        assert_eq!(size, expected.len());
                        if size > 0 {
                            let mut dst = vec![0xff; size];
                            assert!(unsafe {
                                pl_packetize(
                                    dst.as_mut_ptr(),
                                    size,
                                    header.as_ptr(),
                                    h,
                                    frame.as_ptr(),
                                    f,
                                    prefix,
                                    cap,
                                )
                            });
                            assert_eq!(dst, expected);
                        }
                    }
                }
            }
        }
        assert_eq!(pl_packetized_size(8, usize::MAX, 32, 1200), 0);
    }
}
