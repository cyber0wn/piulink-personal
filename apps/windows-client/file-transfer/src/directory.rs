//! Directory payload carried by the paired file transfer envelope.
//!
//! The archive starts with PIUTREE1. Each record is a one-byte tag (1 for a
//! directory, 2 for a file), a big-endian u16 path length, and a relative
//! UTF-8 path with "/" separators. A file adds a big-endian u64 size and
//! exactly that many raw bytes. Ancestors precede children. A zero tag ends
//! the archive and is the last byte. The root name travels in the envelope.

use super::{Continue, MAXIMUM_CHUNK, MAXIMUM_SAVED_NAME};
use std::{
    collections::HashSet,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

#[cfg(target_os = "macos")]
mod apple;
#[cfg(target_os = "macos")]
use apple::SourceDirectory;

pub const MAX_DIRECTORY_BYTES: u64 = 16 * 1024 * 1024 * 1024;

const MAGIC: &[u8; 8] = b"PIUTREE1";
const DIRECTORY: u8 = 1;
const FILE: u8 = 2;
const MAX_PATH: usize = 4096;
const MAX_DEPTH: usize = 64;
const MAX_ENTRIES: usize = 65_536;
const MAX_DIRECTORY_NAMES: usize = 16 * 1024 * 1024;
const MAX_ROOT_NAME: usize = 512;

pub fn pack_directory(source: &Path, output: &Path, alive: impl Fn() -> bool) -> io::Result<u64> {
    check_alive(&alive)?;
    let source = SourceDirectory::open(source)?;
    let parent = output.parent().filter(|path| !path.as_os_str().is_empty());
    let parent = fs::canonicalize(parent.unwrap_or(Path::new(".")))?;
    if source.contains(&parent)? {
        return Err(invalid("the archive cannot be written inside its source"));
    }
    let output = parent.join(
        output
            .file_name()
            .ok_or_else(|| invalid("missing archive filename"))?,
    );
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let output_file = options.open(&output)?;
    let mut partial = PartialFile(Some(&output));
    let mut writer = ArchiveWriter {
        output: BufWriter::new(output_file),
        budget: Budget::new(MAX_DIRECTORY_BYTES),
        data: [0; MAXIMUM_CHUNK],
        alive,
    };
    writer.output.write_all(MAGIC)?;
    writer.children(&source, "")?;
    check_alive(&writer.alive)?;
    writer.output.write_all(&[0])?;
    writer.output.flush()?;
    writer.output.get_ref().sync_all()?;
    check_alive(&writer.alive)?;
    partial.0 = None;
    Ok(writer.budget.bytes + 1)
}

#[cfg(windows)]
fn inside_source(candidate: &Path, root: &Path) -> bool {
    let root = root.as_os_str().to_string_lossy().to_uppercase();
    candidate
        .ancestors()
        .any(|entry| entry.as_os_str().to_string_lossy().to_uppercase() == root)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn inside_source(candidate: &Path, root: &Path) -> bool {
    candidate.starts_with(root)
}

pub fn unpack_directory(
    input: &Path,
    inbox: &Path,
    name: &str,
    alive: impl Fn() -> bool,
) -> io::Result<PathBuf> {
    unpack_directory_with_commit(input, inbox, name, alive, || true)
}

pub fn unpack_directory_with_commit(
    input: &Path,
    inbox: &Path,
    name: &str,
    alive: impl Fn() -> bool,
    can_commit: impl Fn() -> bool,
) -> io::Result<PathBuf> {
    validate_directory_name(name)?;
    check_alive(&alive)?;
    let file = open_regular(input)?;
    let length = file.metadata()?.len();
    if !(MAGIC.len() as u64 + 1..=MAX_DIRECTORY_BYTES).contains(&length) {
        return Err(invalid("the directory payload length is invalid"));
    }
    let mut input = BufReader::new(file);
    let mut magic = [0; MAGIC.len()];
    input.read_exact(&mut magic)?;
    if &magic != MAGIC {
        return Err(invalid("the directory payload signature is invalid"));
    }

    let inbox = fs::canonicalize(inbox)?;
    let staging = PrivateDirectory::new(&inbox)?;
    let tree = staging.0.join("contents");
    create_private_directory(&tree)?;
    let mut budget = Budget::new(length);
    let mut dirs = HashSet::new();
    let mut entries = HashSet::new();
    let mut data = [0; MAXIMUM_CHUNK];
    loop {
        check_alive(&alive)?;
        let tag = read_array::<1>(&mut input)?[0];
        let has_size = match tag {
            0 if budget.bytes + 1 == length => break,
            DIRECTORY => false,
            FILE => true,
            _ => return Err(invalid("the directory record tag or end is invalid")),
        };
        let path_len = usize::from(u16::from_be_bytes(read_array(&mut input)?));
        if !(1..=MAX_PATH).contains(&path_len) {
            return Err(invalid("the relative path length is invalid"));
        }
        let mut encoded = vec![0; path_len];
        input.read_exact(&mut encoded)?;
        let path =
            String::from_utf8(encoded).map_err(|_| invalid("the relative path is not UTF-8"))?;
        validate_relative(&path)?;
        let size = if has_size {
            Some(u64::from_be_bytes(read_array(&mut input)?))
        } else {
            None
        };
        budget.record(&path, size)?;
        if !entries.insert(path.to_uppercase()) {
            return Err(invalid("duplicate or case-conflicting directory paths"));
        }
        if let Some((parent, _)) = path.rsplit_once('/') {
            if !dirs.contains(parent) {
                return Err(invalid("the parent directory was not declared"));
            }
        }
        let destination = path
            .split('/')
            .fold(tree.clone(), |parent, component| parent.join(component));
        if let Some(size) = size {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut output = options.open(destination)?;
            copy_exact(&mut input, &mut output, size, &mut data, &alive)?;
            output.sync_all()?;
        } else {
            fs::create_dir(destination)?;
            dirs.insert(path);
        }
    }
    let mut extra = [0];
    if input.read(&mut extra)? != 0 {
        return Err(invalid("the directory has trailing bytes"));
    }

    for index in 1..10_000 {
        check_alive(&alive)?;
        let target = if index == 1 {
            inbox.join(name)
        } else {
            inbox.join(format!("{name} ({index})"))
        };
        if !can_commit() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the directory transfer is no longer authorized",
            ));
        }
        match move_directory(&tree, &target) {
            Ok(()) => return Ok(target),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many directory name collisions",
    ))
}

