use bareapk_control::{Failure, FailureKind};

/// A key of an Android device, with the number from `android.view.KeyEvent`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(pub i32);

#[allow(missing_docs)]
impl Key {
    pub const HOME: Self = Self(3);
    pub const BACK: Self = Self(4);
    pub const UP: Self = Self(19);
    pub const DOWN: Self = Self(20);
    pub const LEFT: Self = Self(21);
    pub const RIGHT: Self = Self(22);
    pub const CENTER: Self = Self(23);
    pub const VOLUME_UP: Self = Self(24);
    pub const VOLUME_DOWN: Self = Self(25);
    pub const POWER: Self = Self(26);
    pub const TAB: Self = Self(61);
    pub const SPACE: Self = Self(62);
    pub const ENTER: Self = Self(66);
    pub const DELETE: Self = Self(67);
    pub const MENU: Self = Self(82);
    pub const SEARCH: Self = Self(84);
    pub const PLAY_PAUSE: Self = Self(85);
    pub const PAGE_UP: Self = Self(92);
    pub const PAGE_DOWN: Self = Self(93);
    pub const ESCAPE: Self = Self(111);
    pub const FORWARD_DELETE: Self = Self(112);
    pub const RECENTS: Self = Self(187);
}

const NAMES: &[(&str, Key)] = &[
    ("home", Key::HOME),
    ("back", Key::BACK),
    ("up", Key::UP),
    ("down", Key::DOWN),
    ("left", Key::LEFT),
    ("right", Key::RIGHT),
    ("center", Key::CENTER),
    ("volume_up", Key::VOLUME_UP),
    ("volume_down", Key::VOLUME_DOWN),
    ("power", Key::POWER),
    ("tab", Key::TAB),
    ("space", Key::SPACE),
    ("enter", Key::ENTER),
    ("delete", Key::DELETE),
    ("backspace", Key::DELETE),
    ("menu", Key::MENU),
    ("search", Key::SEARCH),
    ("play_pause", Key::PLAY_PAUSE),
    ("page_up", Key::PAGE_UP),
    ("page_down", Key::PAGE_DOWN),
    ("escape", Key::ESCAPE),
    ("forward_delete", Key::FORWARD_DELETE),
    ("recents", Key::RECENTS),
];

impl std::str::FromStr for Key {
    type Err = Failure;

    /// Reads a name (`back`, `KEYCODE_ENTER`), a letter, a digit or a number of `KeyEvent`.
    fn from_str(text: &str) -> Result<Self, Failure> {
        let name = text.trim().to_ascii_lowercase();
        let name = name.strip_prefix("keycode_").unwrap_or(&name);
        if let Some((_, key)) = NAMES.iter().find(|(known, _)| *known == name) {
            return Ok(*key);
        }
        match name.as_bytes() {
            [letter @ b'a'..=b'z'] => return Ok(Self(29 + i32::from(letter - b'a'))),
            [digit @ b'0'..=b'9'] => return Ok(Self(7 + i32::from(digit - b'0'))),
            _ => {}
        }
        name.parse().map(Self).map_err(|_| {
            let known: Vec<_> = NAMES.iter().map(|(known, _)| *known).collect();
            Failure::new(
                FailureKind::InvalidRequest,
                format!(
                    "no key named `{text}`. Use a letter, a digit, a KeyEvent number or one of: {}",
                    known.join(", ")
                ),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_letters_and_numbers() {
        for (text, code) in
            [("back", 4), ("KEYCODE_ENTER", 66), ("a", 29), ("Z", 54), ("0", 7), ("9", 16), ("187", 187)]
        {
            assert_eq!(text.parse::<Key>().unwrap(), Key(code), "{text}");
        }
        assert!("nothing".parse::<Key>().unwrap_err().message.contains("back"));
    }
}
