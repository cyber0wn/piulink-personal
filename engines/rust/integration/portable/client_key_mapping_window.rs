use std::{cell::RefCell, ffi::c_void, ptr, slice};

type Window = *mut c_void;
type DialogProc = unsafe extern "system" fn(Window, u32, usize, isize) -> isize;
type SaveMappings = unsafe extern "C" fn(*mut c_void, *const KeyMapping, usize) -> bool;

const WM_INITDIALOG: u32 = 0x110;
const WM_COMMAND: u32 = 0x111;
const WM_CLOSE: u32 = 0x10;
const DIALOG_USER: i32 = (2 * std::mem::size_of::<isize>()) as i32;
const IDCANCEL: u16 = 2;
const MAPPINGS: u16 = 100;
const SOURCE_SEARCH: u16 = 101;
const TARGET_SEARCH: u16 = 102;
const SOURCE_KEY: u16 = 103;
const TARGET_KEY: u16 = 104;
const NEW: u16 = 105;
const DELETE: u16 = 106;
const CLEAR: u16 = 107;
const SAVE: u16 = 108;
const STATUS: u16 = 109;

const LB_ADDSTRING: u32 = 0x180;
const LB_RESETCONTENT: u32 = 0x184;
const LB_SETCURSEL: u32 = 0x186;
const LB_GETCURSEL: u32 = 0x188;
const LBN_SELCHANGE: u16 = 1;
const CB_ADDSTRING: u32 = 0x143;
const CB_GETCURSEL: u32 = 0x147;
const CB_RESETCONTENT: u32 = 0x14b;
const CB_SETCURSEL: u32 = 0x14e;
const CB_GETITEMDATA: u32 = 0x150;
const CB_SETITEMDATA: u32 = 0x151;
const EN_CHANGE: u16 = 0x300;

#[link(name = "user32")]
extern "system" {
    fn DialogBoxIndirectParamW(
        module: Window,
        template: *const u32,
        owner: Window,
        callback: DialogProc,
        parameter: isize,
    ) -> isize;
    fn EndDialog(dialog: Window, result: isize) -> i32;
    #[cfg_attr(target_pointer_width = "32", link_name = "SetWindowLongW")]
    fn SetWindowLongPtrW(window: Window, offset: i32, value: isize) -> isize;
    #[cfg_attr(target_pointer_width = "32", link_name = "GetWindowLongW")]
    fn GetWindowLongPtrW(window: Window, offset: i32) -> isize;
    fn GetDlgItem(dialog: Window, id: i32) -> Window;
    fn SetWindowTextW(window: Window, text: *const u16) -> i32;
    fn GetWindowTextW(window: Window, text: *mut u16, capacity: i32) -> i32;
    fn SendMessageW(window: Window, message: u32, wparam: usize, lparam: isize) -> isize;
    fn MessageBoxW(window: isize, text: *const u16, title: *const u16, options: u32) -> i32;
    fn EnableWindow(window: Window, enabled: i32) -> i32;
    fn SetFocus(window: Window) -> Window;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(module: *const u16) -> Window;
}

#[repr(C)]
pub struct CatalogKey {
    pub(crate) code: u16,
    pub(crate) label: *const u16,
    pub(crate) length: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct KeyMapping {
    pub(crate) source: u16,
    pub(crate) target: u16,
}

struct Key {
    code: u16,
    label: String,
    search: String,
}

struct Editor {
    catalog: Vec<Key>,
    mappings: Vec<KeyMapping>,
    selected: Option<usize>,
    save: SaveMappings,
    context: *mut c_void,
    chinese: bool,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

struct DialogTemplate(Vec<u16>);

impl DialogTemplate {
    fn new(title: &str) -> Self {
        const DIALOG_STYLE: u32 = 0x80c8_08c0; // WS_POPUP|WS_CAPTION|WS_SYSMENU|DS_CENTER|DS_SETFONT|DS_MODALFRAME
        let mut result = Self(Vec::new());
        result.words32(DIALOG_STYLE);
        result.words32(0);
        result.0.extend([0, 0, 0, 320, 238, 0, 0]);
        result.0.extend(wide(title));
        result.0.push(9);
        result.0.extend(wide("Segoe UI"));
        result
    }

    fn words32(&mut self, value: u32) {
        self.0.extend([value as u16, (value >> 16) as u16]);
    }

    fn control(&mut self, class: u16, id: u16, bounds: [u16; 4], style: u32, title: &str) {
        if self.0.len() % 2 != 0 {
            self.0.push(0);
        }
        self.0[4] += 1;
        self.words32(style | 0x5000_0000); // WS_VISIBLE|WS_CHILD
        self.words32(0);
        self.0.extend(bounds);
        self.0.extend([id, 0xffff, class]);
        self.0.extend(wide(title));
        self.0.push(0);
    }

