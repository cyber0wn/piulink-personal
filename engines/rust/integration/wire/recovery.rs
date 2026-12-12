use core::{ptr, slice};

// GameStream video uses a Cauchy matrix over GF(256), polynomial 0x11d.
const fn tables() -> [[u8; 256]; 256] {
    let mut rows = [[0; 256]; 256];
    let mut x = 0;
    while x < 256 {
        let mut bit = 1;
        let mut product = x as u8;
        while bit < 256 {
            let mut y = 0;
            while y < bit {
                rows[x][bit + y] = rows[x][y] ^ product;
                y += 1;
            }
            product = (product << 1) ^ if product >= 128 { 0x1d } else { 0 };
            bit <<= 1;
        }
        x += 1;
    }
    rows
}
static MUL: [[u8; 256]; 256] = tables();
const fn inverses() -> [u8; 256] {
    let table = tables();
    let mut inv = [0; 256];
    let mut i = 1;
    while i < 256 {
        let mut j = 1;
        while table[i][j] != 1 {
            j += 1;
        }
        inv[i] = j as u8;
        i += 1;
    }
    inv
}
static INV: [u8; 256] = inverses();

fn coefficient(data_index: usize, parity_row: usize, parity: usize) -> u8 {
    INV[((data_index + parity) ^ parity_row) as u8 as usize]
}

#[path = "gf256.rs"]
mod gf256;
use gf256::encode_rows;

#[no_mangle]
pub unsafe extern "C" fn pl_video_encode(
    shards: *const *mut u8,
    data: u32,
    parity: u32,
    bytes: u32,
) -> i32 {
    encode(shards, data, parity, bytes, coefficient)
}

#[no_mangle]
pub unsafe extern "C" fn pl_audio_encode(shards: *const *mut u8, bytes: u32) -> i32 {
    encode(shards, 4, 2, bytes, audio_coefficient)
}

#[inline(never)]
unsafe fn encode_large(
    dsts: &[*mut u8],
    srcs: &[*const u8],
    n: usize,
    p: usize,
    len: usize,
    coefficient: impl Fn(usize, usize, usize) -> u8,
) {
    // n + p <= 255 implies n * p <= 127 * 128 = 16256.
    let mut weights = [0u8; 16384];
    for j in 0..p {
        let row = &mut weights[j * n..(j + 1) * n];
        for (i, slot) in row.iter_mut().enumerate() {
            *slot = coefficient(i, j, p);
        }
    }
    encode_rows(dsts, srcs, &weights[..p * n], n, len);
}

unsafe fn encode(
    shards: *const *mut u8,
    data: u32,
    parity: u32,
    bytes: u32,
    coefficient: impl Fn(usize, usize, usize) -> u8,
) -> i32 {
    if !valid(shards, data, parity, bytes) {
        return -1;
    }
    let (n, p, len) = (data as usize, parity as usize, bytes as usize);
    if p * n <= 64 {
        let mut srcs = [ptr::null(); 64];
        let mut dsts = [ptr::null_mut(); 64];
        let mut weights = [0u8; 64];
        for i in 0..n {
            srcs[i] = *shards.add(i);
        }
        for j in 0..p {
            dsts[j] = *shards.add(n + j);
            let row = &mut weights[j * n..(j + 1) * n];
            for (i, slot) in row.iter_mut().enumerate() {
                *slot = coefficient(i, j, p);
            }
        }
        encode_rows(&dsts[..p], &srcs[..n], &weights[..p * n], n, len);
        return 0;
    }
    let mut srcs = [ptr::null(); 254];
    let mut dsts = [ptr::null_mut(); 254];
    for i in 0..n {
        srcs[i] = *shards.add(i);
    }
    for j in 0..p {
        dsts[j] = *shards.add(n + j);
    }
    encode_large(&dsts[..p], &srcs[..n], n, p, len, coefficient);
    0
}

unsafe fn valid(shards: *const *mut u8, n: u32, p: u32, len: u32) -> bool {
    n != 0
        && p != 0
        && n <= 254
        && p <= 255 - n
        && len != 0
        && len <= i32::MAX as u32
        && !shards.is_null()
        && slice::from_raw_parts(shards, (n + p) as usize)
            .iter()
            .all(|s| !s.is_null())
}

