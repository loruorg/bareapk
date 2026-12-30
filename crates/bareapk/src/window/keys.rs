//! Keys of the host as keys of Android, and the shortcuts of the window.

use winit::{
    event::KeyEvent,
    keyboard::{Key, KeyCode, KeyLocation, ModifiersKeyState, NamedKey, PhysicalKey},
    platform::modifier_supplement::KeyEventExtModifierSupplement,
    window::Fullscreen,
};

/// Bits of `KeyEvent.getMetaState`.
const SHIFT: i32 = 0x1;
const ALT: i32 = 0x2;
const CTRL: i32 = 0x1000;
const META: i32 = 0x1_0000;
const SHIFT_SIDES: (i32, i32) = (0x40, 0x80);
const ALT_SIDES: (i32, i32) = (0x10, 0x20);
const CTRL_SIDES: (i32, i32) = (0x2000, 0x4000);
const META_SIDES: (i32, i32) = (0x2_0000, 0x4_0000);

/// `KeyEvent.KEYCODE_*`.
const BACK: i32 = 4;
const DIGIT_0: i32 = 7;
const LETTER_A: i32 = 29;
const F1: i32 = 131;
const NUMPAD_0: i32 = 144;

/// Something that the window does itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shortcut {
    FullScreen,
    LeaveFullScreen,
    Rotate,
    /// The screen follows the window, or its picture is scaled.
    Scaling,
    /// Larger, smaller or normal contents.
    Zoom(i32),
    Close,
}

/// The modifier keys that are down.
#[derive(Clone, Copy, Debug, Default)]
pub struct Modifiers {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
    /// Command on a Mac, the Windows key elsewhere.
    pub logo: bool,
    /// All of them as Android counts them.
    pub meta: i32,
}

impl From<&winit::event::Modifiers> for Modifiers {
    fn from(from: &winit::event::Modifiers) -> Self {
        let state = from.state();
        let sides =
            |on: bool, bit: i32, (left, right): (i32, i32), l: ModifiersKeyState, r: ModifiersKeyState| {
                let (l, r) = (l == ModifiersKeyState::Pressed, r == ModifiersKeyState::Pressed);
                // A host that does not know the side means the left one.
                let side = (i32::from(l || !r) * left) | (i32::from(r) * right);
                if on { bit | side } else { 0 }
            };
        let logo = sides(state.super_key(), META, META_SIDES, from.lsuper_state(), from.rsuper_state());
        // Command does on a Mac what Ctrl does elsewhere, and apps know Ctrl.
        let logo = match logo {
            0 => 0,
            _ if cfg!(target_os = "macos") => CTRL | CTRL_SIDES.0,
            logo => logo,
        };
        Self {
            shift: state.shift_key(),
            alt: state.alt_key(),
            ctrl: state.control_key(),
            logo: state.super_key(),
            meta: logo
                | sides(state.shift_key(), SHIFT, SHIFT_SIDES, from.lshift_state(), from.rshift_state())
                | sides(state.alt_key(), ALT, ALT_SIDES, from.lalt_state(), from.ralt_state())
                | sides(state.control_key(), CTRL, CTRL_SIDES, from.lcontrol_state(), from.rcontrol_state()),
        }
    }
}

impl Modifiers {
    /// The key that starts shortcuts on this host.
    fn main(self) -> bool {
        if cfg!(target_os = "macos") { self.logo } else { self.ctrl }
    }

    /// Whether a key writes its text. With Ctrl or Alt alone it is a command. Both together are AltGr on Windows, and
    /// Option writes characters on a Mac.
    fn write(self) -> bool {
        let command = self.ctrl != self.alt;
        !self.logo && (!command || (cfg!(target_os = "macos") && !self.ctrl))
    }
}

/// What a key writes, when it writes something.
pub fn text(event: &KeyEvent, modifiers: Modifiers) -> Option<String> {
    let text = event.text.as_ref().filter(|_| modifiers.write())?;
    (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.to_string())
}