    fn aligned(self) -> Vec<u32> {
        self.0
            .chunks(2)
            .map(|word| u32::from(word[0]) | (u32::from(*word.get(1).unwrap_or(&0)) << 16))
            .collect()
    }
}

fn choose(zh: bool, chinese: &'static str, english: &'static str) -> &'static str {
    if zh {
        chinese
    } else {
        english
    }
}

fn dialog_template(chinese: bool) -> Vec<u32> {
    const LABEL: u16 = 0x82;
    const LIST: u16 = 0x83;
    const EDIT: u16 = 0x81;
    const COMBO: u16 = 0x85;
    const BUTTON: u16 = 0x80;
    const TABBABLE: u32 = 0x10000;
    const BORDER: u32 = 0x0080_0000;
    const VSCROLL: u32 = 0x0020_0000;
    let text = |zh, en| choose(chinese, zh, en);
    let mut template =
        DialogTemplate::new(text("PiuLink 键盘按键映射", "PiuLink keyboard mappings"));
    template.control(
        LABEL,
        0xffff,
        [10, 8, 300, 16],
        0,
        text(
            "选择本地和远端按键。保存后重新连接串流即可生效。",
            "Choose the local and remote keys. Saved mappings apply on the next stream.",
        ),
    );
    template.control(
        LIST,
        MAPPINGS,
        [10, 28, 300, 86],
        TABBABLE | BORDER | VSCROLL | 1,
        "",
    );
    template.control(
        LABEL,
        0xffff,
        [10, 123, 145, 10],
        0,
        text("本地按键", "Local key"),
    );
    template.control(
        LABEL,
        0xffff,
        [163, 123, 147, 10],
        0,
        text("远端按键", "Remote key"),
    );
    template.control(
        EDIT,
        SOURCE_SEARCH,
        [10, 137, 147, 13],
        TABBABLE | BORDER | 0x80,
        "",
    );
    template.control(
        EDIT,
        TARGET_SEARCH,
        [163, 137, 147, 13],
        TABBABLE | BORDER | 0x80,
        "",
    );
    template.control(
        COMBO,
        SOURCE_KEY,
        [10, 155, 147, 100],
        TABBABLE | VSCROLL | 3,
        "",
    );
    template.control(
        COMBO,
        TARGET_KEY,
        [163, 155, 147, 100],
        TABBABLE | VSCROLL | 3,
        "",
    );
    template.control(LABEL, STATUS, [10, 179, 300, 22], 0, "");
    for (id, x, title) in [
        (NEW, 10, text("新增", "New")),
        (DELETE, 71, text("删除", "Delete")),
        (CLEAR, 132, text("清空", "Clear all")),
        (SAVE, 193, text("保存", "Save")),
        (IDCANCEL, 254, text("关闭", "Close")),
    ] {
        template.control(
            BUTTON,
            id,
            [x, 207, 56, 16],
            TABBABLE | u32::from(id == SAVE),
            title,
        );
    }
    template.aligned()
}

fn update_mapping(
    rows: &[KeyMapping],
    selected: Option<usize>,
    mapping: KeyMapping,
) -> Result<Vec<KeyMapping>, &'static str> {
    if mapping.source == 0 || mapping.target == 0 || mapping.source == mapping.target {
        return Err("invalid");
    }
    if rows
        .iter()
        .enumerate()
        .any(|(index, row)| Some(index) != selected && row.source == mapping.source)
    {
        return Err("duplicate");
    }
    let mut updated = rows.to_vec();
    if let Some(row) = selected.and_then(|index| updated.get_mut(index)) {
        *row = mapping;
    } else {
        updated.push(mapping);
    }
    Ok(updated)
}

unsafe fn control(dialog: Window, id: u16) -> Window {
    GetDlgItem(dialog, i32::from(id))
}

unsafe fn control_text(dialog: Window, id: u16, text: &str) {
    SetWindowTextW(control(dialog, id), wide(text).as_ptr());
}

unsafe fn current_key(dialog: Window, id: u16) -> u16 {
    let combo = control(dialog, id);
    let selected = SendMessageW(combo, CB_GETCURSEL, 0, 0);
    if selected < 0 {
        0
    } else {
        SendMessageW(combo, CB_GETITEMDATA, selected as usize, 0) as u16
    }
}

