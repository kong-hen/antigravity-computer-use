/// 解析 xdotool 风格按键与组合键，输出 Windows 虚拟键码（VK）与扩展键标记

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModifierKey {
    pub vk: u16,
    pub extended: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedKeyChord {
    pub vk: u16,
    pub extended: bool,
    pub modifiers: Vec<ModifierKey>,
}

// 常用 Windows 虚拟键码常量（跨平台可单测，不依赖 windows crate）
pub const VK_BACK: u16 = 0x08;
pub const VK_TAB: u16 = 0x09;
pub const VK_CLEAR: u16 = 0x0C;
pub const VK_RETURN: u16 = 0x0D;
#[allow(dead_code)]
pub const VK_SHIFT: u16 = 0x10;
#[allow(dead_code)]
pub const VK_CONTROL: u16 = 0x11;
#[allow(dead_code)]
pub const VK_MENU: u16 = 0x12; // Alt
pub const VK_PAUSE: u16 = 0x13;
pub const VK_CAPITAL: u16 = 0x14;
pub const VK_ESCAPE: u16 = 0x1B;
pub const VK_SPACE: u16 = 0x20;
pub const VK_PRIOR: u16 = 0x21; // Page Up
pub const VK_NEXT: u16 = 0x22;  // Page Down
pub const VK_END: u16 = 0x23;
pub const VK_HOME: u16 = 0x24;
pub const VK_LEFT: u16 = 0x25;
pub const VK_UP: u16 = 0x26;
pub const VK_RIGHT: u16 = 0x27;
pub const VK_DOWN: u16 = 0x28;
pub const VK_SNAPSHOT: u16 = 0x2C;
pub const VK_INSERT: u16 = 0x2D;
pub const VK_DELETE: u16 = 0x2E;
pub const VK_LWIN: u16 = 0x5B;
pub const VK_RWIN: u16 = 0x5C;
pub const VK_APPS: u16 = 0x5D;
pub const VK_NUMPAD0: u16 = 0x60;
pub const VK_MULTIPLY: u16 = 0x6A;
pub const VK_ADD: u16 = 0x6B;
pub const VK_SUBTRACT: u16 = 0x6D;
pub const VK_DECIMAL: u16 = 0x6E;
pub const VK_DIVIDE: u16 = 0x6F;
pub const VK_F1: u16 = 0x70;
pub const VK_NUMLOCK: u16 = 0x90;
pub const VK_SCROLL: u16 = 0x91;
pub const VK_LSHIFT: u16 = 0xA0;
pub const VK_RSHIFT: u16 = 0xA1;
pub const VK_LCONTROL: u16 = 0xA2;
pub const VK_RCONTROL: u16 = 0xA3;
pub const VK_LMENU: u16 = 0xA4;
pub const VK_RMENU: u16 = 0xA5;
pub const VK_OEM_1: u16 = 0xBA;      // ;:
pub const VK_OEM_PLUS: u16 = 0xBB;   // =+
pub const VK_OEM_COMMA: u16 = 0xBC;  // ,<
pub const VK_OEM_MINUS: u16 = 0xBD;  // -_
pub const VK_OEM_PERIOD: u16 = 0xBE; // .>
pub const VK_OEM_2: u16 = 0xBF;      // /?
pub const VK_OEM_3: u16 = 0xC0;      // `~
pub const VK_OEM_4: u16 = 0xDB;      // [{
pub const VK_OEM_5: u16 = 0xDC;      // \|
pub const VK_OEM_6: u16 = 0xDD;      // ]}
pub const VK_OEM_7: u16 = 0xDE;      // '"

fn push_modifier_unique(mods: &mut Vec<ModifierKey>, vk: u16, extended: bool) {
    if !mods.iter().any(|m| m.vk == vk) {
        mods.push(ModifierKey { vk, extended });
    }
}

fn parse_modifier(token: &str) -> Option<ModifierKey> {
    match token.to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "control_l" | "lctrl" => Some(ModifierKey {
            vk: VK_LCONTROL,
            extended: false,
        }),
        "control_r" | "rctrl" => Some(ModifierKey {
            vk: VK_RCONTROL,
            extended: true,
        }),
        "alt" | "alt_l" | "lalt" | "option" | "opt" => Some(ModifierKey {
            vk: VK_LMENU,
            extended: false,
        }),
        "alt_r" | "ralt" => Some(ModifierKey {
            vk: VK_RMENU,
            extended: true,
        }),
        "shift" | "shift_l" | "lshift" => Some(ModifierKey {
            vk: VK_LSHIFT,
            extended: false,
        }),
        "shift_r" | "rshift" => Some(ModifierKey {
            vk: VK_RSHIFT,
            extended: false,
        }),
        "super" | "super_l" | "win" | "lwin" | "meta" | "meta_l" | "cmd" | "command" => {
            Some(ModifierKey {
                vk: VK_LWIN,
                extended: true,
            })
        }
        "super_r" | "rwin" | "meta_r" => Some(ModifierKey {
            vk: VK_RWIN,
            extended: true,
        }),
        _ => None,
    }
}

