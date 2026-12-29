//! AES, SHA-1 and SHA-256.

use super::super::cpu::Cpu;
use super::super::inst::Crypto;

/// Multiplication by x in the field of AES.
const fn double(a: u8) -> u8 {
    a << 1 ^ if a & 0x80 != 0 { 0x1b } else { 0 }
}

const fn times(a: u8, b: u8) -> u8 {
    let (mut a, mut b, mut r) = (a, b, 0);
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        a = double(a);
        b >>= 1;
    }
    r
}

/// The substitution box and its inverse, computed from their definition.
const fn boxes() -> ([u8; 256], [u8; 256]) {
    let (mut forward, mut back) = ([0u8; 256], [0u8; 256]);
    let mut i = 0;
    while i < 256 {
        // The inverse in the field is the 254th power.
        let x = i as u8;
        let mut inverse = 1;
        let mut k = 0;
        while k < 254 {
            inverse = times(inverse, x);
            k += 1;
        }
        let v = inverse;
        let s = v ^ v.rotate_left(1) ^ v.rotate_left(2) ^ v.rotate_left(3) ^ v.rotate_left(4) ^ 0x63;
        forward[i] = s;
        back[s as usize] = x;
        i += 1;
    }
    (forward, back)
}

static BOXES: ([u8; 256], [u8; 256]) = boxes();

fn mix(v: u128, factors: [u8; 4]) -> u128 {
    let b = v.to_le_bytes();
    let mut r = [0; 16];
    for (i, out) in r.iter_mut().enumerate() {
        let column = i & !3;
        *out = (0..4).fold(0, |s, k| s ^ times(b[column + (i + k) % 4], factors[k]));
    }
    u128::from_le_bytes(r)
}

fn words(v: u128) -> [u32; 4] {
    [v as u32, (v >> 32) as u32, (v >> 64) as u32, (v >> 96) as u32]
}

fn join(w: [u32; 4]) -> u128 {
    w[0] as u128 | (w[1] as u128) << 32 | (w[2] as u128) << 64 | (w[3] as u128) << 96
}

fn sha1(v: u128, mut e: u32, w: u128, f: impl Fn(u32, u32, u32) -> u32) -> u128 {
    let [mut a, mut b, mut c, mut d] = words(v);
    for k in words(w) {
        let t = a.rotate_left(5).wrapping_add(f(b, c, d)).wrapping_add(e).wrapping_add(k);
        (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
    }
    join([a, b, c, d])
}

/// Four rounds. Returns the two halves of the state.
fn sha256(x: u128, y: u128, w: u128) -> (u128, u128) {
    let ([mut a, mut b, mut c, mut d], [mut e, mut f, mut g, mut h]) = (words(x), words(y));
    for k in words(w) {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let t1 = h.wrapping_add(s1).wrapping_add(g ^ e & (f ^ g)).wrapping_add(k);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let t2 = s0.wrapping_add(a & b | c & (a | b));
        (h, g, f, e, d, c, b, a) = (g, f, e, d.wrapping_add(t1), c, b, a, t1.wrapping_add(t2));
    }
    (join([a, b, c, d]), join([e, f, g, h]))
}

pub fn execute(cpu: &mut Cpu, op: Crypto, rd: u8, rn: u8, rm: u8) {
    let (d, n, m) = (cpu.v[rd as usize], cpu.v[rn as usize], cpu.v[rm as usize]);
    cpu.v[rd as usize] = match op {
        Crypto::Aese | Crypto::Aesd => {
            let b = (d ^ n).to_le_bytes();
            let mut r = [0; 16];
            for (i, out) in r.iter_mut().enumerate() {
                // Row `i % 4` moves by as many columns, to the left or back.
                *out = if op == Crypto::Aese {
                    BOXES.0[b[(i + 4 * (i % 4)) % 16] as usize]
                } else {
                    BOXES.1[b[(i + 16 - 4 * (i % 4)) % 16] as usize]
                };
            }
            u128::from_le_bytes(r)
        }
        Crypto::Aesmc => mix(n, [2, 3, 1, 1]),
        Crypto::Aesimc => mix(n, [14, 11, 13, 9]),
        Crypto::Sha1h => (n as u32).rotate_left(30) as u128,
        Crypto::Sha1c => sha1(d, n as u32, m, |b, c, d| d ^ b & (c ^ d)),
        Crypto::Sha1p => sha1(d, n as u32, m, |b, c, d| b ^ c ^ d),
        Crypto::Sha1m => sha1(d, n as u32, m, |b, c, d| b & c | d & (b | c)),
        Crypto::Sha1su0 => (d >> 64 | n << 64) ^ d ^ m,
        Crypto::Sha1su1 => {
            let [a, b, c, e] = words(d ^ n >> 32);
            let (a, b, c) = (a.rotate_left(1), b.rotate_left(1), c.rotate_left(1));
            join([a, b, c, e.rotate_left(1) ^ a.rotate_left(1)])
        }
        Crypto::Sha256h => sha256(d, n, m).0,
        Crypto::Sha256h2 => sha256(n, d, m).1,
        Crypto::Sha256su0 => {
            let (a, b) = (words(d), words(n));
            let s = |x: u32| x.rotate_right(7) ^ x.rotate_right(18) ^ x >> 3;
            join([
                a[0].wrapping_add(s(a[1])),
                a[1].wrapping_add(s(a[2])),
                a[2].wrapping_add(s(a[3])),
                a[3].wrapping_add(s(b[0])),
            ])
        }
        Crypto::Sha256su1 => {
            let (a, b, c) = (words(d), words(n), words(m));
            let s = |x: u32| x.rotate_right(17) ^ x.rotate_right(19) ^ x >> 10;
            let r0 = a[0].wrapping_add(s(c[2])).wrapping_add(b[1]);
            let r1 = a[1].wrapping_add(s(c[3])).wrapping_add(b[2]);
            let r2 = a[2].wrapping_add(s(r0)).wrapping_add(b[3]);
            join([r0, r1, r2, a[3].wrapping_add(s(r1)).wrapping_add(c[0])])
        }
    };
}
