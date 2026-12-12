use super::{
    drs::{Drs, Profile, Setting},
    global_policy::PRESENT_PREFER_ENABLED,
    undo::{RestorePlan, UndoData, MAX_BYTES},
};
use anyhow::{ensure, Context, Result};
use std::{
    ffi::OsString,
    fs::OpenOptions,
    io::{self, Read},
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use windows::Win32::{
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath, KF_FLAG_DEFAULT},
};
use windows_sys::Win32::{
    Foundation::{LocalFree, GENERIC_READ},
    Security::Authorization::{
        GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
        GRANT_ACCESS, SE_FILE_OBJECT, TRUSTEE_IS_SID, TRUSTEE_IS_WELL_KNOWN_GROUP,
    },
    Security::{
        CreateWellKnownSid, WinBuiltinUsersSid, DACL_SECURITY_INFORMATION, SECURITY_MAX_SID_SIZE,
    },
    Storage::FileSystem::{
        FileDispositionInfo, GetFileInformationByHandle, SetFileInformationByHandle,
        BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
    },
};

pub(super) const OPENGL_PRESENT: u32 = 0x20D6_90F8;

pub(super) fn legacy_undo_path() -> Result<PathBuf> {
    let name = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, KF_FLAG_DEFAULT, None) }?;
    let path = unsafe { OsString::from_wide(name.as_wide()) };
    unsafe { CoTaskMemFree(Some(name.0.cast())) };
    let directory = PathBuf::from(path).join("Sunshine");
    check_directory(&directory)?;
    Ok(directory.join("nvprefs_undo.json"))
}

fn check_directory(directory: &Path) -> Result<()> {
    match std::fs::symlink_metadata(directory) {
        Ok(metadata) => ensure!(
            metadata.is_dir() && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "invalid NVIDIA recovery directory"
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("checking NVIDIA recovery directory"),
    }
    Ok(())
}

/// An exclusively-open undo record. The handle is retained for the whole period
/// in which the corresponding global preference may be modified.
pub(super) struct UndoJournal {
    file: std::fs::File,
    data: UndoData,
}

impl UndoJournal {
    pub(super) fn open(path: &Path) -> Result<Option<Self>> {
        match open_checked(path) {
            Ok((file, data)) => Ok(Some(Self { file, data })),
            Err(error)
                if error
                    .downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub(super) fn publish(path: &Path, undo: &UndoData) -> Result<Self> {
        let parent = path.parent().context("NVIDIA undo path has no parent")?;
        check_directory(parent)?;
        let bytes = serde_json::to_vec(undo).context("serializing NVIDIA undo record")?;
        ensure!(
            bytes.len() <= MAX_BYTES,
            "NVIDIA undo record exceeds {MAX_BYTES} bytes"
        );
        let mut temp = tempfile::Builder::new()
            .prefix(".nvprefs-undo-")
            .tempfile_in(parent)
            .context("creating temporary NVIDIA undo record")?;
        use std::io::Write;
        temp.write_all(&bytes)
            .context("writing temporary NVIDIA undo record")?;
        temp.as_file()
            .sync_all()
            .context("flushing temporary NVIDIA undo record")?;
        grant_users_read_delete(temp.path())?;
        temp.persist_noclobber(path).map_err(|e| {
            anyhow::Error::new(e.error).context("publishing NVIDIA undo record without overwrite")
        })?;
        // Reopen exclusively and compare the bytes while retaining the lock. If
        // another process wins the share-mode race, leave the published file intact.
        let (file, data) = open_checked(path).context("locking published NVIDIA undo record")?;
        ensure!(
            data == *undo,
            "published NVIDIA undo record changed during publication"
        );
        Ok(Self { file, data })
    }

    pub(super) fn data(&self) -> &UndoData {
        &self.data
    }

    pub(super) fn retire(self) -> Result<()> {
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        if unsafe {
            SetFileInformationByHandle(
                self.file.as_raw_handle(),
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of_val(&disposition) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error()).context("retiring NVIDIA undo record");
        }
        Ok(())
    }
}

/// Add a BUILTIN\\Users read/delete ACE to this one temporary record while
/// retaining its existing owner and DACL entries.
fn grant_users_read_delete(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Security::Authorization::TRUSTEE_W;
    let wide_path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let (mut owner, mut group, mut old_acl, mut sacl, mut descriptor) = (
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    );
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            &mut owner,
            &mut group,
            &mut old_acl,
            &mut sacl,
            &mut descriptor,
        )
    };
    ensure!(
        status == 0,
        "reading temporary NVIDIA journal ACL failed with Windows error {status}"
    );
    let mut sid = [0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut sid_len = sid.len() as u32;
    if unsafe {
        CreateWellKnownSid(
            WinBuiltinUsersSid,
            std::ptr::null_mut(),
            sid.as_mut_ptr().cast(),
            &mut sid_len,
        )
    } == 0
    {
        unsafe {
            LocalFree(descriptor.cast());
        }
        return Err(io::Error::last_os_error()).context("creating BUILTIN Users SID");
    }
    let entry = EXPLICIT_ACCESS_W {
        // FILE_GENERIC_READ | DELETE; deliberately no write or modify rights.
        grfAccessPermissions: 0x0012_0089 | 0x0001_0000,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: 0,
        Trustee: TRUSTEE_W {
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: TRUSTEE_IS_WELL_KNOWN_GROUP,
            ptstrName: sid.as_mut_ptr().cast(),
            ..Default::default()
        },
    };
    let mut new_acl = std::ptr::null_mut();
    let acl_status = unsafe { SetEntriesInAclW(1, &entry, old_acl, &mut new_acl) };
    if acl_status != 0 {
        unsafe {
            LocalFree(descriptor.cast());
        }
        anyhow::bail!(
            "preparing temporary NVIDIA journal ACL failed with Windows error {acl_status}"
        );
    }
    let set_status = unsafe {
        SetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            new_acl,
            std::ptr::null_mut(),
        )
    };
    unsafe {
        LocalFree(new_acl.cast());
        LocalFree(descriptor.cast());
    }
    ensure!(
        set_status == 0,
        "applying temporary NVIDIA journal ACL failed with Windows error {set_status}"
    );
    Ok(())
}

fn open_checked(path: &Path) -> Result<(std::fs::File, UndoData)> {
    let file = OpenOptions::new()
        .access_mode(GENERIC_READ | DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .context("opening NVIDIA undo record")?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error()).context("checking NVIDIA undo record");
    }
    ensure!(
        info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == 0
            && info.nNumberOfLinks == 1,
        "NVIDIA undo record is not a single regular file"
    );
    let mut bytes = Vec::new();
    (&file)
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let undo = UndoData::parse(&bytes)?;
    Ok((file, undo))
}

