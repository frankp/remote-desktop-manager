//! Maps GPUI key names to PC/AT set 1 scancodes (US layout positions).
//!
//! GPUI reports keys by name, not by physical position, so this is a
//! best-effort table; anything missing falls back to a Unicode key event.

/// Returns the scancode for a GPUI key name; extended keys carry `0xE000`.
pub fn scancode(key: &str) -> Option<u16> {
    let code = match key {
        "escape" => 0x01,
        "1" | "!" => 0x02,
        "2" | "@" => 0x03,
        "3" | "#" => 0x04,
        "4" | "$" => 0x05,
        "5" | "%" => 0x06,
        "6" | "^" => 0x07,
        "7" | "&" => 0x08,
        "8" | "*" => 0x09,
        "9" | "(" => 0x0A,
        "0" | ")" => 0x0B,
        "-" | "_" => 0x0C,
        "=" | "+" => 0x0D,
        "backspace" => 0x0E,
        "tab" => 0x0F,
        "q" => 0x10,
        "w" => 0x11,
        "e" => 0x12,
        "r" => 0x13,
        "t" => 0x14,
        "y" => 0x15,
        "u" => 0x16,
        "i" => 0x17,
        "o" => 0x18,
        "p" => 0x19,
        "[" | "{" => 0x1A,
        "]" | "}" => 0x1B,
        "enter" => 0x1C,
        "a" => 0x1E,
        "s" => 0x1F,
        "d" => 0x20,
        "f" => 0x21,
        "g" => 0x22,
        "h" => 0x23,
        "j" => 0x24,
        "k" => 0x25,
        "l" => 0x26,
        ";" | ":" => 0x27,
        "'" | "\"" => 0x28,
        "`" | "~" => 0x29,
        "\\" | "|" => 0x2B,
        "z" => 0x2C,
        "x" => 0x2D,
        "c" => 0x2E,
        "v" => 0x2F,
        "b" => 0x30,
        "n" => 0x31,
        "m" => 0x32,
        "," | "<" => 0x33,
        "." | ">" => 0x34,
        "/" | "?" => 0x35,
        "space" | " " => 0x39,
        "capslock" => 0x3A,
        "f1" => 0x3B,
        "f2" => 0x3C,
        "f3" => 0x3D,
        "f4" => 0x3E,
        "f5" => 0x3F,
        "f6" => 0x40,
        "f7" => 0x41,
        "f8" => 0x42,
        "f9" => 0x43,
        "f10" => 0x44,
        "f11" => 0x57,
        "f12" => 0x58,
        "home" => 0xE047,
        "up" => 0xE048,
        "pageup" => 0xE049,
        "left" => 0xE04B,
        "right" => 0xE04D,
        "end" => 0xE04F,
        "down" => 0xE050,
        "pagedown" => 0xE051,
        "insert" => 0xE052,
        "delete" => 0xE053,
        _ => return None,
    };
    Some(code)
}

pub const LEFT_SHIFT: u16 = 0x2A;
pub const LEFT_CONTROL: u16 = 0x1D;
pub const LEFT_ALT: u16 = 0x38;
/// What to send for the platform key held together with another key. On macOS that is
/// Ctrl, so Cmd+C, Cmd+V and other Mac shortcuts do the same thing on Windows; elsewhere
/// it is the Windows key itself.
pub fn platform_combo_scancode() -> u16 {
    if cfg!(target_os = "macos") {
        LEFT_CONTROL
    } else {
        LEFT_META
    }
}

pub const LEFT_META: u16 = 0xE05B;

/// What one key press becomes on the remote computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    Scancode(u16),
    Character(char),
}

/// Modifier keys held on this computer when a key is pressed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Held {
    pub control: bool,
    pub alt: bool,
    pub platform: bool,
}

