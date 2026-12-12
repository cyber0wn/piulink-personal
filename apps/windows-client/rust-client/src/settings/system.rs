use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::ERROR_SUCCESS,
    Storage::FileSystem::GetDriveTypeW,
    System::Registry::*,
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};

const UNINSTALL: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const DEPENDENCIES: &str = r"SOFTWARE\Classes\Installer\Dependencies";
const UPGRADE_CODE: &str = "{F64CE4C2-4931-47CE-91CA-4E3760AA1CA5}";
const APPEARANCE: &str = r"Software\ATIPiu Labs\PiuLink Windows\Appearance";
const WINDOWS_APPEARANCE: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

pub(super) fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

struct Key(HKEY);

impl Key {
    fn open(parent: HKEY, path: &str, view: u32) -> Option<Self> {
        let mut key = null_mut();
        let result =
            unsafe { RegOpenKeyExW(parent, wide(path).as_ptr(), 0, KEY_READ | view, &mut key) };
        (result == ERROR_SUCCESS).then_some(Self(key))
    }

    fn child(&self, path: &str) -> Option<Self> {
        Self::open(self.0, path, 0)
    }

    fn names(&self) -> Vec<String> {
        let mut result = Vec::new();
        for index in 0..16_384 {
            let mut value = [0u16; 256];
            let mut length = value.len() as u32;
            let code = unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    value.as_mut_ptr(),
                    &mut length,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            };
            if code != ERROR_SUCCESS {
                break;
            }
            if let Ok(name) = String::from_utf16(&value[..length as usize]) {
                result.push(name);
            }
        }
        result
    }

    fn read(&self, field: &str, flags: u32) -> Option<Vec<u16>> {
        let field = wide(field);
        let mut bytes = 0;
        let rc = unsafe {
            RegGetValueW(
                self.0,
                std::ptr::null(),
                field.as_ptr(),
                flags,
                null_mut(),
                null_mut(),
                &mut bytes,
            )
        };
        if rc != ERROR_SUCCESS || bytes < 2 || bytes > 64 * 1024 || bytes % 2 != 0 {
            return None;
        }
        let mut output = vec![0; bytes as usize / 2];
        let rc = unsafe {
            RegGetValueW(
                self.0,
                std::ptr::null(),
                field.as_ptr(),
                flags,
                null_mut(),
                output.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if rc != ERROR_SUCCESS || bytes as usize > output.len() * 2 || bytes % 2 != 0 {
            return None;
        }
        output.truncate(bytes as usize / 2);
        Some(output)
    }

    fn os_string(&self, field: &str) -> Option<OsString> {
        let output = self.read(field, RRF_RT_REG_SZ)?;
        let end = output.iter().position(|&unit| unit == 0)?;
        Some(OsString::from_wide(&output[..end]))
    }

    fn string(&self, field: &str) -> Option<String> {
        self.os_string(field)?.into_string().ok()
    }

    fn contains(&self, field: &str, expected: &str) -> bool {
        self.read(field, RRF_RT_REG_MULTI_SZ).is_some_and(|output| {
            output.split(|&unit| unit == 0).any(|value| {
                String::from_utf16(value).is_ok_and(|value| value.eq_ignore_ascii_case(expected))
            })
        })
    }

    fn dword(&self, field: &str) -> Option<u32> {
        let mut value = 0u32;
        let mut length = 4;
        let code = unsafe {
            RegGetValueW(
                self.0,
                std::ptr::null(),
                wide(field).as_ptr(),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut value as *mut u32).cast(),
                &mut length,
            )
        };
        (code == ERROR_SUCCESS && length == 4).then_some(value)
    }

    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        let value = wide(value);
        let result = unsafe {
            RegSetValueExW(
                self.0,
                wide(name).as_ptr(),
                0,
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as u32,
            )
        };
        if result == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("无法保存本机外观设置（{result}）。"))
        }
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { RegCloseKey(self.0) };
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Theme {
    System,
    Day,
    Night,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MatteTheme {
    Light,
    Dark,
    System,
}

impl MatteTheme {
    pub(crate) fn as_attr(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    pub(crate) fn from_attr(raw: &str) -> Self {
        match raw.trim() {
            "dark" | "Dark" | "night" | "Night" => Self::Dark,
            "system" | "System" => Self::System,
            _ => Self::Light,
        }
    }
}

pub(crate) fn system_prefers_dark() -> bool {
    Key::open(HKEY_CURRENT_USER, WINDOWS_APPEARANCE, 0)
        .and_then(|key| key.dword("AppsUseLightTheme"))
        == Some(0)
}

pub(crate) fn load_matte_theme() -> MatteTheme {
    Key::open(HKEY_CURRENT_USER, APPEARANCE, 0)
        .and_then(|key| key.string("MatteTheme"))
        .map(|val| MatteTheme::from_attr(&val))
        .unwrap_or(MatteTheme::Light)
}

pub(crate) fn save_matte_theme(theme: MatteTheme) -> Result<(), String> {
    let mut key = null_mut();
    let result = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(APPEARANCE).as_ptr(),
            0,
            std::ptr::null(),
            0,
            KEY_SET_VALUE,
            std::ptr::null(),
            &mut key,
            null_mut(),
        )
    };
    if result != ERROR_SUCCESS {
        return Err(format!("无法打开本机外观设置（{result}）。"));
    }
    let key = Key(key);
    key.set("MatteTheme", theme.as_attr())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    Grouped,
    Presets,
}