pub(super) fn restore_record(
    undo: &UndoData,
    setting_id: u32,
    locate: impl Fn(&Drs) -> Result<Profile>,
) -> Result<()> {
    let Some(record) = &undo.opengl_swapchain else {
        return Ok(());
    };
    ensure!(
        record.our_value == PRESENT_PREFER_ENABLED,
        "unexpected NVIDIA undo owner value"
    );
    let drs = Drs::open()?;
    let profile = locate(&drs)?;
    let plan = record.plan(drs.setting(profile, setting_id)?);
    match plan {
        RestorePlan::Keep => return Ok(()),
        RestorePlan::Set(value) => drs.set_dword(profile, setting_id, value)?,
        RestorePlan::Remove => drs.delete_setting(profile, setting_id)?,
    }
    drs.save()?;
    drop(drs);
    let saved = Drs::open()?;
    let current = saved.setting(locate(&saved)?, setting_id)?;
    let restored = match plan {
        RestorePlan::Set(value) => current == Some(Setting { value, local: true }),
        RestorePlan::Remove => current.is_none_or(|setting| !setting.local),
        RestorePlan::Keep => true,
    };
    ensure!(restored, "NVIDIA undo value did not persist");
    Ok(())
}

pub(crate) fn restore_legacy_undo() -> Result<()> {
    recover_file(&legacy_undo_path()?, |undo| {
        restore_record(undo, OPENGL_PRESENT, Drs::base_profile)
    })
}

