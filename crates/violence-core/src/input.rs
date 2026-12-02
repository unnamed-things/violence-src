//! Keyboard and mouse identity, independent of how input reaches the client.
//!
//! Keys are Win32 virtual-key codes, which is what both the game's input
//! handler and `GetAsyncKeyState` speak. Mouse buttons live in the same space
//! (`VK_LBUTTON` and friends) so a keybind can be bound to either without the
//! setting layer caring which.

use core::fmt;
use core::str::FromStr;

use serde::{Deserialize, Serialize};

/// A Win32 virtual-key code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Key(u16);

impl Key {
    /// The absence of a binding.
    pub const NONE: Self = Self(0x00);

    pub const MOUSE_LEFT: Self = Self(0x01);
    pub const MOUSE_RIGHT: Self = Self(0x02);
    pub const MOUSE_MIDDLE: Self = Self(0x04);
    pub const MOUSE_4: Self = Self(0x05);
    pub const MOUSE_5: Self = Self(0x06);

    pub const BACKSPACE: Self = Self(0x08);
    pub const TAB: Self = Self(0x09);
    pub const ENTER: Self = Self(0x0D);
    pub const SHIFT: Self = Self(0x10);
    pub const CONTROL: Self = Self(0x11);
    pub const ALT: Self = Self(0x12);
    pub const ESCAPE: Self = Self(0x1B);
    pub const SPACE: Self = Self(0x20);
    pub const PAGE_UP: Self = Self(0x21);
    pub const PAGE_DOWN: Self = Self(0x22);
    pub const END: Self = Self(0x23);
    pub const HOME: Self = Self(0x24);
    pub const LEFT: Self = Self(0x25);
    pub const UP: Self = Self(0x26);
    pub const RIGHT: Self = Self(0x27);
    pub const DOWN: Self = Self(0x28);
    pub const INSERT: Self = Self(0x2D);
    pub const DELETE: Self = Self(0x2E);

    pub const F1: Self = Self(0x70);
    pub const F2: Self = Self(0x71);
    pub const F3: Self = Self(0x72);
    pub const F4: Self = Self(0x73);
    pub const F5: Self = Self(0x74);
    pub const F6: Self = Self(0x75);
    pub const F7: Self = Self(0x76);
    pub const F8: Self = Self(0x77);
    pub const F9: Self = Self(0x78);
    pub const F10: Self = Self(0x79);
    pub const F11: Self = Self(0x7A);
    pub const F12: Self = Self(0x7B);

    pub const SEMICOLON: Self = Self(0xBA);
    pub const PLUS: Self = Self(0xBB);
    pub const COMMA: Self = Self(0xBC);
    pub const MINUS: Self = Self(0xBD);
    pub const PERIOD: Self = Self(0xBE);
    pub const SLASH: Self = Self(0xBF);
    pub const GRAVE: Self = Self(0xC0);
    pub const LEFT_BRACKET: Self = Self(0xDB);
    pub const BACKSLASH: Self = Self(0xDC);
    pub const RIGHT_BRACKET: Self = Self(0xDD);
    pub const QUOTE: Self = Self(0xDE);

    /// Wraps a raw virtual-key code.
    pub const fn from_code(code: u16) -> Self {
        Self(code)
    }

    pub const fn code(self) -> u16 {
        self.0
    }

    pub const fn is_bound(self) -> bool {
        self.0 != Self::NONE.0
    }

    /// Whether this code addresses a mouse button rather than a key.
    pub const fn is_mouse(self) -> bool {
        matches!(self.0, 0x01 | 0x02 | 0x04 | 0x05 | 0x06)
    }

    /// The `A`..=`Z` key for an ASCII letter, which share their ASCII code.
    pub const fn letter(letter: u8) -> Self {
        Self(letter.to_ascii_uppercase() as u16)
    }

    /// The `0`..=`9` key for an ASCII digit, which share their ASCII code.
    pub const fn digit(digit: u8) -> Self {
        Self(digit as u16)
    }

    /// The name shown in the keybind picker and written to the config file.
    pub fn name(self) -> String {
        if let Some(name) = self.well_known_name() {
            return name.to_owned();
        }

        match self.0 {
            code @ (0x30..=0x39 | 0x41..=0x5A) => (code as u8 as char).to_string(),
            code @ 0x60..=0x69 => format!("Numpad{}", code - 0x60),
            code @ 0x70..=0x87 => format!("F{}", code - 0x6F),
            code => format!("0x{code:02X}"),
        }
    }

