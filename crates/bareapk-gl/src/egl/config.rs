//! The kinds of surfaces that an app can choose from.

use super::constants as egl;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Config {
    /// The number of the app for it, from 1 on.
    pub id: i32,
    /// Bits of red, green, blue, alpha, depth and stencil.
    pub bits: [u8; 6],
    pub samples: i32,
}

/// Formats of windows on Android: with alpha, without it, and with 16 bits.
const COLORS: [[u8; 4]; 3] = [[8, 8, 8, 8], [8, 8, 8, 0], [5, 6, 5, 0]];
const DEPTHS: [[u8; 2]; 4] = [[0, 0], [16, 0], [24, 0], [24, 8]];
const SAMPLES: [i32; 2] = [0, 4];

pub fn all() -> impl Iterator<Item = Config> {
    let every = SAMPLES
        .into_iter()
        .flat_map(|s| COLORS.into_iter().flat_map(move |c| DEPTHS.into_iter().map(move |d| (s, c, d))));
    every.zip(1..).map(|((samples, [r, g, b, a], [d, s]), id)| Config {
        id,
        bits: [r, g, b, a, d, s],
        samples,
    })
}

pub fn find(id: i32) -> Option<Config> {
    all().find(|c| c.id == id)
}

/// `EGL_DONT_CARE`
const ANY: i32 = -1;

/// Versions 1, 2 and 3 of OpenGL ES.
const RENDERABLE: i32 = egl::OPENGL_ES_BIT | egl::OPENGL_ES2_BIT | egl::OPENGL_ES3_BIT;
const SURFACES: i32 = egl::WINDOW_BIT | egl::PBUFFER_BIT | egl::SWAP_BEHAVIOR_PRESERVED_BIT;

impl Config {
    /// The number that Android has for the format of a window.
    pub fn visual(&self) -> i32 {
        match (self.bits[0], self.bits[3]) {
            (5, _) => 4,
            (_, 0) => 2,
            _ => 1,
        }
    }

    pub fn get(&self, what: i32) -> Option<i32> {
        let bits = |i: usize| i32::from(self.bits[i]);
        let largest = crate::limits::TEXTURE_SIZE as i32;
        Some(match what {
            egl::BUFFER_SIZE => (0..4).map(bits).sum(),
            egl::RED_SIZE => bits(0),
            egl::GREEN_SIZE => bits(1),
            egl::BLUE_SIZE => bits(2),
            egl::ALPHA_SIZE => bits(3),
            egl::DEPTH_SIZE => bits(4),
            egl::STENCIL_SIZE => bits(5),
            egl::CONFIG_CAVEAT | egl::TRANSPARENT_TYPE => egl::NONE,
            egl::CONFIG_ID => self.id,
            egl::LEVEL | egl::MAX_SWAP_INTERVAL if what == egl::LEVEL => 0,
            egl::MAX_SWAP_INTERVAL => 1,
            egl::MIN_SWAP_INTERVAL => 0,
            egl::MAX_PBUFFER_WIDTH | egl::MAX_PBUFFER_HEIGHT => largest,
            egl::MAX_PBUFFER_PIXELS => largest * largest,
            egl::NATIVE_RENDERABLE => 1,
            egl::NATIVE_VISUAL_ID => self.visual(),
            egl::NATIVE_VISUAL_TYPE => -1,
            egl::SAMPLES => self.samples,
            egl::SAMPLE_BUFFERS => i32::from(self.samples > 0),
            egl::SURFACE_TYPE => SURFACES,
            egl::TRANSPARENT_RED_VALUE | egl::TRANSPARENT_GREEN_VALUE | egl::TRANSPARENT_BLUE_VALUE => 0,
            egl::BIND_TO_TEXTURE_RGB => 0,
            egl::BIND_TO_TEXTURE_RGBA => 0,
            egl::LUMINANCE_SIZE | egl::ALPHA_MASK_SIZE => 0,
            egl::COLOR_BUFFER_TYPE => egl::RGB_BUFFER,
            egl::RENDERABLE_TYPE | egl::CONFORMANT => RENDERABLE,
            egl::RECORDABLE_ANDROID | egl::FRAMEBUFFER_TARGET_ANDROID => 1,
            egl::COLOR_COMPONENT_TYPE_EXT => egl::COLOR_COMPONENT_TYPE_FIXED_EXT,
            _ => return None,
        })
    }
}

