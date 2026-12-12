use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
};

use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
    FILE_RENAME_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FileRenameInfo,
    GetFileInformationByHandle, SetFileInformationByHandle,
};

const STATE: &str = "display_device.state";

// The legacy persistence leaf is a recovery artifact. Move it out of the active
// location atomically while retaining its bytes for recovery.
pub fn reset(profile: &Path) -> io::Result<()> {
    let profile = profile.canonicalize()?;
    let root = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&profile)?;
    if file_information(&root)?.dwFileAttributes
        & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
        != FILE_ATTRIBUTE_DIRECTORY
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid display profile",
        ));
    }

    let state = match OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(profile.join(STATE))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let info = file_information(&state)?;
    if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
        || info.nNumberOfLinks != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsafe display persistence file",
        ));
    }
    let name = format!("{STATE}.retired-{}", uuid::Uuid::new_v4().simple());
    rename(&state, &profile.join(name))
}

fn file_information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The File owns a valid handle and the output accepts one Win32 record.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn rename(state: &File, destination: &Path) -> io::Result<()> {
    let name: Vec<_> = destination.as_os_str().encode_wide().chain([0]).collect();
    let name_offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let size = (name_offset + name.len() * 2).max(std::mem::size_of::<FILE_RENAME_INFO>());
    let mut buffer = vec![0u64; size.div_ceil(8)];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // The aligned buffer has room for the header and complete UTF-16 filename.
    // Zero flags disable replacement. The source handle was already verified.
    let ok = unsafe {
        info.write(FILE_RENAME_INFO::default());
        (*info).FileNameLength = ((name.len() - 1) * 2) as u32;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            buffer.as_mut_ptr().cast::<u8>().add(name_offset).cast(),
            name.len(),
        );
        SetFileInformationByHandle(
            state.as_raw_handle(),
            FileRenameInfo,
            info.cast(),
            size as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_archive_retires_only_the_active_leaf() {
        let profile = tempfile::tempdir().unwrap();
        let state = profile.path().join(STATE);
        assert!(reset(profile.path()).is_ok());
        std::fs::write(&state, b"retained fixture").unwrap();
        reset(profile.path()).unwrap();
        assert!(!state.exists());
        let archive = std::fs::read_dir(profile.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        assert_eq!(std::fs::read(archive.path()).unwrap(), b"retained fixture");
    }
}
