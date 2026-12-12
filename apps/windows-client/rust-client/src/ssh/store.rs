use super::{Error, HostKeyPin, Identity, Profile, MAX_KEY_SIZE};
use rand::rngs::OsRng;
use rsa::pkcs8::EncodePrivateKey;
use russh::keys::PrivateKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    ptr::null,
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{GetLastError, LocalFree, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS},
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
    Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH},
};
use zeroize::{Zeroize, Zeroizing};

const IDENTITY_FILE: &str = "ssh-device-v1";
const VERSION: &[u8] = b"PIULINK-SSH\0\x01";
const ENTROPY: &[u8] = b"ATIPiu Labs/PiuLink Windows/SSH device key/1";
const SEALED_LIMIT: usize = 64 * 1024;
const PROFILE_LIMIT: usize = 2 * 1024;

/// The caller supplies the current user's application-data directory.
pub struct Store {
    directory: PathBuf,
}

#[derive(Deserialize, Serialize)]
struct StoredProfile {
    host: String,
    port: u16,
    user: String,
}

impl Store {
    pub fn new(application_data: &Path) -> Self {
        Self {
            directory: application_data.join("ssh"),
        }
    }

    pub fn profile(&self, device: Uuid) -> Result<Option<Profile>, Error> {
        let Some(bytes) = read_bounded(&self.profile_path(device)?, PROFILE_LIMIT)? else {
            return Ok(None);
        };
        let saved: StoredProfile =
            serde_json::from_slice(&bytes).map_err(|_| Error::InvalidProfile)?;
        Profile::new(&saved.host, saved.port, &saved.user).map(Some)
    }

    pub fn save_profile(&self, device: Uuid, profile: &Profile) -> Result<(), Error> {
        let saved = StoredProfile {
            host: profile.host().to_owned(),
            port: profile.port(),
            user: profile.user().to_owned(),
        };
        let bytes = serde_json::to_vec(&saved).map_err(|_| Error::Storage)?;
        if commit_file(&self.profile_path(device)?, &bytes, true)? {
            Ok(())
        } else {
            Err(Error::Storage)
        }
    }

    pub fn remove_profile(&self, device: Uuid) -> Result<(), Error> {
        match fs::remove_file(self.profile_path(device)?) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(_) => Err(Error::Storage),
        }
    }

    /// Creates the Windows device's key once. Invalid existing material needs user recovery.
    pub fn device_identity(&self) -> Result<Identity, Error> {
        let path = self.directory.join(IDENTITY_FILE);
        if let Some(stored) = read_bounded(&path, SEALED_LIMIT)? {
            return open_identity(&stored);
        }

        // Match Android's RSA-3072 device key. SSH authentication uses only SHA-2 signatures.
        let key = rsa::RsaPrivateKey::new(&mut OsRng, 3072).map_err(|_| Error::InvalidIdentity)?;
        let pem = key
            .to_pkcs8_pem(Default::default())
            .map_err(|_| Error::InvalidIdentity)?;
        let identity = Identity::from_openssh(&pem, None)?;
        let secret = identity.0.to_bytes().map_err(|_| Error::InvalidIdentity)?;
        let sealed = dpapi(&secret, true)?;
        let mut stored = Vec::with_capacity(VERSION.len() + sealed.len());
        stored.extend_from_slice(VERSION);
        stored.extend_from_slice(&sealed);
        if commit_file(&path, &stored, false)? {
            Ok(identity)
        } else {
            let stored = read_bounded(&path, SEALED_LIMIT)?.ok_or(Error::Storage)?;
            open_identity(&stored)
        }
    }

    pub fn host_pin(&self, profile: &Profile) -> Result<Option<HostKeyPin>, Error> {
        let path = self.pin_path(profile);
        read_bounded(&path, MAX_KEY_SIZE)?
            .as_deref()
            .map(|key| HostKeyPin::from_saved(profile, key))
            .transpose()
    }

    /// Call only after the user confirms the presented host fingerprint.
    pub fn remember_host(&self, profile: &Profile, pin: &HostKeyPin) -> Result<(), Error> {
        if pin.endpoint() != profile.endpoint() {
            return Err(Error::InvalidPin);
        }
        if commit_file(&self.pin_path(profile), pin.public_key_bytes(), false)? {
            return Ok(());
        }
        match self.host_pin(profile)? {
            Some(saved) if saved == *pin => Ok(()),
            Some(saved) => Err(Error::HostKeyChanged {
                expected: saved.fingerprint().to_owned(),
                presented: pin.fingerprint().to_owned(),
            }),
            None => Err(Error::Storage),
        }
    }

    fn pin_path(&self, profile: &Profile) -> PathBuf {
        let endpoint_id = Sha256::digest(profile.endpoint().as_bytes());
        self.directory
            .join("known-hosts")
            .join(format!("{endpoint_id:x}.pub"))
    }

    fn profile_path(&self, device: Uuid) -> Result<PathBuf, Error> {
        if device.is_nil() {
            return Err(Error::InvalidProfile);
        }
        Ok(self
            .directory
            .join("devices")
            .join(format!("{device}.json")))
    }
}

fn open_identity(bytes: &[u8]) -> Result<Identity, Error> {
    let sealed = bytes
        .strip_prefix(VERSION)
        .filter(|sealed| !sealed.is_empty())
        .ok_or(Error::InvalidIdentity)?;
    let unsealed = dpapi(sealed, false)?;
    let key = PrivateKey::from_bytes(&unsealed).map_err(|_| Error::InvalidIdentity)?;
    Identity::from_key(key)
}