#[derive(Clone, Copy)]
pub(crate) struct Appearance {
    pub theme: Theme,
    pub layout: Layout,
}

impl Appearance {
    pub(crate) fn load() -> Self {
        let key = Key::open(HKEY_CURRENT_USER, APPEARANCE, 0);
        let value = |field| key.as_ref().and_then(|key| key.string(field));
        let theme = match value("Theme").as_deref() {
            Some("System") => Theme::System,
            Some("Day") => Theme::Day,
            _ => Theme::Night,
        };
        let layout = if value("Layout").as_deref() == Some("B") {
            Layout::Presets
        } else {
            Layout::Grouped
        };
        Self { theme, layout }
    }

    pub(crate) fn dark(self) -> bool {
        match self.theme {
            Theme::Night => true,
            Theme::Day => false,
            Theme::System => {
                Key::open(HKEY_CURRENT_USER, WINDOWS_APPEARANCE, 0)
                    .and_then(|key| key.dword("AppsUseLightTheme"))
                    == Some(0)
            }
        }
    }

    pub(super) fn save(self) -> Result<(), String> {
        let mut key = null_mut();
        let result = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide(APPEARANCE).as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut key,
                null_mut(),
            )
        };
        if result != ERROR_SUCCESS {
            return Err(format!("无法打开本机外观设置（{result}）。"));
        }
        let key = Key(key);
        key.set(
            "Theme",
            match self.theme {
                Theme::System => "System",
                Theme::Day => "Day",
                Theme::Night => "Night",
            },
        )?;
        key.set(
            "Layout",
            if self.layout == Layout::Presets {
                "B"
            } else {
                "A"
            },
        )
    }
}

#[derive(Clone, Debug)]
pub(super) struct Installation {
    pub version: String,
    pub client_version: Option<String>,
    pub original_installer: Option<PathBuf>,
    pub uninstall: Option<PathBuf>,
}

pub(super) fn installation(executable: &Path) -> Option<Installation> {
    let directory = executable.parent()?;
    let mut providers = std::collections::HashMap::new();
    let views = [KEY_WOW64_64KEY, KEY_WOW64_32KEY];
    for view in views {
        let Some(installed) = Key::open(HKEY_LOCAL_MACHINE, UNINSTALL, view) else {
            continue;
        };
        let Some(dependencies) = Key::open(HKEY_LOCAL_MACHINE, DEPENDENCIES, view) else {
            continue;
        };
        for id in installed.names() {
            if uuid::Uuid::parse_str(&id).is_err() {
                continue;
            }
            let Some(product) = installed.child(&id) else {
                continue;
            };
            if product.string("DisplayName").as_deref() != Some("PiuLink Client")
                || product.string("Publisher").as_deref() != Some("ATIPiu Labs")
                || !product
                    .os_string("InstallLocation")
                    .is_some_and(|path| same_path(Path::new(&path), directory))
            {
                continue;
            }
            let version = product
                .string("DisplayVersion")
                .filter(|value| valid_three_part(value));
            for provider in [
                &id,
                &format!("{id}_v{}", version.as_deref().unwrap_or_default()),
            ] {
                if let Some(dependents) = dependencies.child(&format!(r"{provider}\Dependents")) {
                    providers.extend(
                        dependents
                            .names()
                            .into_iter()
                            .map(|name| (name.to_ascii_lowercase(), version.clone())),
                    );
                }
            }
        }
    }
    if providers.is_empty() {
        return None;
    }
    for view in views {
        let Some(installed) = Key::open(HKEY_LOCAL_MACHINE, UNINSTALL, view) else {
            continue;
        };
        for id in installed.names() {
            let Some(bundle) = installed.child(&id) else {
                continue;
            };
            if bundle.string("DisplayName").as_deref() == Some("PiuLink Windows")
                && bundle.string("Publisher").as_deref() == Some("ATIPiu Labs")
                && bundle.contains("BundleUpgradeCode", UPGRADE_CODE)
            {
                let client = bundle
                    .string("BundleProviderKey")
                    .and_then(|provider| providers.get(&provider.to_ascii_lowercase()));
                if let (Some(client_version), Some(version)) =
                    (client, bundle.string("DisplayVersion"))
                {
                    let original_installer = bundle
                        .child("variables")
                        .and_then(|variables| variables.os_string("WixBundleOriginalSource"))
                        .map(PathBuf::from)
                        .filter(|path| fixed_executable(path));
                    let uninstall = bundle
                        .os_string("BundleCachePath")
                        .map(PathBuf::from)
                        .filter(|path| registered_bundle(path, &id, &version));
                    return Some(Installation {
                        version,
                        client_version: client_version.clone(),
                        original_installer,
                        uninstall,
                    });
                }
            }
        }
    }
    None
}

