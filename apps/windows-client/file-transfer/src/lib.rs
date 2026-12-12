use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    slice,
};
use uuid::Uuid;

mod directory;
pub use directory::{
    pack_directory, unpack_directory, unpack_directory_with_commit, validate_directory_name,
    MAX_DIRECTORY_BYTES,
};

#[cfg(windows)]
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::{MetadataExt, OpenOptionsExt},
};

const MAGIC: &[u8; 8] = b"PIULINK1";
pub const HEADER_BYTES: usize = 22;
pub const MAXIMUM_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAXIMUM_CHUNK: usize = 65536;
const MAXIMUM_SAVED_NAME: usize = 1024;
type Continue = unsafe extern "C" fn() -> i32;

#[derive(Debug, PartialEq, Eq)]
pub struct Header {
    pub device: u16,
    pub token: u16,
    pub name: u16,
    pub size: u64,
}

impl Header {
    fn valid(&self) -> bool {
        (8..=128).contains(&self.device)
            && (32..=128).contains(&self.token)
            && (1..=512).contains(&self.name)
            && self.size <= MAXIMUM_BYTES
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != HEADER_BYTES || !bytes.starts_with(MAGIC) {
            return None;
        }
        let header = Self {
            device: u16::from_be_bytes(bytes[8..10].try_into().ok()?),
            token: u16::from_be_bytes(bytes[10..12].try_into().ok()?),
            name: u16::from_be_bytes(bytes[12..14].try_into().ok()?),
            size: u64::from_be_bytes(bytes[14..22].try_into().ok()?),
        };
        header.valid().then_some(header)
    }

    pub fn encode(&self, bytes: &mut [u8; HEADER_BYTES]) -> bool {
        if !self.valid() {
            return false;
        }
        bytes[..8].copy_from_slice(MAGIC);
        bytes[8..10].copy_from_slice(&self.device.to_be_bytes());
        bytes[10..12].copy_from_slice(&self.token.to_be_bytes());
        bytes[12..14].copy_from_slice(&self.name.to_be_bytes());
        bytes[14..22].copy_from_slice(&self.size.to_be_bytes());
        true
    }
}

#[no_mangle]
pub unsafe extern "C" fn pl_file_transfer_read_header(
    input: *const u8,
    length: usize,
    fields: *mut u64,
) -> i32 {
    if input.is_null() || fields.is_null() || !fields.is_aligned() || length != HEADER_BYTES {
        return 0;
    }
    let Some(header) = Header::decode(slice::from_raw_parts(input, length)) else {
        return 0;
    };
    slice::from_raw_parts_mut(fields, 4).copy_from_slice(&[
        header.device.into(),
        header.token.into(),
        header.name.into(),
        header.size,
    ]);
    1
}

#[no_mangle]
pub unsafe extern "C" fn pl_file_transfer_write_header(
    output: *mut u8,
    capacity: usize,
    device: u16,
    token: u16,
    name: u16,
    size: u64,
) -> i32 {
    let header = Header {
        device,
        token,
        name,
        size,
    };
    if output.is_null() || capacity < HEADER_BYTES {
        return 0;
    }
    i32::from(header.encode(&mut *(output.cast::<[u8; HEADER_BYTES]>())))
}

fn safe_name(input: &str) -> String {
    let mut output = String::new();
    let mut units = 0;
    for character in input.chars() {
        units += character.len_utf16();
        if units > 180 {
            break;
        }
        output.push(
            if character.is_control() || "<>:\"/\\|?*".contains(character) {
                '_'
            } else {
                character
            },
        );
    }
    let output = output.trim().trim_end_matches(['.', ' ']);
    if output.is_empty() {
        return "shared-file".into();
    }
    let stem = output
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let suffix = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || matches!(
        suffix,
        Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
    ) {
        return format!("_{output}");
    }
    output.to_owned()
}

pub struct Inbox {
    folder: PathBuf,
    temporary: PathBuf,
    name: String,
    file: Option<File>,
    digest: Sha256,
    expected: u64,
    received: u64,
}

