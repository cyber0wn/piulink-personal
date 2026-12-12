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
    Foundation::LocalFree,
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
    Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH},
};
use zeroize::{Zeroize, Zeroizing};

const LEGACY_VERSION: &[u8] = b"PIULINK-UNLOCK\0\x01";
const VERSION: &[u8] = b"PIULINK-UNLOCK\0\x02";
const ENTROPY: &[u8] = b"ATIPiu Labs/PiuLink Windows/Auto unlock/1";
const SEALED_LIMIT: usize = 8 * 1024;
const MAX_CREDENTIAL_CHARS: usize = 128;

pub(crate) struct UnlockStore {
    directory: PathBuf,
}

impl UnlockStore {
    pub(crate) fn local() -> Result<Self, String> {
        let local = std::env::var_os("LOCALAPPDATA")
            .filter(|path| !path.is_empty())
            .ok_or("无法找到 Windows 本地应用数据目录。")?;
        Ok(Self {
            directory: PathBuf::from(local)
                .join("ATIPiu Labs")
                .join("PiuLink Client")
                .join("unlock"),
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(directory: PathBuf) -> Self {
        Self { directory }
    }

    fn path(&self, id: Uuid) -> Result<PathBuf, String> {
        if id.is_nil() {
            return Err("设备 ID 无效。".into());
        }
        Ok(self.directory.join(format!("{}.bin", id.as_hyphenated())))
    }

    pub(crate) fn has(&self, id: Uuid) -> bool {
        let mut version = [0_u8; VERSION.len()];
        self.path(id).ok().and_then(|path| File::open(path).ok())
            .is_some_and(|mut file| file.read_exact(&mut version).is_ok() && version == VERSION)
    }

    pub(crate) fn load(&self, id: Uuid, host: Uuid, pin: [u8; 32]) -> Result<Option<Zeroizing<String>>, String> {
        let path = self.path(id)?;
        let Some(bytes) = read_bounded(&path, SEALED_LIMIT)? else {
            return Ok(None);
        };
        // Version 1 contains no peer identity. A new explicit save binds the credential.
        if bytes.starts_with(LEGACY_VERSION) { return Ok(None); }
        let payload = bytes
            .strip_prefix(VERSION)
            .ok_or("已保存的解锁凭据格式无效。")?;
        let plain = dpapi(payload, false)?;
        if plain.len() <= 64 || plain[..16] != *id.as_bytes() || plain[16..32] != *host.as_bytes() || plain[32..64] != pin {
            return Ok(None);
        }
        let text = String::from_utf8(plain[64..].to_vec())
            .map_err(|_| "已保存的解锁凭据已损坏。".to_owned())?;
        let text = Zeroizing::new(text);
        if !valid_credential(&text) {
            return Err("已保存的解锁凭据无效。".into());
        }
        Ok(Some(text))
    }

    pub(crate) fn save(&self, id: Uuid, host: Uuid, pin: [u8; 32], credential: &str) -> Result<(), String> {
        if !valid_credential(credential) {
            return Err("解锁密码不能为空、包含空字符或超过 128 个字符。".into());
        }
        let path = self.path(id)?;
        let parent = path.parent().ok_or("无法定位解锁凭据目录。")?;
        fs::create_dir_all(parent).map_err(|_| "无法创建解锁凭据目录。".to_owned())?;
        let mut plain = Zeroizing::new(Vec::with_capacity(64 + credential.len()));
        plain.extend_from_slice(id.as_bytes());
        plain.extend_from_slice(host.as_bytes());
        plain.extend_from_slice(&pin);
        plain.extend_from_slice(credential.as_bytes());
        let encrypted = dpapi(&plain, true)?;
        let mut framed = Vec::with_capacity(VERSION.len() + encrypted.len());
        framed.extend_from_slice(VERSION);
        framed.extend_from_slice(&encrypted);

        let temp = parent.join(format!(".{}.{}.tmp", id.as_hyphenated(), Uuid::new_v4()));
        let write_result = (|| -> Result<(), String> {
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(&temp)
                .map_err(|_| "无法写入解锁凭据文件。".to_owned())?;
            file.write_all(&framed)
                .and_then(|()| file.sync_all())
                .map_err(|_| "保存解锁凭据失败。".to_owned())?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&temp);
            return Err(err);
        }
        let moved = unsafe {
            MoveFileExW(
                wide(temp.as_os_str()).as_ptr(),
                wide(path.as_os_str()).as_ptr(),
                MOVEFILE_WRITE_THROUGH | MOVEFILE_REPLACE_EXISTING,
            )
        };
        if moved == 0 {
            let _ = fs::remove_file(&temp);
            return Err("无法更新解锁凭据文件。".into());
        }
        Ok(())
    }

    pub(crate) fn remove(&self, id: Uuid) -> Result<(), String> {
        let path = self.path(id)?;
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(_) => Err("无法清除解锁凭据。".into()),
        }
    }
}

pub(crate) fn has(id: Uuid) -> bool {
    UnlockStore::local().is_ok_and(|store| store.has(id))
}

pub(crate) fn load(id: Uuid, host: Uuid, pin: [u8; 32]) -> Result<Option<Zeroizing<String>>, String> {
    UnlockStore::local()?.load(id, host, pin)
}

pub(crate) fn save(id: Uuid, host: Uuid, pin: [u8; 32], credential: &str) -> Result<(), String> {
    UnlockStore::local()?.save(id, host, pin, credential)
}

pub(crate) fn remove(id: Uuid) -> Result<(), String> {
    UnlockStore::local()?.remove(id)
}

fn valid_credential(credential: &str) -> bool {
    !credential.is_empty()
        && credential.chars().count() <= MAX_CREDENTIAL_CHARS
        && !credential.contains('\0')
}

fn read_bounded(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, String> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("无法读取已保存的解锁凭据。".into()),
    };
    let mut out = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = file
            .read(&mut chunk)
            .map_err(|_| "读取解锁凭据失败。".to_owned())?;
        if n == 0 {
            return Ok(Some(out));
        }
        if out.len() + n > limit {
            return Err("解锁凭据文件大小超出限制。".into());
        }
        out.extend_from_slice(&chunk[..n]);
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

fn dpapi(bytes: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>, String> {
    if bytes.is_empty() || bytes.len() > SEALED_LIMIT {
        return Err("解锁凭据长度无效。".into());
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
        return Err("DPAPI 解锁凭据加解密失败。".into());
    }
    let bytes = unsafe {
        let slice = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = (slice.len() <= SEALED_LIMIT).then(|| Zeroizing::new(slice.to_vec()));
        slice.zeroize();
        LocalFree(output.pbData.cast());
        result
    };
    bytes.ok_or_else(|| "解锁凭据长度超出限制。".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temporary(PathBuf);

    impl Temporary {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("piulink-unlock-store-{}", Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Temporary {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn dpapi_round_trip_saves_loads_and_removes_per_device() {
        let temp = Temporary::new();
        let store = UnlockStore::for_test(temp.0.clone());
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();

        assert!(!store.has(id));
        assert_eq!(store.load(id, id, [2; 32]).unwrap(), None);

        store.save(id, id, [2; 32], "042001").unwrap();
        assert!(store.has(id));
        assert!(!store.has(other));
        assert_eq!(store.load(id, id, [2; 32]).unwrap().as_deref().map(String::as_str), Some("042001"));

        assert!(store.load(id, other, [2; 32]).unwrap().is_none());
        assert!(store.load(id, id, [3; 32]).unwrap().is_none());
        let on_disk = fs::read(store.path(id).unwrap()).unwrap();
        assert!(on_disk.starts_with(VERSION));
        assert!(!on_disk.windows(6).any(|w| w == b"042001"));

        fs::write(store.path(other).unwrap(), &on_disk).unwrap();
        assert!(store.load(other, id, [2; 32]).unwrap().is_none());
        let mut legacy = LEGACY_VERSION.to_vec();
        legacy.extend_from_slice(&dpapi(b"042001", true).unwrap());
        fs::write(store.path(other).unwrap(), legacy).unwrap();
        assert!(!store.has(other));
        assert!(store.load(other, id, [2; 32]).unwrap().is_none());
        store.remove(id).unwrap();
        assert!(!store.has(id));
        assert_eq!(store.load(id, id, [2; 32]).unwrap(), None);
    }

    #[test]
    fn rejects_empty_nil_or_corrupted_payload() {
        let temp = Temporary::new();
        let store = UnlockStore::for_test(temp.0.clone());
        let id = Uuid::new_v4();

        assert!(store.save(Uuid::nil(), id, [2; 32], "042001").is_err());
        assert!(store.save(id, id, [2; 32], "").is_err());

        store.save(id, id, [2; 32], "042001").unwrap();
        let path = store.path(id).unwrap();
        let mut raw = fs::read(&path).unwrap();
        let mid = raw.len() / 2;
        raw[mid] ^= 0xff;
        fs::write(&path, &raw).unwrap();
        assert!(store.load(id, id, [2; 32]).is_err());
    }
}
