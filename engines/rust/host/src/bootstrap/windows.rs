use anyhow::{ensure, Context, Result};
use rsa::pkcs8::{der::Document, LineEnding};
use std::{
    ffi::c_void,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    slice,
};
use windows_core::{w, HRESULT, PWSTR};
use windows_sys::Win32::{
    Foundation::{LocalFree, SYSTEMTIME},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        Cryptography::{
            szOID_RSA_SHA256RSA, CertCreateSelfSignCertificate, CertFreeCertificateContext,
            CertStrToNameW, NCryptCreatePersistedKey, NCryptExportKey, NCryptFinalizeKey,
            NCryptFreeObject, NCryptOpenStorageProvider, NCryptSetProperty, CERT_CONTEXT,
            CERT_CREATE_SELFSIGN_NO_KEY_INFO, CERT_X500_NAME_STR, CRYPT_ALGORITHM_IDENTIFIER,
            CRYPT_INTEGER_BLOB, MS_KEY_STORAGE_PROVIDER, NCRYPT_ALLOW_PLAINTEXT_EXPORT_FLAG,
            NCRYPT_EXPORT_POLICY_PROPERTY, NCRYPT_LENGTH_PROPERTY, NCRYPT_PKCS8_PRIVATE_KEY_BLOB,
            NCRYPT_RSA_ALGORITHM, X509_ASN_ENCODING,
        },
        GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{CreateDirectoryW, MoveFileExW, MOVEFILE_WRITE_THROUGH},
    System::{
        SystemInformation::GetSystemTime,
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};
use zeroize::Zeroizing;

#[derive(Default)]
struct CngKey(usize);

impl Drop for CngKey {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { NCryptFreeObject(self.0) };
        }
    }
}

struct Certificate(*mut CERT_CONTEXT);

impl Drop for Certificate {
    fn drop(&mut self) {
        unsafe { CertFreeCertificateContext(self.0) };
    }
}