/// 将名称或单字符解析为 (VK, extended, needs_shift)
fn parse_key_token(token: &str) -> Option<(u16, bool, bool)> {
    let lower = token.to_ascii_lowercase();

    match lower.as_str() {
        "return" | "enter" | "kp_enter" => return Some((VK_RETURN, lower == "kp_enter", false)),
        "tab" | "kp_tab" => return Some((VK_TAB, false, false)),
        "escape" | "esc" => return Some((VK_ESCAPE, false, false)),
        "backspace" | "back" => return Some((VK_BACK, false, false)),
        "delete" | "del" => return Some((VK_DELETE, true, false)),
        "insert" | "ins" => return Some((VK_INSERT, true, false)),
        "space" => return Some((VK_SPACE, false, false)),
        "left" => return Some((VK_LEFT, true, false)),
        "right" => return Some((VK_RIGHT, true, false)),
        "up" => return Some((VK_UP, true, false)),
        "down" => return Some((VK_DOWN, true, false)),
        "home" => return Some((VK_HOME, true, false)),
        "end" => return Some((VK_END, true, false)),
        "page_up" | "pageup" | "prior" | "pgup" => return Some((VK_PRIOR, true, false)),
        "page_down" | "pagedown" | "next" | "pgdn" => return Some((VK_NEXT, true, false)),
        "caps_lock" | "capslock" => return Some((VK_CAPITAL, false, false)),
        "num_lock" | "numlock" => return Some((VK_NUMLOCK, true, false)),
        "scroll_lock" | "scrolllock" => return Some((VK_SCROLL, false, false)),
        "pause" | "break" => return Some((VK_PAUSE, false, false)),
        "print" | "print_screen" | "printscreen" | "snapshot" => return Some((VK_SNAPSHOT, true, false)),
        "menu" | "apps" => return Some((VK_APPS, true, false)),
        "clear" => return Some((VK_CLEAR, false, false)),
        "plus" => return Some((VK_OEM_PLUS, false, true)),
        "minus" => return Some((VK_OEM_MINUS, false, false)),
        "equal" => return Some((VK_OEM_PLUS, false, false)),
        "comma" => return Some((VK_OEM_COMMA, false, false)),
        "period" => return Some((VK_OEM_PERIOD, false, false)),
        "slash" => return Some((VK_OEM_2, false, false)),
        "backslash" => return Some((VK_OEM_5, false, false)),
        "semicolon" => return Some((VK_OEM_1, false, false)),
        "apostrophe" => return Some((VK_OEM_7, false, false)),
        "grave" => return Some((VK_OEM_3, false, false)),
        "bracketleft" => return Some((VK_OEM_4, false, false)),
        "bracketright" => return Some((VK_OEM_6, false, false)),
        "kp_add" => return Some((VK_ADD, false, false)),
        "kp_subtract" => return Some((VK_SUBTRACT, false, false)),
        "kp_multiply" => return Some((VK_MULTIPLY, false, false)),
        "kp_divide" => return Some((VK_DIVIDE, true, false)),
        "kp_decimal" => return Some((VK_DECIMAL, false, false)),
        _ => {}
    }

    // F1..F24
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u16>() {
            if (1..=24).contains(&n) {
                return Some((VK_F1 + (n - 1), false, false));
            }
        }
    }

    // KP_0..KP_9
    if let Some(rest) = lower.strip_prefix("kp_") {
        if rest.len() == 1 {
            if let Some(d) = rest.chars().next().and_then(|c| c.to_digit(10)) {
                return Some((VK_NUMPAD0 + d as u16, false, false));
            }
        }
    }

    // 独立修饰键（当用户只按单个修饰键时）
    if let Some(m) = parse_modifier(&lower) {
        return Some((m.vk, m.extended, false));
    }

    // 单字符处理（US QWERTY 标准映射）
    let mut chars = token.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        if ch == ' ' {
            return Some((VK_SPACE, false, false));
        }
        if ch.is_ascii_lowercase() {
            let vk = ch.to_ascii_uppercase() as u16;
            return Some((vk, false, false));
        }
        if ch.is_ascii_uppercase() {
            return Some((ch as u16, false, true));
        }
        if ch.is_ascii_digit() {
            return Some((ch as u16, false, false));
        }
        let mapped = match ch {
            '!' => (b'1' as u16, true),
            '@' => (b'2' as u16, true),
            '#' => (b'3' as u16, true),
            '$' => (b'4' as u16, true),
            '%' => (b'5' as u16, true),
            '^' => (b'6' as u16, true),
            '&' => (b'7' as u16, true),
            '*' => (b'8' as u16, true),
            '(' => (b'9' as u16, true),
            ')' => (b'0' as u16, true),
            '-' => (VK_OEM_MINUS, false),
            '_' => (VK_OEM_MINUS, true),
            '=' => (VK_OEM_PLUS, false),
            '+' => (VK_OEM_PLUS, true),
            '[' => (VK_OEM_4, false),
            '{' => (VK_OEM_4, true),
            ']' => (VK_OEM_6, false),
            '}' => (VK_OEM_6, true),
            '\\' => (VK_OEM_5, false),
            '|' => (VK_OEM_5, true),
            ';' => (VK_OEM_1, false),
            ':' => (VK_OEM_1, true),
            '\'' => (VK_OEM_7, false),
            '"' => (VK_OEM_7, true),
            ',' => (VK_OEM_COMMA, false),
            '<' => (VK_OEM_COMMA, true),
            '.' => (VK_OEM_PERIOD, false),
            '>' => (VK_OEM_PERIOD, true),
            '/' => (VK_OEM_2, false),
            '?' => (VK_OEM_2, true),
            '`' => (VK_OEM_3, false),
            '~' => (VK_OEM_3, true),
            _ => return None,
        };
        return Some((mapped.0, false, mapped.1));
    }

    None
}

