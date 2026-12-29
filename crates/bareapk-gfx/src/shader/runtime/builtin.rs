//! Operators, constructors and built-in functions of the shader language.

use super::CompileError;
use super::ast::Ty;
use super::compile::{Compiler, Part, Value};
use super::vm::{Bin, Un};

type Res<T> = Result<T, CompileError>;

/// Functions of one number for each component.
const SIMPLE: [(&str, Un); 19] = [
    ("sin", Un::Sin),
    ("cos", Un::Cos),
    ("tan", Un::Tan),
    ("asin", Un::Asin),
    ("acos", Un::Acos),
    ("exp", Un::Exp),
    ("log", Un::Log),
    ("exp2", Un::Exp2),
    ("log2", Un::Log2),
    ("sqrt", Un::Sqrt),
    ("inversesqrt", Un::InvSqrt),
    ("abs", Un::Abs),
    ("sign", Un::Sign),
    ("floor", Un::Floor),
    ("ceil", Un::Ceil),
    ("trunc", Un::Trunc),
    ("not", Un::Not),
    ("sk_srgb_to_linear", Un::SrgbToLinear),
    ("sk_linear_to_srgb", Un::LinearToSrgb),
];

const OTHERS: [&str; 39] = [
    "atan",
    "pow",
    "mod",
    "min",
    "max",
    "clamp",
    "saturate",
    "mix",
    "step",
    "smoothstep",
    "fract",
    "radians",
    "degrees",
    "dot",
    "length",
    "distance",
    "cross",
    "normalize",
    "faceforward",
    "reflect",
    "refract",
    "lessThan",
    "lessThanEqual",
    "greaterThan",
    "greaterThanEqual",
    "equal",
    "notEqual",
    "any",
    "all",
    "matrixCompMult",
    "inverse",
    "transpose",
    "determinant",
    "unpremul",
    "premul",
    "toLinearSrgb",
    "fromLinearSrgb",
    "round",
    "outerProduct",
];

pub(super) fn is_builtin(name: &str) -> bool {
    SIMPLE.iter().any(|s| s.0 == name) || OTHERS.contains(&name)
}

const fn c(v: f32) -> Part {
    Part::Const(v)
}