#[no_mangle]
pub unsafe extern "C" fn pl_video_recover(
    shards: *const *mut u8,
    marks: *const u8,
    data: u32,
    parity: u32,
    bytes: u32,
) -> i32 {
    recover(shards, marks, data, parity, bytes, coefficient)
}

#[no_mangle]
pub unsafe extern "C" fn pl_audio_recover(
    shards: *const *mut u8,
    marks: *const u8,
    bytes: u32,
) -> i32 {
    recover(shards, marks, 4, 2, bytes, audio_coefficient)
}

#[inline(never)]
fn invert_submatrix(
    count: usize,
    missing: &[u8],
    rows: &[u8],
    p: usize,
    coefficient: impl Fn(usize, usize, usize) -> u8,
    inv_out: &mut [[u8; 128]; 128],
) -> bool {
    let mut sub = [[0u8; 128]; 128];
    for r in 0..count {
        let j = rows[r] as usize;
        for c in 0..count {
            sub[r][c] = coefficient(missing[c] as usize, j, p);
        }
        inv_out[r][r] = 1;
    }
    for c in 0..count {
        if sub[c][c] == 0 {
            let Some(swap_r) = (c + 1..count).find(|&r| sub[r][c] != 0) else {
                return false;
            };
            sub.swap(c, swap_r);
            inv_out.swap(c, swap_r);
        }
        let inv = INV[sub[c][c] as usize];
        if inv == 0 {
            return false;
        }
        let scale = &MUL[inv as usize];
        for k in c..count {
            sub[c][k] = scale[sub[c][k] as usize];
        }
        for k in 0..count {
            inv_out[c][k] = scale[inv_out[c][k] as usize];
        }
        for r in 0..count {
            if r == c {
                continue;
            }
            let factor = sub[r][c];
            if factor == 0 {
                continue;
            }
            let mul_f = &MUL[factor as usize];
            for k in c..count {
                sub[r][k] ^= mul_f[sub[c][k] as usize];
            }
            for k in 0..count {
                inv_out[r][k] ^= mul_f[inv_out[c][k] as usize];
            }
        }
    }
    true
}

unsafe fn recover(
    shards: *const *mut u8,
    marks: *const u8,
    data: u32,
    parity: u32,
    bytes: u32,
    coefficient: impl Fn(usize, usize, usize) -> u8,
) -> i32 {
    if marks.is_null() || !valid(shards, data, parity, bytes) {
        return -1;
    }
    let (n, p, len) = (data as usize, parity as usize, bytes as usize);
    let mut missing = [0u8; 256];
    let mut count = 0;
    for i in 0..n {
        if *marks.add(i) != 0 {
            missing[count] = i as u8;
            count += 1;
        }
    }
    if count == 0 {
        return 0;
    }
    let mut rows = [0u8; 256];
    let mut available = 0;
    for j in 0..p {
        if *marks.add(n + j) == 0 {
            rows[available] = j as u8;
            available += 1;
            if available == count {
                break;
            }
        }
    }
    if available < count {
        return -1;
    }
    let mut srcs = [ptr::null(); 254];
    let mut dsts = [ptr::null_mut(); 128];
    // A single missing shard needs only one parity equation.
    if count == 1 {
        let index = missing[0] as usize;
        let row = rows[0] as usize;
        dsts[0] = *shards.add(index);
        let inverse = INV[coefficient(index, row, p) as usize];
        if inverse == 0 {
            return -1;
        }
        let scale = &MUL[inverse as usize];
        let mut weights = [0u8; 254];
        srcs[0] = *shards.add(n + row);
        weights[0] = inverse;
        let mut col = 1;
        for i in 0..n {
            if i != index {
                srcs[col] = *shards.add(i);
                weights[col] = scale[coefficient(i, row, p) as usize];
                col += 1;
            }
        }
        encode_rows(&dsts[..1], &srcs[..n], &weights[..n], n, len);
        return 1;
    }

    // At most 127 missing data shards can be recovered from a 255-shard block.
    // Invert the count x count Cauchy submatrix in scalar GF(256), derive the
    // exact count x n reconstruction matrix, and execute a single register-blocked pass.
    let mut inv_sub = [[0u8; 128]; 128];
    if !invert_submatrix(
        count,
        &missing[..count],
        &rows[..count],
        p,
        &coefficient,
        &mut inv_sub,
    ) {
        return -1;
    }
    for m in 0..count {
        dsts[m] = *shards.add(missing[m] as usize);
    }
    let mut weights = [0u8; 16384];
    for r in 0..count {
        srcs[r] = *shards.add(n + rows[r] as usize);
        for m in 0..count {
            weights[m * n + r] = inv_sub[m][r];
        }
    }
    let mut col = count;
    let mut col_coeffs = [0u8; 128];
    for i in 0..n {
        if *marks.add(i) == 0 {
            srcs[col] = *shards.add(i);
            for r in 0..count {
                col_coeffs[r] = coefficient(i, rows[r] as usize, p);
            }
            for m in 0..count {
                let inv_row = &inv_sub[m];
                let mut acc = 0u8;
                for r in 0..count {
                    acc ^= MUL[inv_row[r] as usize][col_coeffs[r] as usize];
                }
                weights[m * n + col] = acc;
            }
            col += 1;
        }
    }
    encode_rows(&dsts[..count], &srcs[..n], &weights[..count * n], n, len);
    count as i32
}