pub fn validate_directory_name(name: &str) -> io::Result<()> {
    if name.len() > MAX_ROOT_NAME || name.encode_utf16().count() > 240 {
        return Err(invalid("the transferred directory name is too long"));
    }
    validate_component(name)
}

struct Budget {
    bytes: u64,
    limit: u64,
    names: usize,
    entries: usize,
}

impl Budget {
    fn new(limit: u64) -> Self {
        Self {
            bytes: MAGIC.len() as u64,
            limit,
            names: 0,
            entries: 0,
        }
    }

    fn record(&mut self, path: &str, content_size: Option<u64>) -> io::Result<()> {
        self.entries += 1;
        self.names += path.len();
        let record_len = 3 + path.len() as u64 + u64::from(content_size.is_some()) * 8;
        let bytes = self
            .bytes
            .checked_add(record_len)
            .and_then(|bytes| bytes.checked_add(content_size.unwrap_or(0)))
            .filter(|bytes| *bytes < self.limit);
        if self.entries > MAX_ENTRIES || self.names > MAX_DIRECTORY_NAMES {
            return Err(invalid("the directory contains too many paths"));
        }
        self.bytes = bytes.ok_or_else(|| invalid("the directory exceeds its payload limit"))?;
        Ok(())
    }
}

struct ArchiveWriter<W, F> {
    output: W,
    budget: Budget,
    data: [u8; MAXIMUM_CHUNK],
    alive: F,
}

enum SourceEntry {
    Directory(SourceDirectory),
    File(File),
}

impl<W: Write, F: Fn() -> bool> ArchiveWriter<W, F> {
    fn children(&mut self, folder: &SourceDirectory, parent: &str) -> io::Result<()> {
        let mut folded = HashSet::new();
        let prefix = if parent.is_empty() {
            String::new()
        } else {
            format!("{parent}/")
        };
        folder.visit(|name, entry| {
            check_alive(&self.alive)?;
            let path = format!("{prefix}{name}");
            validate_relative(&path)?;
            if !folded.insert(name.to_uppercase()) {
                return Err(invalid("case-conflicting directory entries"));
            }
            match entry {
                SourceEntry::Directory(child) => {
                    self.record(DIRECTORY, &path, None)?;
                    self.children(&child, &path)?;
                }
                SourceEntry::File(mut input) => {
                    let size = input.metadata()?.len();
                    self.record(FILE, &path, Some(size))?;
                    copy_exact(
                        &mut input,
                        &mut self.output,
                        size,
                        &mut self.data,
                        &self.alive,
                    )?;
                    if input.read(&mut self.data[..1])? != 0 {
                        return Err(invalid("a source file grew during packing"));
                    }
                }
            }
            Ok(())
        })
    }

