//! What apps ask for with lists of names and values, and the texts of the display.

use super::Done;
use super::constants as egl;
use crate::names::Names;

/// What an app wants from a context.
pub(crate) struct ContextWish {
    /// The first number of the version.
    pub client_version: i32,
    /// The whole version, such as 32.
    pub version: u32,
    pub debug: bool,
    pub robust: bool,
    /// The app makes no mistakes, and asks for no errors.
    pub silent: bool,
    /// What the app wants to hear when the card starts again.
    pub reset: i32,
}

impl ContextWish {
    pub fn new(attributes: &[(i32, i32)]) -> Done<Self> {
        let (mut major, mut minor) = (1, 0);
        let mut wish = Self {
            client_version: 1,
            version: 10,
            debug: false,
            robust: false,
            silent: false,
            reset: egl::NO_RESET_NOTIFICATION,
        };
        for (what, value) in attributes {
            match *what {
                egl::CONTEXT_MAJOR_VERSION => major = *value,
                egl::CONTEXT_MINOR_VERSION => minor = *value,
                egl::CONTEXT_OPENGL_DEBUG => wish.debug = *value != 0,
                // The lowest bit means the same.
                egl::CONTEXT_FLAGS_KHR => wish.debug |= value & 1 != 0,
                egl::CONTEXT_OPENGL_ROBUST_ACCESS | egl::CONTEXT_OPENGL_ROBUST_ACCESS_EXT => {
                    wish.robust = *value != 0;
                }
                egl::CONTEXT_OPENGL_RESET_NOTIFICATION_STRATEGY
                | egl::CONTEXT_OPENGL_RESET_NOTIFICATION_STRATEGY_EXT => {
                    if !matches!(*value, egl::NO_RESET_NOTIFICATION | egl::LOSE_CONTEXT_ON_RESET) {
                        return Err(egl::BAD_ATTRIBUTE);
                    }
                    wish.reset = *value;
                }
                egl::CONTEXT_OPENGL_NO_ERROR_KHR => wish.silent = *value != 0,
                egl::CONTEXT_PRIORITY_LEVEL_IMG
                | egl::CONTEXT_OPENGL_FORWARD_COMPATIBLE
                | egl::PROTECTED_CONTENT_EXT => {}
                _ => return Err(egl::BAD_ATTRIBUTE),
            }
        }
        if !matches!((major, minor), (1, 0 | 1) | (2, 0) | (3, 0..=2)) {
            return Err(egl::BAD_MATCH);
        }
        if wish.silent && (wish.debug || wish.robust) {
            return Err(egl::BAD_MATCH);
        }
        Ok(Self { client_version: major, version: (major * 10 + minor) as u32, ..wish })
    }
}

/// An error for a wish that no window can fulfil.
pub(crate) fn check_window(attributes: &[(i32, i32)]) -> Done<()> {
    let known = [
        egl::RENDER_BUFFER,
        egl::GL_COLORSPACE_KHR,
        egl::PROTECTED_CONTENT_EXT,
        egl::FRONT_BUFFER_AUTO_REFRESH_ANDROID,
    ];
    if attributes.iter().all(|(what, _)| known.contains(what)) { Ok(()) } else { Err(egl::BAD_ATTRIBUTE) }
}

/// The size of a surface in memory.
pub(crate) fn pbuffer_size(attributes: &[(i32, i32)]) -> Done<(u32, u32)> {
    let (mut width, mut height) = (0, 0);
    let mut texture = [egl::NO_TEXTURE; 2];
    for (what, value) in attributes {
        match *what {
            egl::WIDTH => width = *value,
            egl::HEIGHT => height = *value,
            egl::TEXTURE_FORMAT => texture[0] = *value,
            egl::TEXTURE_TARGET => texture[1] = *value,
            egl::LARGEST_PBUFFER
            | egl::MIPMAP_TEXTURE
            | egl::GL_COLORSPACE_KHR
            | egl::PROTECTED_CONTENT_EXT => {}
            _ => return Err(egl::BAD_ATTRIBUTE),
        }
    }
    let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
        return Err(egl::BAD_PARAMETER);
    };
    // No configuration can be the picture of a texture.
    if texture == [egl::NO_TEXTURE; 2] { Ok((width, height)) } else { Err(egl::BAD_MATCH) }
}

/// `eglQueryString`. `extensions` are those of a display without the names of a phone, and `check` says whether it has started.
pub(crate) fn text(
    display: u64,
    what: i32,
    names: &Names,
    extensions: &str,
    check: impl FnOnce() -> Done<()>,
) -> Done<String> {
    // Without a display, only the extensions of the client can be asked for.
    if display == 0 && what == egl::EXTENSIONS {
        let own = "EGL_EXT_client_extensions EGL_KHR_platform_android EGL_KHR_client_get_all_proc_addresses";
        return Ok(own.to_owned());
    }
    check()?;
    Ok(match what {
        egl::VENDOR => names.egl_vendor(),
        egl::VERSION => names.egl_version(),
        egl::CLIENT_APIS => "OpenGL_ES",
        egl::EXTENSIONS => names.given_egl_extensions().unwrap_or(extensions),
        _ => return Err(egl::BAD_PARAMETER),
    }
    .to_owned())
}