pub fn shortcut(event: &KeyEvent, modifiers: Modifiers, full: Option<&Fullscreen>) -> Option<Shortcut> {
    let key = event.key_without_modifiers();
    let main = modifiers.main();
    match key.as_ref() {
        Key::Named(NamedKey::F11) => Some(Shortcut::FullScreen),
        Key::Named(NamedKey::Escape) if full.is_some() && modifiers.shift => Some(Shortcut::LeaveFullScreen),
        Key::Character("f") if cfg!(target_os = "macos") && main && modifiers.ctrl => {
            Some(Shortcut::FullScreen)
        }
        Key::Character("w") if cfg!(target_os = "macos") && main => Some(Shortcut::Close),
        Key::Character("r") if main && modifiers.shift => Some(Shortcut::Rotate),
        Key::Character("m") if main && modifiers.shift => Some(Shortcut::Scaling),
        Key::Character("=" | "+") if main => Some(Shortcut::Zoom(1)),
        Key::Character("-") if main => Some(Shortcut::Zoom(-1)),
        Key::Character("0") if main => Some(Shortcut::Zoom(0)),
        _ => None,
    }
}

/// The key code of Android, or 0 when it has none.
pub fn code(event: &KeyEvent) -> i32 {
    let numpad = event.location == KeyLocation::Numpad;
    let by_name = match event.key_without_modifiers() {
        Key::Character(text) if !numpad => text.chars().next().and_then(of_character),
        Key::Named(named) if !numpad => of_name(named),
        _ => None,
    };
    let by_place = || match event.physical_key {
        PhysicalKey::Code(code) => of_place(code),
        PhysicalKey::Unidentified(_) => None,
    };
    by_name.or_else(by_place).unwrap_or(0)
}

/// Keys with a character of the Latin alphabet, in every layout of the host.
fn of_character(character: char) -> Option<i32> {
    Some(match character.to_ascii_lowercase() {
        letter @ 'a'..='z' => LETTER_A + (letter as i32 - 'a' as i32),
        digit @ '0'..='9' => DIGIT_0 + (digit as i32 - '0' as i32),
        '*' => 17,
        '#' => 18,
        ',' => 55,
        '.' => 56,
        ' ' => 62,
        '`' => 68,
        '-' => 69,
        '=' => 70,
        '[' => 71,
        ']' => 72,
        '\\' => 73,
        ';' => 74,
        '\'' => 75,
        '/' => 76,
        '@' => 77,
        '+' => 81,
        _ => return None,
    })
}

fn of_name(key: NamedKey) -> Option<i32> {
    use NamedKey as K;
    Some(match key {
        // A person who wants to go back presses it, and no other key stands for the button of the device.
        K::Escape | K::GoBack | K::BrowserBack => BACK,
        K::Enter => 66,
        K::Tab => 61,
        K::Space => 62,
        K::Backspace => 67,
        K::Delete => 112,
        K::Insert => 124,
        K::Home => 122,
        K::End => 123,
        K::PageUp => 92,
        K::PageDown => 93,
        K::ArrowUp => 19,
        K::ArrowDown => 20,
        K::ArrowLeft => 21,
        K::ArrowRight => 22,
        K::Shift | K::Control | K::Alt | K::Super | K::Meta => return None,
        K::CapsLock => 115,
        K::ScrollLock => 116,
        K::NumLock => 143,
        K::PrintScreen => 120,
        K::Pause => 121,
        K::ContextMenu => 82,
        K::AudioVolumeUp => 24,
        K::AudioVolumeDown => 25,
        K::AudioVolumeMute => 164,
        K::MediaPlayPause => 85,
        K::MediaPlay => 126,
        K::MediaPause => 127,
        K::MediaStop => 86,
        K::MediaTrackNext => 87,
        K::MediaTrackPrevious => 88,
        K::BrowserForward => 125,
        K::BrowserSearch => 84,
        K::F1 => F1,
        K::F2 => F1 + 1,
        K::F3 => F1 + 2,
        K::F4 => F1 + 3,
        K::F5 => F1 + 4,
        K::F6 => F1 + 5,
        K::F7 => F1 + 6,
        K::F8 => F1 + 7,
        K::F9 => F1 + 8,
        K::F10 => F1 + 9,
        K::F11 => F1 + 10,
        K::F12 => F1 + 11,
        _ => return None,
    })
}