    fn record(&mut self, tag: u8, path: &str, size: Option<u64>) -> io::Result<()> {
        self.budget.record(path, size)?;
        self.output.write_all(&[tag])?;
        self.output.write_all(&(path.len() as u16).to_be_bytes())?;
        self.output.write_all(path.as_bytes())?;
        if let Some(size) = size {
            self.output.write_all(&size.to_be_bytes())?;
        }
        Ok(())
    }
}

fn validate_component(name: &str) -> io::Result<()> {
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let stem = stem.to_ascii_uppercase();
    let device_port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name.encode_utf16().count() > 255
        || name
            .chars()
            .any(|ch| ch.is_control() || "<>:\"/\\|?*".contains(ch))
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || matches!(
            device_port,
            Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
        )
    {
        return Err(invalid("the directory contains an unsafe path component"));
    }
    Ok(())
}

fn validate_relative(path: &str) -> io::Result<()> {
    if path.len() > MAX_PATH || path.split('/').count() > MAX_DEPTH {
        return Err(invalid(
            "the relative directory path is too long or too deep",
        ));
    }
    path.split('/').try_for_each(validate_component)
}

fn read_array<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut value = [0; N];
    input.read_exact(&mut value)?;
    Ok(value)
}

fn copy_exact(
    source: &mut impl Read,
    destination: &mut impl Write,
    mut size: u64,
    buffer: &mut [u8],
    alive: &impl Fn() -> bool,
) -> io::Result<()> {
    while size != 0 {
        check_alive(alive)?;
        let count = size.min(buffer.len() as u64) as usize;
        source.read_exact(&mut buffer[..count])?;
        destination.write_all(&buffer[..count])?;
        size -= count as u64;
    }
    Ok(())
}

fn check_alive(alive: &impl Fn() -> bool) -> io::Result<()> {
    if alive() {
        Ok(())
    } else {
        Err(io::ErrorKind::Interrupted.into())
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn check_metadata(metadata: &Metadata) -> io::Result<()> {
    if metadata.file_type().is_symlink() {
        return Err(invalid("directory links are not transferred"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid("Windows reparse points are not transferred"));
        }
    }
    Ok(())
}

fn checked_metadata(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    check_metadata(&metadata)?;
    Ok(metadata)
}

fn open_regular(path: &Path) -> io::Result<File> {
    if !checked_metadata(path)?.is_file() {
        return Err(invalid("the source entry is not a regular file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    check_metadata(&metadata)?;
    if !metadata.is_file() {
        return Err(invalid("the opened entry is not a regular file"));
    }
    Ok(file)
}

#[cfg(not(target_os = "macos"))]
struct SourceDirectory {
    path: PathBuf,
    #[cfg(windows)]
    _handle: File,
}

#[cfg(not(target_os = "macos"))]
impl SourceDirectory {
    fn open(path: &Path) -> io::Result<Self> {
        if !checked_metadata(path)?.is_dir() {
            return Err(invalid("the source entry is not a directory"));
        }
        #[cfg(windows)]
        let handle = {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            };
            // Keep the directory pinned while walking its children.
            // An open handle cannot be repurposed or replaced during traversal.
            let handle = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?;
            let metadata = handle.metadata()?;
            check_metadata(&metadata)?;
            if !metadata.is_dir() {
                return Err(invalid("the opened source entry is not a directory"));
            }
            handle
        };
        Ok(Self {
            path: fs::canonicalize(path)?,
            #[cfg(windows)]
            _handle: handle,
        })
    }

    fn contains(&self, candidate: &Path) -> io::Result<bool> {
        Ok(inside_source(candidate, &self.path))
    }

    fn visit(&self, mut visit: impl FnMut(&str, SourceEntry) -> io::Result<()>) -> io::Result<()> {
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name
                .to_str()
                .ok_or_else(|| invalid("the source contains a non-Unicode name"))?;
            validate_component(name)?;
            let path = entry.path();
            let entry = if checked_metadata(&path)?.is_dir() {
                SourceEntry::Directory(Self::open(&path)?)
            } else {
                SourceEntry::File(open_regular(&path)?)
            };
            visit(name, entry)?;
        }
        Ok(())
    }
}

struct PartialFile<'a>(Option<&'a Path>);

impl Drop for PartialFile<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

struct PrivateDirectory(PathBuf);

fn create_private_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    fs::create_dir(path)
}

impl PrivateDirectory {
    fn new(inbox: &Path) -> io::Result<Self> {
        let path = inbox.join(format!(".piulink-folder-{}.tmp", Uuid::new_v4().simple()));
        create_private_directory(&path)?;
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::{
                SetFileAttributesW, FILE_ATTRIBUTE_HIDDEN,
            };
            let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
            unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_HIDDEN) };
        }
        Ok(Self(path))
    }
}

