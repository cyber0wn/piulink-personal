use crate::recovery::pl_video_encode;
use std::ptr;

#[repr(C)]
#[derive(Default)]
pub struct VideoBlock {
    data: usize,
    parity: usize,
    percentage: usize,
    aligned_bytes: usize,
    scratch_bytes: usize,
}

fn dimensions(length: usize, block: usize, parity: usize) -> Option<(usize, usize, usize)> {
    if length == 0 || length > isize::MAX as usize || block == 0 || block > i32::MAX as usize {
        return None;
    }
    let data = length.div_ceil(block);
    if data > 1023 || (parity != 0 && data.checked_add(parity)? > 255) {
        return None;
    }
    let tail = length % block;
    let scratch = parity
        .checked_add(usize::from(tail != 0))?
        .checked_mul(block)?;
    (scratch <= isize::MAX as usize).then_some((data, length - tail, scratch))
}

#[no_mangle]
pub extern "C" fn pl_video_block_plan(
    length: usize,
    block: usize,
    percentage: usize,
    minimum: usize,
    out: &mut VideoBlock,
) -> bool {
    if block == 0 || length == 0 || percentage > 255 {
        return false;
    }
    let data = length.div_ceil(block);
    let Some(product) = data.checked_mul(percentage) else {
        return false;
    };
    let requested = product.div_ceil(100);
    let (parity, percentage) = if percentage == 0 {
        (0, 0)
    } else if minimum > requested {
        let Some(scaled) = minimum.checked_mul(100) else {
            return false;
        };
        let pct = scaled.saturating_sub(99).div_ceil(data).min(255);
        let Some(raised) = data.checked_mul(pct) else {
            return false;
        };
        (raised.div_ceil(100), pct)
    } else {
        (requested, percentage)
    };
    let Some((_, aligned_bytes, scratch_bytes)) = dimensions(length, block, parity) else {
        return false;
    };
    *out = VideoBlock {
        data,
        parity,
        percentage,
        aligned_bytes,
        scratch_bytes,
    };
    true
}

