use super::check_cancelled;
use piulink_file_transfer::{pack_directory, Header, HEADER_BYTES, MAX_DIRECTORY_BYTES};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use uuid::Uuid;

const FILE_MAGIC: &[u8; 8] = b"PIULINK1";
const DIRECTORY_MAGIC: &[u8; 8] = b"PIUDIR01";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Directory,
}

impl Kind {
    pub(super) fn selected(path: &Path) -> io::Result<Self> {
        let metadata = fs::metadata(path)?;
        if metadata.is_dir() {
            Ok(Self::Directory)
        } else if metadata.is_file() {
            Ok(Self::File)
        } else {
            Err(io::ErrorKind::InvalidInput.into())
        }
    }

    pub(super) fn write_header(self, header: Header, bytes: &mut [u8; HEADER_BYTES]) -> bool {
        if self == Self::File {
            return header.encode(bytes);
        }
        let size = header.size;
        if !(1..=MAX_DIRECTORY_BYTES).contains(&size)
            || !(Header { size: 0, ..header }).encode(bytes)
        {
            return false;
        }
        bytes[..8].copy_from_slice(DIRECTORY_MAGIC);
        bytes[14..22].copy_from_slice(&size.to_be_bytes());
        true
    }

    pub(super) fn read_header(mut bytes: [u8; HEADER_BYTES]) -> Option<(Self, Header)> {
        if &bytes[..8] == FILE_MAGIC {
            return Header::decode(&bytes).map(|header| (Self::File, header));
        }
        if !is_directory_header(&bytes) {
            return None;
        }
        let size = u64::from_be_bytes(bytes[14..22].try_into().ok()?);
        if !(1..=MAX_DIRECTORY_BYTES).contains(&size) {
            return None;
        }
        bytes[..8].copy_from_slice(FILE_MAGIC);
        bytes[14..22].fill(0);
        Header::decode(&bytes).map(|header| (Self::Directory, Header { size, ..header }))
    }
}

pub(super) fn is_directory_header(bytes: &[u8]) -> bool {
    bytes.starts_with(DIRECTORY_MAGIC)
}

pub(super) struct TemporaryArchive {
    directory: PathBuf,
    pub(super) path: PathBuf,
}

impl TemporaryArchive {
    pub(super) fn create(parent: &Path) -> io::Result<Self> {
        let directory = parent.join(format!(
            ".piulink-directory-{}.tmp",
            Uuid::new_v4().simple()
        ));
        fs::create_dir(&directory)?;
        let path = directory.join("payload");
        Ok(Self { directory, path })
    }

    pub(super) fn pack(path: &Path, cancelled: &AtomicBool) -> Result<Self, String> {
        let result = (|| -> io::Result<_> {
            let archive = Self::create(&std::env::temp_dir())?;
            pack_directory(path, &archive.path, || !cancelled.load(Ordering::Acquire))?;
            Ok(archive)
        })();
        check_cancelled(cancelled)?;
        result.map_err(|error| format!("无法整理所选文件夹（{error}）。"))
    }
}

impl Drop for TemporaryArchive {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_dir(&self.directory);
    }
}
