//! Pure-Rust self-signed GameStream client identity (RSA-2048 + X.509v3 PEM + PKCS#8 DER).
//! Replaces legacy OpenSSL FFI across Android and portable targets.

use std::ffi::{c_char, CStr};

use piulink_client_core::generate_client_identity_asn1_utc;

const IDENTITY_CAPACITY: usize = 4096;

#[repr(C)]
pub struct IdentityBytes {
    pub pem: [u8; IDENTITY_CAPACITY],
    pub pkcs8: [u8; IDENTITY_CAPACITY],
    pub pem_len: usize,
    pub pkcs8_len: usize,
}

/// # Safety
/// Dates are NUL-terminated ASN.1 UTC time strings (`yyyyMMddHHmmssZ` or `yyMMddHHmmssZ`).
/// The caller supplies a live, initialized output struct and erases its private key after consuming it.
#[no_mangle]
pub unsafe extern "C" fn pl_android_generate_client_identity(
    not_before: *const c_char,
    not_after: *const c_char,
    output: *mut IdentityBytes,
) -> bool {
    let Some(output) = output.as_mut() else {
        return false;
    };
    output.pem_len = 0;
    output.pkcs8_len = 0;
    if not_before.is_null() || not_after.is_null() {
        return false;
    }
    let Ok(start) = CStr::from_ptr(not_before).to_str() else {
        return false;
    };
    let Ok(end) = CStr::from_ptr(not_after).to_str() else {
        return false;
    };
    let Ok(generated) = generate_client_identity_asn1_utc(start, end) else {
        return false;
    };
    if generated.cert_pem.is_empty()
        || generated.cert_pem.len() > output.pem.len()
        || generated.pkcs8_der.is_empty()
        || generated.pkcs8_der.len() > output.pkcs8.len()
    {
        return false;
    }
    output.pem[..generated.cert_pem.len()].copy_from_slice(&generated.cert_pem);
    output.pkcs8[..generated.pkcs8_der.len()].copy_from_slice(&generated.pkcs8_der);
    output.pem_len = generated.cert_pem.len();
    output.pkcs8_len = generated.pkcs8_der.len();
    true
}