/// Finds the configurations for the wishes of an app, the best first. None when a wish has a wrong name or value.
pub fn choose(wishes: &[(i32, i32)]) -> Option<Vec<Config>> {
    let wish = |what: i32, default: i32| wishes.iter().rev().find(|w| w.0 == what).map_or(default, |w| w.1);
    let sizes = [
        egl::BUFFER_SIZE,
        egl::RED_SIZE,
        egl::GREEN_SIZE,
        egl::BLUE_SIZE,
        egl::ALPHA_SIZE,
        egl::DEPTH_SIZE,
        egl::STENCIL_SIZE,
        egl::SAMPLES,
        egl::SAMPLE_BUFFERS,
        egl::LUMINANCE_SIZE,
        egl::ALPHA_MASK_SIZE,
    ];
    let exact = [
        egl::CONFIG_CAVEAT,
        egl::CONFIG_ID,
        egl::NATIVE_RENDERABLE,
        egl::NATIVE_VISUAL_TYPE,
        egl::TRANSPARENT_TYPE,
        egl::COLOR_BUFFER_TYPE,
        egl::BIND_TO_TEXTURE_RGB,
        egl::BIND_TO_TEXTURE_RGBA,
        egl::RECORDABLE_ANDROID,
        egl::FRAMEBUFFER_TARGET_ANDROID,
        egl::COLOR_COMPONENT_TYPE_EXT,
        egl::MAX_SWAP_INTERVAL,
        egl::MIN_SWAP_INTERVAL,
    ];
    let first = Config { id: 1, bits: [8; 6], samples: 0 };
    if wishes.iter().any(|w| first.get(w.0).is_none() && w.0 != egl::MATCH_NATIVE_PIXMAP) {
        return None;
    }
    // Some names have only a few values.
    let is_yes_or_no = |v| matches!(v, 0 | 1 | ANY);
    let is_wrong = |(what, v): &(i32, i32)| match *what {
        egl::BIND_TO_TEXTURE_RGB | egl::BIND_TO_TEXTURE_RGBA | egl::NATIVE_RENDERABLE => !is_yes_or_no(*v),
        egl::COLOR_BUFFER_TYPE => !matches!(*v, egl::RGB_BUFFER | egl::LUMINANCE_BUFFER | ANY),
        egl::TRANSPARENT_TYPE => !matches!(*v, egl::NONE | egl::TRANSPARENT_RGB | ANY),
        _ => false,
    };
    if wishes.iter().any(is_wrong) {
        return None;
    }
    // Everything else counts only as one number.
    let id = wish(egl::CONFIG_ID, ANY);
    if id != ANY {
        return Some(find(id).into_iter().collect());
    }
    let fits = |c: &Config| {
        let at_least = sizes.iter().all(|s| {
            let v = wish(*s, 0);
            v == ANY || c.get(*s).is_some_and(|own| own >= v)
        });
        let same = exact.iter().all(|s| {
            let v = wish(*s, ANY);
            v == ANY || c.get(*s) == Some(v)
        });
        let masks = [
            (egl::SURFACE_TYPE, egl::WINDOW_BIT),
            (egl::RENDERABLE_TYPE, egl::OPENGL_ES_BIT),
            (egl::CONFORMANT, 0),
        ];
        let has = masks.iter().all(|(s, default)| {
            let v = wish(*s, *default);
            v == ANY || c.get(*s).is_some_and(|own| own & v == v)
        });
        at_least && same && has && wish(egl::LEVEL, 0) == 0
    };
    let mut found: Vec<_> = all().filter(fits).collect();
    // Many bits first, but only for colors that the app has asked for. After that, few of all others.
    let asked = [egl::RED_SIZE, egl::GREEN_SIZE, egl::BLUE_SIZE, egl::ALPHA_SIZE]
        .map(|s| !matches!(wish(s, 0), 0 | ANY));
    found.sort_by_key(|c| {
        let color: i32 = (0..4).filter(|i| asked[*i]).map(|i| i32::from(c.bits[i])).sum();
        let get = |s| c.get(s).unwrap_or(0);
        (
            -color,
            get(egl::BUFFER_SIZE),
            get(egl::SAMPLE_BUFFERS),
            get(egl::SAMPLES),
            get(egl::DEPTH_SIZE),
            get(egl::STENCIL_SIZE),
            c.id,
        )
    });
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wishes_find_the_best_configuration() {
        let first = |wishes: &[(i32, i32)]| choose(wishes).unwrap().first().map(|c| (c.bits, c.samples));
        // What `GLSurfaceView` asks for.
        let common = [(egl::RED_SIZE, 8), (egl::GREEN_SIZE, 8), (egl::BLUE_SIZE, 8), (egl::DEPTH_SIZE, 16)];
        assert_eq!(first(&common), Some(([8, 8, 8, 0, 16, 0], 0)));
        assert_eq!(first(&[(egl::RED_SIZE, 5), (egl::GREEN_SIZE, 6)]), Some(([8, 8, 8, 0, 0, 0], 0)));
        assert_eq!(first(&[(egl::ALPHA_SIZE, 1)]), Some(([8, 8, 8, 8, 0, 0], 0)));
        assert_eq!(first(&[(egl::SAMPLES, 2), (egl::STENCIL_SIZE, 1)]), Some(([5, 6, 5, 0, 24, 8], 4)));
        assert_eq!(first(&[(egl::RED_SIZE, 10)]), None);
        assert!(choose(&[(0x9999, 1)]).is_none());
        let ids: Vec<_> = all().map(|c| c.id).collect();
        assert_eq!(ids, (1..=24).collect::<Vec<_>>());
    }
}
