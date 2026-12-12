//! Small, typed wrapper around the Windows NVIDIA DRS API.
//!
//! API ids and layouts in this module mirror the pinned NVIDIA NVAPI SDK headers in
//! `third-party/nvapi` (nvapi_interface.h and nvapi.h). The DLL is loaded from
//! System32 only; this module does not initialize any profiles beyond opening and
//! loading the caller's DRS session.

use anyhow::{anyhow, bail, Context, Result};
use std::{ffi::c_void, mem::size_of, ptr};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32},
};

const NVAPI_OK: i32 = 0;
const NVAPI_SETTING_NOT_FOUND: i32 = -160;
const NVAPI_PROFILE_NOT_FOUND: i32 = -163;
const NVAPI_EXECUTABLE_NOT_FOUND: i32 = -166;

const NVAPI_UNICODE_STRING_MAX: usize = 2048;
const NVAPI_BINARY_DATA_MAX: usize = 4096;
const NVDRS_DWORD_TYPE: u32 = 0;
const NVDRS_CURRENT_PROFILE_LOCATION: u32 = 0;
const NVDRS_PROFILE_VER1: u32 = (size_of::<DrsProfileV1>() as u32) | (1 << 16);
const NVDRS_APPLICATION_VER1: u32 = (size_of::<DrsApplicationV1>() as u32) | (1 << 16);
const NVDRS_SETTING_VER1: u32 = (size_of::<DrsSettingV1>() as u32) | (1 << 16);

// IDs copied from the pinned NVIDIA nvapi_interface.h.
const ID_INITIALIZE: u32 = 0x0150_e828;
const ID_UNLOAD: u32 = 0xd22b_dd7e;
const ID_DRS_CREATE_SESSION: u32 = 0x0694_d52e;
const ID_DRS_DESTROY_SESSION: u32 = 0xdad9_cff8;
const ID_DRS_LOAD_SETTINGS: u32 = 0x375d_bd6b;
const ID_DRS_SAVE_SETTINGS: u32 = 0xfcbc_7e14;
const ID_DRS_CREATE_PROFILE: u32 = 0xcc17_6068;
#[cfg(test)]
const ID_DRS_DELETE_PROFILE: u32 = 0x1709_3206;
const ID_DRS_FIND_PROFILE_BY_NAME: u32 = 0x7e4a_9a0b;
const ID_DRS_CREATE_APPLICATION: u32 = 0x4347_a9de;
const ID_DRS_GET_APPLICATION_INFO: u32 = 0xed1f_8c69;
const ID_DRS_GET_SETTING: u32 = 0x73bf_8338;
const ID_DRS_SET_SETTING: u32 = 0x577d_d202;
const ID_DRS_DELETE_PROFILE_SETTING: u32 = 0xe4a2_6362;
const ID_DRS_GET_BASE_PROFILE: u32 = 0xda84_66a0;

type NvApiStatus = i32;
type NvApiHandle = *mut c_void;
type QueryInterface = unsafe extern "C" fn(u32) -> *const c_void;
type Initialize = unsafe extern "C" fn() -> NvApiStatus;
type Unload = unsafe extern "C" fn() -> NvApiStatus;
type CreateSession = unsafe extern "C" fn(*mut NvApiHandle) -> NvApiStatus;
type SessionCall = unsafe extern "C" fn(NvApiHandle) -> NvApiStatus;
type ProfileOut = unsafe extern "C" fn(NvApiHandle, *mut NvApiHandle) -> NvApiStatus;
type FindProfile = unsafe extern "C" fn(NvApiHandle, *const u16, *mut NvApiHandle) -> NvApiStatus;
type CreateProfile =
    unsafe extern "C" fn(NvApiHandle, *mut DrsProfileV1, *mut NvApiHandle) -> NvApiStatus;
#[cfg(test)]
type DeleteProfile = unsafe extern "C" fn(NvApiHandle, NvApiHandle) -> NvApiStatus;
type GetApplicationInfo = unsafe extern "C" fn(
    NvApiHandle,
    NvApiHandle,
    *const u16,
    *mut DrsApplicationV1,
) -> NvApiStatus;
type CreateApplication =
    unsafe extern "C" fn(NvApiHandle, NvApiHandle, *mut DrsApplicationV1) -> NvApiStatus;
type GetSetting =
    unsafe extern "C" fn(NvApiHandle, NvApiHandle, u32, *mut DrsSettingV1) -> NvApiStatus;
