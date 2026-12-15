//! Turns the app's input events into Gliff's: Linux key codes under a US keymap (the server's
//! default), and pointer positions in the remote's logical pixels.

use std::collections::BTreeSet;

use gliff_proto::msg::{Axis, ClientMsg};
use rdm_session::{InputEvent, MouseButton};

const KEY_LEFTSHIFT: u32 = 42;
const KEY_RIGHTSHIFT: u32 = 54;

/// How far one wheel notch scrolls, as Wayland compositors count it.
const NOTCH: f64 = 15.0;

/// Where the picture's pixels are on the remote screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    /// Size of the picture we show.
    pub view: (u32, u32),
    /// Size of the video, smaller than the picture when the link is slow.
    pub stream: (u32, u32),
    /// Video pixels per logical pixel, times 1000.
    pub scale_milli: u32,
}

impl Geometry {
    fn logical(&self, x: u16, y: u16) -> (f64, f64) {
        let scale = f64::from(self.scale_milli.max(1)) / 1000.0;
        let side = |at: u16, view: u32, stream: u32| {
            f64::from(at) * f64::from(stream) / f64::from(view.max(1)) / scale
        };
        (
            side(x, self.view.0, self.stream.0),
            side(y, self.view.1, self.stream.1),
        )
    }
}

/// What is held down on the remote, so it can be let go and repeats can be dropped (the
/// remote repeats held keys itself).
#[derive(Default)]
pub struct Input {
    keys: BTreeSet<u32>,
    buttons: BTreeSet<u32>,
}

impl Input {
    pub fn translate(&mut self, event: InputEvent, geometry: &Geometry) -> Vec<ClientMsg> {
        match event {
            InputEvent::MouseMove { x, y } => {
                let (x, y) = geometry.logical(x, y);
                vec![ClientMsg::PointerMotion { x, y }]
            }
            InputEvent::MouseButton { button, pressed } => {
                let button = match button {
                    MouseButton::Left => 0x110,
                    MouseButton::Right => 0x111,
                    MouseButton::Middle => 0x112,
                };
                let changed = if pressed {
                    self.buttons.insert(button)
                } else {
                    self.buttons.remove(&button)
                };
                changed
                    .then_some(ClientMsg::PointerButton { button, pressed })
                    .into_iter()
                    .collect()
            }
            InputEvent::Wheel { vertical, delta } => vec![wheel(vertical, delta)],
            InputEvent::Key { scancode, pressed } => match linux_code(scancode) {
                Some(code) => self.key(code, pressed).into_iter().collect(),
                None => Vec::new(),
            },
            InputEvent::Unicode { ch, pressed } => self.character(ch, pressed),
        }
    }

    /// Lets go of everything, keys first pressed last.
    pub fn release_all(&mut self) -> Vec<ClientMsg> {
        let keys = std::mem::take(&mut self.keys);
        let buttons = std::mem::take(&mut self.buttons);
        let keys = keys.into_iter().rev().map(|code| key(code, false));
        let buttons = buttons.into_iter().map(|button| ClientMsg::PointerButton {
            button,
            pressed: false,
        });
        keys.chain(buttons).collect()
    }

    fn key(&mut self, code: u32, pressed: bool) -> Option<ClientMsg> {
        let changed = if pressed {
            self.keys.insert(code)
        } else {
            self.keys.remove(&code)
        };
        changed.then(|| key(code, pressed))
    }

    /// Types a character. Where the Shift held here is not what a US keyboard needs for it
    /// (Shift+7 is "/" on a German one), Shift is corrected around a quick tap of the key.
    fn character(&mut self, ch: char, pressed: bool) -> Vec<ClientMsg> {
        let Some((code, shift)) = us_key(ch) else {
            if pressed {
                tracing::warn!("a character that is not on a US keyboard was not sent");
            }
            return Vec::new();
        };
        let held: Vec<u32> = [KEY_LEFTSHIFT, KEY_RIGHTSHIFT]
            .into_iter()
            .filter(|code| self.keys.contains(code))
            .collect();
        if !pressed || shift != held.is_empty() {
            return self.key(code, pressed).into_iter().collect();
        }
        let tap = [key(code, true), key(code, false)];
        if shift {
            let [down, up] = tap;
            vec![
                key(KEY_LEFTSHIFT, true),
                down,
                up,
                key(KEY_LEFTSHIFT, false),
            ]
        } else {
            let released = held.iter().map(|code| key(*code, false));
            let pressed = held.iter().map(|code| key(*code, true));
            released.chain(tap).chain(pressed).collect()
        }
    }
}

fn key(keycode: u32, pressed: bool) -> ClientMsg {
    ClientMsg::Key { keycode, pressed }
}

/// `delta` is in 120ths of a notch, positive up or right; Wayland's vertical axis points
/// down. Whole notches come from a wheel, anything else from a touchpad, where the app
/// sends three units for each pixel.
fn wheel(vertical: bool, delta: i16) -> ClientMsg {
    let delta = if vertical {
        -i32::from(delta)
    } else {
        i32::from(delta)
    };
    let notches = (delta % 120 == 0).then_some(delta / 120);
    ClientMsg::PointerAxis {
        axis: if vertical {
            Axis::Vertical
        } else {
            Axis::Horizontal
        },
        value: match notches {
            Some(notches) => f64::from(notches) * NOTCH,
            None => f64::from(delta) / 3.0,
        },
        discrete: notches,
        stop: false,
    }
}

