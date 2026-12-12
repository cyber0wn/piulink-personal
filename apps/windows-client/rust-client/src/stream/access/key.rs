use sha2::{Digest, Sha256};
use std::ptr::null;
use windows_sys::{
    core::{w, HRESULT, PCWSTR},
    Win32::{
        Foundation::{NTE_BAD_KEYSET, NTE_EXISTS, NTE_NOT_FOUND},
        Security::Cryptography::*,
    },
};

const NAME: PCWSTR = w!("PiuLink Device Access v1");
const SPKI_PREFIX: &[u8] = &[
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08, 0x2A,
    0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
];

struct Handle(NCRYPT_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                NCryptFreeObject(self.0);
            }
        }
    }
}

pub(super) struct DeviceKey(Handle);

impl DeviceKey {
    pub fn open_or_create() -> Result<Self, String> {
        Self::open_or_create_named(NAME)
    }

    fn open_or_create_named(name: PCWSTR) -> Result<Self, String> {
        let platform = provider(MS_PLATFORM_CRYPTO_PROVIDER).ok();
        if let Some(provider) = &platform {
            if let Ok(Some(handle)) = open(provider, name) {
                return Self::inspect(handle);
            }
        }
        let software = provider(MS_KEY_STORAGE_PROVIDER)?;
        if let Some(handle) = open(&software, name).map_err(error)? {
            return Self::inspect(handle);
        }
        if let Some(provider) = &platform {
            if let Ok(handle) = create(provider, name) {
                return Self::inspect(handle);
            }
        }
        Self::inspect(create(&software, name).map_err(error)?)
    }

    fn inspect(handle: Handle) -> Result<Self, String> {
        let group = get::<12>(&handle, NCRYPT_ALGORITHM_GROUP_PROPERTY)?;
        let expected: Vec<_> = "ECDSA"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        if group.as_slice() != expected
            || u32::from_le_bytes(get(&handle, NCRYPT_LENGTH_PROPERTY)?) != 256
            || u32::from_le_bytes(get(&handle, NCRYPT_EXPORT_POLICY_PROPERTY)?) != 0
        {
            return Err("本机设备签名密钥的类型或导出策略不受支持。".into());
        }
        Ok(Self(handle))
    }