impl Compiler<'_> {
    pub(super) fn coerce(&mut self, v: Value, ty: &Ty) -> Res<Value> {
        if v.ty == *ty {
            return Ok(v);
        }
        match (&v.ty, ty) {
            (Ty::Int(a), Ty::Float(b)) if a == b => Ok(Value { ty: ty.clone(), parts: v.parts }),
            _ => self.error(format!("a value of type {:?} cannot be used as {ty:?}", v.ty)),
        }
    }

    /// Makes both values the same type where the language allows that.
    pub(super) fn same_type(&mut self, a: Value, b: Value) -> Res<(Value, Value)> {
        match (&a.ty, &b.ty) {
            (x, y) if x == y => Ok((a, b)),
            (Ty::Int(x), Ty::Float(y)) if x == y => Ok((Value { ty: b.ty.clone(), ..a }, b)),
            (Ty::Float(x), Ty::Int(y)) if x == y => Ok((a.clone(), Value { ty: a.ty, ..b })),
            _ => self.error(format!("types {:?} and {:?} do not match", a.ty, b.ty)),
        }
    }

    /// Repeats a single number so that both values have the same count.
    fn spread(&mut self, a: Value, b: Value) -> Res<(Value, Value)> {
        let wide = |v: &Value, n: usize| vec![v.parts[0]; n];
        let float = |a: &Ty, b: &Ty| !(matches!(a, Ty::Int(_)) && matches!(b, Ty::Int(_)));
        let (Some(n), Some(m)) = (a.ty.width(), b.ty.width()) else { return self.same_type(a, b) };
        if n == m && a.ty == b.ty {
            return Ok((a, b));
        }
        if matches!(a.ty, Ty::Bool(_)) != matches!(b.ty, Ty::Bool(_)) {
            return self.error("numbers and truth values do not mix");
        }
        let kind = |t: &Ty, f: bool| match t {
            Ty::Int(n) if f => Ty::Float(*n),
            t => t.clone(),
        };
        if a.ty.is_scalar() {
            let ty = kind(&b.ty, float(&a.ty, &b.ty));
            return Ok((Value { parts: wide(&a, m), ty: ty.clone() }, Value { ty, ..b }));
        }
        if b.ty.is_scalar() {
            let ty = kind(&a.ty, float(&a.ty, &b.ty));
            return Ok((Value { ty: ty.clone(), ..a }, Value { parts: wide(&b, n), ty }));
        }
        self.same_type(a, b)
    }

    fn zip(&mut self, op: Bin, a: &[Part], b: &[Part]) -> Vec<Part> {
        a.iter().zip(b).map(|(a, b)| self.bin(op, *a, *b)).collect()
    }

    fn dot(&mut self, a: &[Part], b: &[Part]) -> Part {
        let mut sum = self.bin(Bin::Mul, a[0], b[0]);
        for (a, b) in a[1..].iter().zip(&b[1..]) {
            let p = self.bin(Bin::Mul, *a, *b);
            sum = self.bin(Bin::Add, p, sum);
        }
        sum
    }

    pub(super) fn binary(&mut self, op: &str, a: Value, b: Value) -> Res<Value> {
        match op {
            "&&" | "||" | "^^" => {
                if a.ty != Ty::Bool(1) || b.ty != Ty::Bool(1) {
                    return self.error(format!("'{op}' needs two bools"));
                }
                let k = match op {
                    "&&" => Bin::And,
                    "||" => Bin::Or,
                    _ => Bin::NotEqual,
                };
                Ok(Value { ty: Ty::Bool(1), parts: vec![self.bin(k, a.parts[0], b.parts[0])] })
            }
            "==" | "!=" => {
                let (a, b) = if a.ty.width().is_some() { self.spread(a, b)? } else { self.same_type(a, b)? };
                let mut all = self.bin(Bin::Equal, a.parts[0], b.parts[0]);
                for (x, y) in a.parts[1..].iter().zip(&b.parts[1..]) {
                    let e = self.bin(Bin::Equal, *x, *y);
                    all = self.bin(Bin::And, all, e);
                }
                if op == "!=" {
                    all = self.un(Un::Not, all);
                }
                Ok(Value { ty: Ty::Bool(1), parts: vec![all] })
            }
            "<" | ">" | "<=" | ">=" => {
                let (a, b) = self.same_type(a, b)?;
                if !matches!(a.ty, Ty::Int(1) | Ty::Float(1)) {
                    return self.error(format!("'{op}' needs two single numbers"));
                }
                Ok(Value { ty: Ty::Bool(1), parts: vec![self.compare(op, a.parts[0], b.parts[0])] })
            }
            "*" if matches!(a.ty, Ty::Mat(_)) || matches!(b.ty, Ty::Mat(_)) => self.multiply(a, b),
            "+" | "-" | "*" | "/" | "%" => {
                let numbers = |t: &Ty| matches!(t, Ty::Int(_) | Ty::Float(_) | Ty::Mat(_));
                if !numbers(&a.ty) || !numbers(&b.ty) {
                    return self.error(format!("'{op}' needs numbers"));
                }
                let (a, b) = self.spread(a, b)?;
                let whole = matches!(a.ty, Ty::Int(_));
                let parts = match op {
                    "+" => self.zip(Bin::Add, &a.parts, &b.parts),
                    "-" => self.zip(Bin::Sub, &a.parts, &b.parts),
                    "*" => self.zip(Bin::Mul, &a.parts, &b.parts),
                    _ => {
                        let q = self.zip(Bin::Div, &a.parts, &b.parts);
                        let q =
                            if whole { q.into_iter().map(|p| self.un(Un::Trunc, p)).collect() } else { q };
                        if op == "/" {
                            q
                        } else {
                            let back = self.zip(Bin::Mul, &q, &b.parts);
                            self.zip(Bin::Sub, &a.parts, &back)
                        }
                    }
                };
                Ok(Value { ty: a.ty, parts })
            }
            _ => self.error(format!("operator '{op}' is not known")),
        }
    }

    fn compare(&mut self, op: &str, a: Part, b: Part) -> Part {
        match op {
            "<" => self.bin(Bin::Less, a, b),
            ">" => self.bin(Bin::Less, b, a),
            "<=" => self.bin(Bin::LessEqual, a, b),
            _ => self.bin(Bin::LessEqual, b, a),
        }
    }

    /// Products with a matrix. Matrices lie in memory column by column.
    fn multiply(&mut self, a: Value, b: Value) -> Res<Value> {
        let column = |v: &Value, n: usize, k: usize| v.parts[k * n..(k + 1) * n].to_vec();
        let row = |v: &Value, n: usize, k: usize| (0..n).map(|c| v.parts[c * n + k]).collect::<Vec<_>>();
        match (&a.ty, &b.ty) {
            (Ty::Mat(n), Ty::Mat(m)) if n == m => {
                let n = *n as usize;
                let mut parts = Vec::with_capacity(n * n);
                for col in 0..n {
                    for r in 0..n {
                        parts.push(self.dot(&row(&a, n, r), &column(&b, n, col)));
                    }
                }
                Ok(Value { ty: a.ty, parts })
            }
            (Ty::Mat(n), Ty::Float(m)) if n == m => {
                let n = *n as usize;
                let parts = (0..n).map(|r| self.dot(&row(&a, n, r), &b.parts)).collect();
                Ok(Value { ty: b.ty, parts })
            }
            (Ty::Float(m), Ty::Mat(n)) if n == m => {
                let n = *n as usize;
                let parts = (0..n).map(|k| self.dot(&a.parts, &column(&b, n, k))).collect();
                Ok(Value { ty: a.ty, parts })
            }
            _ if a.ty.is_scalar() || b.ty.is_scalar() => {
                let (a, b) = self.spread(a, b)?;
                let ty = if matches!(a.ty, Ty::Mat(_)) { a.ty } else { b.ty };
                Ok(Value { parts: self.zip(Bin::Mul, &a.parts, &b.parts), ty })
            }
            _ => self.error("the sizes of matrix and vector do not match"),
        }
    }

    pub(super) fn construct(&mut self, ty: Ty, args: Vec<Value>) -> Res<Value> {
        if let Ty::Struct(_) = ty {
            let n = self.size(&ty)?;
            let parts: Vec<Part> = args.into_iter().flat_map(|v| v.parts).collect();
            if parts.len() != n {
                return self.error("wrong count of values for the struct");
            }
            return Ok(Value { ty, parts });
        }
        let Some(n) = ty.width() else { return self.error("this type has no constructor") };
        if args.is_empty() || args.iter().any(|a| a.ty.width().is_none()) {
            return self.error("wrong arguments for a constructor");
        }
        let from_float = args.iter().any(|a| matches!(a.ty, Ty::Float(_) | Ty::Mat(_)));
        let mut parts: Vec<Part> = args.iter().flat_map(|v| v.parts.iter().copied()).collect();
        if let Ty::Mat(m) = ty {
            let m = m as usize;
            if let [one] = &args[..] {
                match one.ty {
                    Ty::Mat(k) => {
                        // Another size: the common part, the rest from the identity.
                        let k = k as usize;
                        parts = (0..m * m)
                            .map(|i| {
                                let (col, row) = (i / m, i % m);
                                if col < k && row < k {
                                    one.parts[col * k + row]
                                } else {
                                    c(if col == row { 1.0 } else { 0.0 })
                                }
                            })
                            .collect();
                    }
                    _ if parts.len() == 1 => {
                        parts =
                            (0..m * m).map(|i| if i % (m + 1) == 0 { parts[0] } else { c(0.0) }).collect();
                    }
                    _ => {}
                }
            }
        } else if parts.len() == 1 {
            parts = vec![parts[0]; n];
        } else if args.len() == 1 && parts.len() > n {
            // `float3(color)` drops the rest.
            parts.truncate(n);
        }
        if parts.len() != n {
            return self.error(format!("{n} values are needed, but there are {}", parts.len()));
        }
        let parts = match ty {
            Ty::Int(_) if from_float => parts.into_iter().map(|p| self.un(Un::Trunc, p)).collect(),
            Ty::Bool(_) if args.iter().any(|a| !matches!(a.ty, Ty::Bool(_))) => {
                parts.into_iter().map(|p| self.bin(Bin::NotEqual, p, c(0.0))).collect()
            }
            _ => parts,
        };
        Ok(Value { ty, parts })
    }

    pub(super) fn builtin(&mut self, name: &str, mut args: Vec<Value>) -> Res<Value> {
        if !is_builtin(name) {
            return self.error(format!("unknown function '{name}'"));
        }
        if args.iter().any(|a| a.ty.width().is_none()) || args.is_empty() {
            return self.error(format!("wrong arguments for '{name}'"));
        }
        let keeps_int = matches!(name, "abs" | "sign" | "min" | "max" | "clamp" | "equal" | "notEqual")
            || name.starts_with("lessThan")
            || name.starts_with("greaterThan");
        if !(keeps_int && args.iter().all(|a| matches!(a.ty, Ty::Int(_)))) {
            for a in &mut args {
                if let Ty::Int(n) = a.ty {
                    a.ty = Ty::Float(n);
                }
            }
        }
        // Every argument gets the count of the widest one, except where the function wants something else.
        let mixes = !matches!(name, "any" | "all" | "refract" | "inverse" | "transpose" | "determinant");
        if mixes && args.len() > 1 {
            let widest = args.iter().max_by_key(|a| a.ty.width()).expect("not empty").clone();
            for a in &mut args {
                if a.ty != widest.ty {
                    if !a.ty.is_scalar() {
                        return self.error(format!("the arguments of '{name}' do not match"));
                    }
                    if !(name == "mix" && matches!(a.ty, Ty::Bool(_))) {
                        a.ty = widest.ty.clone();
                    }
                    a.parts = vec![a.parts[0]; widest.parts.len()];
                }
            }
        }
        let count = match name {
            "pow" | "mod" | "min" | "max" | "step" | "dot" | "distance" | "cross" | "reflect"
            | "matrixCompMult" | "equal" | "notEqual" | "outerProduct" => 2..=2,
            _ if name.starts_with("lessThan") || name.starts_with("greaterThan") => 2..=2,
            "clamp" | "mix" | "smoothstep" | "faceforward" | "refract" => 3..=3,
            "atan" => 1..=2,
            _ => 1..=1,
        };
        if !count.contains(&args.len()) {
            return self.error(format!("'{name}' with {} arguments is not known", args.len()));
        }
        if let Some((_, op)) = SIMPLE.iter().find(|s| s.0 == name) {
            let v = args.remove(0);
            return Ok(Value { parts: v.parts.iter().map(|p| self.un(*op, *p)).collect(), ty: v.ty });
        }
        let ty = args[0].ty.clone();
        let width = args[0].parts.len();
        let p: Vec<Vec<Part>> = args.into_iter().map(|a| a.parts).collect();
        let float = |v: Part| Ok(Value { ty: Ty::Float(1), parts: vec![v] });
        let each = |s: &mut Self, f: &mut dyn FnMut(&mut Self, usize) -> Part| -> Res<Value> {
            Ok(Value { ty: ty.clone(), parts: (0..width).map(|i| f(s, i)).collect() })
        };
        match name {
            "atan" if p.len() == 1 => each(self, &mut |s, i| s.un(Un::Atan, p[0][i])),
            "atan" => each(self, &mut |s, i| s.bin(Bin::Atan2, p[0][i], p[1][i])),
            "pow" => each(self, &mut |s, i| match p[1][i] {
                Part::Const(2.0) => s.bin(Bin::Mul, p[0][i], p[0][i]),
                Part::Const(3.0) => {
                    let q = s.bin(Bin::Mul, p[0][i], p[0][i]);
                    s.bin(Bin::Mul, q, p[0][i])
                }
                y => s.bin(Bin::Pow, p[0][i], y),
            }),
            "mod" => each(self, &mut |s, i| s.bin(Bin::Mod, p[0][i], p[1][i])),
            "min" => each(self, &mut |s, i| s.bin(Bin::Min, p[0][i], p[1][i])),
            "max" => each(self, &mut |s, i| s.bin(Bin::Max, p[0][i], p[1][i])),
            "clamp" => each(self, &mut |s, i| s.clamp(p[0][i], p[1][i], p[2][i])),
            "saturate" => each(self, &mut |s, i| s.clamp(p[0][i], c(0.0), c(1.0))),
            "round" => each(self, &mut |s, i| {
                let v = s.bin(Bin::Add, p[0][i], c(0.5));
                s.un(Un::Floor, v)
            }),
            "mix" => each(self, &mut |s, i| s.mix(p[0][i], p[1][i], p[2][i])),
            "step" => each(self, &mut |s, i| s.bin(Bin::LessEqual, p[0][i], p[1][i])),
            "smoothstep" => each(self, &mut |s, i| {
                let (a, b) = (s.bin(Bin::Sub, p[2][i], p[0][i]), s.bin(Bin::Sub, p[1][i], p[0][i]));
                let t = s.bin(Bin::Div, a, b);
                let t = s.clamp(t, c(0.0), c(1.0));
                let k = s.bin(Bin::Mul, t, c(2.0));
                let k = s.bin(Bin::Sub, c(3.0), k);
                let tt = s.bin(Bin::Mul, t, t);
                s.bin(Bin::Mul, tt, k)
            }),
            "fract" => each(self, &mut |s, i| {
                let f = s.un(Un::Floor, p[0][i]);
                s.bin(Bin::Sub, p[0][i], f)
            }),
            "radians" => each(self, &mut |s, i| s.bin(Bin::Mul, p[0][i], c(std::f32::consts::PI / 180.0))),
            "degrees" => each(self, &mut |s, i| s.bin(Bin::Mul, p[0][i], c(180.0 / std::f32::consts::PI))),
            "matrixCompMult" => each(self, &mut |s, i| s.bin(Bin::Mul, p[0][i], p[1][i])),
            "dot" => float(self.dot(&p[0], &p[1])),
            "length" => float(self.length(&p[0])),
            "distance" => {
                let d = self.zip(Bin::Sub, &p[0], &p[1]);
                float(self.length(&d))
            }
            "cross" if width == 3 => {
                let (a, b) = (&p[0], &p[1]);
                let mut one = |i: usize, j: usize| {
                    let (x, y) = (self.bin(Bin::Mul, a[i], b[j]), self.bin(Bin::Mul, a[j], b[i]));
                    self.bin(Bin::Sub, x, y)
                };
                Ok(Value { parts: vec![one(1, 2), one(2, 0), one(0, 1)], ty })
            }
            "normalize" => {
                let d = self.dot(&p[0], &p[0]);
                let k = self.un(Un::InvSqrt, d);
                each(self, &mut |s, i| s.bin(Bin::Mul, p[0][i], k))
            }
            "faceforward" => {
                let d = self.dot(&p[2], &p[1]);
                let front = self.bin(Bin::Less, d, c(0.0));
                each(self, &mut |s, i| {
                    let n = s.un(Un::Neg, p[0][i]);
                    s.select(front, p[0][i], n)
                })
            }
            "reflect" => {
                let d = self.dot(&p[1], &p[0]);
                let d = self.bin(Bin::Mul, d, c(2.0));
                each(self, &mut |s, i| {
                    let k = s.bin(Bin::Mul, d, p[1][i]);
                    s.bin(Bin::Sub, p[0][i], k)
                })
            }
            "refract" => {
                let eta = p[2][0];
                let d = self.dot(&p[1], &p[0]);
                let dd = self.bin(Bin::Mul, d, d);
                let k = self.bin(Bin::Sub, c(1.0), dd);
                let ee = self.bin(Bin::Mul, eta, eta);
                let k = self.bin(Bin::Mul, ee, k);
                let k = self.bin(Bin::Sub, c(1.0), k);
                let none = self.bin(Bin::Less, k, c(0.0));
                let root = self.bin(Bin::Max, k, c(0.0));
                let root = self.un(Un::Sqrt, root);
                let m = self.bin(Bin::Mul, eta, d);
                let m = self.bin(Bin::Add, m, root);
                each(self, &mut |s, i| {
                    let (a, b) = (s.bin(Bin::Mul, eta, p[0][i]), s.bin(Bin::Mul, m, p[1][i]));
                    let v = s.bin(Bin::Sub, a, b);
                    s.select(none, c(0.0), v)
                })
            }
            "any" | "all" => {
                let op = if name == "any" { Bin::Or } else { Bin::And };
                let mut v = p[0][0];
                for q in &p[0][1..] {
                    v = self.bin(op, v, *q);
                }
                Ok(Value { ty: Ty::Bool(1), parts: vec![v] })
            }
            "equal" | "notEqual" => {
                let op = if name == "equal" { Bin::Equal } else { Bin::NotEqual };
                Ok(Value { parts: self.zip(op, &p[0], &p[1]), ty: Ty::Bool(width as u8) })
            }
            "lessThan" | "lessThanEqual" | "greaterThan" | "greaterThanEqual" => {
                let op = match name {
                    "lessThan" => "<",
                    "lessThanEqual" => "<=",
                    "greaterThan" => ">",
                    _ => ">=",
                };
                let parts = (0..width).map(|i| self.compare(op, p[0][i], p[1][i])).collect();
                Ok(Value { ty: Ty::Bool(width as u8), parts })
            }
            "transpose" | "determinant" | "inverse" => {
                let Ty::Mat(n) = ty else { return self.error(format!("'{name}' needs a matrix")) };
                self.matrix_function(name, n as usize, &p[0])
            }
            "outerProduct" if width <= 4 => {
                let mut parts = Vec::new();
                for col in &p[1] {
                    for row in &p[0] {
                        parts.push(self.bin(Bin::Mul, *row, *col));
                    }
                }
                Ok(Value { ty: Ty::Mat(width as u8), parts })
            }
            "unpremul" if width == 4 => {
                let a = self.bin(Bin::Max, p[0][3], c(0.0001));
                let k = self.bin(Bin::Div, c(1.0), a);
                each(self, &mut |s, i| if i == 3 { p[0][3] } else { s.bin(Bin::Mul, p[0][i], k) })
            }
            "premul" if width == 4 => {
                each(self, &mut |s, i| if i == 3 { p[0][3] } else { s.bin(Bin::Mul, p[0][i], p[0][3]) })
            }
            "toLinearSrgb" if width == 3 => each(self, &mut |s, i| s.un(Un::SrgbToLinear, p[0][i])),
            "fromLinearSrgb" if width == 3 => each(self, &mut |s, i| s.un(Un::LinearToSrgb, p[0][i])),
            _ => self.error(format!("wrong arguments for '{name}'")),
        }
    }

    fn clamp(&mut self, v: Part, low: Part, high: Part) -> Part {
        let v = self.bin(Bin::Max, v, low);
        self.bin(Bin::Min, v, high)
    }

    fn mix(&mut self, a: Part, b: Part, t: Part) -> Part {
        let d = self.bin(Bin::Sub, b, a);
        let d = self.bin(Bin::Mul, d, t);
        self.bin(Bin::Add, d, a)
    }

    fn length(&mut self, v: &[Part]) -> Part {
        if v.len() == 1 {
            return self.un(Un::Abs, v[0]);
        }
        let d = self.dot(v, v);
        self.un(Un::Sqrt, d)
    }

    fn matrix_function(&mut self, name: &str, n: usize, m: &[Part]) -> Res<Value> {
        let at = |col: usize, row: usize| m[col * n + row];
        if name == "transpose" {
            let parts = (0..n * n).map(|i| at(i % n, i / n)).collect();
            return Ok(Value { ty: Ty::Mat(n as u8), parts });
        }
        let all: Vec<usize> = (0..n).collect();
        let det = self.determinant(&at, &all, &all);
        if name == "determinant" {
            return Ok(Value { ty: Ty::Float(1), parts: vec![det] });
        }
        let k = self.bin(Bin::Div, c(1.0), det);
        let mut parts = Vec::with_capacity(n * n);
        for col in 0..n {
            for row in 0..n {
                // The cofactor of the mirrored place.
                let cols: Vec<usize> = (0..n).filter(|i| *i != row).collect();
                let rows: Vec<usize> = (0..n).filter(|i| *i != col).collect();
                let mut v = self.determinant(&at, &cols, &rows);
                if (col + row) % 2 == 1 {
                    v = self.un(Un::Neg, v);
                }
                parts.push(self.bin(Bin::Mul, v, k));
            }
        }
        Ok(Value { ty: Ty::Mat(n as u8), parts })
    }

    fn determinant(&mut self, at: &dyn Fn(usize, usize) -> Part, cols: &[usize], rows: &[usize]) -> Part {
        if cols.len() == 1 {
            return at(cols[0], rows[0]);
        }
        let mut sum = c(0.0);
        for (i, col) in cols.iter().enumerate() {
            let rest: Vec<usize> = cols.iter().copied().filter(|k| k != col).collect();
            let minor = self.determinant(at, &rest, &rows[1..]);
            let v = self.bin(Bin::Mul, at(*col, rows[0]), minor);
            let op = if i % 2 == 0 { Bin::Add } else { Bin::Sub };
            sum = self.bin(op, sum, v);
        }
        sum
    }
}
