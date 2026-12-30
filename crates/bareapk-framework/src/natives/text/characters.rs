//! `android.text.AndroidCharacter`: direction, width and mirror image of characters.

use bareapk_gfx::text::unicode::{char_at, direction, east_asian_width, mirror};
use bareapk_vm::{Env, Ref, Registry, Thrown};

use super::out_of_bounds;

/// `Character.DIRECTIONALITY_*` by the numbers of ICU.
const DIRECTIONS: [i8; 23] =
    [0, 1, 3, 4, 5, 6, 7, 10, 11, 12, 13, 14, 15, 2, 16, 17, 18, 8, 9, 21, 19, 20, 22];

/// Writes a value for each unit of a text. Both halves of a pair have that of the character.
fn fill(env: &Env, text: &[u16], out: Ref, value: impl Fn(u32) -> i8) -> Result<(), Thrown> {
    let mut all = Vec::with_capacity(text.len());
    while all.len() < text.len() {
        let (c, units) = char_at(text, all.len());
        // Half pairs count by themselves here.
        let c = if units == 1 { text[all.len()].into() } else { c };
        all.extend(std::iter::repeat_n(value(c), units));
    }
    let elements = env.elements::<i8>(out)?;
    if elements.len() < all.len() {
        return Err(out_of_bounds(env));
    }
    elements.write(0, &all);
    Ok(())
}

fn directions(env: &Env, text: Ref, out: Ref, count: i32) -> Result<(), Thrown> {
    let text = env.array_range::<u16>(text, 0, count)?.to_vec();
    fill(env, &text, out, |c| DIRECTIONS.get(usize::from(direction(c))).copied().unwrap_or(0))
}

fn widths(env: &Env, text: Ref, start: i32, count: i32, out: Ref) -> Result<(), Thrown> {
    let text = env.array_range::<u16>(text, start, count)?.to_vec();
    fill(env, &text, out, |c| east_asian_width(c) as i8)
}

/// Puts mirror images in the place of characters. Gives false if there are none.
fn mirror_all(env: &Env, text: Ref, start: i32, count: i32) -> Result<bool, Thrown> {
    let old = env.array_range::<u16>(text, start, count)?.to_vec();
    // No character beyond the first 65,536 has a mirror image.
    let new: Vec<u16> = old.iter().map(|c| u16::try_from(mirror((*c).into())).unwrap_or(*c)).collect();
    env.elements::<u16>(text)?.write(start as usize, &new);
    Ok(old != new)
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("android/text/AndroidCharacter")
        .method("getDirectionalities", "([C[BI)V", directions)
        .method("getEastAsianWidth", "(C)I", |_: &Env, c: u16| i32::from(east_asian_width(c.into())))
        .method("getEastAsianWidths", "([CII[B)V", widths)
        .method("mirror", "([CII)Z", mirror_all)
        .method("getMirror", "(C)C", |_: &Env, c: u16| u16::try_from(mirror(c.into())).unwrap_or(c));
}