pub(crate) fn new_identity() -> Result<(Vec<u8>, Zeroizing<String>)> {
    let mut provider = CngKey::default();
    HRESULT(unsafe { NCryptOpenStorageProvider(&mut provider.0, MS_KEY_STORAGE_PROVIDER, 0) })
        .ok()
        .context("open Windows cryptographic provider")?;
    let mut key = CngKey::default();
    // An unnamed CNG key is ephemeral and does not leave a key in the provider.
    HRESULT(unsafe {
        NCryptCreatePersistedKey(provider.0, &mut key.0, NCRYPT_RSA_ALGORITHM, null(), 0, 0)
    })
    .ok()
    .context("create Host RSA key")?;
    for (property, value) in [
        (NCRYPT_LENGTH_PROPERTY, 2048u32),
        (
            NCRYPT_EXPORT_POLICY_PROPERTY,
            NCRYPT_ALLOW_PLAINTEXT_EXPORT_FLAG,
        ),
    ] {
        let bytes = value.to_ne_bytes();
        HRESULT(unsafe {
            NCryptSetProperty(key.0, property, bytes.as_ptr(), bytes.len() as u32, 0)
        })
        .ok()
        .context("set Host RSA key property")?;
    }
    HRESULT(unsafe { NCryptFinalizeKey(key.0, 0) })
        .ok()
        .context("generate Host RSA key")?;

    let name = w!("CN=Sunshine Gamestream Host").as_ptr();
    let mut subject_der = Vec::new();
    let mut bytes = 0;
    for sizing in [true, false] {
        let output = if sizing {
            null_mut()
        } else {
            subject_der.as_mut_ptr()
        };
        checked(unsafe {
            CertStrToNameW(
                X509_ASN_ENCODING,
                name,
                CERT_X500_NAME_STR,
                null(),
                output,
                &mut bytes,
                null_mut(),
            )
        })
        .context("encode certificate subject")?;
        if sizing {
            subject_der.resize(bytes as usize, 0u8);
        }
    }
    let subject = CRYPT_INTEGER_BLOB {
        cbData: bytes,
        pbData: subject_der.as_mut_ptr(),
    };
    let signature = CRYPT_ALGORITHM_IDENTIFIER {
        pszObjId: szOID_RSA_SHA256RSA.cast_mut(),
        Parameters: Default::default(),
    };
    let mut valid_until = SYSTEMTIME::default();
    unsafe { GetSystemTime(&mut valid_until) };
    valid_until.wYear += 20;
    if valid_until.wMonth == 2 && valid_until.wDay == 29 {
        valid_until.wDay = 28;
    }
    let cert = unsafe {
        CertCreateSelfSignCertificate(
            key.0,
            &subject,
            CERT_CREATE_SELFSIGN_NO_KEY_INFO,
            null(),
            &signature,
            null(),
            &valid_until,
            null(),
        )
    };
    if cert.is_null() {
        return Err(io::Error::last_os_error()).context("sign Host TLS certificate");
    }
    let cert = Certificate(cert);
    let certificate_der =
        unsafe { slice::from_raw_parts((*cert.0).pbCertEncoded, (*cert.0).cbCertEncoded as usize) };
    let certificate = Document::try_from(certificate_der)?
        .to_pem("CERTIFICATE", LineEnding::LF)?
        .into_bytes();

    let mut key_der = Zeroizing::new(Vec::new());
    let mut length = 0;
    for sizing in [true, false] {
        let output = if sizing {
            null_mut()
        } else {
            key_der.as_mut_ptr()
        };
        HRESULT(unsafe {
            NCryptExportKey(
                key.0,
                0,
                NCRYPT_PKCS8_PRIVATE_KEY_BLOB,
                null(),
                output,
                key_der.len() as u32,
                &mut length,
                0,
            )
        })
        .ok()
        .context("export Host RSA key")?;
        if sizing {
            key_der.resize(length as usize, 0u8);
        }
    }
    key_der.truncate(length as usize);
    let secret = rsa::pkcs8::der::SecretDocument::try_from(key_der.as_slice())?
        .to_pem("PRIVATE KEY", LineEnding::LF)?;
    Ok((certificate, secret))
}

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

fn user_sid() -> Result<String> {
    let mut token = null_mut();
    checked(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) })?;
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut length = 0;
    unsafe {
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut length);
    }
    ensure!(
        length as usize >= std::mem::size_of::<TOKEN_USER>(),
        "invalid Windows token user"
    );
    let mut buffer = vec![0usize; (length as usize).div_ceil(std::mem::size_of::<usize>())];
    checked(unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            length,
            &mut length,
        )
    })?;
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    let mut sid = null_mut();
    checked(unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid) })?;
    let sid = LocalAllocation(sid.cast());
    Ok(unsafe { PWSTR(sid.0.cast()).to_string() }?)
}

pub(super) fn create_private_directory(path: &Path) -> Result<()> {
    let sid = user_sid().context("read Host worker user")?;
    let sddl = format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
    let sddl: Vec<_> = sddl.encode_utf16().chain([0]).collect();
    let mut descriptor = null_mut();
    checked(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    })
    .context("protect Host identity directory")?;
    let descriptor = LocalAllocation(descriptor.cast());
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    checked(unsafe { CreateDirectoryW(wide_path(path).as_ptr(), &attributes) })
        .context("create private Host identity directory")
}

pub(super) fn publish_directory(staged: &Path, profile: &Path) -> Result<()> {
    // Both paths share a parent directory. Without COPY_ALLOWED or REPLACE_EXISTING,
    // publishing is a same-volume rename that cannot overwrite another profile.
    checked(unsafe {
        MoveFileExW(
            wide_path(staged).as_ptr(),
            wide_path(profile).as_ptr(),
            MOVEFILE_WRITE_THROUGH,
        )
    })
    .context("publish Host identity")
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn checked(success: i32) -> Result<()> {
    if success == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
