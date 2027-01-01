//! `#define`, `#if`, `#version` and the other lines that start with `#`.

use std::collections::VecDeque;
use std::sync::Arc;

use super::names::Names;
use super::token::{self, Kind, Token};
use super::{Failure, Stage};

/// Extensions that a shader can ask for.
pub const EXTENSIONS: [&str; 35] = [
    "GL_OES_standard_derivatives",
    "GL_OES_EGL_image_external",
    "GL_OES_EGL_image_external_essl3",
    "GL_OES_texture_3D",
    "GL_OES_texture_storage_multisample_2d_array",
    "GL_OES_shader_multisample_interpolation",
    "GL_OES_sample_variables",
    "GL_OES_shader_image_atomic",
    "GL_OES_shader_io_blocks",
    "GL_OES_texture_buffer",
    "GL_OES_texture_cube_map_array",
    "GL_OES_gpu_shader5",
    "GL_EXT_shader_texture_lod",
    "GL_EXT_frag_depth",
    "GL_EXT_draw_buffers",
    "GL_EXT_shadow_samplers",
    "GL_EXT_shader_io_blocks",
    "GL_EXT_texture_buffer",
    "GL_EXT_texture_cube_map_array",
    "GL_EXT_texture_shadow_lod",
    "GL_EXT_gpu_shader5",
    "GL_EXT_separate_shader_objects",
    "GL_EXT_shader_non_constant_global_initializers",
    "GL_ANDROID_extension_pack_es31a",
    "GL_EXT_geometry_shader",
    "GL_EXT_geometry_point_size",
    "GL_EXT_tessellation_shader",
    "GL_EXT_tessellation_point_size",
    "GL_OES_geometry_shader",
    "GL_OES_geometry_point_size",
    "GL_OES_tessellation_shader",
    "GL_OES_tessellation_point_size",
    "GL_KHR_blend_equation_advanced",
    "GL_EXT_primitive_bounding_box",
    "GL_OES_primitive_bounding_box",
];

#[derive(Clone)]
struct Macro {
    /// None for a macro without brackets.
    parameters: Option<Vec<Arc<str>>>,
    body: Vec<Token>,
}

/// What the text says about itself, and its tokens.
pub struct Processed {
    pub version: u32,
    pub tokens: Vec<Token>,
    pub extensions: Vec<&'static str>,
    pub warnings: Vec<Failure>,
}

struct Processor {
    version: u32,
    /// Without those that say that an extension exists, see [`has_extension`].
    macros: Names<Arc<str>, Macro>,
    extensions: Vec<&'static str>,
    /// Those that exist.
    known: Vec<&'static str>,
    warnings: Vec<Failure>,
    /// What `#line` has changed: added to the line of a token, and the number of the text.
    line_shift: i64,
    source: i32,
}

/// One `#if` that is open.
struct Branch {
    line: u32,
    /// This part is read.
    active: bool,
    /// An earlier part was read, or the whole `#if` lies in a part that is not.
    done: bool,
    /// `#else` came.
    last: bool,
}

pub fn process(text: &str, stage: Stage) -> Result<Processed, Failure> {
    process_with(text, stage, &[])
}