fn audio_coefficient(data: usize, row: usize, _: usize) -> u8 {
    const AUDIO: [[u8; 4]; 2] = [[0x77, 0x40, 0x38, 0x0e], [0xc7, 0xa7, 0x0d, 0x6c]];
    AUDIO[row][data]
}

#[cfg(test)]
mod recovery_matrix_tests {
    use super::*;

    #[test]
    fn multi_row_encode_and_recover_match_across_shapes_and_unaligned_lengths() {
        for &(n, p) in &[(1usize, 1usize), (4, 2), (16, 4), (32, 8), (64, 16), (127, 128), (212, 43)] {
            for &len in &[1usize, 15, 16, 17, 31, 32, 33, 48, 64, 127, 128, 129, 257, 511, 512, 1408, 1439] {
                if n * p > 2000 && len > 257 && len != 1408 {
                    continue;
                }
                let mut original: Vec<Vec<u8>> = (0..n + p)
                    .map(|s| {
                        (0..len)
                            .map(|b| ((s * 53 + b * 97 + (b >> 3) * 13 + 7) & 0xff) as u8)
                            .collect()
                    })
                    .collect();
                let expected_data = original[..n].to_vec();
                let ptrs: Vec<*mut u8> = original.iter_mut().map(|v| v.as_mut_ptr()).collect();
                assert_eq!(
                    unsafe { pl_video_encode(ptrs.as_ptr(), n as u32, p as u32, len as u32) },
                    0
                );

                // Verify parity bytes against direct scalar GF(256) definition for first & last row.
                for &check_row in &[0, p - 1] {
                    for b in [0, len / 2, len - 1] {
                        let mut expected = 0u8;
                        for i in 0..n {
                            expected ^= MUL[coefficient(i, check_row, p) as usize][expected_data[i][b] as usize];
                        }
                        assert_eq!(original[n + check_row][b], expected);
                    }
                }

                // Recover 1, 2, min(4,p), min(8,p), and min(n, p) missing shards.
                for &loss in &[1, 2, 3, 4, 8, p.min(n)] {
                    if loss > p || loss > n {
                        continue;
                    }
                    let mut work = original.clone();
                    let mut marks = vec![0u8; n + p];
                    for k in 0..loss {
                        let idx = (k * 3) % n;
                        if marks[idx] == 0 {
                            marks[idx] = 1;
                            work[idx].fill(0xee);
                        }
                    }
                    let actual_lost = marks[..n].iter().filter(|&&m| m != 0).count();
                    // Also drop unused parity shards so only `actual_lost` parity shards remain.
                    for j in 0..p.saturating_sub(actual_lost) {
                        marks[n + j] = 1;
                        work[n + j].fill(0xdd);
                    }
                    let work_ptrs: Vec<*mut u8> = work.iter_mut().map(|v| v.as_mut_ptr()).collect();
                    let rc = unsafe {
                        pl_video_recover(
                            work_ptrs.as_ptr(),
                            marks.as_ptr(),
                            n as u32,
                            p as u32,
                            len as u32,
                        )
                    };
                    assert_eq!(rc, actual_lost as i32);
                    assert_eq!(&work[..n], &expected_data[..]);
                }
            }
        }
    }
}