    pub fn public_key(&self) -> Result<Vec<u8>, String> {
        let mut bytes = [0; 72];
        let mut read = 0;
        status(unsafe {
            NCryptExportKey(
                self.0 .0,
                0,
                BCRYPT_ECCPUBLIC_BLOB,
                null(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                &mut read,
                NCRYPT_SILENT_FLAG,
            )
        })
        .map_err(error)?;
        if read != 72
            || bytes[..4] != BCRYPT_ECDSA_PUBLIC_P256_MAGIC.to_le_bytes()
            || bytes[4..8] != 32u32.to_le_bytes()
        {
            return Err("本机设备公钥的格式不受支持。".into());
        }
        Ok([SPKI_PREFIX, &bytes[8..]].concat())
    }

    pub fn sign(&self, message: &[u8]) -> Result<Vec<u8>, String> {
        let hash = Sha256::digest(message);
        let mut signature = [0; 64];
        let mut written = 0;
        status(unsafe {
            NCryptSignHash(
                self.0 .0,
                null(),
                hash.as_ptr(),
                hash.len() as u32,
                signature.as_mut_ptr(),
                signature.len() as u32,
                &mut written,
                NCRYPT_SILENT_FLAG,
            )
        })
        .map_err(error)?;
        if written != 64 {
            return Err("本机设备签名的格式不受支持。".into());
        }
        Ok(der_signature(&signature))
    }

    #[cfg(test)]
    pub(super) fn with_fixture<R>(run: impl FnOnce(&Self) -> R) -> R {
        struct Cleanup(DeviceKey);

        impl Drop for Cleanup {
            fn drop(&mut self) {
                if unsafe { NCryptDeleteKey(self.0 .0 .0, NCRYPT_SILENT_FLAG) } == 0 {
                    self.0 .0 .0 = 0;
                }
            }
        }

        let name: Vec<_> = format!(
            "PiuLink Rust authorization fixture {}",
            uuid::Uuid::new_v4()
        )
        .encode_utf16()
        .chain([0])
        .collect();
        let provider = provider(MS_KEY_STORAGE_PROVIDER).unwrap();
        let key = Cleanup(Self::inspect(create(&provider, name.as_ptr()).unwrap()).unwrap());
        run(&key.0)
    }
}

fn provider(name: PCWSTR) -> Result<Handle, String> {
    let mut handle = 0;
    status(unsafe { NCryptOpenStorageProvider(&mut handle, name, 0) }).map_err(error)?;
    Ok(Handle(handle))
}

fn open(provider: &Handle, name: PCWSTR) -> Result<Option<Handle>, HRESULT> {
    let mut handle = 0;
    match unsafe { NCryptOpenKey(provider.0, &mut handle, name, 0, NCRYPT_SILENT_FLAG) } {
        0 => Ok(Some(Handle(handle))),
        NTE_BAD_KEYSET | NTE_NOT_FOUND => Ok(None),
        code => Err(code),
    }
}

fn create(provider: &Handle, name: PCWSTR) -> Result<Handle, HRESULT> {
    let mut handle = 0;
    let code = unsafe {
        NCryptCreatePersistedKey(
            provider.0,
            &mut handle,
            BCRYPT_ECDSA_P256_ALGORITHM,
            name,
            0,
            NCRYPT_SILENT_FLAG,
        )
    };
    if code == NTE_EXISTS {
        return open(provider, name)?.ok_or(NTE_NOT_FOUND);
    }
    status(code)?;
    let handle = Handle(handle);
    set(&handle, NCRYPT_EXPORT_POLICY_PROPERTY, 0)?;
    set(
        &handle,
        NCRYPT_KEY_USAGE_PROPERTY,
        NCRYPT_ALLOW_SIGNING_FLAG,
    )?;
    match unsafe { NCryptFinalizeKey(handle.0, NCRYPT_SILENT_FLAG) } {
        NTE_EXISTS => open(provider, name)?.ok_or(NTE_NOT_FOUND),
        code => status(code).map(|()| handle),
    }
}

fn get<const N: usize>(handle: &Handle, property: PCWSTR) -> Result<[u8; N], String> {
    let mut value = [0; N];
    let mut count = 0;
    status(unsafe {
        NCryptGetProperty(
            handle.0,
            property,
            value.as_mut_ptr(),
            N as u32,
            &mut count,
            0,
        )
    })
    .map_err(error)?;
    if count != N as u32 {
        return Err("本机设备签名密钥的属性格式不受支持。".into());
    }
    Ok(value)
}

fn set(handle: &Handle, property: PCWSTR, value: u32) -> Result<(), HRESULT> {
    status(unsafe { NCryptSetProperty(handle.0, property, value.to_le_bytes().as_ptr(), 4, 0) })
}

fn status(code: HRESULT) -> Result<(), HRESULT> {
    if code == 0 {
        Ok(())
    } else {
        Err(code)
    }
}

fn error(code: HRESULT) -> String {
    format!("无法读取或使用本机设备签名密钥（{:#010x}）。", code as u32)
}

fn der_signature(raw: &[u8; 64]) -> Vec<u8> {
    let mut data = vec![0x30, 0];
    for bytes in raw.chunks_exact(32) {
        let first = bytes
            .iter()
            .position(|byte| *byte != 0)
            .unwrap_or(bytes.len() - 1);
        let significant = &bytes[first..];
        let prefix = significant[0] & 0x80 != 0;
        data.extend([0x02, (significant.len() + usize::from(prefix)) as u8]);
        if prefix {
            data.push(0);
        }
        data.extend_from_slice(significant);
    }
    data[1] = (data.len() - 2) as u8;
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    #[test]
    fn clears_redundant_sign_bytes_and_keeps_integers_positive() {
        let mut raw = [0; 64];
        raw[31] = 0x80;
        raw[63] = 1;
        assert_eq!(
            der_signature(&raw),
            [0x30, 7, 0x02, 2, 0x00, 0x80, 0x02, 1, 1]
        );
    }

    #[test]
    fn temporary_cng_key_is_persisted_signs_and_cannot_export() {
        let name: Vec<_> = format!("PiuLink Rust stream test {}", uuid::Uuid::new_v4())
            .encode_utf16()
            .chain([0])
            .collect();
        let software = provider(MS_KEY_STORAGE_PROVIDER).unwrap();
        let mut key = DeviceKey::inspect(create(&software, name.as_ptr()).unwrap()).unwrap();
        let result = (|| {
            let public = key.public_key()?;
            let signature = key.sign(b"test challenge")?;
            let reopened = DeviceKey::open_or_create_named(name.as_ptr())?;
            assert_eq!(reopened.public_key()?, public);
            assert_eq!(public.len(), 91);
            assert!((8..=72).contains(&signature.len()));
            let mut size = 0;
            assert_ne!(
                unsafe {
                    NCryptExportKey(
                        key.0 .0,
                        0,
                        BCRYPT_ECCPRIVATE_BLOB,
                        null(),
                        null_mut(),
                        0,
                        &mut size,
                        NCRYPT_SILENT_FLAG,
                    )
                },
                0
            );
            Ok::<(), String>(())
        })();
        if unsafe { NCryptDeleteKey(key.0 .0, NCRYPT_SILENT_FLAG) } == 0 {
            key.0 .0 = 0;
        }
        result.unwrap();
    }
}
