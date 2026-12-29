//! Device configurations: what a resource is meant for, and what a device is.

mod locale;
mod locale_data;
mod name;
mod rank;
mod tables;

use std::cmp::Ordering;

use crate::le;

/// Bits that [`Config::diff`] gives, as `ActivityInfo.CONFIG_*` has them.
pub mod change {
    pub const MCC: u32 = 0x1;
    pub const MNC: u32 = 0x2;
    pub const LOCALE: u32 = 0x4;
    pub const TOUCHSCREEN: u32 = 0x8;
    pub const KEYBOARD: u32 = 0x10;
    pub const KEYBOARD_HIDDEN: u32 = 0x20;
    pub const NAVIGATION: u32 = 0x40;
    pub const ORIENTATION: u32 = 0x80;
    pub const DENSITY: u32 = 0x100;
    pub const SCREEN_SIZE: u32 = 0x200;
    pub const VERSION: u32 = 0x400;
    pub const SCREEN_LAYOUT: u32 = 0x800;
    pub const UI_MODE: u32 = 0x1000;
    pub const SMALLEST_SCREEN_SIZE: u32 = 0x2000;
    pub const LAYOUT_DIRECTION: u32 = 0x4000;
    pub const SCREEN_ROUND: u32 = 0x8000;
    pub const COLOR_MODE: u32 = 0x1_0000;
    pub const GRAMMATICAL_GENDER: u32 = 0x2_0000;
}

/// Densities with a special meaning.
pub mod density {
    pub const DEFAULT: u16 = 0;
    pub const MEDIUM: u16 = 160;
    /// Fits every density, such as a vector picture.
    pub const ANY: u16 = 0xfffe;
    /// Must not be scaled.
    pub const NONE: u16 = 0xffff;
}

const SCREEN_SIZE: u8 = 0x0f;
const SCREEN_LONG: u8 = 0x30;
const LAYOUT_DIRECTION: u8 = 0xc0;
const SCREEN_ROUND: u8 = 0x03;
const WIDE_COLOR: u8 = 0x03;
const HDR: u8 = 0x0c;
const UI_TYPE: u8 = 0x0f;
const UI_NIGHT: u8 = 0x30;
const KEYS_HIDDEN: u8 = 0x03;
const NAVIGATION_HIDDEN: u8 = 0x0c;
const GENDER: u8 = 0x03;

/// A configuration. Zero in a field means any value. The numbers are those of `android.content.res.Configuration`, packed
/// as in a resource table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Config {
    pub mcc: u16,
    pub mnc: u16,
    pub(crate) language: [u8; 2],
    pub(crate) country: [u8; 2],
    pub orientation: u8,
    pub touchscreen: u8,
    pub density: u16,
    pub keyboard: u8,
    pub navigation: u8,
    pub input_flags: u8,
    pub grammatical_gender: u8,
    pub screen_width: u16,
    pub screen_height: u16,
    pub sdk: u16,
    pub minor: u16,
    pub screen_layout: u8,
    pub ui_mode: u8,
    pub smallest_width_dp: u16,
    pub width_dp: u16,
    pub height_dp: u16,
    pub(crate) script: [u8; 4],
    pub(crate) variant: [u8; 8],
    /// Round screens.
    pub screen_layout2: u8,
    pub color_mode: u8,
    pub(crate) script_was_computed: bool,
    pub(crate) numbering: [u8; 8],
}