impl Editor {
    fn text(&self, chinese: &'static str, english: &'static str) -> &'static str {
        choose(self.chinese, chinese, english)
    }

    unsafe fn fill_combo(&self, dialog: Window, search_id: u16, combo_id: u16, selected: u16) {
        let mut buffer = [0u16; 128];
        let copied = GetWindowTextW(
            control(dialog, search_id),
            buffer.as_mut_ptr(),
            buffer.len() as i32,
        );
        let filter = String::from_utf16_lossy(&buffer[..copied as usize])
            .trim()
            .to_lowercase();
        let combo = control(dialog, combo_id);
        SendMessageW(combo, CB_RESETCONTENT, 0, 0);
        for key in self
            .catalog
            .iter()
            .filter(|key| key.search.contains(&filter))
        {
            let position = SendMessageW(combo, CB_ADDSTRING, 0, wide(&key.label).as_ptr() as isize);
            if position >= 0 {
                SendMessageW(combo, CB_SETITEMDATA, position as usize, key.code as isize);
                if key.code == selected {
                    SendMessageW(combo, CB_SETCURSEL, position as usize, 0);
                }
            }
        }
    }

    unsafe fn show_selection(&mut self, dialog: Window, selected: Option<usize>) {
        self.selected = selected.filter(|&index| index < self.mappings.len());
        let row = self.selected.map(|index| self.mappings[index]);
        control_text(dialog, SOURCE_SEARCH, "");
        control_text(dialog, TARGET_SEARCH, "");
        self.fill_combo(
            dialog,
            SOURCE_SEARCH,
            SOURCE_KEY,
            row.map_or(0, |row| row.source),
        );
        self.fill_combo(
            dialog,
            TARGET_SEARCH,
            TARGET_KEY,
            row.map_or(0, |row| row.target),
        );
        EnableWindow(control(dialog, DELETE), i32::from(self.selected.is_some()));
        EnableWindow(control(dialog, CLEAR), i32::from(!self.mappings.is_empty()));
    }

    unsafe fn refresh(&mut self, dialog: Window, selected: Option<usize>) {
        let label = |code| {
            self.catalog
                .iter()
                .find(|key| key.code == code)
                .map_or_else(|| format!("VK {code:#04x}"), |key| key.label.clone())
        };
        let list = control(dialog, MAPPINGS);
        SendMessageW(list, LB_RESETCONTENT, 0, 0);
        for row in &self.mappings {
            let text = wide(&format!("{}  →  {}", label(row.source), label(row.target)));
            SendMessageW(list, LB_ADDSTRING, 0, text.as_ptr() as isize);
        }
        SendMessageW(list, LB_SETCURSEL, selected.unwrap_or(usize::MAX), 0);
        self.show_selection(dialog, selected);
    }

    unsafe fn persist(
        &mut self,
        dialog: Window,
        updated: Vec<KeyMapping>,
        selected: Option<usize>,
    ) {
        if (self.save)(self.context, updated.as_ptr(), updated.len()) {
            self.mappings = updated;
            self.refresh(dialog, selected);
            control_text(dialog, STATUS, self.text("已保存。", "Saved."));
        } else {
            control_text(
                dialog,
                STATUS,
                self.text("无法保存设置。", "Unable to save settings."),
            );
        }
    }

    unsafe fn command(&mut self, dialog: Window, command: u16, notification: u16) -> bool {
        match (command, notification) {
            (IDCANCEL, _) => {
                EndDialog(dialog, 0);
            }
            (MAPPINGS, LBN_SELCHANGE) => {
                let index = SendMessageW(control(dialog, MAPPINGS), LB_GETCURSEL, 0, 0);
                self.show_selection(dialog, usize::try_from(index).ok());
            }
            (SOURCE_SEARCH, EN_CHANGE) => self.fill_combo(
                dialog,
                SOURCE_SEARCH,
                SOURCE_KEY,
                current_key(dialog, SOURCE_KEY),
            ),
            (TARGET_SEARCH, EN_CHANGE) => self.fill_combo(
                dialog,
                TARGET_SEARCH,
                TARGET_KEY,
                current_key(dialog, TARGET_KEY),
            ),
            (NEW, 0) => {
                SendMessageW(control(dialog, MAPPINGS), LB_SETCURSEL, usize::MAX, 0);
                self.show_selection(dialog, None);
                control_text(
                    dialog,
                    STATUS,
                    self.text("选择按键或按名称搜索。", "Select keys or search by name."),
                );
                SetFocus(control(dialog, SOURCE_SEARCH));
            }
            (SAVE, 0) => {
                let mapping = KeyMapping {
                    source: current_key(dialog, SOURCE_KEY),
                    target: current_key(dialog, TARGET_KEY),
                };
                match update_mapping(&self.mappings, self.selected, mapping) {
                    Ok(updated) => {
                        self.persist(dialog, updated, self.selected.or(Some(self.mappings.len())))
                    }
                    Err("duplicate") => control_text(
                        dialog,
                        STATUS,
                        self.text(
                            "这个本地按键已有映射，请编辑对应行。",
                            "The local key already has a mapping. Select its existing row.",
                        ),
                    ),
                    Err(_) => control_text(
                        dialog,
                        STATUS,
                        self.text("请选择两个不同的按键。", "Select two different keys."),
                    ),
                }
            }
            (DELETE, 0) => {
                if let Some(index) = self.selected {
                    let mut updated = self.mappings.clone();
                    updated.remove(index);
                    self.persist(dialog, updated, None);
                }
            }
            (CLEAR, 0) => {
                let text = wide(self.text("删除所有键盘映射？", "Delete all keyboard mappings?"));
                let caption = wide(self.text("确认清空", "Clear keyboard mappings"));
                const YES_NO_WARNING_DEFAULT_NO: u32 = 0x0134;
                if MessageBoxW(
                    dialog as isize,
                    text.as_ptr(),
                    caption.as_ptr(),
                    YES_NO_WARNING_DEFAULT_NO,
                ) == 6
                {
                    self.persist(dialog, Vec::new(), None);
                }
            }
            _ => return false,
        }
        true
    }
}

