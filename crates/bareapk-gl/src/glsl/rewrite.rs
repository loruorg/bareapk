//! Extensions that only the card of a phone shows, and that need no more than another text of the shader. The rest of the compiler sees a
//! plain shader.
//!
//! With `GL_EXT_shader_framebuffer_fetch` and its relatives, a fragment shader reads the color that its pixel has before the draw. The
//! text gets a sampler of ours for each of these colors, to which the context binds a copy of the target.

use std::collections::BTreeMap;
use std::fmt::Write;

use super::preprocess::{Processed, process_with};
use super::token::{Kind, Token, lines};
use super::{Failure, Stage};
use crate::limits::DRAW_BUFFERS;

/// The extensions that are done in this way.
pub const NAMES: [&str; 5] = [
    "GL_EXT_conservative_depth",
    "GL_EXT_shader_framebuffer_fetch",
    "GL_EXT_shader_framebuffer_fetch_non_coherent",
    "GL_ARM_shader_framebuffer_fetch",
    "GL_QCOM_shader_framebuffer_fetch_noncoherent",
];

/// The samplers of ours have this name with the number of the color. No app sees them.
pub const SAMPLER: &str = "bareapk_last_";
/// `texelFetch` in all versions.
pub const FETCH: &str = "bareapk_texelFetch";

const COLOR: &str = "bareapk_LastFragColor";
const DATA: &str = "bareapk_LastFragData";

/// The number of the color that a uniform stands for, if it is one of ours.
pub fn color_of(name: &str) -> Option<u8> {
    name.strip_prefix(SAMPLER)?.parse().ok()
}

fn is(token: &Token, name: &str) -> bool {
    token.name().is_some_and(|n| **n == *name)
}

