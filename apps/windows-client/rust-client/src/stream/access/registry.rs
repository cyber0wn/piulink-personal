use super::{certificate_key, invite_credentials, same, StreamAdvertisement};
use crate::native_session::identity::SETTINGS_PATH as QT;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{
    ptr::{null, null_mut},
    sync::atomic::AtomicBool,
};
use uuid::Uuid;
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{
            CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE,
            WAIT_ABANDONED, WAIT_OBJECT_0,
        },
        System::{
            Registry::*,
            Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
        },
    },
};

const KNOWN: &str = r"Software\ATIPiu Labs\PiuLink Client\AccessHosts";

pub(super) fn read(id: &Uuid) -> Result<Option<String>, String> {
    match Key::open(HKEY_CURRENT_USER, KNOWN, KEY_READ)? {
        Some(known) => known.string(&id.to_string()),
        None => Ok(None),
    }
}

pub(super) fn forget(host_id: Option<Uuid>, host_address: Option<&str>) -> Result<(), String> {
    let endpoint = host_address.and_then(|raw| crate::devices::Endpoint::parse_persisted(raw).ok());
    let _guard = EnrollmentLock::new()?;
    let known = Key::open(HKEY_CURRENT_USER, KNOWN, KEY_READ | KEY_WRITE)?;
    if let (Some(known), Some(id)) = (known.as_ref(), host_id) {
        known.delete_value(&id.to_string());
    }
    let Some(settings) = Key::open(HKEY_CURRENT_USER, QT, KEY_READ | KEY_WRITE)? else {
        return Ok(());
    };
    for subkey in ["hostsbackup", "hosts"] {
        let Some(hosts) = Key::open(settings.0, subkey, KEY_READ | KEY_WRITE)? else {
            continue;
        };
        for name in hosts.child_names()? {
            let Some(row) = Key::open_wide(hosts.0, &name, KEY_READ | KEY_WRITE)? else {
                continue;
            };
            let row_uuid = row
                .string("uuid")?
                .and_then(|value| value.parse::<Uuid>().ok());
            let matches_uuid = host_id.is_some_and(|expected| row_uuid == Some(expected));
            let matches_endpoint = if host_id.is_none() {
                if let Some(ep) = &endpoint {
                    let port = row.data("manualport")?.and_then(|(kind, data)| {
                        if kind != REG_DWORD { return None; }
                        Some(u32::from_le_bytes(data.try_into().ok()?))
                    });
                    port == Some(u32::from(ep.port)) && row.string("manualaddress")?
                        .is_some_and(|addr| addr.eq_ignore_ascii_case(&ep.host))
                } else { false }
            } else { false };
            if matches_uuid || (host_id.is_none() && matches_endpoint) {
                if let (Some(known), Some(id)) = (known.as_ref(), row_uuid) {
                    known.delete_value(&id.to_string());
                }
                row.delete_value("srvcert");
                row.delete_value("uuid");
            }
        }
    }
    Ok(())
}

pub(super) fn remember(
    host: &StreamAdvertisement,
    title: Option<&str>,
    id: &Uuid,
    local_cert: &[u8],
    peer_cert: &[u8],
    pin: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if !same(&certificate_key(peer_cert)?, pin) {
        return Err("授权主机的公钥与可信记录不符。".into());
    }
    let _guard = EnrollmentLock::new()?;
    let current = invite_credentials(&host.host_id, cancel)?;
    let certificate = rustls_pemfile::certs(&mut current.certificate.as_slice())
        .next()
        .transpose()
        .map_err(|_| "本机串流身份无效。")?;
    if !certificate.is_some_and(|cert| cert.as_ref() == local_cert)
        || current
            .pin
            .as_ref()
            .is_some_and(|cert| cert.as_ref() != peer_cert)
    {
        return Err("授权期间配对身份已改变，请重试。".into());
    }
    if let Some(saved) = read(id)? {
        if !same(&saved, pin) {
            return Err("主机身份已更改。".into());
        }
    }
    super::cancelled(cancel)?;
    // Resolve existing rows again while holding the shared enrollment mutex.
    if current.pin.is_none() {
        Key::open(HKEY_CURRENT_USER, QT, KEY_READ)?
            .as_ref()
            .ok_or("本机串流身份尚未初始化。")?
            .enroll(host, title, peer_cert)?;
    }
    Key::create(HKEY_CURRENT_USER, KNOWN)?.write_string(&id.to_string(), pin)
}

struct EnrollmentLock(HANDLE);

impl EnrollmentLock {
    fn new() -> Result<Self, String> {
        let handle = unsafe { CreateMutexW(null(), 0, w!("Local\\PiuLink.QtEnrollment")) };
        if handle.is_null() {
            return Err("无法锁定本机配对记录。".into());
        }
        match unsafe { WaitForSingleObject(handle, 3000) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(handle)),
            _ => {
                unsafe {
                    CloseHandle(handle);
                }
                Err("串流组件正在保存设备，请稍后重试。".into())
            }
        }
    }
}

