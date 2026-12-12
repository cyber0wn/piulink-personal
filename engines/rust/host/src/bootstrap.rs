pub(crate) mod windows;

use crate::{
    admin_credentials::{Account, Vault},
    admin_password, identity,
    windows_credentials::WindowsVault,
};
use anyhow::{ensure, Context, Result};
use fs2::FileExt;
use rand::{rngs::OsRng, RngCore};
use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;
use zeroize::Zeroizing;

const MARKER: &str = "piulink-device-access.required";
const PROFILE_FILES: [&str; 3] = ["host.pem", "host-key.pem", "state.json"];
const LEGACY_SETTINGS: [&str; 2] = ["sunshine.conf", "apps.json"];
const LEGACY_FILES: [&str; 3] = [
    "credentials/cacert.pem",
    "credentials/cakey.pem",
    "sunshine_state.json",
];

pub fn installed(profile: &Path, engine: &Path) -> Result<()> {
    let vault = WindowsVault::canonical();
    initialize(
        profile,
        engine,
        || vault.read_if_present(),
        |account| vault.write(&account.username, &account.password),
        windows::publish_directory,
    )
}

pub fn ensure_managed_credential(profile: &Path) -> Result<()> {
    let vault = WindowsVault::canonical();
    reconcile_managed_credential(
        profile,
        || vault.read_if_present(),
        |account| vault.write(&account.username, &account.password),
    )
}

fn reconcile_managed_credential(
    profile: &Path,
    read_account: impl FnOnce() -> Result<Option<Account>>,
    write_account: impl FnOnce(&Account) -> Result<()>,
) -> Result<()> {
    let parent = profile.parent().context("missing Host profile parent")?;
    fs::create_dir_all(parent)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join("RustHost-bootstrap.lock"))?;
    FileExt::lock_exclusive(&lock).context("lock Host profile initialization")?;

    let state_path = profile.join("state.json");
    let bytes = Zeroizing::new(
        fs::read(&state_path).with_context(|| format!("read {}", state_path.display()))?,
    );
    let mut state: Value = serde_json::from_slice(&bytes).context("invalid Host state")?;
    ensure!(state.is_object(), "invalid Host state");

    match read_account()? {
        Some(account) => {
            ensure!(
                !account.username.trim().is_empty()
                    && !account.username.contains([':', '\0'])
                    && !account.password.is_empty(),
                "invalid Windows Host credential"
            );
            if admin_password::matches(&state, &account.username, &account.password) {
                return Ok(());
            }
            if state.get("piulink_pending_admin_verifier_v1").is_some() {
                return Ok(());
            }
            let salt = random_hex::<16>()?;
            let verifier = admin_password::verifier(&account.username, &account.password, &salt);
            admin_password::apply(&mut state, &verifier);
            identity::save(&state_path, &state)?;
        }
        None => {
            let account = Account {
                username: "piulink".to_owned(),
                password: random_hex::<32>()?,
            };
            let salt = random_hex::<16>()?;
            let verifier = admin_password::verifier(&account.username, &account.password, &salt);
            admin_password::apply(&mut state, &verifier);
            if let Some(obj) = state.as_object_mut() {
                obj.remove("piulink_pending_admin_verifier_v1");
            }
            // Write vault first as the durable commit point so any retry adopts the same secret.
            write_account(&account)?;
            identity::save(&state_path, &state)?;
        }
    }
    Ok(())
}

fn path_present(path: &Path, is_directory: bool) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(info) => {
            ensure!(
                if is_directory {
                    info.is_dir()
                } else {
                    info.is_file()
                },
                "unexpected file type at {}",
                path.display()
            );
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("inspect {}", path.display())),
    }
}

fn has_legacy_identity(dir: &Path) -> Result<bool> {
    if !path_present(&dir.join("sunshine_state.json"), false)? {
        // An uninitialized legacy Sunshine install can leave cacert/cakey without sunshine_state.json;
        // without state there are no paired devices or host UUID to preserve, so start fresh.
        if path_present(&dir.join(LEGACY_FILES[0]), false)?
            || path_present(&dir.join(LEGACY_FILES[1]), false)?
        {
            eprintln!(
                "Skipping uninitialized legacy Host config at {} (missing sunshine_state.json); generating fresh Rust Host identity.",
                dir.display()
            );
        }
        return Ok(false);
    }
    has_identity(dir, LEGACY_FILES)
}
fn has_identity(dir: &Path, files: [&str; 3]) -> Result<bool> {
    let mut present = 0;
    for file in files {
        present += usize::from(path_present(&dir.join(file), false)?);
    }
    ensure!(
        present == 0 || present == files.len(),
        "incomplete Host identity at {}",
        dir.display()
    );
    Ok(present == files.len())
}

