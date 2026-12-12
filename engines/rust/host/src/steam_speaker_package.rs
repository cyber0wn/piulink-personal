use anyhow::{bail, ensure, Context, Result};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows::{
    core::{s, w, HSTRING},
    Win32::{
        Foundation::FreeLibrary,
        System::{
            Com::CoTaskMemFree,
            LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
        },
        UI::Shell::{FOLDERID_ProgramFilesCommonX86, SHGetKnownFolderPath, KF_FLAG_DEFAULT},
    },
};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::*,
    Devices::Properties::{DEVPKEY_Device_DriverInfPath, DEVPROP_TYPE_STRING},
    Security::{Cryptography::Catalog::*, WinTrust::*},
    Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_SHARE_READ},
};

const INF: &str = "SteamStreamingSpeakers.inf";
const SYS: &str = "SteamStreamingSpeakers.sys";
const CAT: &str = "steamstreamingspeakers.cat";

pub(super) fn vendor_directory() -> Result<PathBuf> {
    let raw =
        unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramFilesCommonX86, KF_FLAG_DEFAULT, None) }?;
    let folder = unsafe { OsString::from_wide(raw.as_wide()) };
    unsafe { CoTaskMemFree(Some(raw.0.cast())) };
    let mut path = PathBuf::from(folder);
    for part in ["Steam", "drivers", "Windows10", "x64"] {
        path.push(part);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            ensure!(
                meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "invalid Steam driver directory"
            );
        }
    }
    Ok(path)
}

pub(super) struct Package {
    inf: HSTRING,
    // Keep all verified inputs open without write/delete sharing until SetupAPI returns.
    _files: [File; 3],
}

