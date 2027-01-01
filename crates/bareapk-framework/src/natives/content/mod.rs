//! `android.content.res`: resources, assets and binary XML, over `bareapk-apk`.

mod apk_assets;
pub(crate) mod asset_manager;
pub(crate) mod assets;
mod of_phone;
mod of_screen;
mod strings;
mod theme;
mod xml;

use bareapk_apk::res::{Selected, Styled};
use bareapk_vm::{Elements, Env, Ref, Registry, Thrown};

pub(super) fn register(reg: &mut Registry) {
    apk_assets::register(reg);
    asset_manager::register(reg);
    assets::register(reg);
    strings::register(reg);
    theme::register(reg);
    xml::register(reg);
}

/// `TypedArray` has this many numbers for each value: type, data, cookie, resource, configurations, density, source.
const STYLE_LEN: usize = 7;

/// Java code counts APKs from 1. `none` stands for values that no APK has.
fn java_cookie(selected: &Selected, none: i32) -> i32 {
    selected.cookie.map_or(none, |c| c as i32 + 1)
}

/// The numbers for `TypedArray`.
fn style_words(styled: &Styled) -> [i32; STYLE_LEN] {
    let s = &styled.selected;
    [
        s.value.kind.into(),
        s.value.data as i32,
        java_cookie(s, -1),
        s.id as i32,
        s.flags as i32,
        s.config.density.into(),
        styled.source as i32,
    ]
}

/// The list of values that are set: their number, then their positions.
fn style_indices(values: &[Styled]) -> Vec<i32> {
    let set = values.iter().enumerate().filter(|(_, v)| v.is_set()).map(|(n, _)| n as i32);
    let mut out = vec![0];
    out.extend(set);
    out[0] = out.len() as i32 - 1;
    out
}

/// Writes values into the arrays of a `TypedArray`.
fn store_styles(env: &Env, values: &[Styled], out: Ref, indices: Ref) -> Result<bool, Thrown> {
    let numbers: Elements<'_, i32> = env.elements(out)?;
    if numbers.len() < values.len() * STYLE_LEN {
        return Ok(false);
    }
    for (n, value) in values.iter().enumerate() {
        numbers.write(n * STYLE_LEN, &style_words(value));
    }
    if !indices.is_null() {
        let array: Elements<'_, i32> = env.elements(indices)?;
        let set = style_indices(values);
        if array.len() < set.len() {
            return Ok(false);
        }
        array.write(0, &set);
    }
    Ok(true)
}

/// Fills a `TypedValue` and gives its cookie.
fn store_value(env: &Env, selected: &Selected, out: Ref) -> Result<i32, Thrown> {
    let cookie = java_cookie(selected, -1);
    env.set_field(out, "type", i32::from(selected.value.kind))?;
    env.set_field(out, "assetCookie", cookie)?;
    env.set_field(out, "data", selected.value.data as i32)?;
    env.set_field(out, "string", Ref::NULL)?;
    env.set_field(out, "resourceId", selected.id as i32)?;
    env.set_field(out, "changingConfigurations", selected.flags as i32)?;
    env.set_field(out, "density", i32::from(selected.config.density))?;
    Ok(cookie)
}

fn unsigned(values: Vec<i32>) -> Vec<u32> {
    values.into_iter().map(|v| v as u32).collect()
}

/// Throws what Java code expects for a file that cannot be opened.
fn io_error(env: &Env, error: &bareapk_apk::Error, name: &str) -> Thrown {
    if error.is_not_found() {
        env.throw("java/io/FileNotFoundException", name)
    } else {
        env.throw_io(&error.to_string())
    }
}