fn initialize(
    profile: &Path,
    engine: &Path,
    read_account: impl FnOnce() -> Result<Option<Account>>,
    write_account: impl FnOnce(&Account) -> Result<()>,
    publish: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<()> {
    ensure!(
        path_present(&engine.with_file_name(MARKER), false)?,
        "installed Host requires the device access marker"
    );
    let parent = profile.parent().context("missing Host profile parent")?;
    fs::create_dir_all(parent)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join("RustHost-bootstrap.lock"))?;
    FileExt::lock_exclusive(&lock).context("lock Host profile initialization")?;
    if path_present(profile, true)? {
        ensure!(
            has_identity(profile, PROFILE_FILES)?,
            "existing Host profile has no identity"
        );
        // The normal Identity::open validates the files before opening control ports.
        return Ok(());
    }

    let legacy = engine.with_file_name("config");
    let import = has_legacy_identity(&legacy)?;
    let stage = Staging::create(parent)?;
    if import {
        for (source, destination) in LEGACY_FILES.into_iter().zip(PROFILE_FILES) {
            let bytes = Zeroizing::new(fs::read(legacy.join(source))?);
            write_file(&stage.0.join(destination), &bytes)?;
        }
    } else {
        let (certificate, private_key) = windows::new_identity()?;
        write_file(&stage.0.join("host.pem"), &certificate)?;
        write_file(&stage.0.join("host-key.pem"), private_key.as_bytes())?;
    }
    for file in LEGACY_SETTINGS {
        let source = legacy.join(file);
        if path_present(&source, false)? {
            let bytes = Zeroizing::new(fs::read(source)?);
            write_file(&stage.0.join(file), &bytes)?;
        }
    }

    // Reuse the startup parser, key/certificate validation and legacy pairing import.
    let identity = identity::Identity::open(&stage.0)?;
    let id = Uuid::parse_str(&identity.id).context("invalid Host identity")?;
    ensure!(!id.is_nil(), "invalid Host identity");
    let mut state = identity.state()?;
    if import {
        validate_imported_pairings(&state)?;
    }
    if !has_verifier(&state)? {
        let (account, create_account) = match read_account()? {
            Some(account) => (account, false),
            None => (
                Account {
                    username: "piulink".to_owned(),
                    password: random_hex::<32>()?,
                },
                true,
            ),
        };
        ensure!(
            !account.username.trim().is_empty()
                && !account.username.contains([':', '\0'])
                && !account.password.is_empty(),
            "invalid Windows Host credential"
        );
        let salt = random_hex::<16>()?;
        let verifier = admin_password::verifier(&account.username, &account.password, &salt);
        admin_password::apply(&mut state, &verifier);
        identity::save(&stage.0.join("state.json"), &state)?;
        if create_account {
            // A crash after this write leaves a credential that the next attempt can reuse.
            write_account(&account)?;
        }
    }
    drop(identity);
    publish(&stage.0, profile)
}

fn validate_imported_pairings(state: &Value) -> Result<()> {
    crate::paired_clients::list(state)?;
    for device in state["root"]["named_devices"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let pem = device["cert"]
            .as_str()
            .context("missing pairing certificate")?;
        let der = identity::certificate(pem.as_bytes())?;
        x509_parser::parse_x509_certificate(der.as_ref())
            .map_err(|_| anyhow::anyhow!("invalid pairing certificate"))?;
    }
    Ok(())
}

fn has_verifier(state: &Value) -> Result<bool> {
    if admin_password::FIELDS
        .iter()
        .all(|field| state.get(field).is_none())
    {
        return Ok(false);
    }
    ensure!(
        ["username", "salt"]
            .iter()
            .all(|field| state[field].as_str().is_some_and(|value| !value.is_empty()))
            && state["password"].as_str().is_some_and(|value| {
                value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
            }),
        "invalid legacy Host management verifier"
    );
    Ok(true)
}

