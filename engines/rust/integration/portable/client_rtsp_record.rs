use crate::rtsp_record::{self, OpenError, HEADER};
use std::{ffi::c_void, ptr, slice};

type Allocate = unsafe extern "C" fn(usize) -> *mut c_void;
type Free = unsafe extern "C" fn(*mut c_void);

/// The key and plaintext must be readable for their respective lengths.
/// The allocator must return distinct writable storage compatible with `free`.
#[no_mangle]
pub unsafe extern "C" fn pl_client_rtsp_seal(
    key: *const u8,
    key_len: usize,
    sequence: &mut u32,
    plaintext: *const u8,
    plaintext_len: i32,
    sealed_len: &mut i32,
    allocate: Allocate,
    free: Free,
) -> *mut u8 {
    if key.is_null()
        || key_len != 16
        || plaintext.is_null()
        || plaintext_len <= 0
        || plaintext_len > i32::MAX - HEADER as i32
    {
        return ptr::null_mut();
    }
    let Some(next) = sequence.checked_add(1) else {
        return ptr::null_mut();
    };
    let length = HEADER + plaintext_len as usize;
    let record = allocate(length).cast::<u8>();
    if record.is_null() {
        return record;
    }
    *sequence = next;
    ptr::write_bytes(record, 0, HEADER);
    ptr::copy_nonoverlapping(plaintext, record.add(HEADER), plaintext_len as usize);
    let key = slice::from_raw_parts(key, key_len);
    let bytes = slice::from_raw_parts_mut(record, length);
    if rtsp_record::seal(key, false, next, bytes) {
        *sealed_len = length as i32;
        record
    } else {
        free(record.cast());
        ptr::null_mut()
    }
}

/// The key must be readable and the record writable for their given lengths.
/// Success returns the offset of the decrypted payload in the same buffer.
#[no_mangle]
pub unsafe extern "C" fn pl_client_rtsp_open(
    key: *const u8,
    key_len: usize,
    record: *mut u8,
    len: i32,
) -> i32 {
    if record.is_null() || len <= HEADER as i32 {
        return -1;
    }
    if key.is_null() || key_len != 16 {
        return -5;
    }
    let key = slice::from_raw_parts(key, key_len);
    let record = slice::from_raw_parts_mut(record, len as usize);
    match rtsp_record::open_checked(key, true, record) {
        Ok(()) => HEADER as i32,
        Err(OpenError::ShortHeader) => -1,
        Err(OpenError::Unencrypted) => -2,
        Err(OpenError::Partial) => -3,
        Err(OpenError::Excess) => -4,
        Err(OpenError::Authentication) => -5,
    }
}