unsafe extern "system" fn dialog_proc(dialog: Window, message: u32, w: usize, l: isize) -> isize {
    if message == WM_INITDIALOG {
        SetWindowLongPtrW(dialog, DIALOG_USER, l);
    }
    let state = GetWindowLongPtrW(dialog, DIALOG_USER) as *const RefCell<Editor>;
    let Some(state) = state.as_ref() else {
        return 0;
    };
    // Populating Win32 controls can send synchronous change notifications.
    let Ok(mut editor) = state.try_borrow_mut() else {
        return 0;
    };
    match message {
        WM_INITDIALOG => {
            editor.refresh(dialog, None);
            control_text(
                dialog,
                STATUS,
                editor.text(
                    "可在上方按键名称处输入搜索。",
                    "Type in the search fields to filter keys.",
                ),
            );
            1
        }
        WM_COMMAND => isize::from(editor.command(dialog, w as u16, (w >> 16) as u16)),
        WM_CLOSE => {
            EndDialog(dialog, 0);
            1
        }
        _ => 0,
    }
}

/// # Safety
/// Nonempty arrays and their UTF-16 labels must be valid for their declared
/// lengths. The callback and context must remain valid until the dialog closes.
#[no_mangle]
pub unsafe extern "C" fn pl_client_key_mapping_edit(
    catalog: *const CatalogKey,
    key_count: usize,
    mappings: *const KeyMapping,
    mapping_count: usize,
    save: Option<SaveMappings>,
    context: *mut c_void,
    chinese: bool,
) -> i32 {
    let Some(save) = save else { return 1 };
    if catalog.is_null()
        || !(1..=256).contains(&key_count)
        || mapping_count > 256
        || (mapping_count != 0 && mappings.is_null())
    {
        return 1;
    }
    let keys = slice::from_raw_parts(catalog, key_count);
    if keys
        .iter()
        .any(|key| key.label.is_null() || key.length > 128)
    {
        return 1;
    }
    let catalog = keys
        .iter()
        .map(|key| {
            let label = String::from_utf16_lossy(slice::from_raw_parts(key.label, key.length));
            Key {
                code: key.code,
                search: label.to_lowercase(),
                label,
            }
        })
        .collect();
    let mappings = if mapping_count == 0 {
        Vec::new()
    } else {
        slice::from_raw_parts(mappings, mapping_count).to_vec()
    };
    let state = RefCell::new(Editor {
        catalog,
        mappings,
        selected: None,
        save,
        context,
        chinese,
    });
    let template = dialog_template(chinese);
    let exit = DialogBoxIndirectParamW(
        GetModuleHandleW(ptr::null()),
        template.as_ptr(),
        ptr::null_mut(),
        dialog_proc,
        (&state as *const RefCell<Editor>) as isize,
    );
    i32::from(exit == -1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_edits_keep_saved_order_and_reject_duplicate_sources() {
        let existing = [
            KeyMapping {
                source: 65,
                target: 66,
            },
            KeyMapping {
                source: 67,
                target: 68,
            },
        ];
        let edit = KeyMapping {
            source: 65,
            target: 80,
        };
        assert_eq!(
            update_mapping(&existing, Some(0), edit),
            Ok(vec![edit, existing[1]])
        );
        assert_eq!(update_mapping(&existing, None, edit), Err("duplicate"));
        let added = KeyMapping {
            source: 81,
            target: 90,
        };
        assert_eq!(
            update_mapping(&existing, None, added),
            Ok(vec![existing[0], existing[1], added])
        );
        assert_eq!(
            update_mapping(
                &existing,
                Some(0),
                KeyMapping {
                    source: 65,
                    target: 65
                }
            ),
            Err("invalid")
        );
    }
}
