use aes_gcm::{
    aead::{generic_array::ArrayLength, AeadInPlace, KeyInit},
    aes::{
        self,
        cipher::{
            block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, InnerIvInit,
        },
    },
    Aes128Gcm, AesGcm, Nonce, Tag,
};
use std::{cell::RefCell, ptr, slice};

struct CachedControlCipher {
    key: [u8; 16],
    cipher: Aes128Gcm,
}

impl Drop for CachedControlCipher {
    fn drop(&mut self) {
        for byte in &mut self.key {
            unsafe { ptr::write_volatile(byte, 0) };
        }
    }
}

struct CachedOpusCiphers {
    key: [u8; 16],
    enc: aes::Aes128Enc,
    dec: aes::Aes128Dec,
}

impl Drop for CachedOpusCiphers {
    fn drop(&mut self) {
        for byte in &mut self.key {
            unsafe { ptr::write_volatile(byte, 0) };
        }
    }
}

thread_local! {
    static CONTROL_GCM_CACHE: RefCell<Option<CachedControlCipher>> = const { RefCell::new(None) };
    static OPUS_CBC_CACHE: RefCell<Option<CachedOpusCiphers>> = const { RefCell::new(None) };
}

fn ct_eq_16(a: &[u8; 16], b: &[u8; 16]) -> bool {
    let mut diff = 0u8;
    for i in 0..16 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// The outer four bytes count only the following sequence, tag and ciphertext.
pub(crate) fn control(key: &[u8], host: bool, encrypt: bool, seq: u32, wire: &mut [u8]) -> bool {
    control_packet(key, true, host, encrypt, seq, wire)
}

fn crypt_control_modern(
    key: &[u8],
    nonce: &Nonce<aes_gcm::aead::consts::U12>,
    body: &mut [u8],
    tag: &mut [u8],
    encrypt: bool,
) -> bool {
    let Ok(key_arr) = <&[u8; 16]>::try_from(key) else {
        return false;
    };
    CONTROL_GCM_CACHE.with(|slot| {
        let mut borrow = slot.borrow_mut();
        let needs_init = match borrow.as_ref() {
            Some(cached) => !ct_eq_16(&cached.key, key_arr),
            None => true,
        };
        if needs_init {
            let Ok(cipher) = Aes128Gcm::new_from_slice(key_arr) else {
                return false;
            };
            *borrow = Some(CachedControlCipher {
                key: *key_arr,
                cipher,
            });
        }
        let aes = &borrow.as_ref().unwrap().cipher;
        if encrypt {
            let Ok(result) = aes.encrypt_in_place_detached(nonce, b"", body) else {
                return false;
            };
            tag.copy_from_slice(&result);
            true
        } else {
            aes.decrypt_in_place_detached(nonce, b"", body, Tag::from_slice(tag))
                .is_ok()
        }
    })
}

fn crypt_control<N: ArrayLength<u8>>(
    key: &[u8],
    nonce: &Nonce<N>,
    body: &mut [u8],
    tag: &mut [u8],
    encrypt: bool,
) -> bool {
    let Ok(aes) = AesGcm::<aes::Aes128, N>::new_from_slice(key) else {
        return false;
    };
    if encrypt {
        let Ok(result) = aes.encrypt_in_place_detached(nonce, b"", body) else {
            return false;
        };
        tag.copy_from_slice(&result);
        true
    } else {
        aes.decrypt_in_place_detached(nonce, b"", body, Tag::from_slice(tag))
            .is_ok()
    }
}

pub fn control_packet(
    key: &[u8],
    modern: bool,
    host: bool,
    encrypt: bool,
    seq: u32,
    wire: &mut [u8],
) -> bool {
    if !(28..=65539).contains(&wire.len()) {
        return false;
    }
    let length = (wire.len() - 4) as u16;
    let (hdr, body) = wire.split_at_mut(24);
    let seq = if encrypt {
        seq
    } else {
        if hdr[..2] != 1u16.to_le_bytes() || hdr[2..4] != length.to_le_bytes() {
            return false;
        }
        u32::from_le_bytes(hdr[4..8].try_into().unwrap())
    };
    let valid_payload =
        |body: &[u8]| u16::from_le_bytes([body[2], body[3]]) as usize == body.len() - 4;
    if encrypt && !valid_payload(body) {
        return false;
    }
    let sealed = if modern {
        let mut nonce = [0; 12];
        nonce[..4].copy_from_slice(&seq.to_le_bytes());
        nonce[10] = if host { b'H' } else { b'C' };
        nonce[11] = b'C';
        crypt_control_modern(key, (&nonce).into(), body, &mut hdr[8..], encrypt)
    } else {
        let mut nonce = [0; 16];
        nonce[0] = seq as u8;
        crypt_control(key, (&nonce).into(), body, &mut hdr[8..], encrypt)
    };
    if !sealed {
        return false;
    }
    if encrypt {
        hdr[..2].copy_from_slice(&1u16.to_le_bytes());
        hdr[2..4].copy_from_slice(&length.to_le_bytes());
        hdr[4..8].copy_from_slice(&seq.to_le_bytes());
    }
    encrypt || valid_payload(body)
}

#[no_mangle]
pub unsafe extern "C" fn pl_control_record(
    key: *const u8,
    len: usize,
    host: bool,
    encrypt: bool,
    seq: u32,
    record: *mut u8,
    size: usize,
) -> bool {
    if key.is_null() || len != 16 || record.is_null() || size > 65539 {
        return false;
    }
    control(
        slice::from_raw_parts(key, len),
        host,
        encrypt,
        seq,
        slice::from_raw_parts_mut(record, size),
    )
}

#[no_mangle]
pub unsafe extern "C" fn pl_opus_crypt(
    key: *const u8,
    keylen: usize,
    iv: *const u8,
    encrypt: bool,
    input: *const u8,
    length: usize,
    output: *mut u8,
    cap: usize,
) -> i32 {
    if key.is_null()
        || keylen != 16
        || iv.is_null()
        || input.is_null()
        || output.is_null()
        || length == 0
        || length > 65535
    {
        return -1;
    }
    let needed = if encrypt {
        length / 16 * 16 + 16
    } else {
        length
    };
    if cap < needed || (!encrypt && length % 16 != 0) {
        return -1;
    }
    let key = &*key.cast::<[u8; 16]>();
    let iv = &*iv.cast::<[u8; 16]>();
    let disjoint = (input as usize).abs_diff(output as usize) >= needed;

    OPUS_CBC_CACHE.with(|slot| {
        let mut borrow = slot.borrow_mut();
        let needs_init = match borrow.as_ref() {
            Some(cached) => !ct_eq_16(&cached.key, key),
            None => true,
        };
        if needs_init {
            use aes_gcm::aes::cipher::KeyInit as _;
            *borrow = Some(CachedOpusCiphers {
                key: *key,
                enc: aes::Aes128Enc::new(key.into()),
                dec: aes::Aes128Dec::new(key.into()),
            });
        }
        let cached = borrow.as_ref().unwrap();
        if disjoint {
            let src = slice::from_raw_parts(input, length);
            let dst = slice::from_raw_parts_mut(output, needed);
            if encrypt {
                cbc::Encryptor::<aes::Aes128Enc>::inner_iv_init(cached.enc.clone(), iv.into())
                    .encrypt_padded_b2b_mut::<Pkcs7>(src, dst)
                    .map_or(-1, |x| x.len() as i32)
            } else {
                cbc::Decryptor::<aes::Aes128Dec>::inner_iv_init(cached.dec.clone(), iv.into())
                    .decrypt_padded_b2b_mut::<Pkcs7>(src, dst)
                    .map_or(-1, |x| x.len() as i32)
            }
        } else {
            ptr::copy(input, output, length);
            let buf = slice::from_raw_parts_mut(output, needed);
            if encrypt {
                cbc::Encryptor::<aes::Aes128Enc>::inner_iv_init(cached.enc.clone(), iv.into())
                    .encrypt_padded_mut::<Pkcs7>(buf, length)
                    .map_or(-1, |x| x.len() as i32)
            } else {
                cbc::Decryptor::<aes::Aes128Dec>::inner_iv_init(cached.dec.clone(), iv.into())
                    .decrypt_padded_mut::<Pkcs7>(buf)
                    .map_or(-1, |x| x.len() as i32)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_direction_and_nested_payload_length() {
        let mut wire = vec![0; 24];
        wire.extend_from_slice(&[0, 2, 2, 0, 4, 0]);
        assert!(control(&[0x65; 16], false, true, 0, &mut wire));
        assert!(!control(&[0x65; 16], true, false, 0, &mut wire));
        let mut truncated = wire.clone();
        truncated.pop();
        assert!(!control(&[0x65; 16], false, false, 0, &mut truncated));
        assert!(control(&[0x65; 16], false, false, 0, &mut wire));
        assert_eq!(&wire[24..], &[0, 2, 2, 0, 4, 0]);
        wire[26] = 4;
        assert!(!control(&[0x65; 16], true, true, 2, &mut wire));

        // Key rotation invalidates cached GCM state cleanly.
        let mut wire2 = vec![0; 24];
        wire2.extend_from_slice(&[0, 2, 2, 0, 7, 9]);
        assert!(control(&[0x99; 16], false, true, 1, &mut wire2));
        assert!(!control(&[0x65; 16], false, false, 1, &mut wire2));
        assert!(control(&[0x99; 16], false, false, 1, &mut wire2));
        assert_eq!(&wire2[24..], &[0, 2, 2, 0, 7, 9]);
    }
    #[test]
    fn opus_cbc_checks_padding_and_output_capacity() {
        let key = [0x03; 16];
        let iv = [0x08; 16];
        let mut buf = [0x41; 64];
        let mut dst = [0u8; 64];
        for n in [1, 15, 16, 17, 31, 32] {
            let len = unsafe {
                pl_opus_crypt(
                    key.as_ptr(),
                    16,
                    iv.as_ptr(),
                    true,
                    buf.as_ptr(),
                    n,
                    dst.as_mut_ptr(),
                    64,
                )
            };
            assert_eq!(len as usize, n / 16 * 16 + 16);
            let clear = unsafe {
                pl_opus_crypt(
                    key.as_ptr(),
                    16,
                    iv.as_ptr(),
                    false,
                    dst.as_ptr(),
                    len as usize,
                    buf.as_mut_ptr(),
                    64,
                )
            };
            assert_eq!(clear, n as i32);
            assert_eq!(&buf[..n], &[0x41; 64][..n]);
            // Also verify overlapping in-place encryption & decryption.
            let mut inplace = [0x41; 64];
            let enc_in = unsafe {
                pl_opus_crypt(
                    key.as_ptr(),
                    16,
                    iv.as_ptr(),
                    true,
                    inplace.as_ptr(),
                    n,
                    inplace.as_mut_ptr(),
                    64,
                )
            };
            assert_eq!(enc_in, len);
            assert_eq!(&inplace[..len as usize], &dst[..len as usize]);
            let dec_in = unsafe {
                pl_opus_crypt(
                    key.as_ptr(),
                    16,
                    iv.as_ptr(),
                    false,
                    inplace.as_ptr(),
                    len as usize,
                    inplace.as_mut_ptr(),
                    64,
                )
            };
            assert_eq!(dec_in, n as i32);
            assert_eq!(&inplace[..n], &[0x41; 64][..n]);
            buf.fill(0x41);
        }
        assert_eq!(
            unsafe {
                pl_opus_crypt(
                    key.as_ptr(),
                    16,
                    iv.as_ptr(),
                    true,
                    buf.as_ptr(),
                    16,
                    dst.as_mut_ptr(),
                    16,
                )
            },
            -1
        );
    }
}