impl Package {
    pub(super) fn open(directory: &Path) -> Result<Option<Self>> {
        let path = directory.join(INF);
        if !path.try_exists()? {
            return Ok(None);
        }
        let open = |path: &Path| -> Result<File> {
            let file = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)?;
            let metadata = file.metadata()?;
            ensure!(
                metadata.is_file()
                    && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "invalid Steam driver input"
            );
            Ok(file)
        };
        let sys = directory.join(SYS);
        let cat = directory.join(CAT);
        let files = [open(&path)?, open(&sys)?, open(&cat)?];
        let inf = HSTRING::from(path.as_os_str());
        let catalog = HSTRING::from(cat.as_os_str());
        verify_member(&files[0], &inf, &catalog)?;
        verify_member(&files[1], &HSTRING::from(sys.as_os_str()), &catalog)?;
        validate_model(&inf)?;
        Ok(Some(Self { inf, _files: files }))
    }

    pub(super) fn install(&self) -> Result<bool> {
        type Install =
            unsafe extern "system" fn(*mut std::ffi::c_void, *const u16, u32, *mut i32) -> i32;
        // Install is optional. Resolve the privileged API only from System32.
        let library =
            unsafe { LoadLibraryExW(w!("newdev.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }?;
        let result = (|| {
            let entry = unsafe { GetProcAddress(library, s!("DiInstallDriverW")) }
                .context("DiInstallDriverW is unavailable")?;
            let install: Install = unsafe { std::mem::transmute(entry) };
            let mut reboot = 0;
            if unsafe { install(null_mut(), self.inf.as_ptr(), 0, &mut reboot) } == 0 {
                return Err(io::Error::last_os_error())
                    .context("installing Steam Streaming Speakers");
            }
            Ok(reboot != 0)
        })();
        unsafe {
            let _ = FreeLibrary(library);
        }
        result
    }

    pub(super) fn already_bound(&self, directory: &Path) -> Result<bool> {
        let service = HSTRING::from("SteamStreamingSpeakers");
        let flags = CM_GETIDLIST_FILTER_SERVICE | CM_GETIDLIST_FILTER_PRESENT;
        let mut size = 0;
        let status = unsafe { CM_Get_Device_ID_List_SizeW(&mut size, service.as_ptr(), flags) };
        ensure!(
            status == CR_SUCCESS,
            "querying Steam driver instances: {status:#x}"
        );
        let mut ids = vec![0u16; size.max(1) as usize];
        let status = unsafe {
            CM_Get_Device_ID_ListW(service.as_ptr(), ids.as_mut_ptr(), ids.len() as u32, flags)
        };
        ensure!(
            status == CR_SUCCESS,
            "enumerating Steam driver instances: {status:#x}"
        );
        for id in ids.split(|&ch| ch == 0).take_while(|id| !id.is_empty()) {
            let id = String::from_utf16(id)?;
            if !id
                .to_ascii_uppercase()
                .starts_with("ROOT\\STEAMSTREAMINGSPEAKERS\\")
            {
                continue;
            }
            let mut device = 0;
            let id = HSTRING::from(id);
            if unsafe { CM_Locate_DevNodeW(&mut device, id.as_ptr(), 0) } != CR_SUCCESS {
                continue;
            }
            let mut inf = [0u16; 260];
            let mut bytes = size_of_val(&inf) as u32;
            let mut kind = 0;
            let status = unsafe {
                CM_Get_DevNode_PropertyW(
                    device,
                    &DEVPKEY_Device_DriverInfPath,
                    &mut kind,
                    inf.as_mut_ptr().cast(),
                    &mut bytes,
                    0,
                )
            };
            if status != CR_SUCCESS || kind != DEVPROP_TYPE_STRING {
                continue;
            }
            let mut store = vec![0u16; 32_768];
            if unsafe {
                SetupGetInfDriverStoreLocationW(
                    inf.as_ptr(),
                    null(),
                    null(),
                    store.as_mut_ptr(),
                    store.len() as u32,
                    null_mut(),
                )
            } == 0
            {
                continue;
            }
            let name = PathBuf::from(OsString::from_wide(
                &store[..store.iter().position(|&ch| ch == 0).unwrap_or(store.len())],
            ));
            if name
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(INF))
                && std::fs::read(name.with_file_name(CAT))? == std::fs::read(directory.join(CAT))?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

struct CatalogContext(isize);
impl Drop for CatalogContext {
    fn drop(&mut self) {
        unsafe {
            CryptCATAdminReleaseContext(self.0, 0);
        }
    }
}

fn verify_member(file: &File, path: &HSTRING, cat: &HSTRING) -> Result<()> {
    let algorithm = HSTRING::from("SHA256");
    let mut admin = 0;
    if unsafe {
        CryptCATAdminAcquireContext2(
            &mut admin,
            &DRIVER_ACTION_VERIFY,
            algorithm.as_ptr(),
            null(),
            0,
        )
    } == 0
    {
        return Err(io::Error::last_os_error()).context("opening Windows driver catalog context");
    }
    let admin = CatalogContext(admin);
    let mut hash = [0u8; 32];
    let mut length = hash.len() as u32;
    if unsafe {
        CryptCATAdminCalcHashFromFileHandle2(
            admin.0,
            file.as_raw_handle(),
            &mut length,
            hash.as_mut_ptr(),
            0,
        )
    } == 0
    {
        return Err(io::Error::last_os_error()).context("hashing catalog member");
    }
    ensure!(
        length as usize == hash.len(),
        "unexpected Windows catalog digest"
    );
    let tag = HSTRING::from(hex::encode_upper(hash));
    let mut member = WINTRUST_CATALOG_INFO {
        cbStruct: size_of::<WINTRUST_CATALOG_INFO>() as u32,
        pcwszCatalogFilePath: cat.as_ptr(),
        pcwszMemberFilePath: path.as_ptr(),
        pcwszMemberTag: tag.as_ptr(),
        hMemberFile: file.as_raw_handle(),
        pbCalculatedFileHash: hash.as_mut_ptr(),
        cbCalculatedFileHash: length,
        hCatAdmin: admin.0,
        ..Default::default()
    };
    let mut trust = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        dwUnionChoice: WTD_CHOICE_CATALOG,
        Anonymous: WINTRUST_DATA_0 {
            pCatalog: &mut member,
        },
        dwProvFlags: WTD_CACHE_ONLY_URL_RETRIEVAL,
        ..Default::default()
    };
    let mut policy = DRIVER_ACTION_VERIFY;
    let result = unsafe {
        WinVerifyTrust(
            -1isize as _,
            &mut policy,
            (&mut trust as *mut WINTRUST_DATA).cast(),
        )
    };
    ensure!(
        result == 0,
        "Windows driver catalog verification failed ({result:#010x})"
    );
    Ok(())
}

struct InfHandle(*mut std::ffi::c_void);
impl Drop for InfHandle {
    fn drop(&mut self) {
        unsafe { SetupCloseInfFile(self.0) }
    }
}

fn validate_model(path: &HSTRING) -> Result<()> {
    let raw = unsafe { SetupOpenInfFileW(path.as_ptr(), null(), INF_STYLE_WIN4, null_mut()) };
    if raw == -1isize as _ {
        return Err(io::Error::last_os_error()).context("opening signed speaker INF");
    }
    let inf = InfHandle(raw);
    let field = |section: &str, key: Option<&str>, index| -> Result<String> {
        let section = HSTRING::from(section);
        let key = key.map(HSTRING::from);
        let mut line = INFCONTEXT::default();
        let mut value = [0u16; 512];
        if unsafe {
            SetupFindFirstLineW(
                inf.0,
                section.as_ptr(),
                key.as_ref().map_or(null(), |s| s.as_ptr()),
                &mut line,
            )
        } == 0
            || unsafe {
                SetupGetStringFieldW(
                    &line,
                    index,
                    value.as_mut_ptr(),
                    value.len() as u32,
                    null_mut(),
                )
            } == 0
        {
            bail!("missing expected signed speaker INF field");
        }
        Ok(String::from_utf16(
            &value[..value.iter().position(|&ch| ch == 0).unwrap_or(value.len())],
        )?)
    };
    ensure!(
        field("Version", Some("Provider"), 1)?.eq_ignore_ascii_case("Valve Corporation")
            && field("Version", Some("ClassGUID"), 1)?
                .eq_ignore_ascii_case("{4d36e96c-e325-11ce-bfc1-08002be10318}")
            && field("Version", Some("CatalogFile"), 1)?.eq_ignore_ascii_case(CAT)
            && field("SteamStreamingSpeakersDevice.NTamd64", None, 2)?
                .eq_ignore_ascii_case("ROOT\\SteamStreamingSpeakers"),
        "signed INF is not Valve's Steam Streaming Speakers x64 model"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the unmodified local Valve package in a Windows Sandbox QA fixture"]
    fn sandbox_checks_real_catalog_members_and_rejects_tampering() -> Result<()> {
        ensure!(
            std::env::var("USERNAME")? == "WDAGUtilityAccount",
            "sandbox required"
        );
        let source = Path::new("C:/PiuLinkQA/Input/steam-speaker-proof/valve-package");
        ensure!(
            Package::open(source)?.is_some(),
            "the real signed package was not accepted"
        );
        let temp = tempfile::tempdir()?;
        assert!(Package::open(temp.path())?.is_none());
        for damaged in [INF, SYS, CAT] {
            for file in [INF, SYS, CAT] {
                std::fs::copy(source.join(file), temp.path().join(file))?;
            }
            let path = temp.path().join(damaged);
            let mut bytes = std::fs::read(&path)?;
            bytes[0] ^= 1;
            std::fs::write(path, bytes)?;
            assert!(
                Package::open(temp.path()).is_err(),
                "accepted damaged {damaged}"
            );
        }
        println!(
            "Verified trusted INF and SYS members and model, rejected altered INF, SYS and CAT"
        );
        Ok(())
    }
}
