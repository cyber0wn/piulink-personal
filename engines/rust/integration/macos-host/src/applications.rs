use crate::identity;
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, ErrorKind, Read},
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub(crate) const DESKTOP: i32 = 1;
const MAX_APPS: usize = 64;
const MAX_PATH_BYTES: usize = 4096;
const MAX_CATALOG_BYTES: usize = 2 * 1024 * 1024;
const OPEN_TIMEOUT: Duration = Duration::from_secs(4);
const COVER_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_COVER_BYTES: usize = 512 * 1024;
const PNG_HEADER: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\x01\x2c\0\0\x01\x90";
const PNG_END: &[u8] = b"\0\0\0\0IEND\xae\x42\x60\x82";

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Application {
    pub id: i32,
    pub name: String,
    path: Option<PathBuf>,
    desktop: bool,
}

impl Application {
    pub(crate) fn desktop() -> Self {
        Self {
            id: DESKTOP,
            name: "Desktop".into(),
            path: None,
            desktop: true,
        }
    }

    fn open_command(&self) -> Result<Option<Command>> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        let application = canonical_bundle(path)?;
        ensure!(
            &application == path,
            "Published application location changed"
        );
        let mut command = Command::new("/usr/bin/open");
        command.arg(application);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Ok(Some(command))
    }

    pub(crate) fn open(&self, stop: &AtomicBool) -> Result<()> {
        let Some(mut command) = self.open_command()? else {
            return Ok(());
        };
        ensure!(
            !stop.load(Ordering::Acquire),
            "Session ended before application launch"
        );
        let mut child = command
            .spawn()
            .context("Unable to start macOS application launcher")?;
        let deadline = Instant::now() + OPEN_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(_)) => bail!("macOS could not open the published application"),
                Ok(None) if Instant::now() < deadline && !stop.load(Ordering::Acquire) => {
                    thread::sleep(Duration::from_millis(10));
                }
                result => {
                    // This owns just the short-lived LaunchServices command.
                    // The desktop application itself belongs to the signed-in user.
                    let _ = child.kill();
                    let _ = child.wait();
                    result.context("Unable to read macOS application launch status")?;
                    bail!("The macOS application launch did not complete");
                }
            }
        }
    }
}

#[derive(Deserialize, Serialize)]
struct StoredApplication {
    id: i32,
    name: String,
    path: PathBuf,
}

impl From<StoredApplication> for Application {
    fn from(value: StoredApplication) -> Self {
        Self {
            id: value.id,
            name: value.name,
            path: Some(value.path),
            desktop: false,
        }
    }
}

#[derive(Deserialize, Serialize)]
struct PublishedApps {
    next_id: i32,
    applications: Vec<StoredApplication>,
}