type SetSetting = unsafe extern "C" fn(NvApiHandle, NvApiHandle, *mut DrsSettingV1) -> NvApiStatus;
type DeleteSetting = unsafe extern "C" fn(NvApiHandle, NvApiHandle, u32) -> NvApiStatus;

#[repr(C)]
struct DrsProfileV1 {
    version: u32,
    profile_name: [u16; NVAPI_UNICODE_STRING_MAX],
    gpu_support: u32,
    is_predefined: u32,
    num_apps: u32,
    num_settings: u32,
}

#[repr(C)]
struct DrsApplicationV1 {
    version: u32,
    is_predefined: u32,
    app_name: [u16; NVAPI_UNICODE_STRING_MAX],
    user_friendly_name: [u16; NVAPI_UNICODE_STRING_MAX],
    launcher: [u16; NVAPI_UNICODE_STRING_MAX],
}

#[repr(C)]
union DrsSettingValue {
    dword: u32,
    binary: [u8; NVAPI_BINARY_DATA_MAX + size_of::<u32>()],
    wide: [u16; NVAPI_UNICODE_STRING_MAX],
}

#[repr(C, packed(4))]
struct DrsSettingV1 {
    version: u32,
    setting_name: [u16; NVAPI_UNICODE_STRING_MAX],
    setting_id: u32,
    setting_type: u32,
    setting_location: u32,
    is_current_predefined: u32,
    is_predefined_valid: u32,
    predefined_value: DrsSettingValue,
    current_value: DrsSettingValue,
}

// Catch ABI drift against nvapi.h's pack(8)/pack(4) declarations.
const _: () = assert!(size_of::<DrsProfileV1>() == 4116);
const _: () = assert!(size_of::<DrsApplicationV1>() == 12296);
const _: () = assert!(size_of::<DrsSettingV1>() == 12320);
const _: () = assert!(std::mem::offset_of!(DrsSettingV1, setting_location) == 4108);
const _: () = assert!(std::mem::offset_of!(DrsSettingV1, current_value) == 8220);

struct Library(HMODULE);

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Profile(NvApiHandle);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Setting {
    pub(crate) value: u32,
    /// True when the setting's value is stored in the selected profile itself.
    pub(crate) local: bool,
}

pub(crate) struct Drs {
    library: Library,
    session: NvApiHandle,
    unload: Unload,
    destroy_session: SessionCall,
    save_settings: SessionCall,
    get_base_profile: ProfileOut,
    find_profile: FindProfile,
    create_profile: CreateProfile,
    #[cfg(test)]
    delete_profile: DeleteProfile,
    get_application_info: GetApplicationInfo,
    create_application: CreateApplication,
    get_setting: GetSetting,
    set_setting: SetSetting,
    delete_setting: DeleteSetting,
}

fn wide_string(value: &str, what: &str) -> Result<[u16; NVAPI_UNICODE_STRING_MAX]> {
    let mut out = [0u16; NVAPI_UNICODE_STRING_MAX];
    let mut encoded = value.encode_utf16();
    for (index, unit) in encoded.by_ref().enumerate() {
        if index >= out.len() - 1 {
            bail!("{what} exceeds NVAPI's {} UTF-16-unit limit", out.len() - 1);
        }
        out[index] = unit;
    }
    if value.is_empty() {
        bail!("{what} cannot be empty");
    }
    Ok(out)
}

fn status(status: NvApiStatus, operation: &str) -> Result<()> {
    if status == NVAPI_OK {
        Ok(())
    } else {
        bail!("{operation} failed with NVAPI status {status}")
    }
}