/// Keys by their place on the keyboard, for layouts with other characters and for the sides of modifiers.
fn of_place(code: KeyCode) -> Option<i32> {
    use KeyCode as K;
    Some(match code {
        K::KeyA => LETTER_A,
        K::KeyB => LETTER_A + 1,
        K::KeyC => LETTER_A + 2,
        K::KeyD => LETTER_A + 3,
        K::KeyE => LETTER_A + 4,
        K::KeyF => LETTER_A + 5,
        K::KeyG => LETTER_A + 6,
        K::KeyH => LETTER_A + 7,
        K::KeyI => LETTER_A + 8,
        K::KeyJ => LETTER_A + 9,
        K::KeyK => LETTER_A + 10,
        K::KeyL => LETTER_A + 11,
        K::KeyM => LETTER_A + 12,
        K::KeyN => LETTER_A + 13,
        K::KeyO => LETTER_A + 14,
        K::KeyP => LETTER_A + 15,
        K::KeyQ => LETTER_A + 16,
        K::KeyR => LETTER_A + 17,
        K::KeyS => LETTER_A + 18,
        K::KeyT => LETTER_A + 19,
        K::KeyU => LETTER_A + 20,
        K::KeyV => LETTER_A + 21,
        K::KeyW => LETTER_A + 22,
        K::KeyX => LETTER_A + 23,
        K::KeyY => LETTER_A + 24,
        K::KeyZ => LETTER_A + 25,
        K::Digit0 => DIGIT_0,
        K::Digit1 => DIGIT_0 + 1,
        K::Digit2 => DIGIT_0 + 2,
        K::Digit3 => DIGIT_0 + 3,
        K::Digit4 => DIGIT_0 + 4,
        K::Digit5 => DIGIT_0 + 5,
        K::Digit6 => DIGIT_0 + 6,
        K::Digit7 => DIGIT_0 + 7,
        K::Digit8 => DIGIT_0 + 8,
        K::Digit9 => DIGIT_0 + 9,
        K::Comma => 55,
        K::Period => 56,
        K::Backquote => 68,
        K::Minus => 69,
        K::Equal => 70,
        K::BracketLeft => 71,
        K::BracketRight => 72,
        K::Backslash | K::IntlBackslash => 73,
        K::Semicolon => 74,
        K::Quote => 75,
        K::Slash => 76,
        K::AltLeft => 57,
        K::AltRight => 58,
        K::ShiftLeft => 59,
        K::ShiftRight => 60,
        K::ControlLeft => 113,
        K::ControlRight => 114,
        // Command does on a Mac what Ctrl does elsewhere.
        K::SuperLeft if cfg!(target_os = "macos") => 113,
        K::SuperRight if cfg!(target_os = "macos") => 114,
        K::SuperLeft => 117,
        K::SuperRight => 118,
        K::Numpad0 => NUMPAD_0,
        K::Numpad1 => NUMPAD_0 + 1,
        K::Numpad2 => NUMPAD_0 + 2,
        K::Numpad3 => NUMPAD_0 + 3,
        K::Numpad4 => NUMPAD_0 + 4,
        K::Numpad5 => NUMPAD_0 + 5,
        K::Numpad6 => NUMPAD_0 + 6,
        K::Numpad7 => NUMPAD_0 + 7,
        K::Numpad8 => NUMPAD_0 + 8,
        K::Numpad9 => NUMPAD_0 + 9,
        K::NumpadDivide => 154,
        K::NumpadMultiply => 155,
        K::NumpadSubtract => 156,
        K::NumpadAdd => 157,
        K::NumpadDecimal => 158,
        K::NumpadComma => 159,
        K::NumpadEnter => 160,
        K::NumpadEqual => 161,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_and_places_agree() {
        for (character, place) in
            [('a', KeyCode::KeyA), ('z', KeyCode::KeyZ), ('7', KeyCode::Digit7), ('/', KeyCode::Slash)]
        {
            assert_eq!(of_character(character), of_place(place), "{character}");
        }
        assert_eq!(of_character('ш'), None);
    }

    #[test]
    fn alt_gr_writes_and_ctrl_does_not() {
        let with = |ctrl, alt, logo| Modifiers { ctrl, alt, logo, ..Modifiers::default() }.write();
        assert!(with(false, false, false) && with(true, true, false));
        assert!(!with(true, false, false) && !with(false, false, true));
        assert_eq!(with(false, true, false), cfg!(target_os = "macos"));
    }
}