/// Decides how to send a key. `key` is GPUI's name for it (the character printed on it in
/// this computer's layout, or a name such as "enter"); `key_char` is what it would type.
/// `option_types` says Alt is the Mac Option key, which types characters rather than
/// acting as Alt.
pub fn translate(
    key: &str,
    key_char: Option<&str>,
    held: Held,
    mode: rdm_core::KeyboardMode,
    option_types: bool,
) -> Option<KeyAction> {
    let typed = key_char
        .and_then(|text| {
            let mut chars = text.chars();
            chars.next().filter(|_| chars.next().is_none())
        })
        .filter(|ch| !ch.is_control());
    // Names like "enter", "space" and "f5" are keys, not text.
    let named = key.chars().count() > 1;
    let shortcut = held.control || held.platform || (held.alt && !option_types);
    if mode == rdm_core::KeyboardMode::Characters && !named && !shortcut {
        if let Some(ch) = typed {
            // Option+key that types nothing new is a shortcut (Alt+key), not text.
            if !held.alt || key_char != Some(key) {
                return Some(KeyAction::Character(ch));
            }
        }
    }
    scancode(key)
        .map(KeyAction::Scancode)
        .or(typed.map(KeyAction::Character))
}

#[cfg(test)]
mod tests {
    use super::*;

    use rdm_core::KeyboardMode::{Characters, Positions};

    fn held(control: bool, alt: bool, platform: bool) -> Held {
        Held {
            control,
            alt,
            platform,
        }
    }

    #[test]
    fn typing_sends_characters_so_any_layout_comes_out_right() {
        let none = Held::default();
        // German layout: the key printed Z, and Shift+7 typing "/".
        assert_eq!(
            translate("z", Some("z"), none, Characters, true),
            Some(KeyAction::Character('z'))
        );
        assert_eq!(
            translate("7", Some("/"), none, Characters, true),
            Some(KeyAction::Character('/'))
        );
        assert_eq!(
            translate("ü", Some("ü"), none, Characters, true),
            Some(KeyAction::Character('ü'))
        );
        // Mac Option+L typing "@" on a German layout.
        assert_eq!(
            translate("l", Some("@"), held(false, true, false), Characters, true),
            Some(KeyAction::Character('@'))
        );
    }

    #[test]
    fn shortcuts_and_named_keys_still_go_by_position() {
        let none = Held::default();
        assert_eq!(
            translate("c", Some("c"), held(true, false, false), Characters, true),
            Some(KeyAction::Scancode(0x2E))
        );
        assert_eq!(
            translate("c", None, held(false, false, true), Characters, true),
            Some(KeyAction::Scancode(0x2E))
        );
        assert_eq!(
            translate("enter", Some("\r"), none, Characters, true),
            Some(KeyAction::Scancode(0x1C))
        );
        assert_eq!(
            translate("space", Some(" "), none, Characters, true),
            Some(KeyAction::Scancode(0x39))
        );
        assert_eq!(
            translate("tab", Some("\t"), none, Characters, true),
            Some(KeyAction::Scancode(0x0F))
        );
        // Alt elsewhere, and Option+key that types the key itself, are Alt shortcuts.
        assert_eq!(
            translate("f", Some("f"), held(false, true, false), Characters, false),
            Some(KeyAction::Scancode(0x21))
        );
        assert_eq!(
            translate("f", Some("f"), held(false, true, false), Characters, true),
            Some(KeyAction::Scancode(0x21))
        );
    }

    #[test]
    fn position_mode_uses_us_positions_and_falls_back_to_characters() {
        let none = Held::default();
        assert_eq!(
            translate("z", Some("z"), none, Positions, true),
            Some(KeyAction::Scancode(0x2C))
        );
        assert_eq!(
            translate("ü", Some("ü"), none, Positions, true),
            Some(KeyAction::Character('ü'))
        );
        assert_eq!(translate("no-such-key", None, none, Positions, true), None);
    }

    #[test]
    fn letters_and_shifted_symbols_share_a_key() {
        assert_eq!(scancode("a"), Some(0x1E));
        assert_eq!(scancode("1"), scancode("!"));
        assert_eq!(scancode("left"), Some(0xE04B));
        assert_eq!(scancode("no-such-key"), None);
    }
}