impl Drop for EnrollmentLock {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

struct Key(HKEY);

impl Key {
    fn open(parent: HKEY, name: &str, access: REG_SAM_FLAGS) -> Result<Option<Self>, String> {
        Self::open_wide(parent, &wide(name), access)
    }

    fn open_wide(
        parent: HKEY,
        name: &[u16],
        access: REG_SAM_FLAGS,
    ) -> Result<Option<Self>, String> {
        let mut key = null_mut();
        match unsafe { RegOpenKeyExW(parent, name.as_ptr(), 0, access, &mut key) } {
            ERROR_SUCCESS => Ok(Some(Self(key))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            code => Err(error(code)),
        }
    }

    fn create(parent: HKEY, name: &str) -> Result<Self, String> {
        let mut key = null_mut();
        let result = unsafe {
            RegCreateKeyExW(
                parent,
                wide(name).as_ptr(),
                0,
                null_mut(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE,
                null(),
                &mut key,
                null_mut(),
            )
        };
        if result == ERROR_SUCCESS {
            Ok(Self(key))
        } else {
            Err(error(result))
        }
    }

    fn string(&self, name: &str) -> Result<Option<String>, String> {
        let value = self.data(name)?;
        value
            .map(|(kind, bytes)| match kind {
                REG_SZ if bytes.len() % 2 == 0 => String::from_utf16(
                    &bytes
                        .chunks_exact(2)
                        .map(|slice| u16::from_le_bytes([slice[0], slice[1]]))
                        .take_while(|&word| word != 0)
                        .collect::<Vec<_>>(),
                )
                .map_err(|_| "本机配对记录的文本编码无效。".into()),
                _ => Err("本机配对记录的值类型无效。".into()),
            })
            .transpose()
    }

    fn data(&self, name: &str) -> Result<Option<(REG_VALUE_TYPE, Vec<u8>)>, String> {
        let name = wide(name);
        let mut size = 0;
        let mut kind = 0;
        match unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null(),
                &mut kind,
                null_mut(),
                &mut size,
            )
        } {
            ERROR_SUCCESS => {}
            ERROR_FILE_NOT_FOUND => return Ok(None),
            code => return Err(error(code)),
        }
        if size > 8192 {
            return Err("本机配对记录超出长度限制。".into());
        }
        let mut data = vec![0; size as usize];
        let result = unsafe {
            RegQueryValueExW(
                self.0,
                name.as_ptr(),
                null(),
                &mut kind,
                data.as_mut_ptr(),
                &mut size,
            )
        };
        if result != ERROR_SUCCESS {
            return Err(error(result));
        }
        data.truncate(size as usize);
        Ok(Some((kind, data)))
    }

    fn write_string(&self, name: &str, value: &str) -> Result<(), String> {
        let bytes: Vec<_> = wide(value).into_iter().flat_map(u16::to_le_bytes).collect();
        self.write(name, REG_SZ, &bytes)
    }

    fn delete_value(&self, name: &str) {
        unsafe {
            RegDeleteValueW(self.0, wide(name).as_ptr());
        }
    }

    fn write(&self, name: &str, kind: REG_VALUE_TYPE, value: &[u8]) -> Result<(), String> {
        let result = unsafe {
            RegSetValueExW(
                self.0,
                wide(name).as_ptr(),
                0,
                kind,
                value.as_ptr(),
                value.len() as u32,
            )
        };
        if result == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(error(result))
        }
    }