// The sender owns both writable buffers and the pointer table through UDP completion.
// Full data shards stay in the packetized frame. Only the tail and parity use scratch.
#[no_mangle]
pub unsafe extern "C" fn pl_video_block_fill(
    payload: *mut u8,
    length: usize,
    block: usize,
    parity: usize,
    scratch: *mut u8,
    scratch_len: usize,
    shards: *mut *mut u8,
    count: usize,
) -> bool {
    let Some((data, aligned, needed)) = dimensions(length, block, parity) else {
        return false;
    };
    if payload.is_null()
        || shards.is_null()
        || scratch_len != needed
        || (needed != 0 && scratch.is_null())
        || count != data + parity
    {
        return false;
    }
    let full = aligned / block;
    for i in 0..full {
        shards.add(i).write(payload.add(i * block));
    }
    let tail = length - aligned;
    if tail != 0 {
        ptr::copy_nonoverlapping(payload.add(aligned), scratch, tail);
        ptr::write_bytes(scratch.add(tail), 0, block - tail);
        shards.add(full).write(scratch);
    }
    for i in 0..parity {
        shards
            .add(data + i)
            .write(scratch.add((usize::from(tail != 0) + i) * block));
    }
    parity == 0 || pl_video_encode(shards, data as u32, parity as u32, block as u32) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zero_copy_padding_minimum_and_recovery() {
        for length in [1, 13, 16, 17, 31, 32, 256] {
            for (pct, min) in [(0, 4), (1, 3), (20, 0), (100, 2)] {
                let mut source: Vec<u8> = (0..length).map(|v| (v * 11 + 1) as u8).collect();
                let mut plan = VideoBlock::default();
                assert!(pl_video_block_plan(length, 16, pct, min, &mut plan));
                let data = length.div_ceil(16);
                let expected = if pct == 0 {
                    0
                } else {
                    (data * pct).div_ceil(100).max(min)
                };
                assert_eq!((plan.data, plan.parity), (data, expected));
                let mut scratch = vec![0xa5; plan.scratch_bytes];
                let mut table = vec![ptr::null_mut(); data + expected];
                unsafe {
                    assert!(pl_video_block_fill(
                        source.as_mut_ptr(),
                        length,
                        16,
                        expected,
                        scratch.as_mut_ptr(),
                        scratch.len(),
                        table.as_mut_ptr(),
                        table.len()
                    ));
                    for (i, &p) in table.iter().take(length / 16).enumerate() {
                        assert_eq!(p, source.as_mut_ptr().add(i * 16));
                    }
                    let padded: Vec<u8> = table[..data]
                        .iter()
                        .flat_map(|&s| std::slice::from_raw_parts(s, 16).iter().copied())
                        .collect();
                    assert_eq!(&padded[..length], &source);
                    assert!(padded[length..].iter().all(|&v| v == 0));
                    if expected != 0 {
                        let mut lost = [0; 16];
                        let mut marks = vec![0; table.len()];
                        table[0] = lost.as_mut_ptr();
                        marks[0] = 1;
                        assert_eq!(
                            crate::recovery::pl_video_recover(
                                table.as_ptr(),
                                marks.as_mut_ptr(),
                                data as u32,
                                expected as u32,
                                16
                            ),
                            1
                        );
                        assert_eq!(&lost, &padded[..16]);
                    }
                }
            }
        }
    }
    #[test]
    fn unprotected_blocks_use_the_full_ten_bit_data_count() {
        let mut plan = VideoBlock::default();
        assert!(pl_video_block_plan(1023 * 64, 64, 0, 64, &mut plan));
        assert_eq!(plan.scratch_bytes, 0);
        assert!(!pl_video_block_plan(1024 * 64, 64, 0, 0, &mut plan));
        assert!(!pl_video_block_plan(255 * 64, 64, 1, 0, &mut plan));
        assert!(!pl_video_block_plan(1, 0, 20, 1, &mut plan));
        assert!(!pl_video_block_plan(64, 64, 256, 0, &mut plan));
    }
    #[test]
    fn minimum_override_rounds_percentage_up_so_receiver_matrix_matches() {
        let mut plan = VideoBlock::default();
        assert!(pl_video_block_plan(200 * 16, 16, 20, 41, &mut plan));
        assert_eq!((plan.data, plan.parity, plan.percentage), (200, 42, 21));
        assert_eq!((plan.data * plan.percentage).div_ceil(100), plan.parity);

        let mut source: Vec<u8> = (0..200 * 16).map(|i| (i * 7 + 3) as u8).collect();
        let expected_first = source[..16].to_vec();
        let mut scratch = vec![0u8; plan.scratch_bytes];
        let mut table = vec![ptr::null_mut(); plan.data + plan.parity];
        unsafe {
            assert!(pl_video_block_fill(
                source.as_mut_ptr(),
                source.len(),
                16,
                plan.parity,
                scratch.as_mut_ptr(),
                scratch.len(),
                table.as_mut_ptr(),
                table.len(),
            ));
            let receiver_parity = (plan.data * plan.percentage).div_ceil(100);
            assert_eq!(receiver_parity, plan.parity);
            let mut lost = [0u8; 16];
            let mut marks = vec![0u8; plan.data + receiver_parity];
            table[0] = lost.as_mut_ptr();
            marks[0] = 1;
            for m in &mut marks[plan.data + 1..plan.data + receiver_parity] {
                *m = 1;
            }
            assert_eq!(
                crate::recovery::pl_video_recover(
                    table.as_ptr(),
                    marks.as_mut_ptr(),
                    plan.data as u32,
                    receiver_parity as u32,
                    16,
                ),
                1
            );
            assert_eq!(&lost[..], &expected_first[..]);
        }
    }
}