impl Config {
    /// Reads a configuration of a table. It starts with its size; older tables have shorter ones.
    pub(crate) fn read(data: &[u8]) -> Option<Self> {
        let size = le::u32(data, 0)? as usize;
        let data = data.get(..size)?;
        // The size counts itself. The oldest tables have 28 bytes.
        if size < 28 {
            return None;
        }
        let u8 = |at: usize| data.get(at).copied().unwrap_or_default();
        let u16 = |at: usize| le::u16(data, at).unwrap_or_default();
        Some(Self {
            mcc: u16(4),
            mnc: u16(6),
            language: [u8(8), u8(9)],
            country: [u8(10), u8(11)],
            orientation: u8(12),
            touchscreen: u8(13),
            density: u16(14),
            keyboard: u8(16),
            navigation: u8(17),
            input_flags: u8(18),
            grammatical_gender: u8(19) & GENDER,
            screen_width: u16(20),
            screen_height: u16(22),
            sdk: u16(24),
            minor: u16(26),
            screen_layout: u8(28),
            ui_mode: u8(29),
            smallest_width_dp: u16(30),
            width_dp: u16(32),
            height_dp: u16(34),
            script: le::array(data, 36).unwrap_or_default(),
            variant: le::array(data, 40).unwrap_or_default(),
            screen_layout2: u8(48),
            color_mode: u8(49),
            script_was_computed: u8(52) != 0,
            numbering: le::array(data, 53).unwrap_or_default(),
        })
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The parts in which two configurations differ, as bits of [`change`].
    pub fn diff(&self, other: &Self) -> u32 {
        let bit = |differs: bool, bit: u32| if differs { bit } else { 0 };
        let masked = |a: u8, b: u8, mask: u8| (a ^ b) & mask != 0;
        let (a, b) = (self, other);
        bit(a.mcc != b.mcc, change::MCC)
            | bit(a.mnc != b.mnc, change::MNC)
            | bit(a.orientation != b.orientation, change::ORIENTATION)
            | bit(a.density != b.density, change::DENSITY)
            | bit(a.touchscreen != b.touchscreen, change::TOUCHSCREEN)
            | bit(
                masked(a.input_flags, b.input_flags, KEYS_HIDDEN | NAVIGATION_HIDDEN),
                change::KEYBOARD_HIDDEN,
            )
            | bit(a.keyboard != b.keyboard, change::KEYBOARD)
            | bit(a.navigation != b.navigation, change::NAVIGATION)
            | bit((a.screen_width, a.screen_height) != (b.screen_width, b.screen_height), change::SCREEN_SIZE)
            | bit((a.sdk, a.minor) != (b.sdk, b.minor), change::VERSION)
            | bit(masked(a.screen_layout, b.screen_layout, LAYOUT_DIRECTION), change::LAYOUT_DIRECTION)
            | bit(masked(a.screen_layout, b.screen_layout, !LAYOUT_DIRECTION), change::SCREEN_LAYOUT)
            | bit(masked(a.screen_layout2, b.screen_layout2, SCREEN_ROUND), change::SCREEN_ROUND)
            | bit(masked(a.color_mode, b.color_mode, WIDE_COLOR | HDR), change::COLOR_MODE)
            | bit(a.ui_mode != b.ui_mode, change::UI_MODE)
            | bit(a.smallest_width_dp != b.smallest_width_dp, change::SMALLEST_SCREEN_SIZE)
            | bit((a.width_dp, a.height_dp) != (b.width_dp, b.height_dp), change::SCREEN_SIZE)
            | bit(a.grammatical_gender != b.grammatical_gender, change::GRAMMATICAL_GENDER)
            | bit(a.locale_order(b) != Ordering::Equal, change::LOCALE)
    }

    fn locale_order(&self, other: &Self) -> Ordering {
        let key = |c: &Self| {
            let script = if c.script_was_computed { [0; 4] } else { c.script };
            // The platform compares language and region as one little-endian number.
            let locale = u32::from_le_bytes([c.language[0], c.language[1], c.country[0], c.country[1]]);
            (locale, script, c.variant, c.numbering)
        };
        key(self).cmp(&key(other))
    }
}

impl PartialOrd for Config {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The order that the platform uses for sorted lists of configurations. It has no other meaning.
impl Ord for Config {
    fn cmp(&self, other: &Self) -> Ordering {
        let pair = |low: u16, high: u16| u32::from(high) << 16 | u32::from(low);
        let before = |c: &Self| pair(c.mcc, c.mnc);
        let after = |c: &Self| {
            (
                c.grammatical_gender,
                pair(u16::from_le_bytes([c.orientation, c.touchscreen]), c.density),
                u32::from_le_bytes([c.keyboard, c.navigation, c.input_flags, 0]),
                pair(c.screen_width, c.screen_height),
                pair(c.sdk, c.minor),
                (c.screen_layout, c.screen_layout2, c.color_mode, c.ui_mode, c.smallest_width_dp),
                pair(c.width_dp, c.height_dp),
            )
        };
        before(self)
            .cmp(&before(other))
            .then_with(|| self.locale_order(other))
            .then_with(|| after(self).cmp(&after(other)))
    }
}

#[cfg(test)]
mod tests;
