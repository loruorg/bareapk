//! What apps ask for with lists of names and values, and the texts of the display.

use super::Done;
use super::constants as egl;

/// What an app wants from a context.
pub(crate) struct ContextWish {
    /// The first number of the version.
    pub client_version: i32,
    pub debug: bool,
    pub robust: bool,
    /// What the app wants to hear when the card starts again.
    pub reset: i32,
}

impl ContextWish {
    pub fn new(attributes: &[(i32, i32)]) -> Done<Self> {
        let (mut major, mut minor) = (1, 0);
        let mut wish =
            Self { client_version: 1, debug: false, robust: false, reset: egl::NO_RESET_NOTIFICATION };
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
                egl::CONTEXT_PRIORITY_LEVEL_IMG
                | egl::CONTEXT_OPENGL_NO_ERROR_KHR
                | egl::CONTEXT_OPENGL_FORWARD_COMPATIBLE
                | egl::PROTECTED_CONTENT_EXT => {}
                _ => return Err(egl::BAD_ATTRIBUTE),
            }
        }
        if !matches!((major, minor), (1, 0 | 1) | (2, 0) | (3, 0..=2)) {
            return Err(egl::BAD_MATCH);
        }
        Ok(Self { client_version: major, ..wish })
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

/// `eglQueryString`. `check` says whether the display has started.
pub(crate) fn text(
    display: u64,
    what: i32,
    extensions: &'static str,
    check: impl FnOnce() -> Done<()>,
) -> Done<&'static str> {
    // Without a display, only the extensions of the client can be asked for.
    if display == 0 && what == egl::EXTENSIONS {
        return Ok(
            "EGL_EXT_client_extensions EGL_KHR_platform_android EGL_KHR_client_get_all_proc_addresses",
        );
    }
    check()?;
    Ok(match what {
        egl::VENDOR => "BareAPK",
        egl::VERSION => "1.5 BareAPK",
        egl::CLIENT_APIS => "OpenGL_ES",
        egl::EXTENSIONS => extensions,
        _ => return Err(egl::BAD_PARAMETER),
    })
}