    fn child_names(&self) -> Result<Vec<Vec<u16>>, String> {
        let mut result = Vec::new();
        for index in 0..4096 {
            let mut buffer = [0; 256];
            let mut length = buffer.len() as u32;
            match unsafe {
                RegEnumKeyExW(
                    self.0,
                    index,
                    buffer.as_mut_ptr(),
                    &mut length,
                    null(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                )
            } {
                ERROR_SUCCESS => result.push(buffer[..=length as usize].to_vec()),
                ERROR_NO_MORE_ITEMS => return Ok(result),
                code => return Err(error(code)),
            }
        }
        Err("已保存的设备列表超出长度限制。".into())
    }

    fn enroll(
        &self,
        host: &StreamAdvertisement,
        title: Option<&str>,
        peer_cert: &[u8],
    ) -> Result<(), String> {
        if Key::open(self.0, "hostsbackup", KEY_READ)?.is_some() {
            return Err("串流组件正在保存设备，请稍后重试。".into());
        }
        let settings = Key::open(HKEY_CURRENT_USER, QT, KEY_READ | KEY_WRITE)?
            .ok_or("本机串流身份尚未初始化。")?;
        let hosts = Key::create(settings.0, "hosts")?;
        let count = match hosts.data("size")? {
            None => 0,
            Some((kind, bytes)) => count_value(kind, &bytes).ok_or("已保存的设备数量无效。")?,
        };
        if count >= 4096 {
            return Err("已保存的设备列表超出长度限制。".into());
        }
        let mut existing = None;
        let mut existing_slots = Vec::new();
        for name in hosts.child_names()? {
            let row = Key::open_wide(hosts.0, &name, KEY_READ)?
                .ok_or("串流组件正在保存设备，请稍后重试。")?;
            let text = String::from_utf16(&name[..name.len() - 1])
                .map_err(|_| "本机配对记录无效。")?;
            existing_slots.push(text.clone());
            if row
                .string("uuid")?
                .is_some_and(|uuid| uuid.eq_ignore_ascii_case(&host.host_id))
            {
                if let Some(pem) = row
                    .string("srvcert")?
                    .filter(|value| !value.trim().is_empty())
                {
                    let bytes = pem
                        .strip_prefix("@ByteArray(")
                        .and_then(|pem| pem.strip_suffix(')'))
                        .unwrap_or(&pem);
                    let cert = rustls_pemfile::certs(&mut bytes.as_bytes())
                        .next()
                        .transpose()
                        .map_err(|_| "已配对的 Host 证书格式无效。")?;
                    if !cert.is_some_and(|cert| cert.as_ref() == peer_cert) {
                        return Err("授权期间配对身份已改变，请重试。".into());
                    }
                    return Ok(());
                }
                if existing.replace(text).is_some() {
                    return Err("已保存的设备存在重复身份，请重新配对。".into());
                }
            }
        }
        let next = next_available_slot(count, &existing_slots)
            .ok_or("已保存的设备列表超出长度限制。")?;
        let create = existing.is_none();
        let next_slot = next.to_string();
        let row = Key::create(hosts.0, existing.as_deref().unwrap_or(&next_slot))?;
        if row
            .string("uuid")?
            .is_some_and(|previous| !previous.eq_ignore_ascii_case(&host.host_id))
        {
            return Err("串流组件正在保存设备，请稍后重试。".into());
        }
        let pem = {
            let encoded = STANDARD.encode(peer_cert);
            let mut pem = "-----BEGIN CERTIFICATE-----\n".to_owned();
            for chunk in encoded.as_bytes().chunks(64) {
                pem.push_str(std::str::from_utf8(chunk).expect("base64 is ASCII"));
                pem.push('\n');
            }
            pem.push_str("-----END CERTIFICATE-----\n");
            pem
        };
        row.write_string("uuid", &host.host_id)?;
        row.write_string("manualaddress", &host.host)?;
        row.write(
            "manualport",
            REG_DWORD,
            &u32::from(host.endpoint_port).to_le_bytes(),
        )?;
        if row.string("hostname")?.is_none() {
            let title = title
                .map(str::trim)
                .filter(|title| {
                    !title.is_empty()
                        && title.chars().count() <= 128
                        && !title.chars().any(char::is_control)
                })
                .unwrap_or(&host.host);
            row.write_string("hostname", title)?;
        }
        row.write_string("srvcert", &pem)?;
        if create || existing.as_deref() == Some(&next_slot) {
            // Qt 6 stores array counts as REG_QWORD. Older Win32 writers used a DWORD.
            hosts.write("size", REG_QWORD, &u64::from(next).to_le_bytes())?;
        }
        Ok(())
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn count_value(kind: REG_VALUE_TYPE, bytes: &[u8]) -> Option<u32> {
    match kind {
        REG_DWORD => Some(u32::from_le_bytes(bytes.try_into().ok()?)),
        REG_QWORD => u32::try_from(u64::from_le_bytes(bytes.try_into().ok()?)).ok(),
        REG_SZ if bytes.len() % 2 == 0 => {
            let units: Vec<_> = bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .take_while(|&unit| unit != 0)
                .collect();
            String::from_utf16(&units).ok()?.parse().ok()
        }
        _ => None,
    }
}

fn next_available_slot(count: u32, existing_slots: &[String]) -> Option<u32> {
    let highest = existing_slots
        .iter()
        .filter_map(|name| name.parse::<u32>().ok())
        .fold(count, u32::max);
    let next = highest.checked_add(1)?;
    (next <= 4096).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_qt_qword_and_older_program_array_counts() {
        assert_eq!(count_value(REG_QWORD, &4u64.to_le_bytes()), Some(4));
        assert_eq!(count_value(REG_DWORD, &4u32.to_le_bytes()), Some(4));
        let text: Vec<_> = wide("4").into_iter().flat_map(u16::to_le_bytes).collect();
        assert_eq!(count_value(REG_SZ, &text), Some(4));
        assert_eq!(count_value(REG_QWORD, &u64::MAX.to_le_bytes()), None);
        assert_eq!(count_value(REG_DWORD, &[]), None);
    }

    #[test]
    fn next_available_slot_avoids_colliding_with_stale_subkeys_past_size() {
        assert_eq!(next_available_slot(0, &[]), Some(1));
        assert_eq!(
            next_available_slot(1, &["1".into(), "2".into(), "5".into()]),
            Some(6)
        );
        assert_eq!(
            next_available_slot(0, &["1".into(), "other".into()]),
            Some(2)
        );
        assert_eq!(next_available_slot(4096, &[]), None);
    }
}

fn error(code: u32) -> String {
    format!("无法使用本机配对记录（Windows {code}）。")
}