impl Drop for PrivateDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(windows)]
fn move_directory(old: &Path, new: &Path) -> io::Result<()> {
    match super::move_unique(old, new) {
        Err(error)
            if error.kind() == io::ErrorKind::PermissionDenied
                && new.symlink_metadata().is_ok() =>
        {
            Err(io::ErrorKind::AlreadyExists.into())
        }
        other => other,
    }
}

#[cfg(target_os = "linux")]
fn move_directory(old: &Path, new: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    extern "C" {
        fn renameat2(
            old_dir: i32,
            old: *const std::ffi::c_char,
            new_dir: i32,
            new: *const std::ffi::c_char,
            flags: u32,
        ) -> i32;
    }
    const AT_FDCWD: i32 = -100;
    const RENAME_NOREPLACE: u32 = 1;
    let old =
        CString::new(old.as_os_str().as_bytes()).map_err(|_| invalid("invalid source path"))?;
    let new =
        CString::new(new.as_os_str().as_bytes()).map_err(|_| invalid("invalid target path"))?;
    // RENAME_NOREPLACE gives directories the same exclusive commit as Windows.
    if unsafe {
        renameat2(
            AT_FDCWD,
            old.as_ptr(),
            AT_FDCWD,
            new.as_ptr(),
            RENAME_NOREPLACE,
        )
    } == 0
    {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
use apple::move_directory;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn move_directory(_old: &Path, _new: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

unsafe fn path_from_wide(path: *const u16, length: usize) -> Option<PathBuf> {
    if path.is_null() || !path.is_aligned() || !(1..=32_767).contains(&length) {
        return None;
    }
    let path = std::slice::from_raw_parts(path, length);
    if path.contains(&0) {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        Some(PathBuf::from(std::ffi::OsString::from_wide(path)))
    }
    #[cfg(not(windows))]
    String::from_utf16(path).ok().map(PathBuf::from)
}

#[no_mangle]
pub unsafe extern "C" fn pl_file_transfer_directory_pack(
    source: *const u16,
    source_length: usize,
    output: *const u16,
    output_length: usize,
    size: *mut u64,
    alive: Option<Continue>,
) -> i32 {
    if size.is_null() || !size.is_aligned() {
        return 0;
    }
    let (Some(source), Some(output), Some(alive)) = (
        path_from_wide(source, source_length),
        path_from_wide(output, output_length),
        alive,
    ) else {
        return 0;
    };
    let Ok(length) = pack_directory(&source, &output, || alive() != 0) else {
        return 0;
    };
    size.write(length);
    1
}

#[no_mangle]
pub unsafe extern "C" fn pl_file_transfer_directory_unpack(
    input: *const u16,
    input_length: usize,
    inbox: *const u16,
    inbox_length: usize,
    name: *const u8,
    name_length: usize,
    saved: *mut u8,
    saved_length: usize,
    alive: Option<Continue>,
) -> usize {
    unsafe extern "C" fn allow_commit() -> i32 { 1 }
    pl_file_transfer_directory_unpack_authorized(
        input, input_length, inbox, inbox_length, name, name_length, saved, saved_length,
        alive, Some(allow_commit),
    )
}

#[no_mangle]
pub unsafe extern "C" fn pl_file_transfer_directory_unpack_authorized(
    input: *const u16,
    input_length: usize,
    inbox: *const u16,
    inbox_length: usize,
    name: *const u8,
    name_length: usize,
    saved: *mut u8,
    saved_length: usize,
    alive: Option<Continue>,
    can_commit: Option<Continue>,
) -> usize {
    let Some(can_commit) = can_commit else { return 0; };
    if name.is_null()
        || !(1..=MAX_ROOT_NAME).contains(&name_length)
        || saved.is_null()
        || saved_length < MAXIMUM_SAVED_NAME
    {
        return 0;
    }
    let (Some(input), Some(inbox), Some(alive)) = (
        path_from_wide(input, input_length),
        path_from_wide(inbox, inbox_length),
        alive,
    ) else {
        return 0;
    };
    let Ok(name) = std::str::from_utf8(std::slice::from_raw_parts(name, name_length)) else {
        return 0;
    };
    let Ok(path) = unpack_directory_with_commit(
        &input, &inbox, name, || alive() != 0, || can_commit() != 0,
    ) else {
        return 0;
    };
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return 0;
    };
    saved.copy_from_nonoverlapping(name.as_ptr(), name.len());
    name.len()
}

#[cfg(test)]
mod tests;
