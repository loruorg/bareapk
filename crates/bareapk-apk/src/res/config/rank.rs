//! Which resources a device can use, and which of two is better. The order of the comparisons is the order of importance.

use super::{
    Config, HDR, KEYS_HIDDEN, LAYOUT_DIRECTION, NAVIGATION_HIDDEN, SCREEN_LONG, SCREEN_ROUND, SCREEN_SIZE,
    UI_NIGHT, UI_TYPE, WIDE_COLOR, density,
};

const SIZE_NORMAL: u8 = 2;
const KEYS_EXPOSED: u8 = 1;
const KEYS_SOFT: u8 = 3;

/// Answers when only one of two values is given: the one that says something wins.
fn given(mine: u32, theirs: u32) -> Option<bool> {
    if mine == theirs {
        return None;
    }
    match (mine, theirs) {
        (0, _) => Some(false),
        (_, 0) => Some(true),
        _ => None,
    }
}

/// Answers when two values differ and the device has one: the resource with a value wins, because values that do not fit
/// the device were left out before.
fn wanted(mine: u32, theirs: u32, requested: u32) -> Option<bool> {
    (mine != theirs && requested != 0).then_some(mine != 0)
}

impl Config {
    /// Whether a device with `settings` can use a resource for this configuration.
    pub fn matches(&self, settings: &Self) -> bool {
        let same = |mine: u32, theirs: u32| mine == 0 || mine == theirs;
        let part = |mine: u8, theirs: u8, mask: u8| same((mine & mask).into(), (theirs & mask).into());
        let at_most = |mine: u16, theirs: u16| mine == 0 || mine <= theirs;
        let (a, b) = (self, settings);

        let keys = (a.input_flags & KEYS_HIDDEN, b.input_flags & KEYS_HIDDEN);
        let keys = keys.0 == 0 || keys.0 == keys.1 || keys == (KEYS_EXPOSED, KEYS_SOFT);
        let size = a.screen_layout & SCREEN_SIZE;

        same(a.mcc.into(), b.mcc.into())
            && same(a.mnc.into(), b.mnc.into())
            && a.locale_matches(b)
            && same(a.grammatical_gender.into(), b.grammatical_gender.into())
            && part(a.screen_layout, b.screen_layout, LAYOUT_DIRECTION)
            && (size == 0 || size <= b.screen_layout & SCREEN_SIZE)
            && part(a.screen_layout, b.screen_layout, SCREEN_LONG)
            && part(a.ui_mode, b.ui_mode, UI_TYPE)
            && part(a.ui_mode, b.ui_mode, UI_NIGHT)
            && at_most(a.smallest_width_dp, b.smallest_width_dp)
            && part(a.screen_layout2, b.screen_layout2, SCREEN_ROUND)
            && part(a.color_mode, b.color_mode, HDR)
            && part(a.color_mode, b.color_mode, WIDE_COLOR)
            && at_most(a.width_dp, b.width_dp)
            && at_most(a.height_dp, b.height_dp)
            && same(a.orientation.into(), b.orientation.into())
            && same(a.touchscreen.into(), b.touchscreen.into())
            && keys
            && part(a.input_flags, b.input_flags, NAVIGATION_HIDDEN)
            && same(a.keyboard.into(), b.keyboard.into())
            && same(a.navigation.into(), b.navigation.into())
            && at_most(a.screen_width, b.screen_width)
            && at_most(a.screen_height, b.screen_height)
            && at_most(a.sdk, b.sdk)
            && same(a.minor.into(), b.minor.into())
    }

    /// Whether this configuration says more than the other one.
    pub fn is_more_specific_than(&self, other: &Self) -> bool {
        let (a, b) = (self, other);
        let early = [given(a.mcc.into(), b.mcc.into()), given(a.mnc.into(), b.mnc.into())];
        if let Some(answer) = early.into_iter().flatten().next() {
            return answer;
        }
        match a.locale_detail(b) {
            0 => {}
            detail => return detail > 0,
        }
        let part = |mine: u8, theirs: u8, mask: u8| given((mine & mask).into(), (theirs & mask).into());
        let word = |mine: u16, theirs: u16| given(mine.into(), theirs.into());
        [
            part(a.grammatical_gender, b.grammatical_gender, 0xff),
            part(a.screen_layout, b.screen_layout, LAYOUT_DIRECTION),
            word(a.smallest_width_dp, b.smallest_width_dp),
            word(a.width_dp, b.width_dp),
            word(a.height_dp, b.height_dp),
            part(a.screen_layout, b.screen_layout, SCREEN_SIZE),
            part(a.screen_layout, b.screen_layout, SCREEN_LONG),
            part(a.screen_layout2, b.screen_layout2, SCREEN_ROUND),
            part(a.color_mode, b.color_mode, HDR),
            part(a.color_mode, b.color_mode, WIDE_COLOR),
            part(a.orientation, b.orientation, 0xff),
            part(a.ui_mode, b.ui_mode, UI_TYPE),
            part(a.ui_mode, b.ui_mode, UI_NIGHT),
            // A density is never more specific, because the default means 160.
            part(a.touchscreen, b.touchscreen, 0xff),
            part(a.input_flags, b.input_flags, KEYS_HIDDEN),
            part(a.input_flags, b.input_flags, NAVIGATION_HIDDEN),
            part(a.keyboard, b.keyboard, 0xff),
            part(a.navigation, b.navigation, 0xff),
            word(a.screen_width, b.screen_width),
            word(a.screen_height, b.screen_height),
            word(a.sdk, b.sdk),
            word(a.minor, b.minor),
        ]
        .into_iter()
        .flatten()
        .next()
        .unwrap_or(false)
    }

