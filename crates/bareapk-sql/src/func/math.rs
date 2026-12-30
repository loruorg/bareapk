//! Functions of mathematics.

use super::Functions;
use crate::value::{Affinity, Value};

fn number(value: &Value) -> Option<f64> {
    match value.clone().apply(Affinity::Numeric) {
        Value::Int(i) => Some(i as f64),
        Value::Real(r) => Some(r),
        _ => None,
    }
}

fn log(args: &[Value]) -> Value {
    let values: Option<Vec<f64>> = args.iter().map(number).collect();
    match values.as_deref() {
        Some([x]) if *x > 0.0 => Value::from(x.log10()),
        Some([base, x]) if *x > 0.0 && *base > 0.0 && *base != 1.0 => Value::from(x.ln() / base.ln()),
        _ => Value::Null,
    }
}

pub(crate) fn register(f: &mut Functions) {
    type One = (&'static str, fn(f64) -> f64);
    let all: [One; 23] = [
        ("acos", f64::acos),
        ("acosh", f64::acosh),
        ("asin", f64::asin),
        ("asinh", f64::asinh),
        ("atan", f64::atan),
        ("atanh", f64::atanh),
        ("cos", f64::cos),
        ("cosh", f64::cosh),
        ("degrees", f64::to_degrees),
        ("exp", f64::exp),
        ("ln", f64::ln),
        ("log10", f64::log10),
        ("log2", f64::log2),
        ("radians", f64::to_radians),
        ("sin", f64::sin),
        ("sinh", f64::sinh),
        ("sqrt", f64::sqrt),
        ("tan", f64::tan),
        ("tanh", f64::tanh),
        ("ceil", f64::ceil),
        ("ceiling", f64::ceil),
        ("floor", f64::floor),
        ("trunc", f64::trunc),
    ];
    for (name, function) in all {
        let keeps_int = matches!(name, "ceil" | "ceiling" | "floor" | "trunc");
        f.scalar(name, (1, 1), move |_, a| {
            let value = a[0].clone().apply(Affinity::Numeric);
            if keeps_int && matches!(value, Value::Int(_)) {
                return Ok(value);
            }
            let is_log = matches!(name, "ln" | "log10" | "log2");
            Ok(number(&value)
                .filter(|x| !is_log || *x > 0.0)
                .map_or(Value::Null, |x| Value::from(function(x))))
        });
    }
    f.scalar("log", (1, 2), |_, a| Ok(log(a)));
    f.scalar("pi", (0, 0), |_, _| Ok(Value::Real(std::f64::consts::PI)));
    type Two = (&'static str, fn(f64, f64) -> f64);
    let all: [Two; 4] =
        [("atan2", f64::atan2), ("mod", |a, b| a % b), ("pow", f64::powf), ("power", f64::powf)];
    for (name, function) in all {
        f.scalar(name, (2, 2), move |_, a| {
            let (Some(x), Some(y)) = (number(&a[0]), number(&a[1])) else { return Ok(Value::Null) };
            Ok(Value::from(function(x, y)))
        });
    }
}
