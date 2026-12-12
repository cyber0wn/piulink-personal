use crate::admin_credentials::{Account, Vault};
use anyhow::{ensure, Context, Result};
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::Win32::Security::Credentials::{
    CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_MAX_CREDENTIAL_BLOB_SIZE,
    CRED_MAX_USERNAME_LENGTH, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
};
use windows_core::{HRESULT, PCWSTR, PWSTR};
use zeroize::Zeroizing;

const TARGET: &str = "ATIPiu Labs/PiuLink Host/Sunshine control";

#[derive(Clone)]
pub struct WindowsVault(Vec<u16>);

impl WindowsVault {
    pub fn canonical() -> Self {
        Self(TARGET.encode_utf16().chain([0]).collect())
    }

    pub fn validate(username: &str, password: &str) -> Result<()> {
        ensure!(
            username.encode_utf16().count() <= CRED_MAX_USERNAME_LENGTH as usize,
            "Invalid Username"
        );
        ensure!(
            password.encode_utf16().count() * 2 <= CRED_MAX_CREDENTIAL_BLOB_SIZE as usize,
            "Password is too long for Windows Credential Manager"
        );
        Ok(())
    }
    pub fn read_if_present(&self) -> Result<Option<Account>> {
        let mut result = std::ptr::null_mut();
        let read = unsafe {
            CredReadW(
                PCWSTR(self.0.as_ptr()),
                CRED_TYPE_GENERIC,
                None,
                &mut result,
            )
        };
        if let Err(error) = read {
            if error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0) {
                return Ok(None);
            }
            return Err(error.into());
        }
        let acquired = NativeCredential(result);
        let entry = unsafe { acquired.0.as_ref() }.context("Missing Windows credential")?;
        let length = entry.CredentialBlobSize as usize;
        ensure!(
            length > 0 && length % 2 == 0 && !entry.CredentialBlob.is_null(),
            "Invalid Windows credential"
        );
        // This is the UTF-16LE blob used by existing native Host and CLI builds.
        let bytes = unsafe { std::slice::from_raw_parts(entry.CredentialBlob, length) };
        let utf16 = Zeroizing::new(
            bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect::<Vec<_>>(),
        );
        ensure!(
            !entry.UserName.is_null(),
            "Missing Windows credential username"
        );
        Ok(Some(Account {
            username: unsafe { entry.UserName.to_string() }?,
            password: Zeroizing::new(String::from_utf16(&utf16)?),
        }))
    }
}

struct NativeCredential(*mut CREDENTIALW);

impl Drop for NativeCredential {
    fn drop(&mut self) {
        unsafe { CredFree(self.0.cast()) };
    }
}

impl Vault for WindowsVault {
    fn read(&self) -> Result<Account> {
        self.read_if_present()?
            .context("Missing Windows credential")
    }

    fn write(&self, username: &str, password: &str) -> Result<()> {
        Self::validate(username, password)?;
        let mut name = username.encode_utf16().chain([0]).collect::<Vec<_>>();
        let mut secret = Zeroizing::new(
            password
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let credential = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            // The API consumes these buffers synchronously and does not modify them.
            TargetName: PWSTR(self.0.as_ptr().cast_mut()),
            UserName: PWSTR(name.as_mut_ptr()),
            CredentialBlobSize: secret.len().try_into()?,
            CredentialBlob: secret.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        unsafe { CredWriteW(&credential, 0) }?;
        Ok(())
    }
}

#[cfg(test)]
pub struct SyntheticVault {
    pub vault: WindowsVault,
}

#[cfg(test)]
impl SyntheticVault {
    pub fn new() -> Self {
        let name = format!(
            "ATIPiu Labs/PiuLink host disposable rotation fixture/{}",
            uuid::Uuid::new_v4()
        );
        Self {
            vault: WindowsVault(name.encode_utf16().chain([0]).collect()),
        }
    }

    pub fn clear(&self) -> Result<()> {
        use windows::Win32::Security::Credentials::CredDeleteW;
        unsafe { CredDeleteW(PCWSTR(self.vault.0.as_ptr()), CRED_TYPE_GENERIC, None) }?;
        Ok(())
    }
}

#[cfg(test)]
impl Drop for SyntheticVault {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}
