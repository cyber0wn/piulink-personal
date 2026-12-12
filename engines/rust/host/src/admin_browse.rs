use serde_json::{json, Value};
use std::{
    fs,
    io::ErrorKind,
    path::{Component, Path, PathBuf, Prefix},
};
use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;

pub fn response(query: &str) -> (u16, Value) {
    let mut path = "".into();
    let mut kind = "".into();
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        if name.eq_ignore_ascii_case("path") {
            path = value;
        } else if name.eq_ignore_ascii_case("type") {
            kind = value;
        }
    }
    if matches!(path.as_ref(), "" | "/" | "\\") {
        let mask = unsafe { GetLogicalDrives() };
        let entries: Vec<_> = (0..26)
            .filter(|index| mask & (1 << index) != 0)
            .map(|index| {
                let drive = format!("{}:\\", char::from(b'A' + index as u8));
                json!({"name":drive,"path":drive,"type":"directory"})
            })
            .collect();
        return (200, json!({"path":"","parent":"","entries":entries}));
    }

    let invalid = || {
        (
            400,
            json!({"status_code":400,"status":false,"error":"Path is not a directory"}),
        )
    };
    if path.contains('\0') {
        return invalid();
    }
    let path = Path::new(path.as_ref());
    if matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::DeviceNS(_) | Prefix::Verbatim(_))
                || (!path.has_root() && path.components().count() == 1)
    ) {
        return invalid();
    }
    let Some(path) = weakly_canonical(path) else {
        return invalid();
    };
    let directory = if path.is_file() || !path.exists() {
        path.parent().unwrap_or_else(|| Path::new(""))
    } else {
        &path
    };
    if !directory.is_dir() {
        return invalid();
    }

    let mut entries = Vec::new();
    if let Ok(items) = fs::read_dir(directory) {
        for entry in items.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            let (is_dir, is_file) = if ft.is_symlink() {
                let Ok(metadata) = fs::metadata(&path) else {
                    continue;
                };
                (metadata.is_dir(), metadata.is_file())
            } else {
                (ft.is_dir(), ft.is_file())
            };
            if !is_dir
                && (!is_file
                    || kind == "directory"
                    || (kind == "executable" && !executable(&path)))
            {
                continue;
            }
            entries.push((
                is_dir,
                entry.file_name().to_string_lossy().into_owned(),
                display(&path),
            ));
        }
    }
    entries.sort_by_cached_key(|(is_dir, name, _)| (!is_dir, name.to_ascii_lowercase()));
    let entries: Vec<_> = entries
        .into_iter()
        .map(|(is_dir, name, path)| {
            json!({"name":name,"path":path,"type":if is_dir { "directory" } else { "file" }})
        })
        .collect();
    (
        200,
        json!({
            "path":display(directory),
            "parent":directory.parent().map_or_else(String::new, display),
            "entries":entries
        }),
    )
}

fn executable(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["exe", "bat", "cmd", "com", "ps1"]
                .iter()
                .any(|kind| kind.eq_ignore_ascii_case(ext))
        })
}

// Sunshine's Windows browser keeps a junction's navigation path. Find an
// existing prefix before normalizing, and keep any nonexistent suffix so the
// caller can apply the original single-parent fallback.
fn weakly_canonical(path: &Path) -> Option<PathBuf> {
    let mut prefix = path;
    while !prefix.as_os_str().is_empty() {
        match fs::metadata(prefix) {
            Ok(_) => {
                let absolute = std::path::absolute(path).ok()?;
                return Some(absolute.components().collect());
            }
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => return None,
        }
        let Some(parent) = prefix.parent() else {
            break;
        };
        prefix = parent;
    }
    Some(path.to_owned())
}

fn display(path: &Path) -> String {
    let path = path.to_string_lossy();
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
}
