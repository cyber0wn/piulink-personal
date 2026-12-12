#[path = "../../portable/client_key_mapping_window.rs"]
mod editor;

use editor::{CatalogKey, KeyMapping};
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
    slice,
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    Globalization::GetUserDefaultUILanguage,
    System::Registry::*,
};

const MOONLIGHT: &str = r"Software\Moonlight Game Streaming Project\Moonlight\piulink";
const PROJECT: &str = r"Software\Moonlight Game Streaming Project\piulink";
const NAME: &str = "keyboardMappings";
const KEY_CATALOG: &str =
    include_str!("../../../../../packages/client-core/key-mapping/KeyCatalog.inc");
const VARIANT: &[u8] = b"@Variant(";

pub(crate) struct KeyEvent {
    pub key: u8,
    pub modifiers: u8,
    pub flags: u8,
}

pub(crate) struct KeyMap {
    destination: [u8; 256],
    held: [u8; 256],
    owners: [u16; 256],
    active: bool,
}

impl Default for KeyMap {
    fn default() -> Self {
        Self {
            destination: [0; 256],
            held: [0; 256],
            owners: [0; 256],
            active: false,
        }
    }
}

impl KeyMap {
    fn new(rows: &[KeyMapping]) -> Self {
        let mut map = Self {
            active: !rows.is_empty(),
            ..Default::default()
        };
        for row in rows {
            map.destination[row.source as usize] = row.target as u8;
        }
        map
    }

    pub(crate) fn event(
        &mut self,
        source: u8,
        down: bool,
        modifiers: u8,
        flags: u8,
    ) -> Option<KeyEvent> {
        if !self.active || source == 0 {
            return Some(KeyEvent {
                key: source,
                modifiers,
                flags,
            });
        }
        let held = &mut self.held[source as usize];
        let target;
        let send;
        if down {
            if *held != 0 {
                return None;
            }
            let assigned = self.destination[source as usize];
            target = if assigned == 0 { source } else { assigned };
            *held = target;
            let owners = &mut self.owners[target as usize];
            send = *owners == 0;
            *owners += 1;
        } else {
            target = *held;
            if target == 0 {
                return None;
            }
            *held = 0;
            let owners = &mut self.owners[target as usize];
            *owners -= 1;
            send = *owners == 0;
        }
        if !send {
            return None;
        }

        let mut physical = modifier(source);
        let mut remote = 0;
        for (vk, &mapped) in self.held.iter().enumerate() {
            if mapped != 0 {
                physical |= modifier(vk as u8);
                remote |= modifier(mapped);
            }
        }
        let modifiers = (modifiers & !physical) | remote;
        Some(if target == source {
            KeyEvent {
                key: target,
                modifiers,
                flags,
            }
        } else {
            KeyEvent {
                key: target,
                modifiers: (modifiers & !0x10) | extended(target),
                flags: 0,
            }
        })
    }

    pub(crate) fn clear(&mut self) {
        self.held.fill(0);
        self.owners.fill(0);
    }
}

fn modifier(key: u8) -> u8 {
    match key {
        0x10 | 0xa0 | 0xa1 => 1,
        0x11 | 0xa2 | 0xa3 => 2,
        0x12 | 0xa4 | 0xa5 => 4,
        0x5b | 0x5c => 8,
        _ => 0,
    }
}

fn extended(key: u8) -> u8 {
    match key {
        0x21..=0x28 | 0x2c..=0x2e | 0x5b..=0x5d | 0x6f | 0x90 | 0xa3 | 0xa5 => 0x10,
        _ => 0,
    }
}

pub(crate) fn load() -> Result<KeyMap, String> {
    rows().map(|rows| KeyMap::new(&rows))
}