fn recover_file(path: &Path, restore: impl FnOnce(&UndoData) -> Result<()>) -> Result<()> {
    if let Some(journal) = UndoJournal::open(path)? {
        restore(journal.data())?;
        journal.retire()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn sample() -> UndoData {
        UndoData::parse(br#"{"opengl_swapchain":{"our_value":1,"undo_value":null}}"#).unwrap()
    }

    #[test]
    fn journal_publish_open_retire_and_collision_preserve() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().join("nvprefs_undo.json");
        assert!(UndoJournal::open(&path)?.is_none());
        let journal = UndoJournal::publish(&path, &sample())?;
        assert_eq!(journal.data(), &sample());
        assert!(UndoJournal::open(&path).is_err()); // exclusive share mode is held
        drop(journal);
        let opened = UndoJournal::open(&path)?.unwrap();
        assert_eq!(opened.data(), &sample());
        drop(opened);
        assert!(UndoJournal::publish(&path, &sample()).is_err());
        assert_eq!(fs::read(&path)?, serde_json::to_vec(&sample())?);
        UndoJournal::open(&path)?.unwrap().retire()?;
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn interrupted_tempfile_does_not_publish_partial_journal() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let path = scratch.path().join("nvprefs_undo.json");
        let temp = tempfile::NamedTempFile::new_in(scratch.path())?;
        use std::io::Write;
        temp.as_file().try_clone()?.write_all(b"partial")?;
        drop(temp);
        assert!(UndoJournal::open(&path)?.is_none());
        Ok(())
    }

    #[test]
    fn temporary_journal_acl_grants_users_read_delete_without_write() -> Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Security::Authorization::GetExplicitEntriesFromAclW;
        let scratch = tempfile::tempdir()?;
        let temp = tempfile::NamedTempFile::new_in(scratch.path())?;
        grant_users_read_delete(temp.path())?;
        let wide: Vec<u16> = temp
            .path()
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let (mut owner, mut group, mut acl, mut sacl, mut descriptor) = (
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let status = unsafe {
            GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                &mut owner,
                &mut group,
                &mut acl,
                &mut sacl,
                &mut descriptor,
            )
        };
        ensure!(
            status == 0,
            "reading test journal ACL failed with Windows error {status}"
        );
        let mut count = 0;
        let mut entries: *mut EXPLICIT_ACCESS_W = std::ptr::null_mut();
        let list_status = unsafe { GetExplicitEntriesFromAclW(acl, &mut count, &mut entries) };
        if list_status != 0 {
            unsafe {
                LocalFree(descriptor.cast());
            }
            anyhow::bail!("reading test ACL entries failed with Windows error {list_status}");
        }
        let mut expected_sid = [0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut sid_len = expected_sid.len() as u32;
        ensure!(
            unsafe {
                CreateWellKnownSid(
                    WinBuiltinUsersSid,
                    std::ptr::null_mut(),
                    expected_sid.as_mut_ptr().cast(),
                    &mut sid_len,
                )
            } != 0,
            "creating test BUILTIN Users SID failed"
        );
        let entries = unsafe { std::slice::from_raw_parts(entries, count as usize) };
        let matching: Vec<_> = entries
            .iter()
            .filter(|entry| {
                entry.Trustee.TrusteeForm == TRUSTEE_IS_SID
                    && unsafe {
                        windows_sys::Win32::Security::EqualSid(
                            entry.Trustee.ptstrName.cast(),
                            expected_sid.as_mut_ptr().cast(),
                        )
                    } != 0
            })
            .collect();
        assert!(
            matching.iter().any(|entry| {
                entry.grfAccessPermissions == (0x0012_0089 | 0x0001_0000)
                    && entry.grfAccessMode == GRANT_ACCESS
            }),
            "missing exact BUILTIN Users read/delete grant"
        );
        unsafe {
            LocalFree(entries.as_ptr() as *mut _);
            LocalFree(descriptor.cast());
        }
        Ok(())
    }

    #[test]
    #[ignore = "reads the current NVIDIA base profile and the retained legacy journal without restoring"]
    fn nvidia_legacy_record_read_only() -> Result<()> {
        let path = legacy_undo_path()?;
        let bytes = fs::read(&path)?;
        let undo = UndoData::parse(&bytes)?;
        let drs = Drs::open()?;
        let current = drs.setting(drs.base_profile()?, OPENGL_PRESENT)?;
        if let Some(record) = undo.opengl_swapchain {
            ensure!(
                record.our_value == PRESENT_PREFER_ENABLED,
                "unexpected legacy setting"
            );
            eprintln!(
                "NVIDIA base presentation setting {current:?}, recovery plan {:?}",
                record.plan(current)
            );
        }
        assert_eq!(fs::read(path)?, bytes);
        Ok(())
    }

    #[test]
    fn invalid_locked_or_failed_recovery_preserves_the_record() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("nvprefs_undo.json");
        recover_file(&path, |_| panic!("missing undo has no restore operation")).unwrap();
        fs::write(&path, b"{").unwrap();
        assert!(recover_file(&path, |_| panic!("parse failure has no restore operation")).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{");
        let record = br#"{"opengl_swapchain":{"our_value":1,"undo_value":null}}"#;
        fs::write(&path, record).unwrap();
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(recover_file(&path, |_| panic!("locked undo has no restore operation")).is_err());
        drop(locked);
        assert!(recover_file(&path, |_| anyhow::bail!("simulated driver failure")).is_err());
        assert_eq!(fs::read(&path).unwrap(), record);
        recover_file(&path, |undo| {
            assert_eq!(undo.opengl_swapchain.as_ref().unwrap().our_value, 1);
            Ok(())
        })
        .unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn shared_file_links_are_rejected_without_touching_either_name() {
        let scratch = tempfile::tempdir().unwrap();
        let path = scratch.path().join("nvprefs_undo.json");
        let other = scratch.path().join("other.json");
        fs::write(&other, br#"{"opengl_swapchain":null}"#).unwrap();
        fs::hard_link(&other, &path).unwrap();
        assert!(recover_file(&path, |_| panic!("linked undo has no restore operation")).is_err());
        assert!(path.exists() && other.exists());
    }
}