impl Drs {
    pub(crate) fn open() -> Result<Self> {
        let module = unsafe {
            LoadLibraryExW(
                windows_sys::w!("nvapi64.dll"),
                ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return Err(std::io::Error::last_os_error()).context("load system32 nvapi64.dll");
        }
        let library = Library(module);
        let query_ptr = unsafe { GetProcAddress(module, c"nvapi_QueryInterface".as_ptr().cast()) }
            .ok_or_else(std::io::Error::last_os_error)
            .context("resolve nvapi_QueryInterface")?;
        let query: QueryInterface = unsafe { std::mem::transmute(query_ptr) };
        let resolve = |id| -> Result<*const c_void> {
            let address = unsafe { query(id) };
            if address.is_null() {
                bail!("NVAPI function id 0x{id:08x} is unavailable");
            }
            Ok(address)
        };
        macro_rules! api {
            ($id:ident, $ty:ty) => {{
                unsafe { std::mem::transmute::<*const c_void, $ty>(resolve($id)?) }
            }};
        }

        let initialize: Initialize = api!(ID_INITIALIZE, Initialize);
        let unload: Unload = api!(ID_UNLOAD, Unload);
        let create_session: CreateSession = api!(ID_DRS_CREATE_SESSION, CreateSession);
        let destroy_session: SessionCall = api!(ID_DRS_DESTROY_SESSION, SessionCall);
        let load_settings: SessionCall = api!(ID_DRS_LOAD_SETTINGS, SessionCall);
        let save_settings: SessionCall = api!(ID_DRS_SAVE_SETTINGS, SessionCall);
        let get_base_profile: ProfileOut = api!(ID_DRS_GET_BASE_PROFILE, ProfileOut);
        let find_profile: FindProfile = api!(ID_DRS_FIND_PROFILE_BY_NAME, FindProfile);
        let create_profile: CreateProfile = api!(ID_DRS_CREATE_PROFILE, CreateProfile);
        #[cfg(test)]
        let delete_profile: DeleteProfile = api!(ID_DRS_DELETE_PROFILE, DeleteProfile);
        let get_application_info: GetApplicationInfo =
            api!(ID_DRS_GET_APPLICATION_INFO, GetApplicationInfo);
        let create_application: CreateApplication =
            api!(ID_DRS_CREATE_APPLICATION, CreateApplication);
        let get_setting: GetSetting = api!(ID_DRS_GET_SETTING, GetSetting);
        let set_setting: SetSetting = api!(ID_DRS_SET_SETTING, SetSetting);
        let delete_setting: DeleteSetting = api!(ID_DRS_DELETE_PROFILE_SETTING, DeleteSetting);

        status(unsafe { initialize() }, "NvAPI_Initialize")?;

        let mut session = ptr::null_mut();
        if let Err(error) = status(
            unsafe { create_session(&mut session) },
            "NvAPI_DRS_CreateSession",
        ) {
            unsafe { unload() };
            return Err(error);
        }
        let drs = Self {
            library,
            session,
            unload,
            destroy_session,
            save_settings,
            get_base_profile,
            find_profile,
            create_profile,
            #[cfg(test)]
            delete_profile,
            get_application_info,
            create_application,
            get_setting,
            set_setting,
            delete_setting,
        };
        if let Err(error) = status(
            unsafe { load_settings(drs.session) },
            "NvAPI_DRS_LoadSettings",
        ) {
            drop(drs);
            return Err(error);
        }
        Ok(drs)
    }

    pub(crate) fn base_profile(&self) -> Result<Profile> {
        let mut profile = ptr::null_mut();
        status(
            unsafe { (self.get_base_profile)(self.session, &mut profile) },
            "NvAPI_DRS_GetBaseProfile",
        )?;
        if profile.is_null() {
            bail!("NvAPI_DRS_GetBaseProfile returned a null profile")
        }
        Ok(Profile(profile))
    }

    pub(crate) fn find_profile(&self, name: &str) -> Result<Option<Profile>> {
        let name = wide_string(name, "profile name")?;
        let mut profile = ptr::null_mut();
        let result = unsafe { (self.find_profile)(self.session, name.as_ptr(), &mut profile) };
        match result {
            NVAPI_OK if !profile.is_null() => Ok(Some(Profile(profile))),
            NVAPI_OK => Err(anyhow!(
                "NvAPI_DRS_FindProfileByName returned a null profile"
            )),
            NVAPI_PROFILE_NOT_FOUND => Ok(None),
            other => Err(anyhow!(
                "NvAPI_DRS_FindProfileByName failed with NVAPI status {other}"
            )),
        }
    }

    pub(crate) fn create_profile(&self, name: &str) -> Result<Profile> {
        let mut info = DrsProfileV1 {
            version: NVDRS_PROFILE_VER1,
            profile_name: wide_string(name, "profile name")?,
            gpu_support: 0,
            is_predefined: 0,
            num_apps: 0,
            num_settings: 0,
        };
        let mut profile = ptr::null_mut();
        status(
            unsafe { (self.create_profile)(self.session, &mut info, &mut profile) },
            "NvAPI_DRS_CreateProfile",
        )?;
        if profile.is_null() {
            bail!("NvAPI_DRS_CreateProfile returned a null profile")
        }
        Ok(Profile(profile))
    }

    pub(crate) fn has_application(&self, profile: Profile, basename: &str) -> Result<bool> {
        let basename = wide_string(basename, "application basename")?;
        let mut app = DrsApplicationV1 {
            version: NVDRS_APPLICATION_VER1,
            is_predefined: 0,
            app_name: [0; NVAPI_UNICODE_STRING_MAX],
            user_friendly_name: [0; NVAPI_UNICODE_STRING_MAX],
            launcher: [0; NVAPI_UNICODE_STRING_MAX],
        };
        match unsafe {
            (self.get_application_info)(self.session, profile.0, basename.as_ptr(), &mut app)
        } {
            NVAPI_OK => Ok(true),
            NVAPI_EXECUTABLE_NOT_FOUND => Ok(false),
            other => Err(anyhow!(
                "NvAPI_DRS_GetApplicationInfo failed with NVAPI status {other}"
            )),
        }
    }

    pub(crate) fn create_application(&self, profile: Profile, basename: &str) -> Result<()> {
        let mut app = DrsApplicationV1 {
            version: NVDRS_APPLICATION_VER1,
            is_predefined: 0,
            app_name: wide_string(basename, "application basename")?,
            user_friendly_name: wide_string(basename, "application basename")?,
            launcher: [0; NVAPI_UNICODE_STRING_MAX],
        };
        status(
            unsafe { (self.create_application)(self.session, profile.0, &mut app) },
            "NvAPI_DRS_CreateApplication",
        )
    }

    pub(crate) fn setting(&self, profile: Profile, id: u32) -> Result<Option<Setting>> {
        let mut setting: DrsSettingV1 = unsafe { std::mem::zeroed() };
        setting.version = NVDRS_SETTING_VER1;
        setting.setting_id = id;
        match unsafe { (self.get_setting)(self.session, profile.0, id, &mut setting) } {
            NVAPI_SETTING_NOT_FOUND => Ok(None),
            NVAPI_OK => {
                let kind = unsafe { ptr::addr_of!(setting.setting_type).read_unaligned() };
                if kind != NVDRS_DWORD_TYPE {
                    bail!("NVAPI setting {id} has type {kind}, expected DWORD");
                }
                let value = unsafe { ptr::addr_of!(setting.current_value.dword).read_unaligned() };
                let location = unsafe { ptr::addr_of!(setting.setting_location).read_unaligned() };
                Ok(Some(Setting {
                    value,
                    local: location == NVDRS_CURRENT_PROFILE_LOCATION,
                }))
            }
            other => Err(anyhow!(
                "NvAPI_DRS_GetSetting failed with NVAPI status {other}"
            )),
        }
    }

    pub(crate) fn set_dword(&self, profile: Profile, id: u32, value: u32) -> Result<()> {
        let mut setting: DrsSettingV1 = unsafe { std::mem::zeroed() };
        setting.version = NVDRS_SETTING_VER1;
        setting.setting_id = id;
        setting.setting_type = NVDRS_DWORD_TYPE;
        setting.setting_location = NVDRS_CURRENT_PROFILE_LOCATION;
        setting.current_value.dword = value;
        status(
            unsafe { (self.set_setting)(self.session, profile.0, &mut setting) },
            "NvAPI_DRS_SetSetting",
        )
    }

    pub(crate) fn delete_setting(&self, profile: Profile, id: u32) -> Result<()> {
        match unsafe { (self.delete_setting)(self.session, profile.0, id) } {
            NVAPI_OK | NVAPI_SETTING_NOT_FOUND => Ok(()),
            other => Err(anyhow!(
                "NvAPI_DRS_DeleteProfileSetting failed with NVAPI status {other}"
            )),
        }
    }

    pub(crate) fn save(&self) -> Result<()> {
        status(
            unsafe { (self.save_settings)(self.session) },
            "NvAPI_DRS_SaveSettings",
        )
    }

    #[cfg(test)]
    pub(crate) fn delete_profile(&self, profile: Profile) -> Result<()> {
        status(
            unsafe { (self.delete_profile)(self.session, profile.0) },
            "NvAPI_DRS_DeleteProfile",
        )
    }
}

impl Drop for Drs {
    fn drop(&mut self) {
        let destroy_result = unsafe { (self.destroy_session)(self.session) };
        if destroy_result != NVAPI_OK {
            eprintln!("NvAPI_DRS_DestroySession failed with NVAPI status {destroy_result}");
        }
        let unload_result = unsafe { (self.unload)() };
        if unload_result != NVAPI_OK {
            eprintln!("NvAPI_Unload failed with NVAPI status {unload_result}");
        }
        // Keep the module loaded until both unload calls have returned.
        let _ = &self.library;
    }
}
