use super::MUL;

#[cfg(any(
    target_arch = "x86_64",
    target_arch = "x86",
    all(target_arch = "aarch64", target_feature = "neon")
))]
#[repr(C, align(32))]
struct SimdPair {
    low: [u8; 16],
    high: [u8; 16],
}

#[cfg(any(
    target_arch = "x86_64",
    target_arch = "x86",
    all(target_arch = "aarch64", target_feature = "neon")
))]
const fn simd_tables() -> [SimdPair; 256] {
    let mut out = [const {
        SimdPair {
            low: [0; 16],
            high: [0; 16],
        }
    }; 256];
    let mut k = 0;
    while k < 256 {
        let mut i = 0;
        while i < 16 {
            out[k].low[i] = MUL[k][i];
            out[k].high[i] = MUL[k][i << 4];
            i += 1;
        }
        k += 1;
    }
    out
}

#[cfg(any(
    target_arch = "x86_64",
    target_arch = "x86",
    all(target_arch = "aarch64", target_feature = "neon")
))]
static SIMD_TABLES: [SimdPair; 256] = simd_tables();

// GF multiplication distributes over XOR. Two 16-entry register lookups replace
// sixteen indexed memory reads, for both encoding and Gaussian elimination.
#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
#[target_feature(enable = "ssse3")]
unsafe fn chunks<const ACCUMULATE: bool>(
    dst: *mut u8,
    src: *const u8,
    len: usize,
    k: usize,
) -> usize {
    #[cfg(target_arch = "x86")]
    use core::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use core::arch::x86_64::*;
    let pair = &SIMD_TABLES[k];
    let low = _mm_load_si128(pair.low.as_ptr().cast());
    let high = _mm_load_si128(pair.high.as_ptr().cast());
    let mask = _mm_set1_epi8(15);
    let end = len & !15;
    for i in (0..end).step_by(16) {
        let input = _mm_loadu_si128(src.add(i).cast());
        let a = _mm_shuffle_epi8(low, _mm_and_si128(input, mask));
        let b = _mm_shuffle_epi8(high, _mm_and_si128(_mm_srli_epi16::<4>(input), mask));
        let mut result = _mm_xor_si128(a, b);
        if ACCUMULATE {
            result = _mm_xor_si128(result, _mm_loadu_si128(dst.add(i).cast()));
        }
        _mm_storeu_si128(dst.add(i).cast(), result);
    }
    end
}