impl Inbox {
    pub fn new(folder: PathBuf, name: &str, expected: u64) -> io::Result<Self> {
        if !(1..=512).contains(&name.len()) || expected > MAXIMUM_BYTES {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let folder = fs::canonicalize(folder)?;
        let temporary = folder.join(format!(".piulink-{}.tmp", Uuid::new_v4().simple()));
        let mut open = OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(windows)]
        open.share_mode(0);
        let file = open.open(&temporary)?;
        Ok(Self {
            folder,
            temporary,
            name: safe_name(name),
            file: Some(file),
            digest: Sha256::new(),
            expected,
            received: 0,
        })
    }

    pub fn write(&mut self, block: &[u8]) -> io::Result<()> {
        if (block.len() as u64) > self.expected.saturating_sub(self.received) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many file bytes",
            ));
        }
        let file = self.file.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        file.write_all(block)?;
        self.digest.update(block);
        self.received += block.len() as u64;
        Ok(())
    }

    pub fn commit(&mut self, alive: impl Fn() -> bool) -> io::Result<String> {
        if self.received != self.expected {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if !alive() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let file = self.file.take().ok_or(io::ErrorKind::InvalidInput)?;
        file.sync_all()?;
        drop(file);
        let digest = self.digest.clone().finalize();
        let base = Path::new(&self.name);
        let stem = base
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or(&self.name);
        let extension = base
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        for index in 1..10000 {
            if !alive() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let name = match (index, extension) {
                (1, _) => self.name.clone(),
                (_, "") => format!("{stem} ({index})"),
                _ => format!("{stem} ({index}).{extension}"),
            };
            let target = self.folder.join(&name);
            match move_unique(&self.temporary, &target) {
                Ok(()) => return Ok(name),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists || target.is_dir() => {
                    if let Ok(Some(hash)) = existing_digest(&target, self.expected, &alive) {
                        if digest == hash {
                            if !alive() {
                                return Err(io::ErrorKind::Interrupted.into());
                            }
                            fs::remove_file(&self.temporary)?;
                            return Ok(name);
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "too many filename collisions",
        ))
    }
}

impl Drop for Inbox {
    fn drop(&mut self) {
        drop(self.file.take());
        let _ = fs::remove_file(&self.temporary);
    }
}

fn existing_digest(
    path: &Path,
    size: u64,
    alive: &impl Fn() -> bool,
) -> io::Result<Option<sha2::digest::Output<Sha256>>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() != size {
        return Ok(None);
    }
    #[cfg(windows)]
    if metadata.file_attributes() & 0x400 != 0 {
        // Windows reparse points can redirect even when FileType is not a symlink.
        return Ok(None);
    }
    let mut open = OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    open.share_mode(1)
        .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    let mut file = open.open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() || opened.len() != size {
        return Ok(None);
    }
    #[cfg(windows)]
    if opened.file_attributes() & 0x400 != 0 {
        return Ok(None);
    }
    let mut hash = Sha256::new();
    let mut bytes = [0; MAXIMUM_CHUNK];
    while alive() {
        let count = file.read(&mut bytes)?;
        if count == 0 {
            return Ok(Some(hash.finalize()));
        }
        hash.update(&bytes[..count]);
    }
    Err(io::ErrorKind::Interrupted.into())
}

#[cfg(windows)]
fn move_unique(old: &Path, new: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let old = wide(old);
    let new = wide(new);
    if unsafe { MoveFileExW(old.as_ptr(), new.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        let error = io::Error::last_os_error();
        if matches!(error.raw_os_error(), Some(80 | 183)) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, error));
        }
        return Err(error);
    }
    Ok(())
}

#[cfg(not(windows))]
fn move_unique(old: &Path, new: &Path) -> io::Result<()> {
    fs::hard_link(old, new)?;
    fs::remove_file(old)
}

#[no_mangle]
pub unsafe extern "C" fn pl_file_transfer_inbox_open(
    path: *const u16,
    path_length: usize,
    name: *const u8,
    name_length: usize,
    size: u64,
) -> *mut Inbox {
    if path.is_null()
        || !path.is_aligned()
        || !(1..=32767).contains(&path_length)
        || name.is_null()
        || !(1..=512).contains(&name_length)
        || size > MAXIMUM_BYTES
    {
        return std::ptr::null_mut();
    }
    let units = slice::from_raw_parts(path, path_length);
    if units.contains(&0) {
        return std::ptr::null_mut();
    }
    let Ok(name) = std::str::from_utf8(slice::from_raw_parts(name, name_length)) else {
        return std::ptr::null_mut();
    };
    #[cfg(windows)]
    let folder = PathBuf::from(std::ffi::OsString::from_wide(units));
    #[cfg(not(windows))]
    let folder = PathBuf::from(String::from_utf16_lossy(units));
    Inbox::new(folder, name, size)
        .map_or(std::ptr::null_mut(), |inbox| Box::into_raw(Box::new(inbox)))
}