pub(super) fn same_path(left: &Path, right: &Path) -> bool {
    use windows_sys::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};
    fn normalize(path: &Path) -> PathBuf {
        let collected = path.components().collect::<PathBuf>();
        let raw = collected.to_string_lossy();
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            PathBuf::from(stripped)
        } else {
            collected
        }
    }
    let a = wide(&normalize(left));
    let b = wide(&normalize(right));
    unsafe { CompareStringOrdinal(a.as_ptr(), -1, b.as_ptr(), -1, 1) == CSTR_EQUAL }
}

fn fixed_executable(path: &Path) -> bool {
    const DRIVE_FIXED: u32 = 3;
    let label = wide(path);
    if label.len() < 5
        || label[0] > 127
        || !(label[0] as u8).is_ascii_alphabetic()
        || label[1] != b':' as u16
        || label[2] != b'\\' as u16
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return false;
    }
    let root = [label[0], label[1], label[2], 0];
    unsafe { GetDriveTypeW(root.as_ptr()) == DRIVE_FIXED && path.is_file() }
}

fn registered_bundle(path: &Path, bundle: &str, version: &str) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    if !bundle.starts_with('{')
        || !bundle.ends_with('}')
        || uuid::Uuid::parse_str(bundle).is_err()
        || !valid_three_part(version)
        || !fixed_executable(path)
    {
        return false;
    }
    let Ok(program_data) = std::env::var("ProgramData") else {
        return false;
    };
    let expected = Path::new(&program_data)
        .join("Package Cache")
        .join(bundle)
        .join(format!("PiuLink-Windows-{version}-win-x64.exe"));
    same_path(path, &expected)
        && expected.ancestors().all(|ancestor| {
            std::fs::symlink_metadata(ancestor)
                .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
        })
}

pub(super) fn local_app_data() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| "找不到本机应用数据目录。".into())
}

pub(super) fn valid_three_part(version: &str) -> bool {
    let mut parts = version.split('.');
    for max in [4, 4, 5] {
        if !parts.next().is_some_and(|value| {
            (1..=max).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit())
        }) {
            return false;
        }
    }
    parts.next().is_none()
}

pub(super) fn open(
    owner: windows_sys::Win32::Foundation::HWND,
    target: impl AsRef<OsStr>,
) -> Result<(), String> {
    shell(owner, target, None)
}

pub(super) fn uninstall(
    owner: windows_sys::Win32::Foundation::HWND,
    installation: &Installation,
) -> Result<(), String> {
    let path = installation
        .uninstall
        .as_ref()
        .ok_or("找不到已注册的卸载程序，请从 Windows 应用管理器修复整合版。")?;
    shell(owner, path, Some("/uninstall"))
}

fn shell(
    owner: windows_sys::Win32::Foundation::HWND,
    target: impl AsRef<OsStr>,
    parameters: Option<&str>,
) -> Result<(), String> {
    let argument = parameters.map(wide);
    let result = unsafe {
        ShellExecuteW(
            owner,
            wide("open").as_ptr(),
            wide(target).as_ptr(),
            argument
                .as_ref()
                .map_or(std::ptr::null(), |text| text.as_ptr()),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize > 32 {
        Ok(())
    } else {
        Err("Windows 无法打开此项目。".into())
    }
}
