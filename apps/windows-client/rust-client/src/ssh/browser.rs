use super::{path_for_sftp, store, wait, Error, Session, Sftp, REQUEST_TIMEOUT};
use russh_sftp::{
    client::{error::Error as SftpError, RawSftpSession},
    protocol::{FileType, StatusCode},
};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::atomic::AtomicBool,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

const MAX_DIRECTORY_ENTRIES: usize = 4096;
const TRANSFER_BLOCK: usize = 128 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryKind {
    Directory,
    File,
    Other,
}

pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub bytes: Option<u64>,
}

pub struct Directory {
    pub path: String,
    pub entries: Vec<Entry>,
}

impl Directory {
    pub fn target(&self, name: &str) -> Result<String, Error> {
        join_component(&self.path, name)
    }
}

impl Session {
    pub async fn list_directory(
        &self,
        path: &str,
        cancel: &AtomicBool,
    ) -> Result<Directory, Error> {
        path_for_sftp(path)?;
        let channel = self.sftp_channel(cancel).await?;
        let directory_session = RawSftpSession::new(channel.into_stream());
        let result = read_directory(&directory_session, path, cancel).await;
        let _ = directory_session.close_session();
        result
    }
}

async fn read_directory(
    session: &RawSftpSession,
    path: &str,
    cancel: &AtomicBool,
) -> Result<Directory, Error> {
    wait(cancel, Some(REQUEST_TIMEOUT), session.init())
        .await?
        .map_err(|_| Error::Sftp)?;
    let real = wait(cancel, Some(REQUEST_TIMEOUT), session.realpath(path))
        .await?
        .map_err(|_| Error::Sftp)?;
    let path = real
        .files
        .first()
        .and_then(|item| item.filename.to_str().ok())
        .ok_or(Error::InvalidPath)?;
    path_for_sftp(path)?;
    let opened = wait(cancel, Some(REQUEST_TIMEOUT), session.opendir(path))
        .await?
        .map_err(|_| Error::Sftp)?;
    let result = async {
        let mut entries = Vec::new();
        let mut inspected = 0usize;
        loop {
            match wait(
                cancel,
                Some(REQUEST_TIMEOUT),
                session.readdir(opened.handle.clone()),
            )
            .await?
            {
                Ok(page) => {
                    if page.files.is_empty() {
                        return Err(Error::Sftp);
                    }
                    inspected = inspected.saturating_add(page.files.len());
                    if inspected > MAX_DIRECTORY_ENTRIES {
                        return Err(Error::DirectoryLimit);
                    }
                    entries.extend(page.files.into_iter().filter_map(|item| {
                        let name = item.filename.to_str().ok()?;
                        if join_component(path, name).is_err() {
                            return None;
                        }
                        let kind = match item.attrs.file_type() {
                            FileType::Dir => EntryKind::Directory,
                            FileType::File => EntryKind::File,
                            _ => EntryKind::Other,
                        };
                        Some(Entry {
                            name: name.to_owned(),
                            kind,
                            bytes: item.attrs.size,
                        })
                    }));
                }
                Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => break,
                Err(_) => return Err(Error::Sftp),
            }
        }
        entries.sort_by(|left, right| {
            (left.kind != EntryKind::Directory, &left.name)
                .cmp(&(right.kind != EntryKind::Directory, &right.name))
        });
        Ok(Directory {
            path: path.to_owned(),
            entries,
        })
    }
    .await;
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        session.close(opened.handle),
    )
    .await;
    result
}

impl Sftp {
    pub async fn download_new(
        &self,
        remote: &str,
        target: &Path,
        cancel: &AtomicBool,
        mut progress: impl FnMut(u64),
    ) -> Result<u64, Error> {
        let temporary = target
            .parent()
            .ok_or(Error::InvalidPath)?
            .join(format!(".piulink-download-{}.tmp", Uuid::new_v4()));
        let mut received = self.open_read(remote, cancel).await?;
        let mut local = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
            .map_err(|_| Error::Storage)?;
        let result = async {
            let mut buffer = vec![0; TRANSFER_BLOCK];
            let mut count = 0u64;
            loop {
                let read = wait(cancel, Some(REQUEST_TIMEOUT), received.read(&mut buffer))
                    .await?
                    .map_err(|_| Error::Sftp)?;
                if read == 0 {
                    break;
                }
                local
                    .write_all(&buffer[..read])
                    .map_err(|_| Error::Storage)?;
                count = count.saturating_add(read as u64);
                progress(count);
            }
            wait(cancel, Some(REQUEST_TIMEOUT), received.close())
                .await?
                .map_err(|_| Error::Sftp)?;
            local.sync_all().map_err(|_| Error::Storage)?;
            drop(local);
            wait(cancel, None, std::future::ready(())).await?;
            if !store::move_file(&temporary, target, false)? {
                return Err(Error::Storage);
            }
            Ok(count)
        }
        .await;
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result
    }

    pub async fn upload_new(
        &self,
        source: &Path,
        remote: &str,
        cancel: &AtomicBool,
        mut progress: impl FnMut(u64),
    ) -> Result<u64, Error> {
        path_for_sftp(remote)?;
        let parent =
            remote.rsplit_once('/').map_or(
                ".",
                |(parent, _)| if parent.is_empty() { "/" } else { parent },
            );
        let temporary = join_component(parent, &format!(".piulink-upload-{}.tmp", Uuid::new_v4()))?;
        let mut local = File::open(source).map_err(|_| Error::Storage)?;
        if !local.metadata().map_err(|_| Error::Storage)?.is_file() {
            return Err(Error::Storage);
        }
        let mut target = self.create_new(&temporary, cancel).await?;
        let result = async {
            let mut buffer = vec![0; TRANSFER_BLOCK];
            let mut count = 0u64;
            loop {
                let read = local.read(&mut buffer).map_err(|_| Error::Storage)?;
                if read == 0 {
                    break;
                }
                wait(
                    cancel,
                    Some(REQUEST_TIMEOUT),
                    target.write_all(&buffer[..read]),
                )
                .await?
                .map_err(|_| Error::Sftp)?;
                count = count.saturating_add(read as u64);
                progress(count);
            }
            wait(cancel, Some(REQUEST_TIMEOUT), target.close())
                .await?
                .map_err(|_| Error::Sftp)?;
            wait(
                cancel,
                Some(REQUEST_TIMEOUT),
                self.0.rename(temporary.as_str(), remote),
            )
            .await?
            .map_err(|_| Error::Sftp)?;
            Ok(count)
        }
        .await;
        if result.is_err() {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                self.0.remove_file(temporary),
            )
            .await;
        }
        result
    }
}

fn join_component(directory: &str, name: &str) -> Result<String, Error> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > 1024
        || name
            .chars()
            .any(|ch| ch == '/' || ch == '\\' || ch.is_control())
    {
        return Err(Error::InvalidPath);
    }
    let joined = format!("{}/{name}", directory.trim_end_matches('/'));
    path_for_sftp(&joined)?;
    Ok(joined)
}