#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
#[target_feature(enable = "avx2")]
unsafe fn wide_chunks<const ACCUMULATE: bool>(
    dst: *mut u8,
    src: *const u8,
    len: usize,
    k: usize,
) -> usize {
    #[cfg(target_arch = "x86")]
    use core::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use core::arch::x86_64::*;
    let pair = &SIMD_TABLES[k];
    let low128 = _mm_load_si128(pair.low.as_ptr().cast());
    let high128 = _mm_load_si128(pair.high.as_ptr().cast());
    let low = _mm256_broadcastsi128_si256(low128);
    let high = _mm256_broadcastsi128_si256(high128);
    let mask = _mm256_set1_epi8(15);
    let mut end = len & !31;
    for i in (0..end).step_by(32) {
        let input = _mm256_loadu_si256(src.add(i).cast());
        let a = _mm256_shuffle_epi8(low, _mm256_and_si256(input, mask));
        let b = _mm256_shuffle_epi8(high, _mm256_and_si256(_mm256_srli_epi16::<4>(input), mask));
        let mut result = _mm256_xor_si256(a, b);
        if ACCUMULATE {
            result = _mm256_xor_si256(result, _mm256_loadu_si256(dst.add(i).cast()));
        }
        _mm256_storeu_si256(dst.add(i).cast(), result);
    }
    if end + 16 <= len {
        let mask128 = _mm_set1_epi8(15);
        let input = _mm_loadu_si128(src.add(end).cast());
        let a = _mm_shuffle_epi8(low128, _mm_and_si128(input, mask128));
        let b = _mm_shuffle_epi8(high128, _mm_and_si128(_mm_srli_epi16::<4>(input), mask128));
        let mut result = _mm_xor_si128(a, b);
        if ACCUMULATE {
            result = _mm_xor_si128(result, _mm_loadu_si128(dst.add(end).cast()));
        }
        _mm_storeu_si128(dst.add(end).cast(), result);
        end += 16;
    }
    end
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
unsafe fn chunks<const ACCUMULATE: bool>(
    dst: *mut u8,
    src: *const u8,
    len: usize,
    k: usize,
) -> usize {
    use core::arch::aarch64::*;
    let pair = &SIMD_TABLES[k];
    let low = vld1q_u8(pair.low.as_ptr());
    let high = vld1q_u8(pair.high.as_ptr());
    let mask = vdupq_n_u8(15);
    let end = len & !15;
    for i in (0..end).step_by(16) {
        let input = vld1q_u8(src.add(i));
        let a = vqtbl1q_u8(low, vandq_u8(input, mask));
        let b = vqtbl1q_u8(high, vshrq_n_u8::<4>(input));
        let mut result = veorq_u8(a, b);
        if ACCUMULATE {
            result = veorq_u8(result, vld1q_u8(dst.add(i)));
        }
        vst1q_u8(dst.add(i), result);
    }
    end
}

// For in-place scaling, src and dst may be identical. Other buffers must be disjoint.
// In overwrite mode the destination need not be initialized.
#[cfg_attr(not(test), allow(dead_code))]
#[inline]
pub(super) unsafe fn combine<const ACCUMULATE: bool>(
    dst: *mut u8,
    src: *const u8,
    len: usize,
    factor: u8,
) {
    if ACCUMULATE && factor == 0 {
        return;
    }
    let k = factor as usize;
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    let start = if len >= 32 && std::is_x86_feature_detected!("avx2") {
        wide_chunks::<ACCUMULATE>(dst, src, len, k)
    } else if len >= 16 && std::is_x86_feature_detected!("ssse3") {
        chunks::<ACCUMULATE>(dst, src, len, k)
    } else {
        0
    };
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    let start = if len >= 16 {
        chunks::<ACCUMULATE>(dst, src, len, k)
    } else {
        0
    };
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "x86",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    let start = 0;
    for i in start..len {
        let product = MUL[k][*src.add(i) as usize];
        *dst.add(i) = if ACCUMULATE {
            *dst.add(i) ^ product
        } else {
            product
        };
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn encode_4rows_avx2(
    d0: *mut u8,
    d1: *mut u8,
    d2: *mut u8,
    d3: *mut u8,
    srcs: &[*const u8],
    w0: &[u8],
    w1: &[u8],
    w2: &[u8],
    w3: &[u8],
    len: usize,
) -> usize {
    use core::arch::x86_64::*;
    let cols = srcs.len();
    let mask = _mm256_set1_epi8(15);
    let mut offset = 0;
    while offset + 64 <= len {
        let mut a0 = _mm256_setzero_si256();
        let mut b0 = _mm256_setzero_si256();
        let mut a1 = _mm256_setzero_si256();
        let mut b1 = _mm256_setzero_si256();
        let mut a2 = _mm256_setzero_si256();
        let mut b2 = _mm256_setzero_si256();
        let mut a3 = _mm256_setzero_si256();
        let mut b3 = _mm256_setzero_si256();
        for c in 0..cols {
            let s = (*srcs.get_unchecked(c)).add(offset);
            let in_a = _mm256_loadu_si256(s.cast());
            let in_b = _mm256_loadu_si256(s.add(32).cast());
            let lo_a = _mm256_and_si256(in_a, mask);
            let hi_a = _mm256_and_si256(_mm256_srli_epi16::<4>(in_a), mask);
            let lo_b = _mm256_and_si256(in_b, mask);
            let hi_b = _mm256_and_si256(_mm256_srli_epi16::<4>(in_b), mask);

            let p0 = SIMD_TABLES.get_unchecked(*w0.get_unchecked(c) as usize);
            let l0 = _mm256_broadcastsi128_si256(_mm_load_si128(p0.low.as_ptr().cast()));
            let h0 = _mm256_broadcastsi128_si256(_mm_load_si128(p0.high.as_ptr().cast()));
            a0 = _mm256_xor_si256(
                a0,
                _mm256_xor_si256(_mm256_shuffle_epi8(l0, lo_a), _mm256_shuffle_epi8(h0, hi_a)),
            );
            b0 = _mm256_xor_si256(
                b0,
                _mm256_xor_si256(_mm256_shuffle_epi8(l0, lo_b), _mm256_shuffle_epi8(h0, hi_b)),
            );

            let p1 = SIMD_TABLES.get_unchecked(*w1.get_unchecked(c) as usize);
            let l1 = _mm256_broadcastsi128_si256(_mm_load_si128(p1.low.as_ptr().cast()));
            let h1 = _mm256_broadcastsi128_si256(_mm_load_si128(p1.high.as_ptr().cast()));
            a1 = _mm256_xor_si256(
                a1,
                _mm256_xor_si256(_mm256_shuffle_epi8(l1, lo_a), _mm256_shuffle_epi8(h1, hi_a)),
            );
            b1 = _mm256_xor_si256(
                b1,
                _mm256_xor_si256(_mm256_shuffle_epi8(l1, lo_b), _mm256_shuffle_epi8(h1, hi_b)),
            );

            let p2 = SIMD_TABLES.get_unchecked(*w2.get_unchecked(c) as usize);
            let l2 = _mm256_broadcastsi128_si256(_mm_load_si128(p2.low.as_ptr().cast()));
            let h2 = _mm256_broadcastsi128_si256(_mm_load_si128(p2.high.as_ptr().cast()));
            a2 = _mm256_xor_si256(
                a2,
                _mm256_xor_si256(_mm256_shuffle_epi8(l2, lo_a), _mm256_shuffle_epi8(h2, hi_a)),
            );
            b2 = _mm256_xor_si256(
                b2,
                _mm256_xor_si256(_mm256_shuffle_epi8(l2, lo_b), _mm256_shuffle_epi8(h2, hi_b)),
            );

            let p3 = SIMD_TABLES.get_unchecked(*w3.get_unchecked(c) as usize);
            let l3 = _mm256_broadcastsi128_si256(_mm_load_si128(p3.low.as_ptr().cast()));
            let h3 = _mm256_broadcastsi128_si256(_mm_load_si128(p3.high.as_ptr().cast()));
            a3 = _mm256_xor_si256(
                a3,
                _mm256_xor_si256(_mm256_shuffle_epi8(l3, lo_a), _mm256_shuffle_epi8(h3, hi_a)),
            );
            b3 = _mm256_xor_si256(
                b3,
                _mm256_xor_si256(_mm256_shuffle_epi8(l3, lo_b), _mm256_shuffle_epi8(h3, hi_b)),
            );
        }
        _mm256_storeu_si256(d0.add(offset).cast(), a0);
        _mm256_storeu_si256(d0.add(offset + 32).cast(), b0);
        _mm256_storeu_si256(d1.add(offset).cast(), a1);
        _mm256_storeu_si256(d1.add(offset + 32).cast(), b1);
        _mm256_storeu_si256(d2.add(offset).cast(), a2);
        _mm256_storeu_si256(d2.add(offset + 32).cast(), b2);
        _mm256_storeu_si256(d3.add(offset).cast(), a3);
        _mm256_storeu_si256(d3.add(offset + 32).cast(), b3);
        offset += 64;
    }
    if offset + 32 <= len {
        let mut a0 = _mm256_setzero_si256();
        let mut a1 = _mm256_setzero_si256();
        let mut a2 = _mm256_setzero_si256();
        let mut a3 = _mm256_setzero_si256();
        for c in 0..cols {
            let input = _mm256_loadu_si256((*srcs.get_unchecked(c)).add(offset).cast());
            let lo = _mm256_and_si256(input, mask);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(input), mask);
            for (acc, w) in [(&mut a0, w0), (&mut a1, w1), (&mut a2, w2), (&mut a3, w3)] {
                let p = SIMD_TABLES.get_unchecked(*w.get_unchecked(c) as usize);
                let l = _mm256_broadcastsi128_si256(_mm_load_si128(p.low.as_ptr().cast()));
                let h = _mm256_broadcastsi128_si256(_mm_load_si128(p.high.as_ptr().cast()));
                *acc = _mm256_xor_si256(
                    *acc,
                    _mm256_xor_si256(_mm256_shuffle_epi8(l, lo), _mm256_shuffle_epi8(h, hi)),
                );
            }
        }
        _mm256_storeu_si256(d0.add(offset).cast(), a0);
        _mm256_storeu_si256(d1.add(offset).cast(), a1);
        _mm256_storeu_si256(d2.add(offset).cast(), a2);
        _mm256_storeu_si256(d3.add(offset).cast(), a3);
        offset += 32;
    }
    if offset + 16 <= len {
        let mask128 = _mm_set1_epi8(15);
        let mut a0 = _mm_setzero_si128();
        let mut a1 = _mm_setzero_si128();
        let mut a2 = _mm_setzero_si128();
        let mut a3 = _mm_setzero_si128();
        for c in 0..cols {
            let input = _mm_loadu_si128((*srcs.get_unchecked(c)).add(offset).cast());
            let lo = _mm_and_si128(input, mask128);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(input), mask128);
            for (acc, w) in [(&mut a0, w0), (&mut a1, w1), (&mut a2, w2), (&mut a3, w3)] {
                let p = SIMD_TABLES.get_unchecked(*w.get_unchecked(c) as usize);
                let l = _mm_load_si128(p.low.as_ptr().cast());
                let h = _mm_load_si128(p.high.as_ptr().cast());
                *acc = _mm_xor_si128(
                    *acc,
                    _mm_xor_si128(_mm_shuffle_epi8(l, lo), _mm_shuffle_epi8(h, hi)),
                );
            }
        }
        _mm_storeu_si128(d0.add(offset).cast(), a0);
        _mm_storeu_si128(d1.add(offset).cast(), a1);
        _mm_storeu_si128(d2.add(offset).cast(), a2);
        _mm_storeu_si128(d3.add(offset).cast(), a3);
        offset += 16;
    }
    offset
}

#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
#[target_feature(enable = "avx2")]
unsafe fn encode_2rows_avx2(
    d0: *mut u8,
    d1: *mut u8,
    srcs: &[*const u8],
    w0: &[u8],
    w1: &[u8],
    len: usize,
) -> usize {
    #[cfg(target_arch = "x86")]
    use core::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use core::arch::x86_64::*;
    let cols = srcs.len();
    let mask = _mm256_set1_epi8(15);
    let mut offset = 0;
    while offset + 64 <= len {
        let mut a0 = _mm256_setzero_si256();
        let mut b0 = _mm256_setzero_si256();
        let mut a1 = _mm256_setzero_si256();
        let mut b1 = _mm256_setzero_si256();
        for c in 0..cols {
            let s = (*srcs.get_unchecked(c)).add(offset);
            let in_a = _mm256_loadu_si256(s.cast());
            let in_b = _mm256_loadu_si256(s.add(32).cast());
            let lo_a = _mm256_and_si256(in_a, mask);
            let hi_a = _mm256_and_si256(_mm256_srli_epi16::<4>(in_a), mask);
            let lo_b = _mm256_and_si256(in_b, mask);
            let hi_b = _mm256_and_si256(_mm256_srli_epi16::<4>(in_b), mask);

            let p0 = SIMD_TABLES.get_unchecked(*w0.get_unchecked(c) as usize);
            let l0 = _mm256_broadcastsi128_si256(_mm_load_si128(p0.low.as_ptr().cast()));
            let h0 = _mm256_broadcastsi128_si256(_mm_load_si128(p0.high.as_ptr().cast()));
            a0 = _mm256_xor_si256(
                a0,
                _mm256_xor_si256(_mm256_shuffle_epi8(l0, lo_a), _mm256_shuffle_epi8(h0, hi_a)),
            );
            b0 = _mm256_xor_si256(
                b0,
                _mm256_xor_si256(_mm256_shuffle_epi8(l0, lo_b), _mm256_shuffle_epi8(h0, hi_b)),
            );

            let p1 = SIMD_TABLES.get_unchecked(*w1.get_unchecked(c) as usize);
            let l1 = _mm256_broadcastsi128_si256(_mm_load_si128(p1.low.as_ptr().cast()));
            let h1 = _mm256_broadcastsi128_si256(_mm_load_si128(p1.high.as_ptr().cast()));
            a1 = _mm256_xor_si256(
                a1,
                _mm256_xor_si256(_mm256_shuffle_epi8(l1, lo_a), _mm256_shuffle_epi8(h1, hi_a)),
            );
            b1 = _mm256_xor_si256(
                b1,
                _mm256_xor_si256(_mm256_shuffle_epi8(l1, lo_b), _mm256_shuffle_epi8(h1, hi_b)),
            );
        }
        _mm256_storeu_si256(d0.add(offset).cast(), a0);
        _mm256_storeu_si256(d0.add(offset + 32).cast(), b0);
        _mm256_storeu_si256(d1.add(offset).cast(), a1);
        _mm256_storeu_si256(d1.add(offset + 32).cast(), b1);
        offset += 64;
    }
    if offset + 32 <= len {
        let mut a0 = _mm256_setzero_si256();
        let mut a1 = _mm256_setzero_si256();
        for c in 0..cols {
            let input = _mm256_loadu_si256((*srcs.get_unchecked(c)).add(offset).cast());
            let lo = _mm256_and_si256(input, mask);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(input), mask);
            for (acc, w) in [(&mut a0, w0), (&mut a1, w1)] {
                let p = SIMD_TABLES.get_unchecked(*w.get_unchecked(c) as usize);
                let l = _mm256_broadcastsi128_si256(_mm_load_si128(p.low.as_ptr().cast()));
                let h = _mm256_broadcastsi128_si256(_mm_load_si128(p.high.as_ptr().cast()));
                *acc = _mm256_xor_si256(
                    *acc,
                    _mm256_xor_si256(_mm256_shuffle_epi8(l, lo), _mm256_shuffle_epi8(h, hi)),
                );
            }
        }
        _mm256_storeu_si256(d0.add(offset).cast(), a0);
        _mm256_storeu_si256(d1.add(offset).cast(), a1);
        offset += 32;
    }
    if offset + 16 <= len {
        let mask128 = _mm_set1_epi8(15);
        let mut a0 = _mm_setzero_si128();
        let mut a1 = _mm_setzero_si128();
        for c in 0..cols {
            let input = _mm_loadu_si128((*srcs.get_unchecked(c)).add(offset).cast());
            let lo = _mm_and_si128(input, mask128);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(input), mask128);
            for (acc, w) in [(&mut a0, w0), (&mut a1, w1)] {
                let p = SIMD_TABLES.get_unchecked(*w.get_unchecked(c) as usize);
                let l = _mm_load_si128(p.low.as_ptr().cast());
                let h = _mm_load_si128(p.high.as_ptr().cast());
                *acc = _mm_xor_si128(
                    *acc,
                    _mm_xor_si128(_mm_shuffle_epi8(l, lo), _mm_shuffle_epi8(h, hi)),
                );
            }
        }
        _mm_storeu_si128(d0.add(offset).cast(), a0);
        _mm_storeu_si128(d1.add(offset).cast(), a1);
        offset += 16;
    }
    offset
}

