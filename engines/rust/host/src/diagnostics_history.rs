use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetFileInformationByHandle,
};

use crate::diagnostics::{Diagnostics, MAX_HISTORY_BYTES, decode_history, encode_history};

const HISTORY_NAME: &str = "session-diagnostics.v1";

pub fn open(profile: &Path) -> Diagnostics {
    let Ok(history) = History::open(profile) else {
        return Diagnostics::default();
    };
    let entries = history
        .load()
        .ok()
        .and_then(|bytes| decode_history(&bytes))
        .unwrap_or_default();
    Diagnostics::persistent(entries, move |entries| {
        history.save(&encode_history(entries))
    })
}

struct History {
    root: PathBuf,
    // Deny delete sharing on the resolved directory while the writer uses it.
    _directory: File,
}

impl History {
    fn open(profile: &Path) -> io::Result<Self> {
        let root = profile.canonicalize()?;
        let directory = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&root)?;
        let attributes = file_information(&directory)?.dwFileAttributes;
        if attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
            != FILE_ATTRIBUTE_DIRECTORY
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid diagnostics directory",
            ));
        }
        Ok(Self {
            root,
            _directory: directory,
        })
    }

    fn current(&self) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.root.join(HISTORY_NAME))?;
        let info = file_information(&file)?;
        if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || info.nNumberOfLinks != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid diagnostics file",
            ));
        }
        Ok(file)
    }

    fn load(&self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.current()?
            .take((MAX_HISTORY_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn save(&self, bytes: &[u8]) -> io::Result<()> {
        match self.current() {
            Ok(_) => (),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
        let mut replacement = tempfile::NamedTempFile::new_in(&self.root)?;
        replacement.write_all(bytes)?;
        replacement.as_file().sync_all()?;
        replacement.persist(self.root.join(HISTORY_NAME))?;
        Ok(())
    }
}

fn file_information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The file keeps the handle open through the query and info has the Win32 layout.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::Event;
    use std::{collections::VecDeque, fs};

    #[test]
    fn history_replaces_valid_files_and_reads_only_the_bounded_format() {
        let profile = tempfile::tempdir().unwrap();
        let history = History::open(profile.path()).unwrap();
        let path = profile.path().join(HISTORY_NAME);
        assert_eq!(history.load().unwrap_err().kind(), io::ErrorKind::NotFound);
        fs::write(&path, vec![b'x'; MAX_HISTORY_BYTES + 32]).unwrap();
        let bytes = history.load().unwrap();
        assert_eq!(bytes.len(), MAX_HISTORY_BYTES + 1);
        assert!(decode_history(&bytes).is_none());

        let entries = VecDeque::from([(41, Event::FirstVideoFrameSent)]);
        let bytes = encode_history(&entries);
        let mut invalid_id = bytes.clone();
        *invalid_id.last_mut().unwrap() = u8::MAX;
        assert!(decode_history(&invalid_id).is_none());
        assert!(decode_history(&bytes[..bytes.len() - 1]).is_none());

        history.save(&bytes).unwrap();
        let loaded = history.load().unwrap();
        assert_eq!(loaded, bytes);
        assert_eq!(encode_history(&decode_history(&loaded).unwrap()), bytes);
    }

    #[test]
    fn history_rejects_a_hard_link_to_a_file_outside_the_profile() {
        let temp = tempfile::tempdir().unwrap();
        let private = temp.path().join("sibling");
        let profile = temp.path().join("profile");
        fs::create_dir(&profile).unwrap();
        fs::write(&private, b"synthetic-private-data").unwrap();
        let path = profile.join(HISTORY_NAME);
        fs::hard_link(&private, &path).unwrap();

        let history = History::open(&profile).unwrap();
        assert_eq!(
            history.load().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            history.save(b"replacement").unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(path).unwrap(), b"synthetic-private-data");
        assert_eq!(fs::read(private).unwrap(), b"synthetic-private-data");
    }
}