#[no_mangle]
pub unsafe extern "C" fn pl_file_transfer_inbox_write(
    inbox: *mut Inbox,
    bytes: *const u8,
    size: usize,
) -> i32 {
    let Some(inbox) = inbox.as_mut() else {
        return 0;
    };
    if bytes.is_null() || !(1..=MAXIMUM_CHUNK).contains(&size) {
        return 0;
    }
    i32::from(inbox.write(slice::from_raw_parts(bytes, size)).is_ok())
}

#[no_mangle]
pub unsafe extern "C" fn pl_file_transfer_inbox_commit(
    inbox: *mut Inbox,
    output: *mut u8,
    capacity: usize,
    alive: Option<Continue>,
) -> usize {
    let (Some(inbox), Some(alive)) = (inbox.as_mut(), alive) else {
        return 0;
    };
    if output.is_null() || capacity < MAXIMUM_SAVED_NAME {
        return 0;
    }
    let Ok(name) = inbox.commit(|| alive() != 0) else {
        return 0;
    };
    let bytes = name.as_bytes();
    slice::from_raw_parts_mut(output, bytes.len()).copy_from_slice(bytes);
    bytes.len()
}

#[no_mangle]
pub unsafe extern "C" fn pl_file_transfer_inbox_close(inbox: *mut Inbox) {
    if !inbox.is_null() {
        drop(Box::from_raw(inbox));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_android_and_windows_host_header() {
        let mut bytes = *b"PIULINK1\0\x0f\0\x20\0\x03\0\0\0\0\0\0\x04\x00";
        let expected = Header {
            device: 15,
            token: 32,
            name: 3,
            size: 1024,
        };
        assert_eq!(Header::decode(&bytes), Some(expected));
        bytes[14] = 0x80;
        assert_eq!(Header::decode(&bytes), None);
    }

    #[test]
    fn windows_name_is_contained_and_reserves_safe_suffix_space() {
        assert_eq!(safe_name("..\\report.txt"), ".._report.txt");
        assert_eq!(safe_name("con .txt"), "_con .txt");
        assert_eq!(safe_name("LPT².txt "), "_LPT².txt");
        assert_eq!(safe_name("..."), "shared-file");
        assert_eq!(safe_name(&"🙌".repeat(100)).encode_utf16().count(), 180);
    }

    #[test]
    fn saves_content_once_and_preserves_different_same_name_files() {
        let folder = std::env::temp_dir().join(format!("piulink-transfer-{}", Uuid::new_v4()));
        fs::create_dir(&folder).unwrap();
        let commit = |byte| {
            let mut inbox = Inbox::new(folder.clone(), "report.bin", 1).unwrap();
            inbox.write(&[byte]).unwrap();
            inbox.commit(|| true).unwrap()
        };
        let original = commit(1);
        assert_eq!(commit(1), original);
        assert_eq!(commit(2), "report (2).bin");
        assert_eq!(commit(2), "report (2).bin");
        assert_eq!(fs::read(folder.join(original)).unwrap(), [1]);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
        fs::remove_file(folder.join("report.bin")).unwrap();
        fs::remove_file(folder.join("report (2).bin")).unwrap();
        fs::remove_dir(folder).unwrap();
    }

    #[test]
    fn canceled_and_short_transfers_leave_no_partial_file() {
        let folder = std::env::temp_dir().join(format!("piulink-transfer-{}", Uuid::new_v4()));
        fs::create_dir(&folder).unwrap();
        {
            let mut incomplete = Inbox::new(folder.clone(), "report.bin", 2).unwrap();
            incomplete.write(&[1]).unwrap();
            assert_eq!(
                incomplete.commit(|| true).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof
            );
            incomplete.write(&[2]).unwrap();
            assert_eq!(
                incomplete.commit(|| false).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
        }
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        fs::remove_dir(folder).unwrap();
    }
}
