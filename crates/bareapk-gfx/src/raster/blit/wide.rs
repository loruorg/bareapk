//! The loops of [`super`] with the instructions of WebAssembly, four pixels at a time. The compiler finds only a part of them.
//! Each function does the whole blocks of its rows, up to the end of the shortest one, and gives back what is left.

use std::arch::wasm32::{
    i8x16_shuffle, u8x16_add_sat, u8x16_narrow_i16x8, u8x16_splat, u16x8_add, u16x8_extmul_high_u8x16,
    u16x8_extmul_low_u8x16, u16x8_shr, u16x8_splat, u32x4_splat, v128, v128_load, v128_load32_zero, v128_not,
    v128_store,
};

use super::Px;

const BLOCK: usize = 4;
type Block = [Px; BLOCK];

fn load(block: &Block) -> v128 {
    // SAFETY: four pixels have the size of the register.
    unsafe { v128_load(block.as_ptr().cast()) }
}

fn store(block: &mut Block, v: v128) {
    // SAFETY: as above.
    unsafe { v128_store(block.as_mut_ptr().cast(), v) };
}

/// One byte of a mask for all channels of its pixel.
fn load_mask(mask: &[u8; BLOCK]) -> v128 {
    // SAFETY: it reads the four bytes.
    let m = unsafe { v128_load32_zero(mask.as_ptr().cast()) };
    i8x16_shuffle::<0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3>(m, m)
}

/// Sums of products of bytes, divided by 255 and rounded.
fn div255(low: v128, high: v128) -> v128 {
    let part = |v: v128| {
        let t = u16x8_add(v, u16x8_splat(128));
        u16x8_shr(u16x8_add(t, u16x8_shr(t, 8)), 8)
    };
    u8x16_narrow_i16x8(part(low), part(high))
}

fn scaled(a: v128, k: v128) -> v128 {
    div255(u16x8_extmul_low_u8x16(a, k), u16x8_extmul_high_u8x16(a, k))
}

fn over(s: v128, d: v128) -> v128 {
    let alpha = i8x16_shuffle::<3, 3, 3, 3, 7, 7, 7, 7, 11, 11, 11, 11, 15, 15, 15, 15>(s, s);
    u8x16_add_sat(s, scaled(d, v128_not(alpha)))
}

fn mix(s: v128, d: v128, k: v128) -> v128 {
    let rest = v128_not(k);
    div255(
        u16x8_add(u16x8_extmul_low_u8x16(s, k), u16x8_extmul_low_u8x16(d, rest)),
        u16x8_add(u16x8_extmul_high_u8x16(s, k), u16x8_extmul_high_u8x16(d, rest)),
    )
}

fn color(c: Px) -> v128 {
    u32x4_splat(u32::from_le_bytes(c))
}

pub fn over_color(dst: &mut [Px], c: Px) -> &mut [Px] {
    let c = color(c);
    let (blocks, rest) = dst.as_chunks_mut();
    blocks.iter_mut().for_each(|d| store(d, over(c, load(d))));
    rest
}

/// `f` gets a color, the target and the mask.
#[inline(always)]
fn color_mask<'a, 'b>(
    dst: &'a mut [Px],
    c: Px,
    mask: &'b [u8],
    f: impl Fn(v128, v128, v128) -> v128,
) -> (&'a mut [Px], &'b [u8]) {
    let c = color(c);
    let len = dst.len().min(mask.len());
    let ((blocks, rest), (masks, rest_mask)) = (dst[..len].as_chunks_mut(), mask[..len].as_chunks());
    blocks.iter_mut().zip(masks).for_each(|(d, m)| store(d, f(c, load(d), load_mask(m))));
    (rest, rest_mask)
}

pub fn over_color_mask<'a, 'b>(dst: &'a mut [Px], c: Px, mask: &'b [u8]) -> (&'a mut [Px], &'b [u8]) {
    color_mask(dst, c, mask, |c, d, m| over(scaled(c, m), d))
}

pub fn mix_color_mask<'a, 'b>(dst: &'a mut [Px], c: Px, mask: &'b [u8]) -> (&'a mut [Px], &'b [u8]) {
    color_mask(dst, c, mask, mix)
}

/// `f` gets the source and the target.
#[inline(always)]
fn rows<'a, 'b>(
    dst: &'a mut [Px],
    src: &'b [Px],
    f: impl Fn(v128, v128) -> v128,
) -> (&'a mut [Px], &'b [Px]) {
    let len = dst.len().min(src.len());
    let ((blocks, rest), (sources, rest_source)) = (dst[..len].as_chunks_mut(), src[..len].as_chunks());
    blocks.iter_mut().zip(sources).for_each(|(d, s)| store(d, f(load(s), load(d))));
    (rest, rest_source)
}

pub fn over_row<'a, 'b>(dst: &'a mut [Px], src: &'b [Px]) -> (&'a mut [Px], &'b [Px]) {
    rows(dst, src, over)
}

pub fn over_row_alpha<'a, 'b>(dst: &'a mut [Px], src: &'b [Px], k: u8) -> (&'a mut [Px], &'b [Px]) {
    let k = u8x16_splat(k);
    rows(dst, src, |s, d| over(scaled(s, k), d))
}

pub fn mix_row_alpha<'a, 'b>(dst: &'a mut [Px], src: &'b [Px], k: u8) -> (&'a mut [Px], &'b [Px]) {
    let k = u8x16_splat(k);
    rows(dst, src, |s, d| mix(s, d, k))
}

/// What is left of a target, a source and a mask.
type Rest<'a, 'b> = (&'a mut [Px], &'b [Px], &'b [u8]);

/// `f` gets the source, the target and the mask.
#[inline(always)]
fn rows_mask<'a, 'b>(
    dst: &'a mut [Px],
    src: &'b [Px],
    mask: &'b [u8],
    f: impl Fn(v128, v128, v128) -> v128,
) -> Rest<'a, 'b> {
    let len = dst.len().min(src.len()).min(mask.len());
    let (blocks, rest) = dst[..len].as_chunks_mut();
    let ((sources, rest_source), (masks, rest_mask)) = (src[..len].as_chunks(), mask[..len].as_chunks());
    for ((d, s), m) in blocks.iter_mut().zip(sources).zip(masks) {
        store(d, f(load(s), load(d), load_mask(m)));
    }
    (rest, rest_source, rest_mask)
}

pub fn over_row_mask<'a, 'b>(dst: &'a mut [Px], src: &'b [Px], mask: &'b [u8]) -> Rest<'a, 'b> {
    rows_mask(dst, src, mask, |s, d, m| over(scaled(s, m), d))
}

pub fn mix_row_mask<'a, 'b>(dst: &'a mut [Px], src: &'b [Px], mask: &'b [u8]) -> Rest<'a, 'b> {
    rows_mask(dst, src, mask, mix)
}

pub fn scale_row(row: &mut [Px], k: u8) -> &mut [Px] {
    let k = u8x16_splat(k);
    let (blocks, rest) = row.as_chunks_mut();
    blocks.iter_mut().for_each(|p| store(p, scaled(load(p), k)));
    rest
}
