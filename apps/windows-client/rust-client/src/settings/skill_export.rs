use super::system::wide;
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    ptr::null,
};
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::Controls::Dialogs::{
        CommDlgExtendedError, GetSaveFileNameW, OFN_EXPLORER, OFN_NOCHANGEDIR,
        OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    },
};

struct ComStaGuard;

impl ComStaGuard {
    unsafe fn enter() -> Option<Self> {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
            .ok()
            .ok()
            .map(|()| Self)
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

pub(crate) const DEFAULT_SKILL_ZIP_NAME: &str = "piulink-diagnose-skill.zip";

pub(crate) const SKILL_MD: &str =
    include_str!("../../../../../skills/piulink-diagnose/SKILL.md");

pub(crate) const SKILL_README: &str = "\
PiuLink AI Diagnostic Skill Package (piulink-diagnose)
======================================================

This archive contains a portable Agent Skill (`piulink-diagnose/SKILL.md`) designed
for stateless AI-assisted diagnostics with Claude Code, Codex, Cursor, Antigravity,
or local LLMs.

How to install
--------------
1. Extract this archive so the `piulink-diagnose` folder sits inside your agent's
   skills directory:
   - Claude Code / Codex / Antigravity: `<project>/.agents/skills/piulink-diagnose/`
     or `~/.agents/skills/piulink-diagnose/` (or `~/.claude/skills/piulink-diagnose/`)
   - Cursor: `.cursor/skills/piulink-diagnose/`
2. Ask your AI assistant: \"Diagnose why PiuLink cannot connect\" or \"Use piulink-diagnose\".

Stateless CLI quick reference
-----------------------------
- Client health & environment summary: `piulink diagnose --json`
- Host service & port self-check:      `piulink-host check --json`
- Dry-run anonymized log preview:      `piulink upload-logs --dry-run --json`
- Upload anonymized logs (after OK):   `piulink upload-logs --yes --json`

All diagnostic probes are stateless and redact IP addresses, paths, URLs, and secrets.
Auto-upload always runs `--dry-run --json` first so the user can review the exact payload for personal privacy and explicitly approve before uploading.
";

struct ZipEntry<'a> {
    name: &'a str,
    data: &'a [u8],
    crc32: u32,
    local_header_offset: u32,
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

pub(crate) fn build_skill_zip_bytes() -> Vec<u8> {
    let entries_spec = [
        ("piulink-diagnose/SKILL.md", SKILL_MD.as_bytes()),
        ("piulink-diagnose/README.txt", SKILL_README.as_bytes()),
    ];

    let mut out = Vec::with_capacity(SKILL_MD.len() + SKILL_README.len() + 512);
    let mut entries = Vec::with_capacity(entries_spec.len());

    // Fixed reproducible DOS timestamp (2026-01-01 00:00:00)
    const DOS_TIME: u16 = 0;
    const DOS_DATE: u16 = ((2026 - 1980) << 9) | (1 << 5) | 1;
    const UTF8_FLAG: u16 = 0x0800;

    for (name, data) in entries_spec {
        let offset = out.len() as u32;
        let sum = crc32(data);
        let len = data.len() as u32;
        let name_bytes = name.as_bytes();
        let name_len = name_bytes.len() as u16;

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&UTF8_FLAG.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // store
        out.extend_from_slice(&DOS_TIME.to_le_bytes());
        out.extend_from_slice(&DOS_DATE.to_le_bytes());
        out.extend_from_slice(&sum.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        entries.push(ZipEntry {
            name,
            data,
            crc32: sum,
            local_header_offset: offset,
        });
    }

    let cd_offset = out.len() as u32;
    for entry in &entries {
        let name_bytes = entry.name.as_bytes();
        let name_len = name_bytes.len() as u16;
        let len = entry.data.len() as u32;

        // Central directory header
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version made by
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&UTF8_FLAG.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // store
        out.extend_from_slice(&DOS_TIME.to_le_bytes());
        out.extend_from_slice(&DOS_DATE.to_le_bytes());
        out.extend_from_slice(&entry.crc32.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        out.extend_from_slice(&entry.local_header_offset.to_le_bytes());
        out.extend_from_slice(name_bytes);
    }

    let cd_size = out.len() as u32 - cd_offset;
    let count = entries.len() as u16;

    // End of central directory record
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len

    out
}

pub(crate) fn export_skill_zip(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建导出目录：{e}"))?;
    }
    let bytes = build_skill_zip_bytes();
    let mut file = File::create(path).map_err(|e| format!("无法写入 Skill 压缩包：{e}"))?;
    file.write_all(&bytes)
        .map_err(|e| format!("写入 Skill 压缩包失败：{e}"))?;
    file.sync_all()
        .map_err(|e| format!("保存 Skill 压缩包失败：{e}"))?;
    Ok(())
}

pub(crate) unsafe fn pick_skill_save_path(hwnd: HWND) -> Result<Option<PathBuf>, String> {
    let _sta = ComStaGuard::enter();
    let mut buffer = [0u16; 32_768];
    for (idx, unit) in DEFAULT_SKILL_ZIP_NAME.encode_utf16().enumerate() {
        if idx + 1 < buffer.len() {
            buffer[idx] = unit;
        }
    }
    let filter: Vec<u16> = "Skill 压缩包 (*.zip)\0*.zip\0所有文件 (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = wide("导出 PiuLink AI 诊断 Skill 包");
    let def_ext = wide("zip");
    let initial_dir = std::env::var_os("USERPROFILE")
        .map(|p| PathBuf::from(p).join("Downloads"))
        .filter(|p| p.is_dir())
        .map(|p| wide(&p));

    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: filter.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrInitialDir: initial_dir.as_ref().map_or(null(), |d| d.as_ptr()),
        lpstrTitle: title.as_ptr(),
        lpstrDefExt: def_ext.as_ptr(),
        Flags: OFN_EXPLORER | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR,
        ..std::mem::zeroed()
    };

    if GetSaveFileNameW(&mut dialog) == 0 {
        let code = CommDlgExtendedError();
        return if code == 0 {
            Ok(None)
        } else {
            Err("Windows 无法打开保存文件对话框。".into())
        };
    }

    let end = buffer
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(buffer.len());
    let path = PathBuf::from(String::from_utf16_lossy(&buffer[..end]));
    if path.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_u16(buf: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([buf[off], buf[off + 1]])
    }

    fn read_u32(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    #[test]
    fn skill_zip_contains_valid_headers_and_clean_skill_md() {
        let zip = build_skill_zip_bytes();
        assert!(zip.starts_with(b"PK\x03\x04"), "missing local file header");
        assert!(
            zip.windows(4).any(|w| w == b"PK\x01\x02"),
            "missing central directory header"
        );
        assert!(
            zip.windows(4).any(|w| w == b"PK\x05\x06"),
            "missing end of central directory"
        );

        let eocd_pos = zip
            .windows(4)
            .rposition(|w| w == b"PK\x05\x06")
            .expect("eocd");
        assert_eq!(read_u16(&zip, eocd_pos + 8), 2);
        assert_eq!(read_u16(&zip, eocd_pos + 10), 2);
        let cd_size = read_u32(&zip, eocd_pos + 12) as usize;
        let cd_off = read_u32(&zip, eocd_pos + 16) as usize;
        assert_eq!(cd_off + cd_size, eocd_pos);

        // Verify both local headers and payload CRCs
        let mut cursor = 0usize;
        let mut names = Vec::new();
        for _ in 0..2 {
            assert_eq!(&zip[cursor..cursor + 4], b"PK\x03\x04");
            let crc_expected = read_u32(&zip, cursor + 14);
            let comp_len = read_u32(&zip, cursor + 18) as usize;
            let uncomp_len = read_u32(&zip, cursor + 22) as usize;
            assert_eq!(comp_len, uncomp_len);
            let name_len = read_u16(&zip, cursor + 26) as usize;
            let extra_len = read_u16(&zip, cursor + 28) as usize;
            let name_start = cursor + 30;
            let name = std::str::from_utf8(&zip[name_start..name_start + name_len]).unwrap();
            let data_start = name_start + name_len + extra_len;
            let data = &zip[data_start..data_start + comp_len];
            assert_eq!(crc32(data), crc_expected);
            names.push(name.to_owned());
            cursor = data_start + comp_len;
        }
        assert_eq!(cursor, cd_off);
        assert_eq!(
            names,
            vec!["piulink-diagnose/SKILL.md", "piulink-diagnose/README.txt"]
        );

        assert!(SKILL_MD.contains("name: piulink-diagnose"));
        assert!(!SKILL_MD.contains("C:\\Users\\"));
        assert!(!SKILL_MD.contains("192.168."));
    }
}
