pub(crate) fn vk_to_x11_keysym(vk_code: u16) -> Option<&'static str> {
    match vk_code {
        0x08 => Some("BackSpace"),
        0x09 => Some("Tab"),
        0x0D => Some("Return"),
        0x10 | 0xA0 => Some("Shift_L"),
        0xA1 => Some("Shift_R"),
        0x11 | 0xA2 => Some("Control_L"),
        0xA3 => Some("Control_R"),
        0x12 | 0xA4 => Some("Alt_L"),
        0xA5 => Some("Alt_R"),
        0x13 => Some("Pause"),
        0x14 => Some("Caps_Lock"),
        0x1B => Some("Escape"),
        0x20 => Some("space"),
        0x21 => Some("Prior"),
        0x22 => Some("Next"),
        0x23 => Some("End"),
        0x24 => Some("Home"),
        0x25 => Some("Left"),
        0x26 => Some("Up"),
        0x27 => Some("Right"),
        0x28 => Some("Down"),
        0x2C => Some("Print"),
        0x2D => Some("Insert"),
        0x2E => Some("Delete"),
        0x30 => Some("0"),
        0x31 => Some("1"),
        0x32 => Some("2"),
        0x33 => Some("3"),
        0x34 => Some("4"),
        0x35 => Some("5"),
        0x36 => Some("6"),
        0x37 => Some("7"),
        0x38 => Some("8"),
        0x39 => Some("9"),
        0x41 => Some("a"),
        0x42 => Some("b"),
        0x43 => Some("c"),
        0x44 => Some("d"),
        0x45 => Some("e"),
        0x46 => Some("f"),
        0x47 => Some("g"),
        0x48 => Some("h"),
        0x49 => Some("i"),
        0x4A => Some("j"),
        0x4B => Some("k"),
        0x4C => Some("l"),
        0x4D => Some("m"),
        0x4E => Some("n"),
        0x4F => Some("o"),
        0x50 => Some("p"),
        0x51 => Some("q"),
        0x52 => Some("r"),
        0x53 => Some("s"),
        0x54 => Some("t"),
        0x55 => Some("u"),
        0x56 => Some("v"),
        0x57 => Some("w"),
        0x58 => Some("x"),
        0x59 => Some("y"),
        0x5A => Some("z"),
        0x5B => Some("Super_L"),
        0x5C => Some("Super_R"),
        0x60 => Some("KP_0"),
        0x61 => Some("KP_1"),
        0x62 => Some("KP_2"),
        0x63 => Some("KP_3"),
        0x64 => Some("KP_4"),
        0x65 => Some("KP_5"),
        0x66 => Some("KP_6"),
        0x67 => Some("KP_7"),
        0x68 => Some("KP_8"),
        0x69 => Some("KP_9"),
        0x6A => Some("KP_Multiply"),
        0x6B => Some("KP_Add"),
        0x6D => Some("KP_Subtract"),
        0x6E => Some("KP_Decimal"),
        0x6F => Some("KP_Divide"),
        0x70 => Some("F1"),
        0x71 => Some("F2"),
        0x72 => Some("F3"),
        0x73 => Some("F4"),
        0x74 => Some("F5"),
        0x75 => Some("F6"),
        0x76 => Some("F7"),
        0x77 => Some("F8"),
        0x78 => Some("F9"),
        0x79 => Some("F10"),
        0x7A => Some("F11"),
        0x7B => Some("F12"),
        0x90 => Some("Num_Lock"),
        0x91 => Some("Scroll_Lock"),
        0xBA => Some("semicolon"),
        0xBB => Some("equal"),
        0xBC => Some("comma"),
        0xBD => Some("minus"),
        0xBE => Some("period"),
        0xBF => Some("slash"),
        0xC0 => Some("grave"),
        0xDB => Some("bracketleft"),
        0xDC => Some("backslash"),
        0xDD => Some("bracketright"),
        0xDE => Some("apostrophe"),
        _ => None,
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn char_to_x11_keysym(ch: char) -> Option<String> {
    let named = match ch {
        ' ' => Some("space"),
        '!' => Some("exclam"),
        '"' => Some("quotedbl"),
        '#' => Some("numbersign"),
        '$' => Some("dollar"),
        '%' => Some("percent"),
        '&' => Some("ampersand"),
        '\'' => Some("apostrophe"),
        '(' => Some("parenleft"),
        ')' => Some("parenright"),
        '*' => Some("asterisk"),
        '+' => Some("plus"),
        ',' => Some("comma"),
        '-' => Some("minus"),
        '.' => Some("period"),
        '/' => Some("slash"),
        ':' => Some("colon"),
        ';' => Some("semicolon"),
        '<' => Some("less"),
        '=' => Some("equal"),
        '>' => Some("greater"),
        '?' => Some("question"),
        '@' => Some("at"),
        '[' => Some("bracketleft"),
        '\\' => Some("backslash"),
        ']' => Some("bracketright"),
        '^' => Some("asciicircum"),
        '_' => Some("underscore"),
        '`' => Some("grave"),
        '{' => Some("braceleft"),
        '|' => Some("bar"),
        '}' => Some("braceright"),
        '~' => Some("asciitilde"),
        _ => None,
    };
    if let Some(sym) = named {
        return Some(sym.to_owned());
    }
    if ch.is_ascii_alphanumeric() {
        return Some(ch.to_string());
    }
    if !ch.is_control() && (ch as u32) >= 0x80 {
        return Some(format!("U{:04X}", ch as u32));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_modifiers_punctuation_and_numpad_to_x11_keysyms() {
        assert_eq!(vk_to_x11_keysym(0x10), Some("Shift_L"));
        assert_eq!(vk_to_x11_keysym(0xA1), Some("Shift_R"));
        assert_eq!(vk_to_x11_keysym(0x11), Some("Control_L"));
        assert_eq!(vk_to_x11_keysym(0xA5), Some("Alt_R"));
        assert_eq!(vk_to_x11_keysym(0x5B), Some("Super_L"));
        assert_eq!(vk_to_x11_keysym(0x2E), Some("Delete"));
        assert_eq!(vk_to_x11_keysym(0x70), Some("F1"));
        assert_eq!(vk_to_x11_keysym(0x7B), Some("F12"));
        assert_eq!(vk_to_x11_keysym(0x65), Some("KP_5"));
        assert_eq!(vk_to_x11_keysym(0xBD), Some("minus"));
        assert_eq!(vk_to_x11_keysym(0xBF), Some("slash"));
        assert_eq!(vk_to_x11_keysym(0xFF), None);
    }

    #[test]
    fn maps_unicode_and_symbols_to_xdotool_keysyms() {
        assert_eq!(char_to_x11_keysym(' ').as_deref(), Some("space"));
        assert_eq!(char_to_x11_keysym('@').as_deref(), Some("at"));
        assert_eq!(char_to_x11_keysym('_').as_deref(), Some("underscore"));
        assert_eq!(char_to_x11_keysym('A').as_deref(), Some("A"));
        assert_eq!(char_to_x11_keysym('0').as_deref(), Some("0"));
        assert_eq!(char_to_x11_keysym('中').as_deref(), Some("U4E2D"));
        assert_eq!(char_to_x11_keysym('\0'), None);
        assert_eq!(char_to_x11_keysym('\n'), None);
    }
}
