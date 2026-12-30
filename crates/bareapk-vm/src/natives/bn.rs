//! `libcore.math.NativeBN`: the arithmetic behind `BigInteger` for large numbers.

use std::sync::Mutex;

use num_bigint::{BigInt, Sign};

use crate::object::Ref;
use crate::{Env, Peer, Registry, Thrown};

type Number = Mutex<BigInt>;

fn get(n: &Peer<Number>) -> BigInt {
    n.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn put(n: &Peer<Number>, v: BigInt) {
    *n.lock().unwrap_or_else(|e| e.into_inner()) = v;
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("libcore/math/NativeBN")
        .method("BN_new", "()J", |env: &Env| Peer::new(env, Number::default()))
        .method("BN_free", "(J)V", |env: &Env, raw: i64| {
            env.free_peer(raw);
        })
        .method(
            "litEndInts2bn",
            "([IIZJ)V",
            |env: &Env, words: Ref, len: i32, negative: bool, to: Peer<Number>| {
                let words: Vec<u32> =
                    env.array_range::<i32>(words, 0, len)?.iter().map(|w| w as u32).collect();
                put(&to, BigInt::from_slice(if negative { Sign::Minus } else { Sign::Plus }, &words));
                Ok::<_, Thrown>(())
            },
        )
        .method("bn2litEndInts", "(J)[I", |env: &Env, n: Peer<Number>| {
            let words: Vec<i32> = get(&n).iter_u32_digits().map(|w| w as i32).collect();
            env.new_array_from(&words)
        })
        .method("BN_mul", "(JJJ)V", |_: &Env, r: Peer<Number>, a: Peer<Number>, b: Peer<Number>| {
            put(&r, get(&a) * get(&b))
        })
        .method(
            "BN_div",
            "(JJJJ)V",
            |env: &Env,
             q: Option<Peer<Number>>,
             r: Option<Peer<Number>>,
             a: Peer<Number>,
             b: Peer<Number>| {
                let (a, b) = (get(&a), get(&b));
                if b.sign() == Sign::NoSign {
                    return Err(env.throw("java/lang/ArithmeticException", "BigInteger divide by zero"));
                }
                // Both cut towards zero, as Java does.
                if let Some(q) = q {
                    put(&q, &a / &b);
                }
                if let Some(r) = r {
                    put(&r, &a % &b);
                }
                Ok(())
            },
        )
        .method(
            "BN_mod_exp",
            "(JJJJ)V",
            |env: &Env, r: Peer<Number>, a: Peer<Number>, p: Peer<Number>, m: Peer<Number>| {
                let (a, p, m) = (get(&a), get(&p), get(&m));
                if m.sign() == Sign::NoSign || p.sign() == Sign::Minus {
                    return Err(env.throw("java/lang/ArithmeticException", "bad modulus or exponent"));
                }
                put(&r, a.modpow(&p, &m));
                Ok(())
            },
        );
}
