use core::{ffi::c_void, ptr};

// Ten wire bits encode the source shard count. Even 255% parity fits 4096 slots.
#[repr(C)]
pub struct Block {
    seen: [u64; 64],
    entries: [*mut c_void; 1024],
    base: u16,
    highest: u16,
    fast: bool,
}

#[no_mangle]
pub unsafe extern "C" fn pl_block_reset(block: &mut Block, base: u16) {
    block.seen.fill(0);
    block.base = base;
    block.highest = 0;
    block.fast = true;
    // Only marked slots may be read. The packet list owns the entries.
}

// 0 = reject, 1 = accept, 2 = accept after a higher sequence number.
#[no_mangle]
pub extern "C" fn pl_block_accept(block: &mut Block, sequence: u16, next: &mut u32,
                                   data_count: u32, total: u32, entry: *mut c_void) -> u8 {
    let offset = sequence.wrapping_sub(block.base);
    if offset as u32 >= total || offset >= 4096 || data_count > 1023 || entry.is_null() {
        return 0;
    }
    let word = &mut block.seen[offset as usize / 64];
    let mask = 1u64 << (offset % 64);
    if *word & mask != 0 {
        return 0;
    }
    *word |= mask;
    if let Some(slot) = block.entries.get_mut(offset as usize) {
        *slot = if u32::from(offset) < data_count { entry } else { ptr::null_mut() };
    }
    let late = offset < block.highest;
    block.highest = block.highest.max(offset);
    if block.fast && sequence as u32 == *next {
        *next = sequence.wrapping_add(1) as u32;
    } else {
        block.fast = false;
    }
    if late { 2 } else { 1 }
}

#[no_mangle]
pub extern "C" fn pl_block_entry(block: &Block, offset: u32) -> *mut c_void {
    if offset >= 1023 || block.seen[offset as usize / 64] & (1 << (offset % 64)) == 0 {
        return ptr::null_mut();
    }
    block.entries[offset as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_sequence_and_indexes_recovered_shards_in_data_order() {
        let mut block = Block {
            seen: [0; 64],
            entries: [ptr::null_mut(); 1024],
            base: 0,
            highest: 0,
            fast: false,
        };
        let mut next = u32::from(u16::MAX - 1);
        let mut data = [0u8; 4];
        let [first, second, third, parity] = data.each_mut().map(|byte| {
            ptr::from_mut(byte).cast::<c_void>()
        });
        unsafe { pl_block_reset(&mut block, next as u16) };
        assert_eq!(pl_block_accept(&mut block, 65534, &mut next, 3, 4, first), 1);
        assert_eq!(next, 65535);
        assert_eq!(pl_block_accept(&mut block, 1, &mut next, 3, 4, parity), 1);
        assert_eq!(pl_block_accept(&mut block, 0, &mut next, 3, 4, third), 2);
        assert_eq!(pl_block_accept(&mut block, 65535, &mut next, 3, 4, second), 2);
        assert_eq!(pl_block_accept(&mut block, 0, &mut next, 3, 4, third), 0);
        assert_eq!(pl_block_accept(&mut block, 2, &mut next, 3, 4, parity), 0);
        assert_eq!(next, 65535);
        assert_eq!([0, 1, 2].map(|offset| pl_block_entry(&block, offset)), [first, second, third]);
        assert!(pl_block_entry(&block, 3).is_null());

        unsafe { pl_block_reset(&mut block, 90) };
        next = 90;
        assert!(pl_block_entry(&block, 1).is_null());
        assert_eq!(pl_block_accept(&mut block, 91, &mut next, 1, 2, parity), 1);
        assert!(pl_block_entry(&block, 1).is_null());
    }
}