/// The same with more extensions than the usual ones.
pub fn process_with(text: &str, stage: Stage, more: &[&'static str]) -> Result<Processed, Failure> {
    let lines = token::lines(text)?;
    let mut p = Processor {
        version: 100,
        macros: Names::default(),
        extensions: Vec::new(),
        known: EXTENSIONS.iter().chain(more).copied().collect(),
        warnings: Vec::new(),
        line_shift: 0,
        source: 0,
    };
    let mut lines: VecDeque<_> = lines.into_iter().filter(|(_, tokens)| !tokens.is_empty()).collect();
    if let Some((line, tokens)) = lines.front()
        && tokens[0].is("#")
        && tokens.get(1).and_then(Token::name).is_some_and(|n| &**n == "version")
    {
        p.version = read_version(*line, &tokens[2..])?;
        lines.pop_front();
    }
    p.define_own(stage);
    let tokens = p.run(lines)?;
    Ok(Processed { version: p.version, tokens, extensions: p.extensions, warnings: p.warnings })
}

fn read_version(line: u32, tokens: &[Token]) -> Result<u32, Failure> {
    let kinds: Vec<_> = tokens.iter().map(|t| &t.kind).collect();
    match kinds[..] {
        [Kind::Int(100)] => Ok(100),
        [Kind::Int(v @ (300 | 310 | 320)), Kind::Name(es)] if &**es == "es" => Ok(*v as u32),
        _ => Err(Failure::new(line, "unknown #version. It is 100, 300 es, 310 es or 320 es")),
    }
}

impl Processor {
    fn define_own(&mut self, stage: Stage) {
        let mut one = |name: &str, value: i32| {
            let body = vec![Token::new(Kind::Int(value), 0)];
            self.macros.insert(name.into(), Macro { parameters: None, body });
        };
        one("GL_ES", 1);
        one("__VERSION__", self.version as i32);
        // Every version tells a fragment shader that `highp` works.
        if stage == Stage::Fragment || self.version >= 300 {
            one("GL_FRAGMENT_PRECISION_HIGH", 1);
        }
    }

    fn run(&mut self, mut lines: VecDeque<(u32, Vec<Token>)>) -> Result<Vec<Token>, Failure> {
        let (mut out, mut branches) = (Vec::new(), Vec::<Branch>::new());
        while let Some((line, tokens)) = lines.pop_front() {
            let active = branches.last().is_none_or(|b| b.active);
            if tokens[0].is("#") {
                self.directive(line, &tokens[1..], &mut branches, active, !out.is_empty())?;
            } else if active {
                let mut tokens = tokens;
                // The arguments of a macro can continue on the next lines.
                while self.lacks_bracket(&tokens) {
                    let Some((_, more)) = lines.pop_front_if(|(_, more)| !more[0].is("#")) else { break };
                    tokens.extend(more);
                }
                let shift = self.line_shift;
                let expanded = self.expand(tokens)?;
                out.extend(expanded.into_iter().map(|mut t| {
                    t.line = (i64::from(t.line) + shift).max(0) as u32;
                    t
                }));
            }
        }
        match branches.last() {
            Some(open) => Err(Failure::new(open.line, "#if has no #endif")),
            None => Ok(out),
        }
    }

    /// Whether the line ends inside the arguments of a macro.
    fn lacks_bracket(&self, tokens: &[Token]) -> bool {
        let mut at = 0;
        while at < tokens.len() {
            let takes = |n: &Arc<str>| self.macros.get(n).is_some_and(|m| m.parameters.is_some());
            if tokens[at].name().is_some_and(takes) {
                let Some(next) = tokens.get(at + 1) else { return true };
                if next.is("(") {
                    let mut depth = 0;
                    let end = tokens[at + 1..].iter().position(|t| {
                        depth += i32::from(t.is("(")) - i32::from(t.is(")"));
                        depth == 0
                    });
                    match end {
                        // The arguments can have such calls, too.
                        Some(_) => {}
                        None => return true,
                    }
                }
            }
            at += 1;
        }
        false
    }

    fn directive(
        &mut self,
        line: u32,
        tokens: &[Token],
        branches: &mut Vec<Branch>,
        active: bool,
        text_before: bool,
    ) -> Result<(), Failure> {
        let fail = |text: &str| Err(Failure::new(line, text));
        let Some((first, rest)) = tokens.split_first() else { return Ok(()) };
        let Some(name) = first.name() else {
            return if active { fail("a line starts with # and no word") } else { Ok(()) };
        };
        match &**name {
            "ifdef" | "ifndef" => {
                let yes = match rest {
                    [one] if one.name().is_some() => {
                        let known = one.name().is_some_and(|n| self.is_defined(n));
                        known == (&**name == "ifdef")
                    }
                    _ if !active => false,
                    _ => return fail("#ifdef needs one name"),
                };
                branches.push(Branch { line, active: active && yes, done: !active || yes, last: false });
            }
            "if" => {
                let yes = active && self.condition(line, rest)?;
                branches.push(Branch { line, active: yes, done: !active || yes, last: false });
            }
            "elif" => {
                let Some(open) = branches.last_mut() else { return fail("#elif without #if") };
                if open.last {
                    return fail("#elif after #else");
                }
                let yes = !open.done && self.condition(line, rest)?;
                (open.active, open.done) = (yes, open.done || yes);
            }
            "else" => {
                let Some(open) = branches.last_mut() else { return fail("#else without #if") };
                if open.last {
                    return fail("#else comes twice");
                }
                if !rest.is_empty() {
                    return fail("there is text after #else");
                }
                (open.active, open.done, open.last) = (!open.done, true, true);
            }
            "endif" => {
                if branches.pop().is_none() {
                    return fail("#endif without #if");
                }
                if !rest.is_empty() {
                    return fail("there is text after #endif");
                }
            }
            _ if !active => {}
            "define" => self.define(line, rest)?,
            "undef" => match rest {
                [one] if one.name().is_some() => {
                    let name = one.name().map_or("", |n| n);
                    if is_reserved(name) {
                        return fail("this macro cannot be removed");
                    }
                    self.macros.remove(name);
                }
                _ => return fail("#undef needs one name"),
            },
            "error" => {
                let words: Vec<_> = rest.iter().map(|t| t.kind.to_string().replace('\'', "")).collect();
                return fail(&format!("#error {}", words.join(" ")));
            }
            "pragma" => {}
            "extension" => self.extension(line, rest, text_before)?,
            "version" => return fail("#version must be the first line"),
            "line" => self.set_line(line, rest)?,
            other => return fail(&format!("unknown word after #: {other}")),
        }
        Ok(())
    }

    fn is_defined(&self, name: &str) -> bool {
        self.macros.contains_key(name)
            || matches!(name, "__LINE__" | "__FILE__")
            || has_extension(name, &self.known)
    }

    fn set_line(&mut self, line: u32, rest: &[Token]) -> Result<(), Failure> {
        let values: Vec<_> = self.expand(rest.to_vec())?.into_iter().map(|t| t.kind).collect();
        let to = match values[..] {
            [Kind::Int(to)] => to,
            [Kind::Int(to), Kind::Int(source)] => {
                self.source = source;
                to
            }
            _ => return Err(Failure::new(line, "#line needs one or two numbers")),
        };
        // Version 1.00 names the line of the directive, later ones the line after it.
        let next = i64::from(to) + i64::from(self.version < 300);
        self.line_shift = next - i64::from(line) - 1;
        Ok(())
    }

    fn extension(&mut self, line: u32, rest: &[Token], text_before: bool) -> Result<(), Failure> {
        let fail = |text: String| Err(Failure::new(line, text));
        let [name, colon, how] = rest else {
            return fail("#extension needs a name, a colon and a behavior".into());
        };
        let (Some(name), true, Some(how)) = (name.name(), colon.is(":"), how.name()) else {
            return fail("#extension needs a name, a colon and a behavior".into());
        };
        if text_before && self.version >= 300 {
            return fail("#extension must come before all other text".into());
        }
        if !matches!(&**how, "require" | "enable" | "warn" | "disable") {
            return fail(format!("unknown behavior of an extension: {how}"));
        }
        if &**name == "all" {
            return match &**how {
                "require" | "enable" => fail("not every extension exists".into()),
                "disable" => {
                    self.extensions.clear();
                    Ok(())
                }
                _ => {
                    self.extensions = self.known.clone();
                    Ok(())
                }
            };
        }
        match self.known.iter().find(|e| **e == &**name).copied() {
            Some(known) if &**how == "disable" => self.extensions.retain(|e| *e != known),
            Some(known) => self.extensions.push(known),
            None if &**how == "require" => {
                return fail(format!("the extension {name} does not exist here"));
            }
            None => {
                self.warnings.push(Failure::new(line, format!("the extension {name} does not exist here")));
            }
        }
        Ok(())
    }

    fn define(&mut self, line: u32, rest: &[Token]) -> Result<(), Failure> {
        let fail = |text: String| Err(Failure::new(line, text));
        let Some((name, rest)) = rest.split_first().and_then(|(n, r)| Some((n.name()?, r))) else {
            return fail("#define needs a name".into());
        };
        if is_reserved(name) {
            return fail(format!("the name {name} is reserved"));
        }
        let (parameters, body) = match rest.first() {
            Some(open) if open.is("(") && !open.spaced => {
                let Some(end) = rest.iter().position(|t| t.is(")")) else {
                    return fail("the parameters of a macro have no end".into());
                };
                let mut names: Vec<Arc<str>> = Vec::new();
                for (i, t) in rest[1..end].iter().enumerate() {
                    match t.name() {
                        Some(n) if i % 2 == 0 && !names.contains(n) => names.push(n.clone()),
                        None if i % 2 == 1 && t.is(",") => {}
                        _ => return fail("the parameters of a macro are names with commas".into()),
                    }
                }
                if end > 1 && end % 2 == 1 {
                    return fail("the parameters of a macro end with a comma".into());
                }
                (Some(names), &rest[end + 1..])
            }
            _ => (None, rest),
        };
        let new = Macro { parameters, body: body.to_vec() };
        if let Some(old) = self.macros.get(name) {
            let same = old.parameters == new.parameters
                && old.body.len() == new.body.len()
                && old.body.iter().zip(&new.body).all(|(a, b)| a.kind == b.kind)
                && old.body.iter().zip(&new.body).skip(1).all(|(a, b)| a.spaced == b.spaced);
            if !same {
                return fail(format!("the macro {name} has another meaning already"));
            }
        }
        self.macros.insert(name.clone(), new);
        Ok(())
    }

    /// Puts the text of macros in the place of their names.
    fn expand(&self, tokens: Vec<Token>) -> Result<Vec<Token>, Failure> {
        // Most lines have none.
        if !tokens.iter().filter_map(Token::name).any(|n| self.is_defined(n)) {
            return Ok(tokens);
        }
        self.expand_for(tokens, false)
    }

    /// In a condition the name behind `defined` stays as it is, also when `defined` comes out of a macro.
    fn expand_for(&self, tokens: Vec<Token>, condition: bool) -> Result<Vec<Token>, Failure> {
        let mut waiting: VecDeque<Token> = tokens.into();
        let mut out = Vec::new();
        let mut steps = 0;
        while let Some(token) = waiting.pop_front() {
            steps += 1;
            if steps > 1 << 20 {
                return Err(Failure::new(token.line, "macros make too much text"));
            }
            let Some(name) = token.name().cloned() else {
                out.push(token);
                continue;
            };

            if condition && &*name == "defined" {
                let len = if waiting.front().is_some_and(|t| t.is("(")) { 3 } else { 1 };
                out.push(token);
                out.extend(waiting.drain(..len.min(waiting.len())));
                continue;
            }
            let number = match &*name {
                "__LINE__" => Some((i64::from(token.line) + self.line_shift) as i32),
                "__FILE__" => Some(self.source),
                name if has_extension(name, &self.known) => Some(1),
                _ => None,
            };
            if let Some(v) = number {
                out.push(Token { kind: Kind::Int(v), ..token });
                continue;
            }
            let found = self.macros.get(&name).filter(|_| !token.hidden.contains(&name));
            let Some(known) = found else {
                out.push(token);
                continue;
            };
            let body = match &known.parameters {
                None => known.body.clone(),
                Some(parameters) => {
                    if !waiting.front().is_some_and(|t| t.is("(")) {
                        out.push(token);
                        continue;
                    }
                    let arguments = take_arguments(&mut waiting, token.line)?;
                    let empty = parameters.is_empty() && arguments.len() == 1 && arguments[0].is_empty();
                    if arguments.len() != parameters.len() && !empty {
                        let text = format!("the macro {name} got a wrong number of arguments");
                        return Err(Failure::new(token.line, text));
                    }
                    self.replace(known, parameters, arguments)?
                }
            };
            for mut t in body.into_iter().rev() {
                t.line = token.line;
                t.hidden.extend(token.hidden.iter().cloned());
                t.hidden.push(name.clone());
                waiting.push_front(t);
            }
        }
        Ok(out)
    }

    fn replace(
        &self,
        known: &Macro,
        parameters: &[Arc<str>],
        arguments: Vec<Vec<Token>>,
    ) -> Result<Vec<Token>, Failure> {
        let arguments: Vec<_> = arguments.into_iter().map(|a| self.expand(a)).collect::<Result<_, _>>()?;
        let mut out = Vec::new();
        for t in &known.body {
            match t.name().and_then(|n| parameters.iter().position(|p| p == n)) {
                Some(i) => out.extend(arguments[i].iter().cloned()),
                None => out.push(t.clone()),
            }
        }
        Ok(out)
    }

    fn condition(&self, line: u32, tokens: &[Token]) -> Result<bool, Failure> {
        let tokens = self.expand_for(tokens.to_vec(), true)?;
        let (mut plain, mut at) = (Vec::new(), 0);
        while at < tokens.len() {
            if tokens[at].name().is_some_and(|n| &**n == "defined") {
                let (name, len) = match &tokens[at + 1..] {
                    [open, name, close, ..] if open.is("(") && close.is(")") => (name, 4),
                    [name, ..] => (name, 2),
                    [] => return Err(Failure::new(line, "defined needs a name")),
                };
                let name = name.name().ok_or_else(|| Failure::new(line, "defined needs a name"))?;
                plain.push(Token::new(Kind::Int(self.is_defined(name).into()), line));
                at += len;
            } else {
                plain.push(tokens[at].clone());
                at += 1;
            }
        }
        let mut c = Condition { tokens: &plain, at: 0, line, skip: 0 };
        let value = c.binary(0)?;
        if c.at < plain.len() {
            return Err(c.fail("there is text after the condition"));
        }
        Ok(value != 0)
    }
}

/// Whether the name is a macro with the value 1, which says that the extension exists.
fn has_extension(name: &str, known: &[&'static str]) -> bool {
    name.starts_with("GL_") && known.contains(&name)
}

fn is_reserved(name: &str) -> bool {
    name.starts_with("GL_") || matches!(name, "__LINE__" | "__FILE__" | "__VERSION__")
}

fn take_arguments(waiting: &mut VecDeque<Token>, line: u32) -> Result<Vec<Vec<Token>>, Failure> {
    waiting.pop_front();
    let (mut out, mut depth) = (vec![Vec::new()], 0);
    while let Some(t) = waiting.pop_front() {
        if t.is(")") && depth == 0 {
            return Ok(out);
        }
        if t.is(",") && depth == 0 {
            out.push(Vec::new());
            continue;
        }
        depth += i32::from(t.is("(")) - i32::from(t.is(")"));
        if let Some(last) = out.last_mut() {
            last.push(t);
        }
    }
    Err(Failure::new(line, "the arguments of a macro have no end"))
}

/// The expression after `#if`.
struct Condition<'a> {
    tokens: &'a [Token],
    at: usize,
    line: u32,
    /// Inside the part of `&&` or `||` that does not count. Unknown names are no error there.
    skip: u32,
}

/// Operators with their strength.
const LEVELS: [&[&str]; 10] = [
    &["||"],
    &["&&"],
    &["|"],
    &["^"],
    &["&"],
    &["==", "!="],
    &["<", ">", "<=", ">="],
    &["<<", ">>"],
    &["+", "-"],
    &["*", "/", "%"],
];

impl Condition<'_> {
    fn fail(&self, text: &str) -> Failure {
        Failure::new(self.line, text)
    }

    fn binary(&mut self, level: usize) -> Result<i32, Failure> {
        let Some(own) = LEVELS.get(level) else { return self.unary() };
        let mut left = self.binary(level + 1)?;
        while let Some(op) = self.tokens.get(self.at).and_then(|t| own.iter().find(|op| t.is(op))) {
            self.at += 1;
            let skip = matches!((*op, left != 0), ("||", true) | ("&&", false));
            self.skip += u32::from(skip);
            let right = self.binary(level + 1)?;
            self.skip -= u32::from(skip);
            left = match *op {
                "||" => (left != 0 || right != 0).into(),
                "&&" => (left != 0 && right != 0).into(),
                "|" => left | right,
                "^" => left ^ right,
                "&" => left & right,
                "==" => (left == right).into(),
                "!=" => (left != right).into(),
                "<" => (left < right).into(),
                ">" => (left > right).into(),
                "<=" => (left <= right).into(),
                ">=" => (left >= right).into(),
                "<<" => left.wrapping_shl(right as u32),
                ">>" => left.wrapping_shr(right as u32),
                "+" => left.wrapping_add(right),
                "-" => left.wrapping_sub(right),
                "*" => left.wrapping_mul(right),
                _ if right == 0 && self.skip > 0 => 0,
                _ if right == 0 => return Err(self.fail("a condition divides by zero")),
                "/" => left.wrapping_div(right),
                _ => left.wrapping_rem(right),
            };
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<i32, Failure> {
        let token = self.tokens.get(self.at).ok_or_else(|| self.fail("a condition has no end"))?;
        self.at += 1;
        match &token.kind {
            Kind::Int(v) => Ok(*v),
            Kind::Uint(v) => Ok(*v as i32),
            Kind::Op("-") => self.unary().map(i32::wrapping_neg),
            Kind::Op("+") => self.unary(),
            Kind::Op("~") => self.unary().map(|v| !v),
            Kind::Op("!") => self.unary().map(|v| (v == 0).into()),
            Kind::Op("(") => {
                let value = self.binary(0)?;
                let closed = self.tokens.get(self.at).is_some_and(|t| t.is(")"));
                self.at += 1;
                if closed { Ok(value) } else { Err(self.fail("a bracket is missing in a condition")) }
            }
            Kind::Name(_) if self.skip > 0 => Ok(0),
            other => Err(self.fail(&format!("a condition cannot use {other}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str) -> Result<String, Failure> {
        let p = process(text, Stage::Fragment)?;
        Ok(p.tokens.iter().map(|t| t.kind.to_string().replace('\'', "")).collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn macros_are_replaced() {
        let text = "#define A 1\n#define F(x, y) (x*y+A)\n#define A2 A A2\nF(2, F(3,\n4)) A2 F";
        assert_eq!(run(text).unwrap(), "( 2 * ( 3 * 4 + 1 ) + 1 ) 1 A2 F");
        assert!(run("#define F(x) x\nF(1,2)").is_err());
        assert!(run("#define GL_X 1\n").is_err());
        assert_eq!(run("#define N() 5\nN()").unwrap(), "5");
        assert!(run("#define A 1\n#define A 2").is_err());
    }

    #[test]
    fn conditions_choose_text() {
        let text =
            "#if defined(X) || __VERSION__ == 300\na\n#elif 1 + 1 == 2 && !defined Y\nb\n#else\nc\n#endif";
        assert_eq!(run(text).unwrap(), "b");
        assert_eq!(run(&format!("#version 300 es\n{text}")).unwrap(), "a");
        let named = "#define HAS defined(X)\n#if !HAS\nno\n#else\nyes\n#endif";
        assert_eq!(run(named).unwrap(), "no");
        assert_eq!(run(&format!("#define X 1\n{named}")).unwrap(), "yes");
        assert_eq!(run("#if 0\n#if X Y\n#bad\n#endif\nx\n#endif\ny").unwrap(), "y");
        assert_eq!(run("#ifdef GL_ES\nprecision\n#endif").unwrap(), "precision");
        assert_eq!(run("#if 1 || UNKNOWN\na\n#endif").unwrap(), "a");
        assert!(run("#if UNKNOWN\n#endif").is_err());
        assert!(run("#if 1").is_err());
        assert!(run("#endif").is_err());
    }

    #[test]
    fn versions_and_extensions_are_read() {
        let p = process("\n// c\n#version 310 es\n#extension GL_EXT_gpu_shader5 : require\nx", Stage::Vertex);
        let p = p.unwrap();
        assert_eq!((p.version, &p.extensions[..]), (310, &["GL_EXT_gpu_shader5"][..]));
        assert!(process("#version 330\n", Stage::Vertex).is_err());
        assert!(process("x\n#version 300 es", Stage::Vertex).is_err());
        assert!(process("#extension GL_NV_x : require", Stage::Vertex).is_err());
        assert_eq!(process("#extension GL_NV_x : enable", Stage::Vertex).unwrap().warnings.len(), 1);
    }

    #[test]
    fn line_numbers_can_change() {
        assert_eq!(run("#version 300 es\n#line 10\n__LINE__\n__LINE__").unwrap(), "10 11");
        assert_eq!(run("#line 10 3\n__LINE__ __FILE__").unwrap(), "11 3");
    }
}