fn read_bounded(path: &Path, max_size: usize) -> Result<Option<Vec<u8>>, Error> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Error::Storage),
    };
    let mut bytes = Vec::new();
    file.take(max_size as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::Storage)?;
    if bytes.len() > max_size {
        return Err(Error::Storage);
    }
    Ok(Some(bytes))
}

fn commit_file(path: &Path, bytes: &[u8], replace: bool) -> Result<bool, Error> {
    let directory = path.parent().ok_or(Error::Storage)?;
    fs::create_dir_all(directory).map_err(|_| Error::Storage)?;
    let temporary = directory.join(format!(".{}.tmp", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|_| Error::Storage)?;
    if file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .is_err()
    {
        drop(file);
        let _ = fs::remove_file(&temporary);
        return Err(Error::Storage);
    }
    drop(file);
    let result = move_file(&temporary, path, replace);
    if !matches!(result, Ok(true)) {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub(super) fn move_file(temporary: &Path, path: &Path, replace: bool) -> Result<bool, Error> {
    let staged = wide(temporary.as_os_str());
    let target = wide(path.as_os_str());
    let flags = if replace {
        MOVEFILE_WRITE_THROUGH | MOVEFILE_REPLACE_EXISTING
    } else {
        MOVEFILE_WRITE_THROUGH
    };
    let moved = unsafe { MoveFileExW(staged.as_ptr(), target.as_ptr(), flags) };
    if moved != 0 {
        return Ok(true);
    }
    let reason = unsafe { GetLastError() };
    match reason {
        ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS => Ok(false),
        _ => Err(Error::Storage),
    }
}

fn wide(path: &OsStr) -> Vec<u16> {
    path.encode_wide().chain([0]).collect()
}

fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr().cast_mut(),
    }
}

fn dpapi(bytes: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>, Error> {
    if bytes.is_empty() || bytes.len() > SEALED_LIMIT {
        return Err(Error::InvalidIdentity);
    }
    let input = blob(bytes);
    let entropy = blob(ENTROPY);
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 || output.pbData.is_null() {
        return Err(Error::InvalidIdentity);
    }
    let bytes = unsafe {
        let slice = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = (slice.len() <= SEALED_LIMIT).then(|| Zeroizing::new(slice.to_vec()));
        slice.zeroize();
        LocalFree(output.pbData.cast());
        result
    };
    bytes.ok_or(Error::InvalidIdentity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::tests::ephemeral_key;

    struct Temporary(PathBuf);

    impl Temporary {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("piulink-ssh-store-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    #[test]
    fn devices_store_only_their_own_ssh_metadata() {
        let temporary = Temporary::new();
        let store = Store::new(&temporary.0);
        let device = Uuid::new_v4();
        let other = Uuid::new_v4();
        let first = Profile::new("HOST.Example", 2223, "fixture").unwrap();
        let revised = Profile::new("server.example", 22, "another").unwrap();
        assert_eq!(store.profile(device).unwrap(), None);
        assert_eq!(
            store.save_profile(Uuid::nil(), &first),
            Err(Error::InvalidProfile)
        );
        store.save_profile(device, &first).unwrap();
        assert_eq!(store.profile(device).unwrap(), Some(first));
        assert_eq!(store.profile(other).unwrap(), None);
        store.save_profile(device, &revised).unwrap();
        assert_eq!(store.profile(device).unwrap(), Some(revised));
        store.remove_profile(device).unwrap();
        assert_eq!(store.profile(device).unwrap(), None);
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn pin_is_port_bound_and_never_replaced_on_conflict() {
        let temporary = Temporary::new();
        let store = Store::new(&temporary.0);
        let profile = Profile::new("127.0.0.1", 2223, "fixture").unwrap();
        let other_port = Profile::new("127.0.0.1", 2224, "fixture").unwrap();
        let first = HostKeyPin::from_key(profile.endpoint(), ephemeral_key().public_key()).unwrap();
        let other = HostKeyPin::from_key(profile.endpoint(), ephemeral_key().public_key()).unwrap();
        assert_eq!(store.host_pin(&profile).unwrap(), None);
        assert_eq!(
            store.remember_host(&other_port, &first),
            Err(Error::InvalidPin)
        );
        store.remember_host(&profile, &first).unwrap();
        store.remember_host(&profile, &first).unwrap();
        assert_eq!(store.host_pin(&profile).unwrap(), Some(first));
        assert_eq!(store.host_pin(&other_port).unwrap(), None);
        assert!(matches!(
            store.remember_host(&profile, &other),
            Err(Error::HostKeyChanged { .. })
        ));
    }

    #[test]
    fn dpapi_round_trip_never_accepts_a_modified_device_key_as_a_new_identity() {
        let temporary = Temporary::new();
        let store = Store::new(&temporary.0);
        let first = store.device_identity().unwrap().public_key().unwrap();
        assert!(first.starts_with("ssh-rsa "));
        let path = store.directory.join(IDENTITY_FILE);
        let mut ciphertext = fs::read(&path).unwrap();
        assert!(ciphertext.starts_with(VERSION));
        assert!(!ciphertext.windows(11).any(|part| part == b"PRIVATE KEY"));
        assert_eq!(
            store.device_identity().unwrap().public_key().unwrap(),
            first
        );
        let offset = ciphertext.len() / 2;
        ciphertext[offset] ^= 1;
        fs::write(&path, &ciphertext).unwrap();
        assert!(matches!(
            store.device_identity(),
            Err(Error::InvalidIdentity)
        ));
        assert_eq!(fs::read(&path).unwrap(), ciphertext);
    }
}
