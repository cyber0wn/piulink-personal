use super::artwork::PNG_SIGNATURE;
use anyhow::{ensure, Context, Result};
use base64ct::{Base64, Encoding};
use serde_json::Value;
use std::{
    fs,
    io::{ErrorKind, Write},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

#[path = "cover_upload/igdb.rs"]
mod igdb;
const MAX_IMAGE: usize = 2 * 1024 * 1024;
pub(crate) const MAX_REQUEST: usize = MAX_IMAGE.div_ceil(3) * 4 + 2048;

pub(super) fn upload(profile: &Path, data: &Value) -> Result<PathBuf> {
    write_cover(profile, data, igdb::fetch)
}

fn write_cover(
    profile: &Path,
    data: &Value,
    fetch: impl FnOnce(igdb::ImagePath<'_>) -> Option<Vec<u8>>,
) -> Result<PathBuf> {
    let data = data.as_object().context("expected a cover request")?;
    let string = |key| -> Result<&str> {
        match data.get(key) {
            Some(value) => value.as_str().context("invalid cover request field"),
            None => Ok(""),
        }
    };
    let key = filename(string("key")?)?;
    let url = string("url")?;
    let image = if url.is_empty() {
        let encoded = string("data")?;
        ensure!(
            encoded.len() <= MAX_IMAGE.div_ceil(3) * 4,
            "Cover is too large"
        );
        Base64::decode_vec(encoded).context("Invalid cover Base64 data")?
    } else {
        fetch(igdb::ImagePath::parse(url)?).context("Failed to download cover")?
    };
    ensure!(image.len() <= MAX_IMAGE, "Cover is too large");
    ensure!(
        valid_png(&image).is_some(),
        "Cover must be a complete PNG image"
    );

    let covers = std::path::absolute(profile)?.join("covers");
    match fs::create_dir(&covers) {
        Ok(()) => (),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error).context("Unable to create cover directory"),
    }
    let metadata = fs::symlink_metadata(&covers)?;
    ensure!(
        metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Invalid cover directory"
    );
    let path = covers.join(key);
    match fs::symlink_metadata(&path) {
        Ok(metadata) => ensure!(
            metadata.is_file() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Invalid cover file"
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => (),
        Err(error) => return Err(error).context("Unable to inspect cover file"),
    }
    let mut temporary =
        tempfile::NamedTempFile::new_in(&covers).context("Unable to create cover file")?;
    temporary
        .write_all(&image)
        .context("Unable to write cover file")?;
    temporary
        .as_file()
        .sync_all()
        .context("Unable to flush cover file")?;
    temporary
        .persist(&path)
        .context("Unable to replace cover file")?;
    Ok(path)
}

fn filename(key: &str) -> Result<String> {
    ensure!(!key.is_empty(), "Cover key is required");
    ensure!(key.len() <= 64, "Cover key is too long");
    let mut name = String::new();
    for byte in key.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            name.push(byte.into());
        } else {
            use std::fmt::Write;
            write!(name, "%{byte:02X}").expect("writing to String");
        }
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let numbered_device = ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix)
            .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
    });
    ensure!(
        !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL") && !numbered_device,
        "Invalid cover key"
    );
    name.push_str(".png");
    Ok(name)
}

fn valid_png(data: &[u8]) -> Option<()> {
    let data = data.strip_prefix(PNG_SIGNATURE)?;
    let header = data.get(..25)?;
    if &header[..8] != b"\0\0\0\x0dIHDR" {
        return None;
    }
    for field in [8..12, 12..16] {
        let size = u32::from_be_bytes(header[field].try_into().ok()?);
        if !(1..=4096).contains(&size) {
            return None;
        }
    }
    let mut chunks = &data[25..];
    let mut image_data = false;
    loop {
        let length = u32::from_be_bytes(chunks.get(..4)?.try_into().ok()?) as usize;
        let tag = chunks.get(4..8)?;
        let remaining = chunks.get(length.checked_add(12)?..)?;
        match tag {
            b"IEND" => return (length == 0 && remaining.is_empty() && image_data).then_some(()),
            b"IDAT" => image_data |= length > 0,
            b"IHDR" => return None,
            _ => {}
        }
        chunks = remaining;
    }
}