pub(crate) fn edit() -> Result<(), String> {
    let bindings = rows()?;
    let labels = catalog();
    let keys: Vec<_> = labels
        .iter()
        .map(|(code, label)| CatalogKey {
            code: *code,
            label: label.as_ptr(),
            length: label.len(),
        })
        .collect();
    let chinese = unsafe { GetUserDefaultUILanguage() } & 0x3ff == 4;
    let result = unsafe {
        editor::pl_client_key_mapping_edit(
            keys.as_ptr(),
            keys.len(),
            bindings.as_ptr(),
            bindings.len(),
            Some(save),
            null_mut(),
            chinese,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err("无法打开 PiuLink 键盘按键映射。".into())
    }
}

unsafe extern "C" fn save(_context: *mut c_void, rows: *const KeyMapping, count: usize) -> bool {
    if count > 255 || (count != 0 && rows.is_null()) {
        return false;
    }
    let rows = if count == 0 {
        &[]
    } else {
        slice::from_raw_parts(rows, count)
    };
    validate(rows).is_ok() && write_registry(rows).is_ok()
}

fn catalog() -> Vec<(u16, Vec<u16>)> {
    KEY_CATALOG
        .lines()
        .map(|line| {
            let (code, value) = line
                .trim()
                .strip_prefix("PL_KEY(")
                .unwrap()
                .split_once(',')
                .unwrap();
            let label = value
                .trim()
                .strip_prefix('"')
                .unwrap()
                .strip_suffix("\")")
                .unwrap()
                .replace(r"\\", r"\");
            (code.parse().unwrap(), label.encode_utf16().collect())
        })
        .collect()
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn rows() -> Result<Vec<KeyMapping>, String> {
    for (hive, location) in [
        (HKEY_CURRENT_USER, MOONLIGHT),
        (HKEY_CURRENT_USER, PROJECT),
        (HKEY_LOCAL_MACHINE, MOONLIGHT),
        (HKEY_LOCAL_MACHINE, PROJECT),
    ] {
        if let Some((kind, bytes)) = read_registry(hive, location)? {
            let rows = parse_rows(kind, &bytes)?;
            validate(&rows)?;
            return Ok(rows);
        }
    }
    Ok(Vec::new())
}

fn validate(rows: &[KeyMapping]) -> Result<(), String> {
    let mut known = [false; 256];
    for (value, _) in catalog() {
        known[value as usize] = true;
    }
    let mut seen = [false; 256];
    for row in rows {
        let (from, to) = (row.source as usize, row.target as usize);
        if from > 255 || to > 255 || !known[from] || !known[to] || from == to || seen[from] {
            return Err("现有键盘映射包含无效或重复按键。".into());
        }
        seen[from] = true;
    }
    Ok(())
}

fn read_registry(hive: HKEY, location: &str) -> Result<Option<(u32, Vec<u8>)>, String> {
    let location = wide(location);
    let name = wide(NAME);
    let mut length = 0;
    let mut kind = 0;
    let flags = RRF_RT_REG_BINARY | RRF_RT_REG_MULTI_SZ | RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY;
    let result = unsafe {
        RegGetValueW(
            hive,
            location.as_ptr(),
            name.as_ptr(),
            flags,
            &mut kind,
            null_mut(),
            &mut length,
        )
    };
    if matches!(result, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return Ok(None);
    }
    if result != ERROR_SUCCESS || length > 32768 {
        return Err("无法读取本机键盘映射。".into());
    }
    let mut bytes = vec![0; length as usize];
    let result = unsafe {
        RegGetValueW(
            hive,
            location.as_ptr(),
            name.as_ptr(),
            flags,
            &mut kind,
            bytes.as_mut_ptr().cast(),
            &mut length,
        )
    };
    if result != ERROR_SUCCESS || length as usize > bytes.len() {
        return Err("无法读取本机键盘映射。".into());
    }
    bytes.truncate(length as usize);
    Ok(Some((kind, bytes)))
}

fn write_registry(rows: &[KeyMapping]) -> Result<(), String> {
    write_at(MOONLIGHT, rows)
}

fn write_at(location: &str, rows: &[KeyMapping]) -> Result<(), String> {
    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }
    let mut key = null_mut();
    let result = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide(location).as_ptr(),
            0,
            null(),
            0,
            KEY_SET_VALUE | KEY_WOW64_64KEY,
            null(),
            &mut key,
            null_mut(),
        )
    };
    if result != ERROR_SUCCESS {
        return Err("无法打开本机键盘映射注册表。".into());
    }
    let key = Key(key);
    let (kind, bytes) = serialize_rows(rows);
    let result = unsafe {
        RegSetValueExW(
            key.0,
            wide(NAME).as_ptr(),
            0,
            kind,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err("无法保存本机键盘映射。".into())
    }
}

const VARIANT_LIST: u32 = 9;
const VARIANT_MAP: u32 = 8;
const VARIANT_INT: u32 = 2;

fn parse_rows(kind: u32, bytes: &[u8]) -> Result<Vec<KeyMapping>, String> {
    let invalid = || "无法读取既有键盘映射格式。".to_owned();
    if kind == REG_MULTI_SZ && bytes.iter().all(|&value| value == 0) {
        return Ok(Vec::new());
    }
    if kind != REG_BINARY || bytes.len() % 2 != 0 {
        return Err(invalid());
    }
    let data: Vec<_> = bytes
        .chunks_exact(2)
        .map(|word| (word[1] == 0).then_some(word[0]).ok_or_else(invalid))
        .collect::<Result<_, _>>()?;
    let mut input = data
        .strip_prefix(VARIANT)
        .and_then(|data| data.strip_suffix(b")"))
        .ok_or_else(invalid)?;
    if number(&mut input) != Some(VARIANT_LIST) {
        return Err(invalid());
    }
    let count = number(&mut input)
        .filter(|&count| count <= 255)
        .ok_or_else(invalid)?;
    let mut rows = Vec::with_capacity(count as usize);
    for _ in 0..count {
        if number(&mut input) != Some(VARIANT_MAP) || number(&mut input) != Some(2) {
            return Err(invalid());
        }
        let mut source = None;
        let mut target = None;
        for _ in 0..2 {
            let length = number(&mut input)
                .filter(|&length| matches!(length, 4 | 8))
                .ok_or_else(invalid)? as usize;
            let (key, tail) = input.split_at_checked(length).ok_or_else(invalid)?;
            input = tail;
            if number(&mut input) != Some(VARIANT_INT) {
                return Err(invalid());
            }
            let value = number(&mut input)
                .and_then(|value| u16::try_from(value).ok())
                .ok_or_else(invalid)?;
            match key {
                b"\0f\0r\0o\0m" if source.is_none() => source = Some(value),
                b"\0t\0o" if target.is_none() => target = Some(value),
                _ => return Err(invalid()),
            }
        }
        rows.push(KeyMapping {
            source: source.ok_or_else(invalid)?,
            target: target.ok_or_else(invalid)?,
        });
    }
    if !input.is_empty() {
        return Err(invalid());
    }
    Ok(rows)
}

fn number(data: &mut &[u8]) -> Option<u32> {
    let (word, tail) = data.split_at_checked(4)?;
    *data = tail;
    Some(u32::from_be_bytes(word.try_into().ok()?))
}

fn serialize_rows(rows: &[KeyMapping]) -> (u32, Vec<u8>) {
    if rows.is_empty() {
        return (REG_MULTI_SZ, vec![0, 0]);
    }
    let mut data = VARIANT.to_vec();
    let number = |data: &mut Vec<u8>, value: u32| data.extend(value.to_be_bytes());
    number(&mut data, VARIANT_LIST);
    number(&mut data, rows.len() as u32);
    for row in rows {
        number(&mut data, VARIANT_MAP);
        number(&mut data, 2);
        for (key, value) in [
            (b"\0f\0r\0o\0m".as_slice(), row.source),
            (b"\0t\0o".as_slice(), row.target),
        ] {
            number(&mut data, key.len() as u32);
            data.extend(key);
            number(&mut data, VARIANT_INT);
            number(&mut data, u32::from(value));
        }
    }
    data.push(b')');
    (
        REG_BINARY,
        data.into_iter().flat_map(|byte| [byte, 0]).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_saved_mapping_order_and_rejects_corrupt_or_duplicate_values() {
        let raw = [
            KeyMapping {
                source: 65,
                target: 66,
            },
            KeyMapping {
                source: 162,
                target: 91,
            },
        ];
        let (kind, bytes) = serialize_rows(&raw);
        assert_eq!(parse_rows(kind, &bytes).unwrap(), raw);
        // Bytes emitted by Qt 6.7.3 for QVariantList of these two QVariantMaps.
        let qt = "000000090000000200000008000000020000000800660072006f006d0000000200000041000000040074006f000000020000004200000008000000020000000800660072006f006d00000002000000a2000000040074006f000000020000005b";
        let serialized: String = bytes
            .chunks_exact(2)
            .map(|pair| pair[0])
            .skip(VARIANT.len())
            .take(qt.len() / 2)
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(serialized, qt);
        assert!(parse_rows(kind, &bytes[..bytes.len() - 1]).is_err());
        assert!(validate(&[raw[0], raw[0]]).is_err());
        assert!(catalog()
            .iter()
            .any(|(code, label)| *code == 220
                && String::from_utf16(label).unwrap() == "Backslash \\"));
    }

    #[test]
    fn saves_and_reads_the_original_windows_registry_value_types() {
        let location = format!(
            r"Software\ATIPiu Labs\PiuLinkKeyboardFixture-{}-{:?}",
            std::process::id(),
            std::thread::current().id(),
        );
        struct Fixture(Vec<u16>);
        impl Drop for Fixture {
            fn drop(&mut self) {
                unsafe {
                    RegDeleteTreeW(HKEY_CURRENT_USER, self.0.as_ptr());
                }
            }
        }
        let _fixture = Fixture(wide(&location));
        let row = [KeyMapping {
            source: 65,
            target: 66,
        }];
        write_at(&location, &row).unwrap();
        let (kind, bytes) = read_registry(HKEY_CURRENT_USER, &location)
            .unwrap()
            .unwrap();
        assert_eq!(kind, REG_BINARY);
        assert_eq!(parse_rows(kind, &bytes).unwrap(), row);
        write_at(&location, &[]).unwrap();
        let (kind, bytes) = read_registry(HKEY_CURRENT_USER, &location)
            .unwrap()
            .unwrap();
        assert_eq!(kind, REG_MULTI_SZ);
        assert!(parse_rows(kind, &bytes).unwrap().is_empty());
    }

    #[test]
    fn tracks_shared_destinations_and_recovers_after_focus_loss() {
        let mut map = KeyMap::new(&[
            KeyMapping {
                source: 65,
                target: 66,
            },
            KeyMapping {
                source: 67,
                target: 66,
            },
            KeyMapping {
                source: 162,
                target: 91,
            },
        ]);
        assert_eq!(map.event(65, true, 0, 2).unwrap().key, 66);
        assert!(map.event(67, true, 0, 0).is_none());
        assert!(map.event(65, false, 0, 0).is_none());
        assert_eq!(map.event(67, false, 0, 0).unwrap().key, 66);
        let mapped = map.event(162, true, 2, 2).unwrap();
        assert_eq!((mapped.key, mapped.modifiers, mapped.flags), (91, 0x18, 0));
        map.clear();
        assert!(map.event(162, false, 0, 0).is_none());
        assert!(map.event(162, true, 2, 0).is_some());
    }
}
