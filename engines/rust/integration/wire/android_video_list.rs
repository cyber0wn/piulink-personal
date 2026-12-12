//! Intrusive Android RTP packet lists. The native allocation embeds each entry.

use crate::{
    block::{pl_block_entry, Block},
    frame::{List, EMPTY},
};
use core::{ffi::c_void, ptr};

// Mirrors RTPV_QUEUE_ENTRY. Packet bytes and their allocation stay with Moonlight.
#[repr(C)]
pub struct Entry {
    next: *mut Entry,
    prev: *mut Entry,
    packet: *mut c_void,
    receive_time_ms: u64,
    presentation_time_ms: u32,
    length: i32,
    is_parity: bool,
}

type Release = unsafe extern "C" fn(*mut c_void);
type Deliver = unsafe extern "C" fn(*mut Entry);

impl List {
    unsafe fn push_video_entry(&mut self, entry: *mut Entry) {
        debug_assert!(!entry.is_null());
        debug_assert!((*entry).prev.is_null() && (*entry).next.is_null());
        let previous = self.tail.cast::<Entry>();
        if previous.is_null() {
            debug_assert!(self.head.is_null() && self.count == 0);
            self.head = entry.cast();
        } else {
            debug_assert!(!self.head.is_null() && self.count != 0);
            debug_assert!((*previous).next.is_null());
            (*entry).prev = previous;
            (*previous).next = entry;
        }
        self.tail = entry.cast();
        self.count += 1;
    }

    unsafe fn detach_video_entry(&mut self, entry: *mut Entry) {
        debug_assert!(!entry.is_null());
        debug_assert!(self.count != 0 && !self.head.is_null() && !self.tail.is_null());
        let next = (*entry).next;
        let previous = (*entry).prev;
        if previous.is_null() {
            debug_assert_eq!(self.head.cast::<Entry>(), entry);
            self.head = next.cast();
        } else {
            debug_assert_eq!((*previous).next, entry);
            (*previous).next = next;
        }
        if next.is_null() {
            debug_assert_eq!(self.tail.cast::<Entry>(), entry);
            self.tail = previous.cast();
        } else {
            debug_assert_eq!((*next).prev, entry);
            (*next).prev = previous;
        }
        (*entry).next = ptr::null_mut();
        (*entry).prev = ptr::null_mut();
        self.count -= 1;
    }
}

// The receiver thread owns the list and an admitted, unlinked entry.
#[no_mangle]
pub unsafe extern "C" fn pl_android_video_list_push(list: &mut List, entry: *mut Entry) {
    list.push_video_entry(entry);
}

#[no_mangle]
pub unsafe extern "C" fn pl_android_video_list_purge(list: &mut List, release: Release) {
    while !list.head.is_null() {
        let entry = list.head.cast::<Entry>();
        list.head = (*entry).next.cast();
        release((*entry).packet);
    }
    *list = EMPTY;
}

#[no_mangle]
pub unsafe extern "C" fn pl_android_video_list_deliver(list: &mut List, deliver: Deliver) {
    while !list.head.is_null() {
        let entry = list.head.cast::<Entry>();
        list.detach_video_entry(entry);
        // The depacketizer can reuse the entry's storage or free its packet.
        deliver(entry);
    }
}

// The accepted shard index borrows packet entries still owned by pending.
// Move only data shards, then release any remaining parity packets.
#[no_mangle]
pub unsafe extern "C" fn pl_android_video_stage_block(
    block: &Block,
    pending: &mut List,
    completed: &mut List,
    data_count: u32,
    receive_time_ms: u64,
    release: Release,
) {
    for index in 0..data_count {
        let entry = pl_block_entry(block, index).cast::<Entry>();
        if entry.is_null() {
            continue;
        }
        pending.detach_video_entry(entry);
        (*entry).receive_time_ms = receive_time_ms;
        completed.push_video_entry(entry);
    }
    pl_android_video_list_purge(pending, release);
}
