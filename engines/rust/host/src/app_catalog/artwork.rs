use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::{fs, path::Path, sync::Arc};

pub const BOX_IMAGE: &[u8] = include_bytes!("../../assets/box.png");
pub(super) const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

pub fn cover(
    catalog: &[u8],
    index: &str,
    profile: &Path,
    engine: &Path,
) -> Result<Option<Arc<[u8]>>> {
    let index: i32 = index.parse().context("invalid application index")?;
    let catalog: Value = serde_json::from_slice(catalog)?;
    let entries = catalog["apps"]
        .as_array()
        .context("invalid application list")?;
    let entry = entries.get(index as usize).with_context(|| {
        if entries.is_empty() {
            "No applications found".into()
        } else {
            format!(
                "'index' {index} out of range, max index is {}",
                entries.len() - 1
            )
        }
    })?;
    let path = match &entry["image-path"] {
        Value::Null => return Ok(None),
        Value::String(value) => value,
        _ => bail!("invalid image-path"),
    };
    // Sunshine only treats its exact default path as missing. An explicitly
    // selected box.png resolves through the normal Windows asset lookup.
    if path
        == &engine
            .join("assets/box.png")
            .to_string_lossy()
            .replace('\\', "/")
    {
        return Ok(None);
    }
    if path == "./assets/steam.png" {
        if let Some(data) = read_image(&engine.join("assets/steam.png")) {
            return Ok(Some(data));
        }
    }
    Ok(image(path, profile, engine).and_then(|(data, explicit)| explicit.then_some(data)))
}

pub(super) fn image(path: &str, profile: &Path, engine: &Path) -> Option<(Arc<[u8]>, bool)> {
    let path_on_disk = Path::new(path);
    if !path_on_disk
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
    {
        return None;
    }
    for root in [profile.join("assets"), engine.join("assets")] {
        let candidate = root.join(path_on_disk);
        if candidate.exists() {
            return read_image(&candidate).map(|bytes| (bytes, true));
        }
    }
    let bundled: Option<&[u8]> = match path {
        "box.png" => Some(BOX_IMAGE),
        "desktop.png" => Some(include_bytes!("../../assets/desktop.png")),
        "desktop-alt.png" => Some(include_bytes!("../../assets/desktop-alt.png")),
        "steam.png" | "./assets/steam.png" => Some(include_bytes!("../../assets/steam.png")),
        _ => None,
    };
    // The Windows build compares the returned path string to "assets/box.png".
    // Only the exact direct spelling is the default. A nested asset or an
    // alternate spelling of the same file still contributes its digest.
    bundled.map(|bytes| (Arc::from(bytes), true)).or_else(|| {
        read_image(&engine.join(path_on_disk)).map(|bytes| (bytes, path != "assets/box.png"))
    })
}

fn read_image(path: &Path) -> Option<Arc<[u8]>> {
    let data = fs::read(path).ok()?;
    data.starts_with(PNG_SIGNATURE).then(|| data.into())
}