#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
#[target_feature(enable = "avx2")]
unsafe fn encode_1row_avx2(dst: *mut u8, srcs: &[*const u8], w: &[u8], len: usize) -> usize {
    #[cfg(target_arch = "x86")]
    use core::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use core::arch::x86_64::*;
    let cols = srcs.len();
    let mask = _mm256_set1_epi8(15);
    let mut offset = 0;
    while offset + 128 <= len {
        let mut a0 = _mm256_setzero_si256();
        let mut a1 = _mm256_setzero_si256();
        let mut a2 = _mm256_setzero_si256();
        let mut a3 = _mm256_setzero_si256();
        for c in 0..cols {
            let p = SIMD_TABLES.get_unchecked(*w.get_unchecked(c) as usize);
            let l = _mm256_broadcastsi128_si256(_mm_load_si128(p.low.as_ptr().cast()));
            let h = _mm256_broadcastsi128_si256(_mm_load_si128(p.high.as_ptr().cast()));
            let s = (*srcs.get_unchecked(c)).add(offset);
            let i0 = _mm256_loadu_si256(s.cast());
            let i1 = _mm256_loadu_si256(s.add(32).cast());
            let i2 = _mm256_loadu_si256(s.add(64).cast());
            let i3 = _mm256_loadu_si256(s.add(96).cast());
            a0 = _mm256_xor_si256(
                a0,
                _mm256_xor_si256(
                    _mm256_shuffle_epi8(l, _mm256_and_si256(i0, mask)),
                    _mm256_shuffle_epi8(h, _mm256_and_si256(_mm256_srli_epi16::<4>(i0), mask)),
                ),
            );
            a1 = _mm256_xor_si256(
                a1,
                _mm256_xor_si256(
                    _mm256_shuffle_epi8(l, _mm256_and_si256(i1, mask)),
                    _mm256_shuffle_epi8(h, _mm256_and_si256(_mm256_srli_epi16::<4>(i1), mask)),
                ),
            );
            a2 = _mm256_xor_si256(
                a2,
                _mm256_xor_si256(
                    _mm256_shuffle_epi8(l, _mm256_and_si256(i2, mask)),
                    _mm256_shuffle_epi8(h, _mm256_and_si256(_mm256_srli_epi16::<4>(i2), mask)),
                ),
            );
            a3 = _mm256_xor_si256(
                a3,
                _mm256_xor_si256(
                    _mm256_shuffle_epi8(l, _mm256_and_si256(i3, mask)),
                    _mm256_shuffle_epi8(h, _mm256_and_si256(_mm256_srli_epi16::<4>(i3), mask)),
                ),
            );
        }
        _mm256_storeu_si256(dst.add(offset).cast(), a0);
        _mm256_storeu_si256(dst.add(offset + 32).cast(), a1);
        _mm256_storeu_si256(dst.add(offset + 64).cast(), a2);
        _mm256_storeu_si256(dst.add(offset + 96).cast(), a3);
        offset += 128;
    }
    while offset + 32 <= len {
        let mut a0 = _mm256_setzero_si256();
        for c in 0..cols {
            let p = SIMD_TABLES.get_unchecked(*w.get_unchecked(c) as usize);
            let l = _mm256_broadcastsi128_si256(_mm_load_si128(p.low.as_ptr().cast()));
            let h = _mm256_broadcastsi128_si256(_mm_load_si128(p.high.as_ptr().cast()));
            let i0 = _mm256_loadu_si256((*srcs.get_unchecked(c)).add(offset).cast());
            a0 = _mm256_xor_si256(
                a0,
                _mm256_xor_si256(
                    _mm256_shuffle_epi8(l, _mm256_and_si256(i0, mask)),
                    _mm256_shuffle_epi8(h, _mm256_and_si256(_mm256_srli_epi16::<4>(i0), mask)),
                ),
            );
        }
        _mm256_storeu_si256(dst.add(offset).cast(), a0);
        offset += 32;
    }
    if offset + 16 <= len {
        let mask128 = _mm_set1_epi8(15);
        let mut a0 = _mm_setzero_si128();
        for c in 0..cols {
            let p = SIMD_TABLES.get_unchecked(*w.get_unchecked(c) as usize);
            let l = _mm_load_si128(p.low.as_ptr().cast());
            let h = _mm_load_si128(p.high.as_ptr().cast());
            let i0 = _mm_loadu_si128((*srcs.get_unchecked(c)).add(offset).cast());
            a0 = _mm_xor_si128(
                a0,
                _mm_xor_si128(
                    _mm_shuffle_epi8(l, _mm_and_si128(i0, mask128)),
                    _mm_shuffle_epi8(h, _mm_and_si128(_mm_srli_epi16::<4>(i0), mask128)),
                ),
            );
        }
        _mm_storeu_si128(dst.add(offset).cast(), a0);
        offset += 16;
    }
    offset
}