/// 解析形如 `"ctrl+shift+s"`、`"<ctrl>+c"`、`"Return"`、`"super+r"` 的按键组合
pub fn parse_key_chord(raw: &str) -> Result<ParsedKeyChord, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("按键字符串不能为空".to_string());
    }

    // 特判 "+" 本身作为主按键
    if trimmed == "+" {
        return Ok(ParsedKeyChord {
            vk: VK_OEM_PLUS,
            extended: false,
            modifiers: vec![ModifierKey {
                vk: VK_LSHIFT,
                extended: false,
            }],
        });
    }

    let parts: Vec<String> = trimmed
        .split('+')
        .map(|s| {
            let s = s.trim();
            if s.starts_with('<') && s.ends_with('>') && s.len() > 2 {
                s[1..s.len() - 1].trim().to_string()
            } else {
                s.to_string()
            }
        })
        .collect();

    if parts.iter().any(|p| p.is_empty()) {
        return Err(format!("无效按键组合格式: {raw}"));
    }

    let mut modifiers = Vec::new();
    for mod_token in &parts[..parts.len() - 1] {
        let m = parse_modifier(mod_token)
            .ok_or_else(|| format!("不支持的修饰键: {mod_token}（原输入: {raw}）"))?;
        push_modifier_unique(&mut modifiers, m.vk, m.extended);
    }

    let main_token = &parts[parts.len() - 1];
    let (vk, extended, needs_shift) = parse_key_token(main_token)
        .ok_or_else(|| format!("不支持的按键名称: {main_token}（原输入: {raw}）"))?;

    if needs_shift {
        push_modifier_unique(&mut modifiers, VK_LSHIFT, false);
    }

    Ok(ParsedKeyChord {
        vk,
        extended,
        modifiers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_common_chords() {
        let copy = parse_key_chord("ctrl+c").unwrap();
        assert_eq!(copy.vk, b'C' as u16);
        assert!(!copy.extended);
        assert_eq!(
            copy.modifiers,
            vec![ModifierKey {
                vk: VK_LCONTROL,
                extended: false
            }]
        );

        let win_run = parse_key_chord("super+r").unwrap();
        assert_eq!(win_run.vk, b'R' as u16);
        assert_eq!(
            win_run.modifiers,
            vec![ModifierKey {
                vk: VK_LWIN,
                extended: true
            }]
        );

        let alt_f4 = parse_key_chord("alt+F4").unwrap();
        assert_eq!(alt_f4.vk, VK_F1 + 3);
        assert_eq!(
            alt_f4.modifiers,
            vec![ModifierKey {
                vk: VK_LMENU,
                extended: false
            }]
        );
    }

    #[test]
    fn test_parse_navigation_and_keypad() {
        let up = parse_key_chord("Up").unwrap();
        assert_eq!(up.vk, VK_UP);
        assert!(up.extended);
        assert!(up.modifiers.is_empty());

        let del = parse_key_chord("ctrl+alt+Delete").unwrap();
        assert_eq!(del.vk, VK_DELETE);
        assert!(del.extended);
        assert_eq!(del.modifiers.len(), 2);

        let kp0 = parse_key_chord("KP_0").unwrap();
        assert_eq!(kp0.vk, VK_NUMPAD0);
        assert!(!kp0.extended);
    }

    #[test]
    fn test_parse_uppercase_and_symbols() {
        let upper = parse_key_chord("A").unwrap();
        assert_eq!(upper.vk, b'A' as u16);
        assert_eq!(
            upper.modifiers,
            vec![ModifierKey {
                vk: VK_LSHIFT,
                extended: false
            }]
        );

        let ret = parse_key_chord("Return").unwrap();
        assert_eq!(ret.vk, VK_RETURN);
        assert!(ret.modifiers.is_empty());

        assert!(parse_key_chord("invalid+xyz").is_err());
    }
}