impl Default for PublishedApps {
    fn default() -> Self {
        Self {
            next_id: DESKTOP + 1,
            applications: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Publish {
    name: String,
    path: PathBuf,
}

pub(crate) struct Catalog {
    file: PathBuf,
}

impl Catalog {
    pub(crate) fn new(profile: &Path) -> Self {
        Self {
            file: profile.join("published-apps-v1.json"),
        }
    }

    pub(crate) fn list(&self) -> Result<Vec<Application>> {
        let state = self.load()?;
        Ok(std::iter::once(Application::desktop())
            .chain(state.applications.into_iter().map(Application::from))
            .collect())
    }

    pub(crate) fn application(&self, id: i32) -> Result<Option<Application>> {
        if id == DESKTOP {
            return Ok(Some(Application::desktop()));
        }
        Ok(self
            .load()?
            .applications
            .into_iter()
            .find(|app| app.id == id)
            .map(Into::into))
    }

    pub(crate) fn cover(&self, id: i32, capture: &Path) -> Result<Option<Vec<u8>>> {
        let Some(path) = self.application(id)?.and_then(|app| app.path) else {
            return Ok(None);
        };
        let mut helper = Command::new(capture)
            .arg("--application-cover")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("application cover helper unavailable")?;
        let result = read_cover(&mut helper);
        if result.is_err() {
            let _ = helper.kill();
            let _ = helper.wait();
        }
        result.map(Some)
    }

    pub(crate) fn publish(&self, body: &str) -> Result<Vec<Application>> {
        ensure!(
            body.len() <= 16_384,
            "Published application request too large"
        );
        let request: Publish =
            serde_json::from_str(body).context("Invalid published application request")?;
        let name = request.name.trim();
        ensure!(
            valid_name(name),
            "Enter a name with 1 to 80 printable characters"
        );
        let path = canonical_bundle(&request.path)?;
        let name_key = name.to_lowercase();
        let mut state = self.load()?;
        ensure!(
            state.applications.len() < MAX_APPS,
            "Too many published applications"
        );
        ensure!(
            name_key != "desktop"
                && state
                    .applications
                    .iter()
                    .all(|app| app.name.to_lowercase() != name_key),
            "An application with that name is already published"
        );
        ensure!(
            state.applications.iter().all(|app| app.path != path),
            "This application is already published"
        );

        let id = state.next_id;
        state.next_id = id
            .checked_add(1)
            .context("Published application IDs are exhausted")?;
        state.applications.push(StoredApplication {
            id,
            name: name.to_owned(),
            path,
        });
        self.save(&state)?;
        self.list()
    }

    pub(crate) fn unpublish(&self, id: i32) -> Result<Vec<Application>> {
        ensure!(id != DESKTOP, "The built-in Desktop cannot be removed");
        let mut state = self.load()?;
        let position = state
            .applications
            .iter()
            .position(|app| app.id == id)
            .context("Application is no longer published")?;
        state.applications.remove(position);
        self.save(&state)?;
        self.list()
    }

    fn load(&self) -> Result<PublishedApps> {
        let file = match File::open(&self.file) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Ok(PublishedApps::default())
            }
            Err(error) => return Err(error.into()),
        };
        let mut bytes = Vec::new();
        file.take((MAX_CATALOG_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= MAX_CATALOG_BYTES,
            "Published application catalog is too large"
        );
        let state: PublishedApps =
            serde_json::from_slice(&bytes).context("Invalid published application catalog")?;
        let mut ids = HashSet::new();
        let mut names = HashSet::from(["desktop".to_string()]);
        let mut paths = HashSet::new();
        ensure!(
            state.next_id > DESKTOP
                && state.applications.len() <= MAX_APPS
                && state.applications.iter().all(|app| {
                    app.id > DESKTOP
                        && app.id < state.next_id
                        && ids.insert(app.id)
                        && valid_name(&app.name)
                        && names.insert(app.name.to_lowercase())
                        && valid_bundle_path(&app.path)
                        && paths.insert(&app.path)
                }),
            "Invalid published application catalog"
        );
        Ok(state)
    }

    fn save(&self, state: &PublishedApps) -> Result<()> {
        identity::save(&self.file, &serde_json::to_value(state)?)
    }
}

fn read_cover(helper: &mut Child) -> Result<Vec<u8>> {
    let mut output = helper
        .stdout
        .take()
        .context("application cover output unavailable")?;
    let fd = output.as_raw_fd();
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error().into());
    }
    let mut bytes = Vec::new();
    let mut buffer = [0; 16 * 1024];
    let mut eof = false;
    let deadline = Instant::now() + COVER_TIMEOUT;
    loop {
        ensure!(
            Instant::now() < deadline,
            "application cover helper timed out"
        );
        if !eof {
            match output.read(&mut buffer) {
                Ok(0) => eof = true,
                Ok(length) => {
                    ensure!(
                        bytes.len() + length <= MAX_COVER_BYTES,
                        "application cover is too large"
                    );
                    bytes.extend_from_slice(&buffer[..length]);
                    continue;
                }
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                Err(error) => return Err(error.into()),
            }
        }
        if let Some(status) = helper.try_wait()? {
            ensure!(status.success(), "application cover helper failed");
            if eof {
                ensure!(is_cover_png(&bytes), "invalid application cover PNG");
                return Ok(bytes);
            }
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn is_cover_png(bytes: &[u8]) -> bool {
    if !bytes.starts_with(PNG_HEADER) || !bytes.ends_with(PNG_END) {
        return false;
    }
    let mut chunks = &bytes[8..];
    let mut image_data = false;
    while let Some(header) = chunks.get(..8) {
        let length = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        let Some(rest) = chunks.get(length + 12..) else {
            return false;
        };
        match &header[4..] {
            b"IDAT" if length > 0 => image_data = true,
            b"IEND" => return length == 0 && rest.is_empty() && image_data,
            _ => {}
        }
        chunks = rest;
    }
    false
}

fn valid_name(name: &str) -> bool {
    (1..=80).contains(&name.chars().count())
        && !name
            .chars()
            .any(|character| character.is_control() || matches!(character, '\u{FFFE}' | '\u{FFFF}'))
}

fn valid_bundle_path(path: &Path) -> bool {
    path.is_absolute()
        && path
            .to_str()
            .is_some_and(|name| name.len() <= MAX_PATH_BYTES && !name.contains('\0'))
        && path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case("app"))
}

fn canonical_bundle(path: &Path) -> Result<PathBuf> {
    ensure!(
        valid_bundle_path(path),
        "Choose an absolute macOS .app bundle path"
    );
    let canonical = fs::canonicalize(path).context("Published application is unavailable")?;
    ensure!(
        valid_bundle_path(&canonical)
            && canonical.is_dir()
            && canonical.join("Contents/Info.plist").is_file(),
        "Choose a valid macOS .app bundle"
    );
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    fn app_bundle(path: &Path, name: &str) -> PathBuf {
        let bundle = path.join(name).with_extension("app");
        fs::create_dir_all(bundle.join("Contents")).unwrap();
        fs::write(bundle.join("Contents/Info.plist"), b"fixture").unwrap();
        bundle
    }

    #[test]
    fn private_catalog_persists_distinct_ids_and_keeps_desktop() {
        let profile = tempfile::tempdir().unwrap();
        let catalog = Catalog::new(profile.path());
        assert_eq!(catalog.list().unwrap()[0].id, DESKTOP);
        assert!(catalog.unpublish(DESKTOP).is_err());

        let path = app_bundle(profile.path(), "Example with spaces");
        let request = |name: &str| json!({"name": name, "path": path}).to_string();
        let apps = catalog.publish(&request("  Editor  ")).unwrap();
        assert_eq!(apps[1].name, "Editor");
        let id = apps[1].id;
        assert!(catalog.publish(&request("editor")).is_err());
        assert!(catalog.publish(&request("Another name")).is_err());
        assert!(catalog.publish(&request("Desktop")).is_err());

        let reopened = Catalog::new(profile.path());
        let app = reopened.application(id).unwrap().unwrap();
        let command = app.open_command().unwrap().unwrap();
        assert_eq!(command.get_program(), "/usr/bin/open");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [path.canonicalize().unwrap().as_os_str()]
        );
        assert_eq!(reopened.unpublish(id).unwrap().len(), 1);
        assert!(catalog.application(id).unwrap().is_none());
        assert!(catalog.publish(&request("Re-published")).unwrap()[1].id > id);
    }

    #[test]
    fn publication_rejects_bad_paths_and_removed_bundles_do_not_open() {
        let profile = tempfile::tempdir().unwrap();
        let catalog = Catalog::new(profile.path());
        assert!(catalog
            .publish(r#"{"name":"Editor","path":"Relative.app"}"#)
            .is_err());
        let path = app_bundle(profile.path(), "Editor");
        assert!(catalog
            .publish(&json!({"name":"bad\nname","path":path}).to_string())
            .is_err());
        assert!(catalog
            .publish(&json!({"name":"bad\u{FFFE}name","path":path}).to_string())
            .is_err());
        let app = catalog
            .publish(&json!({"name":"Editor","path":path}).to_string())
            .unwrap()
            .remove(1);
        fs::rename(&path, path.with_extension("moved")).unwrap();
        assert!(app.open_command().is_err());
        assert_eq!(catalog.list().unwrap().len(), 2);
    }

    #[test]
    fn cover_helper_only_serves_published_apps_and_bounds_png_output() {
        let profile = tempfile::tempdir().unwrap();
        let catalog = Catalog::new(profile.path());
        let path = app_bundle(profile.path(), "Published App");
        let id = catalog
            .publish(&json!({"name":"Published App", "path":path}).to_string())
            .unwrap()[1]
            .id;
        let helper = profile.path().join("capture-helper");
        fs::write(
            &helper,
            b"#!/bin/sh\n[ \"$1\" = --application-cover ] || exit 1\nexec /bin/cat \"$2/Contents/cover.png\"\n",
        )
        .unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let image = STANDARD
            .decode(concat!(
                "iVBORw0KGgoAAAANSUhEUgAAASwAAAGQAQAAAAA8DmDWAAAAJklEQVR4nO3BMQEAAADCoPVPbQwfo",
                "AAAAAAAAAAAAAAAAAAAAD4GPPAAAUmtUTYAAAAASUVORK5CYII="
            ))
            .unwrap();
        let cover_file = path.join("Contents/cover.png");
        assert!(catalog.cover(DESKTOP, &helper).unwrap().is_none());
        assert!(catalog.cover(id + 1, &helper).unwrap().is_none());
        fs::write(&cover_file, &image).unwrap();
        assert_eq!(catalog.cover(id, &helper).unwrap(), Some(image.clone()));
        fs::write(&cover_file, &image[..image.len() - 16]).unwrap();
        assert!(catalog.cover(id, &helper).is_err());
        fs::write(&cover_file, vec![0; MAX_COVER_BYTES + 1]).unwrap();
        assert!(catalog
            .cover(id, &helper)
            .unwrap_err()
            .to_string()
            .contains("too large"));
        fs::remove_file(&cover_file).unwrap();
        assert!(catalog.cover(id, &helper).is_err());
        catalog.unpublish(id).unwrap();
        assert!(catalog.cover(id, &helper).unwrap().is_none());
    }
}