#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
#[target_feature(enable = "ssse3")]
unsafe fn encode_1row_ssse3(dst: *mut u8, srcs: &[*const u8], w: &[u8], len: usize) -> usize {
    #[cfg(target_arch = "x86")]
    use core::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    use core::arch::x86_64::*;
    let cols = srcs.len();
    let mask = _mm_set1_epi8(15);
    let mut offset = 0;
    while offset + 16 <= len {
        let mut acc = _mm_setzero_si128();
        for c in 0..cols {
            let p = SIMD_TABLES.get_unchecked(*w.get_unchecked(c) as usize);
            let l = _mm_load_si128(p.low.as_ptr().cast());
            let h = _mm_load_si128(p.high.as_ptr().cast());
            let input = _mm_loadu_si128((*srcs.get_unchecked(c)).add(offset).cast());
            acc = _mm_xor_si128(
                acc,
                _mm_xor_si128(
                    _mm_shuffle_epi8(l, _mm_and_si128(input, mask)),
                    _mm_shuffle_epi8(h, _mm_and_si128(_mm_srli_epi16::<4>(input), mask)),
                ),
            );
        }
        _mm_storeu_si128(dst.add(offset).cast(), acc);
        offset += 16;
    }
    offset
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
unsafe fn encode_rows_neon(
    dsts: &[*mut u8],
    srcs: &[*const u8],
    weights: &[u8],
    stride: usize,
    len: usize,
) -> usize {
    use core::arch::aarch64::*;
    let rows = dsts.len();
    let cols = srcs.len();
    let mask = vdupq_n_u8(15);
    let end = len & !15;
    let mut r = 0;
    while r + 4 <= rows {
        let w0 = &weights[r * stride..r * stride + cols];
        let w1 = &weights[(r + 1) * stride..(r + 1) * stride + cols];
        let w2 = &weights[(r + 2) * stride..(r + 2) * stride + cols];
        let w3 = &weights[(r + 3) * stride..(r + 3) * stride + cols];
        for offset in (0..end).step_by(16) {
            let mut a0 = vdupq_n_u8(0);
            let mut a1 = vdupq_n_u8(0);
            let mut a2 = vdupq_n_u8(0);
            let mut a3 = vdupq_n_u8(0);
            for c in 0..cols {
                let input = vld1q_u8((*srcs.get_unchecked(c)).add(offset));
                let lo = vandq_u8(input, mask);
                let hi = vshrq_n_u8::<4>(input);
                for (acc, w) in [(&mut a0, w0), (&mut a1, w1), (&mut a2, w2), (&mut a3, w3)] {
                    let p = SIMD_TABLES.get_unchecked(*w.get_unchecked(c) as usize);
                    let l = vld1q_u8(p.low.as_ptr());
                    let h = vld1q_u8(p.high.as_ptr());
                    *acc = veorq_u8(*acc, veorq_u8(vqtbl1q_u8(l, lo), vqtbl1q_u8(h, hi)));
                }
            }
            vst1q_u8(dsts[r].add(offset), a0);
            vst1q_u8(dsts[r + 1].add(offset), a1);
            vst1q_u8(dsts[r + 2].add(offset), a2);
            vst1q_u8(dsts[r + 3].add(offset), a3);
        }
        r += 4;
    }
    while r < rows {
        let w = &weights[r * stride..r * stride + cols];
        for offset in (0..end).step_by(16) {
            let mut acc = vdupq_n_u8(0);
            for c in 0..cols {
                let input = vld1q_u8((*srcs.get_unchecked(c)).add(offset));
                let lo = vandq_u8(input, mask);
                let hi = vshrq_n_u8::<4>(input);
                let p = SIMD_TABLES.get_unchecked(*w.get_unchecked(c) as usize);
                let l = vld1q_u8(p.low.as_ptr());
                let h = vld1q_u8(p.high.as_ptr());
                acc = veorq_u8(acc, veorq_u8(vqtbl1q_u8(l, lo), vqtbl1q_u8(h, hi)));
            }
            vst1q_u8(dsts[r].add(offset), acc);
        }
        r += 1;
    }
    end
}

/// Computes `dsts[r][0..len] = XOR_{c=0..srcs.len()} GF_MUL(weights[r * stride + c], srcs[c][0..len])`
/// across multiple output rows simultaneously, keeping accumulators in SIMD registers.
pub(super) unsafe fn encode_rows(
    dsts: &[*mut u8],
    srcs: &[*const u8],
    weights: &[u8],
    stride: usize,
    len: usize,
) {
    let rows = dsts.len();
    let cols = srcs.len();
    if rows == 0 || cols == 0 || len == 0 {
        return;
    }
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    let start = if len >= 16 && std::is_x86_feature_detected!("avx2") {
        let mut r = 0;
        let mut done = 0;
        #[cfg(target_arch = "x86_64")]
        while r + 4 <= rows {
            done = encode_4rows_avx2(
                dsts[r],
                dsts[r + 1],
                dsts[r + 2],
                dsts[r + 3],
                srcs,
                &weights[r * stride..r * stride + cols],
                &weights[(r + 1) * stride..(r + 1) * stride + cols],
                &weights[(r + 2) * stride..(r + 2) * stride + cols],
                &weights[(r + 3) * stride..(r + 3) * stride + cols],
                len,
            );
            r += 4;
        }
        while r + 2 <= rows {
            done = encode_2rows_avx2(
                dsts[r],
                dsts[r + 1],
                srcs,
                &weights[r * stride..r * stride + cols],
                &weights[(r + 1) * stride..(r + 1) * stride + cols],
                len,
            );
            r += 2;
        }
        while r < rows {
            done = encode_1row_avx2(dsts[r], srcs, &weights[r * stride..r * stride + cols], len);
            r += 1;
        }
        done
    } else if len >= 16 && std::is_x86_feature_detected!("ssse3") {
        let mut done = 0;
        for (r, &dst) in dsts.iter().enumerate() {
            done = encode_1row_ssse3(dst, srcs, &weights[r * stride..r * stride + cols], len);
        }
        done
    } else {
        0
    };
    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    let start = if len >= 16 {
        encode_rows_neon(dsts, srcs, weights, stride, len)
    } else {
        0
    };
    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "x86",
        all(target_arch = "aarch64", target_feature = "neon")
    )))]
    let start = 0;

    if start < len {
        for (r, &dst) in dsts.iter().enumerate() {
            let w = &weights[r * stride..r * stride + cols];
            for i in start..len {
                let mut acc = 0u8;
                for c in 0..cols {
                    acc ^= MUL[*w.get_unchecked(c) as usize][*(*srcs.get_unchecked(c)).add(i) as usize];
                }
                *dst.add(i) = acc;
            }
        }
    }
}

#[test]
fn scalar_equivalence_for_all_factors_and_unaligned_tails() {
    let input: Vec<_> = (0..1450).map(|i| (i * 37) as u8).collect();
    for k in 0..=255u8 {
        for len in [
            1, 15, 16, 17, 31, 32, 33, 255, 256, 269, 511, 512, 513, 1408, 1439,
        ] {
            let mut dst = vec![0xa5; len + 7];
            unsafe {
                combine::<true>(dst.as_mut_ptr().add(3), input.as_ptr().add(1), len, k);
            }
            for i in 0..len {
                assert_eq!(dst[3 + i], 0xa5 ^ MUL[k as usize][input[i + 1] as usize]);
            }
            let original = dst.clone();
            let data = unsafe { dst.as_mut_ptr().add(3) };
            unsafe {
                combine::<false>(data, data, len, k);
            }
            for i in 0..len {
                assert_eq!(dst[3 + i], MUL[k as usize][original[3 + i] as usize]);
            }
            assert_eq!(&dst[..3], &[0xa5; 3]);
            assert_eq!(&dst[len + 3..], &[0xa5; 4]);
        }
    }
}