/// A text without these extensions. None when the shader has none of them, or when nobody shows them to the app.
pub fn rewrite(text: &str, stage: Stage, shown: &[&'static str]) -> Option<Result<String, Failure>> {
    let is_named = stage == Stage::Fragment && shown.iter().any(|name| text.contains(name));
    is_named.then(|| process_with(text, stage, shown).and_then(|p| Reader::new(p).run()))
}

struct Reader {
    version: u32,
    extensions: Vec<&'static str>,
    tokens: Vec<Token>,
    /// The sampler and the components for each color that is read.
    colors: BTreeMap<usize, (&'static str, &'static str)>,
    /// What the first lines of `main` are.
    start: String,
}

impl Reader {
    fn new(p: Processed) -> Self {
        let (colors, start) = (BTreeMap::new(), String::new());
        Self { version: p.version, extensions: p.extensions, tokens: p.tokens, colors, start }
    }

    fn run(mut self) -> Result<String, Failure> {
        self.drop_depth_promises();
        self.take_inouts();
        self.take_last()?;
        let mut head = String::new();
        if self.version >= 300 {
            _ = writeln!(head, "#version {} es", self.version);
        }
        for name in self.extensions.iter().filter(|name| !NAMES.contains(name)) {
            _ = writeln!(head, "#extension {name} : enable");
        }
        for (i, (sampler, _)) in &self.colors {
            _ = writeln!(head, "uniform highp {sampler} {SAMPLER}{i};");
        }
        self.begin_main()?;
        write_tokens(&mut head, &self.tokens);
        Ok(head)
    }

    /// The expression for the color of this pixel.
    fn read(&mut self, color: usize, ty: &str) -> String {
        let (sampler, rows) = match ty.as_bytes() {
            [b'i', .., rows] => ("isampler2D", *rows),
            [b'u', .., rows] => ("usampler2D", *rows),
            [.., rows] => ("sampler2D", *rows),
            [] => ("sampler2D", b'4'),
        };
        let part = match rows {
            b'2' => ".xy",
            b'3' => ".xyz",
            b'4' => "",
            _ => ".x",
        };
        self.colors.insert(color, (sampler, part));
        format!("{FETCH}({SAMPLER}{color}, ivec2(gl_FragCoord.xy), 0){part}")
    }

    /// `layout(location = 1) inout vec4 color;` outside of functions.
    fn take_inouts(&mut self) {
        let mut depth = 0;
        let mut at = 0;
        // The layout words since the last statement.
        let mut location = 0;
        while at < self.tokens.len() {
            match &self.tokens[at].kind {
                Kind::Op("{" | "(") => depth += 1,
                Kind::Op("}" | ")") => depth -= 1,
                Kind::Op(";") if depth == 0 => location = 0,
                Kind::Name(name) if &**name == "location" => {
                    if let Some(Kind::Int(v)) = self.tokens.get(at + 2).map(|t| &t.kind) {
                        location = (*v).clamp(0, DRAW_BUFFERS as i32 - 1) as usize;
                    }
                }
                Kind::Name(name) if &**name == "noncoherent" => {
                    self.drop_layout_word(at);
                    // It can have been the whole layout.
                    (depth, at) = (0, at.saturating_sub(3));
                    continue;
                }
                Kind::Name(name) if depth == 0 && &**name == "inout" => {
                    self.tokens[at].kind = Kind::Name("out".into());
                    let rest: Vec<String> = self.tokens[at + 1..]
                        .iter()
                        .take_while(|t| !t.is(";"))
                        .filter_map(|t| t.name().map(|n| n.to_string()))
                        .filter(|n| !matches!(&**n, "highp" | "mediump" | "lowp"))
                        .collect();
                    if let [ty, names @ ..] = &rest[..] {
                        for (i, name) in names.iter().enumerate() {
                            let value = self.read(location + i, ty);
                            _ = write!(self.start, "{name} = {value}; ");
                        }
                    }
                }
                _ => {}
            }
            at += 1;
        }
    }

    /// `layout(depth_greater) out float gl_FragDepth;` promises where the depth goes, which only makes a card faster.
    fn drop_depth_promises(&mut self) {
        let words = ["depth_any", "depth_greater", "depth_less", "depth_unchanged"];
        while let Some(at) = self.tokens.iter().position(|t| words.iter().any(|word| is(t, word))) {
            self.drop_layout_word(at);
        }
    }

    /// Takes a word out of a layout, and the layout when nothing else is in it.
    fn drop_layout_word(&mut self, at: usize) {
        let is_alone =
            at >= 2 && self.tokens[at - 1].is("(") && self.tokens.get(at + 1).is_some_and(|t| t.is(")"));
        if is_alone {
            self.tokens.drain(at - 2..=at + 1);
        } else if self.tokens.get(at + 1).is_some_and(|t| t.is(",")) {
            self.tokens.drain(at..=at + 1);
        } else {
            self.tokens.drain(at - 1..=at);
        }
    }

    /// `gl_LastFragData[0]` and `gl_LastFragColorARM`, which a shader can also declare again with a precision.
    fn take_last(&mut self) -> Result<(), Failure> {
        let mut count = 0;
        let mut has_color = false;
        let mut depth = 0;
        let mut at = 0;
        while at < self.tokens.len() {
            let t = &self.tokens[at];
            depth += i32::from(t.is("{")) - i32::from(t.is("}"));
            let (is_data, is_color) = (is(t, "gl_LastFragData"), is(t, "gl_LastFragColorARM"));
            if !(is_data || is_color) {
                at += 1;
                continue;
            }
            if depth == 0 {
                // It is declared again.
                let start =
                    self.tokens[..at].iter().rposition(|t| t.is(";") || t.is("}")).map_or(0, |i| i + 1);
                let end = self.tokens[at..]
                    .iter()
                    .position(|t| t.is(";"))
                    .map_or(self.tokens.len() - 1, |i| at + i);
                self.tokens.drain(start..=end);
                at = start;
                continue;
            }
            if is_color {
                has_color = true;
                self.tokens[at].kind = Kind::Name(COLOR.into());
            } else {
                let index = match (self.tokens.get(at + 2).map(|t| &t.kind), self.tokens.get(at + 3)) {
                    (Some(Kind::Int(v)), Some(end)) if end.is("]") => usize::try_from(*v).ok(),
                    _ => None,
                };
                let Some(index) = index.filter(|i| *i < DRAW_BUFFERS) else {
                    let text = "gl_LastFragData needs a number of a color that the compiler knows";
                    return Err(Failure::new(self.tokens[at].line, text));
                };
                count = count.max(index + 1);
                self.tokens[at].kind = Kind::Name(DATA.into());
            }
            at += 1;
        }
        let mut declared = String::new();
        if has_color {
            let value = self.read(0, "vec4");
            _ = write!(declared, "highp vec4 {COLOR}; ");
            _ = write!(self.start, "{COLOR} = {value}; ");
        }
        if count > 0 {
            _ = write!(declared, "highp vec4 {DATA}[{count}]; ");
        }
        for i in 0..count {
            let value = self.read(i, "vec4");
            _ = write!(self.start, "{DATA}[{i}] = {value}; ");
        }
        self.tokens.splice(0..0, tokens(&declared)?);
        Ok(())
    }

    /// The colors are read where `main` begins.
    fn begin_main(&mut self) -> Result<(), Failure> {
        let main = self.tokens.windows(2).position(|w| is(&w[0], "main") && w[1].is("("));
        let open = main.and_then(|i| self.tokens[i..].iter().position(|t| t.is("{")).map(|n| i + n));
        let Some(open) = open else { return Ok(()) };
        let own = tokens(&self.start)?;
        self.tokens.splice(open + 1..open + 1, own);
        Ok(())
    }
}

fn tokens(text: &str) -> Result<Vec<Token>, Failure> {
    Ok(lines(text)?.into_iter().flat_map(|(_, tokens)| tokens).collect())
}

/// The tokens as a text that gives the same ones again.
fn write_tokens(out: &mut String, tokens: &[Token]) {
    let mut line = 0;
    for t in tokens {
        out.push(if t.line > line && line > 0 { '\n' } else { ' ' });
        line = t.line.max(line);
        _ = match &t.kind {
            Kind::Name(name) | Kind::Bad(name) => write!(out, "{name}"),
            // A number with the highest bit is written with 16 digits.
            Kind::Int(v) if *v < 0 => write!(out, "0x{v:x}"),
            Kind::Int(v) => write!(out, "{v}"),
            Kind::Uint(v) => write!(out, "{v}u"),
            Kind::Float(v) => write!(out, "{v:?}"),
            Kind::Op(op) => write!(out, "{op}"),
            Kind::End => Ok(()),
        };
    }
    out.push('\n');
}

#[cfg(test)]
mod tests {
    use super::super::compile;
    use super::*;

    fn read(text: &str) -> String {
        rewrite(text, Stage::Fragment, &NAMES).expect("the text names an extension").unwrap()
    }

    fn samplers(text: &str) -> Vec<String> {
        let shader = compile(text, Stage::Fragment, 320).unwrap_or_else(|e| panic!("{e}\n{text}"));
        let all = shader.variables.iter().filter(|v| color_of(&v.name).is_some() && v.used);
        all.map(|v| v.name.to_string()).collect()
    }

    #[test]
    fn colors_come_in_with_inout() {
        let text = read(
            "#version 300 es\n#extension GL_EXT_shader_framebuffer_fetch : require\nprecision mediump float;\n\
             layout(location = 0) inout vec4 first;\nlayout(location = 2) inout highp uvec2 third;\n\
             float half_of(inout float v) { v *= 0.5; return v; }\n\
             void main() { first.a = half_of(first.r); third += 1u; }",
        );
        assert_eq!(samplers(&text), ["bareapk_last_0", "bareapk_last_2"]);
        assert!(text.contains("usampler2D bareapk_last_2"), "{text}");
    }

    #[test]
    fn old_shaders_have_an_array_and_one_color() {
        let text = read(
            "#extension GL_EXT_shader_framebuffer_fetch : require\nprecision mediump float;\n\
             mediump vec4 gl_LastFragData[gl_MaxDrawBuffers];\nvoid main() { gl_FragColor = gl_LastFragData[0] * 0.25; }",
        );
        assert_eq!(samplers(&text), ["bareapk_last_0"]);
        let text = read(
            "#version 310 es\n#extension GL_ARM_shader_framebuffer_fetch : enable\nprecision highp float;\nout vec4 c;\n\
             vec4 last() { return gl_LastFragColorARM; }\nvoid main() { c = last() + 1e-7; }",
        );
        assert_eq!(samplers(&text), ["bareapk_last_0"]);
    }

    #[test]
    fn the_order_of_draws_can_be_free() {
        let text = read(
            "#version 320 es\n#extension GL_EXT_shader_framebuffer_fetch_non_coherent : require\nprecision highp float;\n\
             layout(noncoherent) inout vec4 a;\nvoid main() { a = a.bgra; }",
        );
        assert_eq!(samplers(&text), ["bareapk_last_0"]);
        let text = read(
            "#version 320 es\n#extension GL_EXT_shader_framebuffer_fetch_non_coherent : require\nprecision highp float;\n\
             layout(noncoherent, location = 1) inout vec4 a;\nvoid main() { a = a.bgra; }",
        );
        assert_eq!(samplers(&text), ["bareapk_last_1"]);
    }

    #[test]
    fn promises_about_the_depth_go() {
        let text = read(
            "#version 310 es\n#extension GL_EXT_conservative_depth : require\nprecision highp float;\n\
             layout(depth_less) out highp float gl_FragDepth;\nout vec4 c; void main() { gl_FragDepth = 0.5; c = vec4(1.0); }",
        );
        assert!(samplers(&text).is_empty() && !text.contains("depth_less"), "{text}");
    }

    #[test]
    fn a_shader_without_the_extension_stays() {
        let plain = "#version 300 es\nprecision highp float; out vec4 c; void main() { c = vec4(1.0); }";
        assert!(rewrite(plain, Stage::Fragment, &NAMES).is_none());
        let named = "#version 300 es\n#ifdef GL_EXT_shader_framebuffer_fetch\n#endif\nvoid main() {}";
        assert!(rewrite(named, Stage::Fragment, &[]).is_none());
    }
}