    fn well_known_name(self) -> Option<&'static str> {
        Some(match self {
            Self::NONE => "None",
            Self::MOUSE_LEFT => "Mouse1",
            Self::MOUSE_RIGHT => "Mouse2",
            Self::MOUSE_MIDDLE => "Mouse3",
            Self::MOUSE_4 => "Mouse4",
            Self::MOUSE_5 => "Mouse5",
            Self::BACKSPACE => "Backspace",
            Self::TAB => "Tab",
            Self::ENTER => "Enter",
            Self::SHIFT => "Shift",
            Self::CONTROL => "Ctrl",
            Self::ALT => "Alt",
            Self::ESCAPE => "Escape",
            Self::SPACE => "Space",
            Self::PAGE_UP => "PageUp",
            Self::PAGE_DOWN => "PageDown",
            Self::END => "End",
            Self::HOME => "Home",
            Self::LEFT => "Left",
            Self::UP => "Up",
            Self::RIGHT => "Right",
            Self::DOWN => "Down",
            Self::INSERT => "Insert",
            Self::DELETE => "Delete",
            Self::SEMICOLON => ";",
            Self::PLUS => "=",
            Self::COMMA => ",",
            Self::MINUS => "-",
            Self::PERIOD => ".",
            Self::SLASH => "/",
            Self::GRAVE => "`",
            Self::LEFT_BRACKET => "[",
            Self::BACKSLASH => "\\",
            Self::RIGHT_BRACKET => "]",
            Self::QUOTE => "'",
            _ => return None,
        })
    }
}

impl fmt::Display for Key {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.name())
    }
}

/// Why a key name could not be understood.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseKeyError;

impl fmt::Display for ParseKeyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("unrecognised key name")
    }
}

impl std::error::Error for ParseKeyError {}

impl FromStr for Key {
    type Err = ParseKeyError;

    /// Accepts anything [`Key::name`] can produce, case-insensitively.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();

        // Round-tripping through the name table keeps one source of truth.
        for code in 0..=0xFF_u16 {
            let key = Self(code);
            if key.name().eq_ignore_ascii_case(text) {
                return Ok(key);
            }
        }

        if let Some(digits) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            if let Ok(code) = u16::from_str_radix(digits, 16) {
                return Ok(Self(code));
            }
        }

        Err(ParseKeyError)
    }
}

impl Serialize for Key {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.name())
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// Whether a key or button went down or came back up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState {
    Pressed,
    Released,
}

impl KeyState {
    pub const fn is_pressed(self) -> bool {
        matches!(self, Self::Pressed)
    }

    /// Maps the game's `bool down` convention onto the enum.
    pub const fn from_down(down: bool) -> Self {
        if down {
            Self::Pressed
        } else {
            Self::Released
        }
    }
}

/// How a keybind decides whether its module should be active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BindMode {
    /// Each press flips the module between enabled and disabled.
    #[default]
    Toggle,
    /// The module is enabled only while the key is held.
    Hold,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_through_parsing() {
        for code in 0..=0xFF_u16 {
            let key = Key::from_code(code);
            assert_eq!(key.name().parse::<Key>().unwrap(), key, "code {code:#04X}");
        }
    }

    #[test]
    fn letters_and_digits_use_their_ascii_codes() {
        assert_eq!(Key::letter(b'r'), Key::from_code(0x52));
        assert_eq!(Key::letter(b'R').name(), "R");
        assert_eq!(Key::digit(b'7').name(), "7");
    }

    #[test]
    fn function_keys_are_named_in_order() {
        assert_eq!(Key::F1.name(), "F1");
        assert_eq!(Key::F12.name(), "F12");
        assert_eq!(Key::from_code(0x87).name(), "F24");
    }

    #[test]
    fn mouse_buttons_are_recognised() {
        assert!(Key::MOUSE_5.is_mouse());
        assert!(!Key::SPACE.is_mouse());
        assert!(!Key::NONE.is_bound());
    }

    #[test]
    fn unknown_codes_fall_back_to_hexadecimal() {
        let key = Key::from_code(0xF0);
        assert_eq!(key.name(), "0xF0");
        assert_eq!("0xF0".parse::<Key>().unwrap(), key);
    }
}
