use super::{invalid, SourceEntry};
use std::{
    ffi::{CStr, CString},
    fs::{self, File, OpenOptions},
    io,
    mem::MaybeUninit,
    os::{
        fd::{AsRawFd, FromRawFd, IntoRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::Path,
    ptr::NonNull,
};

pub(super) struct SourceDirectory(File);

impl SourceDirectory {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        Ok(Self(directory))
    }

    pub(super) fn contains(&self, candidate: &Path) -> io::Result<bool> {
        let source = self.0.metadata()?;
        for ancestor in candidate.ancestors() {
            let metadata = fs::metadata(ancestor)?;
            if metadata.dev() == source.dev() && metadata.ino() == source.ino() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn visit(
        &self,
        mut visit: impl FnMut(&str, SourceEntry) -> io::Result<()>,
    ) -> io::Result<()> {
        let entries = DirectoryStream::open(&self.0)?;
        while let Some(name) = entries.next_name()? {
            let name = name.as_c_str();
            let label = name
                .to_str()
                .map_err(|_| invalid("the source contains a non-Unicode name"))?;
            super::validate_component(label)?;
            visit(label, self.open_child(name)?)?;
        }
        Ok(())
    }

    fn open_child(&self, name: &CStr) -> io::Result<SourceEntry> {
        let parent = self.0.as_raw_fd();
        let mut metadata = MaybeUninit::<libc::stat>::uninit();
        if unsafe {
            libc::fstatat(
                parent,
                name.as_ptr(),
                metadata.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let kind = unsafe { metadata.assume_init() }.st_mode & libc::S_IFMT;
        let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let flags = match kind {
            libc::S_IFDIR => flags | libc::O_DIRECTORY,
            libc::S_IFREG => flags,
            _ => {
                return Err(invalid(
                    "the source entry is not a regular file or directory",
                ))
            }
        };
        // Walk from the opened parent even if its path was renamed during packing.
        let fd = unsafe { libc::openat(parent, name.as_ptr(), flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let entry = unsafe { File::from_raw_fd(fd) };
        let metadata = entry.metadata()?;
        match kind {
            libc::S_IFREG if metadata.is_file() => Ok(SourceEntry::File(entry)),
            libc::S_IFDIR if metadata.is_dir() => Ok(SourceEntry::Directory(Self(entry))),
            _ => Err(invalid("the source entry changed while opening")),
        }
    }
}

struct DirectoryStream(NonNull<libc::DIR>);

impl DirectoryStream {
    fn open(directory: &File) -> io::Result<Self> {
        let duplicate = directory.try_clone()?;
        let stream = unsafe { libc::fdopendir(duplicate.as_raw_fd()) };
        let stream = NonNull::new(stream).ok_or_else(io::Error::last_os_error)?;
        // fdopendir takes ownership on success.
        let _ = duplicate.into_raw_fd();
        Ok(Self(stream))
    }

    fn next_name(&self) -> io::Result<Option<CString>> {
        loop {
            let entry = unsafe {
                *libc::__error() = 0;
                libc::readdir(self.0.as_ptr())
            };
            let Some(entry) = NonNull::new(entry) else {
                let error = unsafe { *libc::__error() };
                return if error == 0 {
                    Ok(None)
                } else {
                    Err(io::Error::from_raw_os_error(error))
                };
            };
            // The directory entry is owned by the stream and valid until its next read.
            let name = unsafe { CStr::from_ptr(entry.as_ref().d_name.as_ptr()) };
            if !matches!(name.to_bytes(), b"." | b"..") {
                return Ok(Some(name.to_owned()));
            }
        }
    }
}

impl Drop for DirectoryStream {
    fn drop(&mut self) {
        unsafe { libc::closedir(self.0.as_ptr()) };
    }
}

pub(super) fn move_directory(old: &Path, new: &Path) -> io::Result<()> {
    let old =
        CString::new(old.as_os_str().as_bytes()).map_err(|_| invalid("invalid source path"))?;
    let new =
        CString::new(new.as_os_str().as_bytes()).map_err(|_| invalid("invalid target path"))?;
    // The kernel guarantees the existing entry is preserved, even under concurrent receives.
    if unsafe { libc::renamex_np(old.as_ptr(), new.as_ptr(), libc::RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