    /// Whether this configuration fits a request better than the other one. Both match the request.
    pub fn is_better_than(&self, other: &Self, requested: &Self) -> bool {
        let (a, b, r) = (self, other, requested);
        let word = |a: u16, b: u16, r: u16| wanted(a.into(), b.into(), r.into());
        let part =
            |a: u8, b: u8, r: u8, mask: u8| wanted((a & mask).into(), (b & mask).into(), (r & mask).into());

        if let Some(answer) = word(a.mcc, b.mcc, r.mcc).or_else(|| word(a.mnc, b.mnc, r.mnc)) {
            return answer;
        }
        if a.locale_is_better(b, r) {
            return true;
        }
        let direction = |c: &Self| c.screen_layout & LAYOUT_DIRECTION;
        part(a.grammatical_gender, b.grammatical_gender, r.grammatical_gender, 0xff)
            .or_else(|| {
                (direction(a) != direction(b) && direction(r) != 0).then(|| direction(a) > direction(b))
            })
            // Larger ones than the screen were left out, so the largest is the nearest.
            .or_else(|| {
                (a.smallest_width_dp != b.smallest_width_dp)
                    .then(|| a.smallest_width_dp > b.smallest_width_dp)
            })
            .or_else(|| {
                nearer([a.width_dp, a.height_dp], [b.width_dp, b.height_dp], [r.width_dp, r.height_dp])
            })
            .or_else(|| better_size(a.screen_layout, b.screen_layout, r.screen_layout))
            .or_else(|| part(a.screen_layout, b.screen_layout, r.screen_layout, SCREEN_LONG))
            .or_else(|| part(a.screen_layout2, b.screen_layout2, r.screen_layout2, SCREEN_ROUND))
            .or_else(|| part(a.color_mode, b.color_mode, r.color_mode, WIDE_COLOR))
            .or_else(|| part(a.color_mode, b.color_mode, r.color_mode, HDR))
            .or_else(|| part(a.orientation, b.orientation, r.orientation, 0xff))
            .or_else(|| part(a.ui_mode, b.ui_mode, r.ui_mode, UI_TYPE))
            .or_else(|| part(a.ui_mode, b.ui_mode, r.ui_mode, UI_NIGHT))
            .or_else(|| better_density(a.density, b.density, r.density))
            .or_else(|| part(a.touchscreen, b.touchscreen, r.touchscreen, 0xff))
            .or_else(|| better_keys(a.input_flags, b.input_flags, r.input_flags))
            .or_else(|| {
                let hidden = |c: &Self| u32::from(c.input_flags & NAVIGATION_HIDDEN);
                if hidden(r) != 0 { given(hidden(a), hidden(b)) } else { None }
            })
            .or_else(|| part(a.keyboard, b.keyboard, r.keyboard, 0xff))
            .or_else(|| part(a.navigation, b.navigation, r.navigation, 0xff))
            .or_else(|| {
                nearer(
                    [a.screen_width, a.screen_height],
                    [b.screen_width, b.screen_height],
                    [r.screen_width, r.screen_height],
                )
            })
            .or_else(|| (a.sdk != b.sdk && r.sdk != 0).then(|| a.sdk > b.sdk))
            .or_else(|| word(a.minor, b.minor, r.minor))
            .unwrap_or(false)
    }
}

/// Compares the sums of the differences in width and height.
fn nearer(mine: [u16; 2], theirs: [u16; 2], requested: [u16; 2]) -> Option<bool> {
    let far = |size: [u16; 2]| -> i32 {
        size.iter().zip(requested).filter(|(_, r)| *r != 0).map(|(s, r)| i32::from(r) - i32::from(*s)).sum()
    };
    // Without a size in both resources there is nothing to compare.
    (far(mine) != far(theirs)).then(|| far(mine) < far(theirs))
}

/// A resource without a screen size counts as one for normal screens, if the screen is at least normal.
fn better_size(mine: u8, theirs: u8, requested: u8) -> Option<bool> {
    let (mine, theirs, requested) = (mine & SCREEN_SIZE, theirs & SCREEN_SIZE, requested & SCREEN_SIZE);
    if mine == theirs || requested == 0 {
        return None;
    }
    let fixed = |size: u8| if size == 0 && requested >= SIZE_NORMAL { SIZE_NORMAL } else { size };
    if fixed(mine) == fixed(theirs) {
        return Some(mine != 0);
    }
    Some(fixed(mine) > fixed(theirs))
}

/// The next larger density is better than a smaller one, because pictures look better when they shrink.
fn better_density(mine: u16, theirs: u16, requested: u16) -> Option<bool> {
    if mine == theirs {
        return None;
    }
    let value = |density: u16| if density == 0 { density::MEDIUM } else { density };
    let (mine, theirs) = (value(mine), value(theirs));
    if mine == density::ANY {
        return Some(true);
    }
    if theirs == density::ANY {
        return Some(false);
    }
    let requested = if matches!(requested, 0 | density::ANY) { density::MEDIUM } else { requested };
    let (high, low, bigger) = if theirs > mine { (theirs, mine, false) } else { (mine, theirs, true) };
    if high == requested || low < requested { Some(bigger) } else { Some(!bigger) }
}

fn better_keys(mine: u8, theirs: u8, requested: u8) -> Option<bool> {
    let (mine, theirs, requested) = (mine & KEYS_HIDDEN, theirs & KEYS_HIDDEN, requested & KEYS_HIDDEN);
    if mine == theirs || requested == 0 {
        return None;
    }
    // An exposed keyboard also fits a soft one, so the exact value decides.
    given(mine.into(), theirs.into()).or_else(|| {
        if mine == requested {
            Some(true)
        } else if theirs == requested {
            Some(false)
        } else {
            None
        }
    })
}
