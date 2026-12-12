use std::{io, ptr};
use windows_sys::Win32::{
    NetworkManagement::IpHelper::{
        FreeMibTable, GetUnicastIpAddressTable, MIB_UNICASTIPADDRESS_ROW,
        MIB_UNICASTIPADDRESS_TABLE,
    },
    Networking::WinSock::ADDRESS_FAMILY,
};

pub fn unicast_rows(family: ADDRESS_FAMILY) -> io::Result<Vec<MIB_UNICASTIPADDRESS_ROW>> {
    let mut raw = ptr::null_mut();
    let status = unsafe { GetUnicastIpAddressTable(family, &mut raw) };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    if raw.is_null() {
        return Ok(Vec::new());
    }
    struct Table(*mut MIB_UNICASTIPADDRESS_TABLE);
    impl Drop for Table {
        fn drop(&mut self) {
            unsafe { FreeMibTable(self.0.cast()) };
        }
    }
    let table = Table(raw);
    // Windows owns the table and supplies an inline buffer of NumEntries rows.
    let rows = unsafe {
        std::slice::from_raw_parts(
            ptr::addr_of!((*table.0).Table).cast::<MIB_UNICASTIPADDRESS_ROW>(),
            (*table.0).NumEntries as usize,
        )
    };
    Ok(rows.to_vec())
}