fn random_hex<const LENGTH: usize>() -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0u8; LENGTH]);
    OsRng.try_fill_bytes(bytes.as_mut())?;
    Ok(Zeroizing::new(hex::encode(bytes.as_ref())))
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

struct Staging(PathBuf);

impl Staging {
    fn create(parent: &Path) -> Result<Self> {
        let dir = parent.join(format!(".RustHost-bootstrap-{}", Uuid::new_v4()));
        windows::create_private_directory(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        for file in PROFILE_FILES.into_iter().chain(LEGACY_SETTINGS).chain(["stream-host.lock"]) {
            let _ = fs::remove_file(self.0.join(file));
        }
        let _ = fs::remove_dir(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsa::traits::PublicKeyParts;
    use serde_json::json;
    use std::cell::RefCell;

    struct Fixture {
        _temp: tempfile::TempDir,
        engine: PathBuf,
        profile: PathBuf,
    }

    impl Fixture {
        fn new(marker: bool) -> Result<Self> {
            let temp = tempfile::tempdir()?;
            let engine = temp.path().join("engine").join("piulink-stream-host.exe");
            fs::create_dir(engine.parent().unwrap())?;
            if marker {
                fs::write(engine.with_file_name(MARKER), [])?;
            }
            Ok(Self {
                profile: temp.path().join("user").join("RustHost"),
                engine,
                _temp: temp,
            })
        }

        fn initialize(
            &self,
            read: impl FnOnce() -> Result<Option<Account>>,
            write: impl FnOnce(&Account) -> Result<()>,
        ) -> Result<()> {
            initialize(
                &self.profile,
                &self.engine,
                read,
                write,
                windows::publish_directory,
            )
        }

        fn begin_legacy(&self) -> Result<PathBuf> {
            let legacy = self.engine.with_file_name("config");
            fs::create_dir_all(legacy.join("credentials"))?;
            Ok(legacy)
        }
    }

    #[test]
    fn missing_marker_leaves_user_state_untouched() -> Result<()> {
        let fixture = Fixture::new(false)?;
        let err = fixture
            .initialize(|| panic!("read vault"), |_| panic!("write vault"))
            .unwrap_err();
        assert!(err.to_string().contains("device access marker"));
        assert!(!fixture.profile.parent().unwrap().exists());
        Ok(())
    }

    #[test]
    fn refuses_incomplete_identity_in_either_location() -> Result<()> {
        let fixture = Fixture::new(true)?;
        let legacy = fixture.begin_legacy()?;
        // When sunshine_state.json exists, missing legacy cert/key must still be rejected.
        fs::write(legacy.join(LEGACY_FILES[2]), b"{}")?;
        let err = fixture
            .initialize(|| panic!("read vault"), |_| panic!("write vault"))
            .unwrap_err();
        assert!(err.to_string().contains("incomplete Host identity"));
        assert!(!fixture.profile.exists());

        fs::create_dir(&fixture.profile)?;
        fs::write(fixture.profile.join(PROFILE_FILES[0]), b"partial Rust cert")?;
        let err = fixture
            .initialize(|| panic!("read vault"), |_| panic!("write vault"))
            .unwrap_err();
        assert!(err.to_string().contains("incomplete Host identity"));
        assert_eq!(
            fs::read(fixture.profile.join(PROFILE_FILES[0]))?,
            b"partial Rust cert"
        );
        assert!(!fixture.profile.join(PROFILE_FILES[1]).exists());
        Ok(())
    }

    #[test]
    fn uninitialized_legacy_without_state_creates_fresh_identity() -> Result<()> {
        let fixture = Fixture::new(true)?;
        let legacy = fixture.begin_legacy()?;
        let (cert, key) = windows::new_identity()?;
        fs::write(legacy.join(LEGACY_FILES[0]), &cert)?;
        fs::write(legacy.join(LEGACY_FILES[1]), key.as_bytes())?;
        fs::write(legacy.join("sunshine.conf"), b"")?;
        fs::write(legacy.join("apps.json"), b"{\"apps\":[]}")?;

        let saved_account = RefCell::new(None::<Account>);
        fixture.initialize(
            || Ok(None),
            |account| {
                saved_account.replace(Some(Account {
                    username: account.username.clone(),
                    password: account.password.clone(),
                }));
                Ok(())
            },
        )?;

        let identity = identity::Identity::open(&fixture.profile)?;
        assert_ne!(identity.public_pem, cert);
        assert!(saved_account.borrow().is_some());
        Ok(())
    }

    #[test]
    fn retry_reuses_committed_credential_and_leaves_complete_identity_unchanged() -> Result<()> {
        let fixture = Fixture::new(true)?;
        let vault = RefCell::new(None::<Account>);
        let interrupted = initialize(
            &fixture.profile,
            &fixture.engine,
            || Ok(None),
            |account| {
                vault.replace(Some(Account {
                    username: account.username.clone(),
                    password: account.password.clone(),
                }));
                Ok(())
            },
            |_, _| anyhow::bail!("interrupted before profile publication"),
        );
        assert!(interrupted.unwrap_err().to_string().contains("interrupted"));
        assert!(!fixture.profile.exists());

        fixture.initialize(
            || {
                let borrowed = vault.borrow();
                let saved = borrowed.as_ref().unwrap();
                Ok(Some(Account {
                    username: saved.username.clone(),
                    password: saved.password.clone(),
                }))
            },
            |_| panic!("replaced a committed credential"),
        )?;
        let identity = identity::Identity::open(&fixture.profile)?;
        let borrowed = vault.borrow();
        let saved = borrowed.as_ref().unwrap();
        assert!(admin_password::matches(
            &identity.state()?,
            &saved.username,
            &saved.password
        ));
        assert_eq!(identity.signing_key.n().bits(), 2048);
        let der = identity::certificate(&identity.public_pem)?;
        let (_, cert) = x509_parser::parse_x509_certificate(der.as_ref())
            .map_err(|_| anyhow::anyhow!("invalid generated certificate"))?;
        assert_eq!(
            cert.signature_algorithm.algorithm.to_id_string(),
            "1.2.840.113549.1.1.11"
        );
        assert_eq!(cert.subject(), cert.issuer());
        drop(identity);

        let before = PROFILE_FILES.map(|file| fs::read(fixture.profile.join(file)).unwrap());
        fixture.initialize(|| panic!("read vault"), |_| panic!("write vault"))?;
        let after = PROFILE_FILES.map(|file| fs::read(fixture.profile.join(file)).unwrap());
        assert_eq!(before, after);
        Ok(())
    }

    #[test]
    fn adopts_legacy_identity_and_pairs_without_overwriting_the_source() -> Result<()> {
        let fixture = Fixture::new(true)?;
        let legacy = fixture.begin_legacy()?;
        let (cert, key) = windows::new_identity()?;
        let (client_cert, _) = windows::new_identity()?;
        let client_pem = String::from_utf8(client_cert)?;
        let host_id = Uuid::new_v4();
        let state = json!({
            "root": {"uniqueid": host_id.to_string(), "devices": [{"certs":[client_pem]}]},
            "username": "legacy-manager",
            "salt": "fixture",
            "password": "0".repeat(64),
        });
        let record = serde_json::to_vec(&state)?;
        fs::write(legacy.join(LEGACY_FILES[0]), &cert)?;
        fs::write(legacy.join(LEGACY_FILES[1]), key.as_bytes())?;
        fs::write(legacy.join(LEGACY_FILES[2]), &record)?;
        fs::write(legacy.join("sunshine.conf"), b"capture = wgc\n")?;
        fs::write(legacy.join("apps.json"), b"{\"apps\":[]}")?;
        fixture.initialize(|| panic!("read vault"), |_| panic!("write vault"))?;

        let identity = identity::Identity::open(&fixture.profile)?;
        assert_eq!(identity.id, host_id.to_string());
        assert_eq!(identity.public_pem, cert);
        let client = identity::certificate(client_pem.as_bytes())?;
        assert!(identity.authorized(client.as_ref())?);
        assert_eq!(identity.state()?["password"], state["password"]);
        assert_eq!(fs::read(legacy.join(LEGACY_FILES[2]))?, record);
        for file in LEGACY_SETTINGS {
            assert_eq!(fs::read(fixture.profile.join(file))?, fs::read(legacy.join(file))?);
        }
        Ok(())
    }

    #[test]
    fn corrupt_legacy_state_cannot_create_a_replacement_identity() -> Result<()> {
        let fixture = Fixture::new(true)?;
        let legacy = fixture.begin_legacy()?;
        let (cert, key) = windows::new_identity()?;
        fs::write(legacy.join(LEGACY_FILES[0]), &cert)?;
        fs::write(legacy.join(LEGACY_FILES[1]), key.as_bytes())?;
        fs::write(legacy.join(LEGACY_FILES[2]), b"{broken state")?;
        assert!(fixture
            .initialize(|| panic!("read vault"), |_| panic!("write vault"))
            .is_err());
        assert!(!fixture.profile.exists());
        assert_eq!(fs::read(legacy.join(LEGACY_FILES[2]))?, b"{broken state");
        Ok(())
    }

    #[test]
    fn reconcile_restores_missing_vault_credential_and_preserves_identity() -> Result<()> {
        let fixture = Fixture::new(true)?;
        fs::create_dir_all(&fixture.profile)?;
        let (cert, key) = windows::new_identity()?;
        let (client_cert, _) = windows::new_identity()?;
        let client_pem = String::from_utf8(client_cert)?;
        let host_id = Uuid::new_v4();
        let initial_state = json!({
            "root": {"uniqueid": host_id.to_string(), "named_devices": [{"uuid": "dev-1", "cert": client_pem}]},
            "username": "legacy-manager",
            "salt": "fixture",
            "password": "0".repeat(64),
        });
        fs::write(fixture.profile.join("host.pem"), &cert)?;
        fs::write(fixture.profile.join("host-key.pem"), key.as_bytes())?;
        fs::write(fixture.profile.join("state.json"), serde_json::to_vec(&initial_state)?)?;

        let written = RefCell::new(None::<Account>);
        reconcile_managed_credential(
            &fixture.profile,
            || Ok(None),
            |account| {
                written.replace(Some(Account {
                    username: account.username.clone(),
                    password: account.password.clone(),
                }));
                Ok(())
            },
        )?;

        let saved = written.borrow();
        let saved = saved.as_ref().expect("new account written to vault");
        let id = identity::Identity::open(&fixture.profile)?;
        let updated = id.state()?;
        assert_eq!(updated["root"]["uniqueid"], host_id.to_string());
        assert_eq!(updated["root"]["named_devices"][0]["uuid"], "dev-1");
        assert!(admin_password::matches(&updated, &saved.username, &saved.password));
        Ok(())
    }

    #[test]
    fn reconcile_is_noop_when_vault_matches_state() -> Result<()> {
        let fixture = Fixture::new(true)?;
        let vault = RefCell::new(None::<Account>);
        fixture.initialize(
            || Ok(None),
            |account| {
                vault.replace(Some(Account {
                    username: account.username.clone(),
                    password: account.password.clone(),
                }));
                Ok(())
            },
        )?;
        let before = fs::read(fixture.profile.join("state.json"))?;
        let existing = vault.into_inner().unwrap();
        reconcile_managed_credential(
            &fixture.profile,
            || {
                Ok(Some(Account {
                    username: existing.username.clone(),
                    password: existing.password.clone(),
                }))
            },
            |_| panic!("vault should not be rewritten when state already matches"),
        )?;
        assert_eq!(fs::read(fixture.profile.join("state.json"))?, before);
        Ok(())
    }

    #[test]
    fn reconcile_adopts_existing_vault_credential_into_mismatched_state() -> Result<()> {
        let fixture = Fixture::new(true)?;
        fs::create_dir_all(&fixture.profile)?;
        let (cert, key) = windows::new_identity()?;
        let host_id = Uuid::new_v4();
        let initial_state = json!({
            "root": {"uniqueid": host_id.to_string(), "named_devices": []},
            "username": "legacy-manager",
            "salt": "fixture",
            "password": "0".repeat(64),
        });
        fs::write(fixture.profile.join("host.pem"), &cert)?;
        fs::write(fixture.profile.join("host-key.pem"), key.as_bytes())?;
        fs::write(fixture.profile.join("state.json"), serde_json::to_vec(&initial_state)?)?;

        reconcile_managed_credential(
            &fixture.profile,
            || {
                Ok(Some(Account {
                    username: "piulink".to_owned(),
                    password: Zeroizing::new("durable-vault-secret".to_owned()),
                }))
            },
            |_| panic!("existing durable vault account should not be overwritten"),
        )?;

        let id = identity::Identity::open(&fixture.profile)?;
        let updated = id.state()?;
        assert_eq!(updated["root"]["uniqueid"], host_id.to_string());
        assert!(admin_password::matches(&updated, "piulink", "durable-vault-secret"));
        Ok(())
    }
}