/// A PC scancode as a Linux key code. They are the same up to F12; extended keys differ.
fn linux_code(scancode: u16) -> Option<u32> {
    Some(match scancode {
        0x01..=0x58 => u32::from(scancode),
        0xE01C => 96,
        0xE01D => 97,
        0xE035 => 98,
        0xE037 => 99,
        0xE038 => 100,
        0xE047 => 102,
        0xE048 => 103,
        0xE049 => 104,
        0xE04B => 105,
        0xE04D => 106,
        0xE04F => 107,
        0xE050 => 108,
        0xE051 => 109,
        0xE052 => 110,
        0xE053 => 111,
        0xE05B => 125,
        0xE05C => 126,
        0xE05D => 127,
        _ => return None,
    })
}

/// The key that types a character on a US keyboard, and whether it needs Shift.
fn us_key(ch: char) -> Option<(u32, bool)> {
    // Rows of the keyboard: first key code, plain characters, the same with Shift.
    const ROWS: [(u32, &str, &str); 5] = [
        (2, "1234567890-=", "!@#$%^&*()_+"),
        (16, "qwertyuiop[]", "QWERTYUIOP{}"),
        (30, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
        (43, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
        (57, " ", ""),
    ];
    ROWS.iter().find_map(|(first, plain, shifted)| {
        let find = |row: &str| row.chars().position(|c| c == ch).map(|i| first + i as u32);
        find(plain)
            .map(|code| (code, false))
            .or_else(|| find(shifted).map(|code| (code, true)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Geometry = Geometry {
        view: (1920, 1080),
        stream: (1920, 1080),
        scale_milli: 1000,
    };

    fn unicode(ch: char, pressed: bool) -> InputEvent {
        InputEvent::Unicode { ch, pressed }
    }

    fn scancode(scancode: u16, pressed: bool) -> InputEvent {
        InputEvent::Key { scancode, pressed }
    }

    #[test]
    fn characters_use_the_us_key_that_types_them() {
        for (ch, code, shift) in [
            ('a', 30, false),
            ('Z', 44, true),
            ('1', 2, false),
            ('?', 53, true),
            ('`', 41, false),
            ('|', 43, true),
            ('\'', 40, false),
            ('/', 53, false),
            ('=', 13, false),
            (' ', 57, false),
        ] {
            assert_eq!(us_key(ch), Some((code, shift)), "{ch}");
        }
        assert_eq!(us_key('é'), None);
    }

    #[test]
    fn held_keys_are_sent_once_and_all_released() {
        let mut input = Input::default();
        assert_eq!(input.translate(unicode('a', true), &PLAIN), [key(30, true)]);
        assert!(input.translate(unicode('a', true), &PLAIN).is_empty());
        input.translate(
            InputEvent::MouseButton {
                button: MouseButton::Left,
                pressed: true,
            },
            &PLAIN,
        );
        assert_eq!(
            input.release_all(),
            [
                key(30, false),
                ClientMsg::PointerButton {
                    button: 0x110,
                    pressed: false
                }
            ]
        );
        assert!(input.translate(unicode('a', false), &PLAIN).is_empty());
    }

    #[test]
    fn shift_is_corrected_where_layouts_differ() {
        let mut input = Input::default();
        // US: Shift is already right.
        input.translate(scancode(0x2A, true), &PLAIN);
        assert_eq!(input.translate(unicode('A', true), &PLAIN), [key(30, true)]);
        input.translate(unicode('A', false), &PLAIN);
        // German Shift+7 types "/", which needs no Shift on a US keyboard.
        assert_eq!(
            input.translate(unicode('/', true), &PLAIN),
            [key(42, false), key(53, true), key(53, false), key(42, true)]
        );
        assert!(input.translate(unicode('/', false), &PLAIN).is_empty());
        // Caps Lock gives a capital with no Shift held.
        input.translate(scancode(0x2A, false), &PLAIN);
        assert_eq!(
            input.translate(unicode('B', true), &PLAIN),
            [key(42, true), key(48, true), key(48, false), key(42, false)]
        );
    }

    #[test]
    fn positions_are_in_the_remote_logical_pixels() {
        // A 1.25-scaled screen sent at half size because the link is slow.
        let geometry = Geometry {
            view: (1920, 1080),
            stream: (960, 540),
            scale_milli: 625,
        };
        assert_eq!(geometry.logical(1000, 500), (800.0, 400.0));
    }

    #[test]
    fn scrolling_up_is_negative_and_wheels_report_notches() {
        assert!(matches!(
            wheel(true, 120),
            ClientMsg::PointerAxis { value, discrete: Some(-1), .. } if value == -15.0
        ));
        assert!(matches!(
            wheel(true, -30),
            ClientMsg::PointerAxis { value, discrete: None, .. } if value == 10.0
        ));
    }

    #[test]
    fn extended_keys_have_their_own_codes() {
        assert_eq!(linux_code(0x1C), Some(28));
        assert_eq!(linux_code(0xE05B), Some(125));
        assert_eq!(linux_code(0xE053), Some(111));
        assert_eq!(linux_code(0xE0FF), None);
    }
}
