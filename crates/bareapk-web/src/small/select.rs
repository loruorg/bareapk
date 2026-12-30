//! Selectors: which rules count for an element.

use super::css::{Tok, commas, trim};
use super::dom::{Document, Id, Kind};

#[derive(Clone, Debug, PartialEq)]
enum Test {
    Tag(String),
    Id(String),
    Class(String),
    /// Name, kind of comparison, value, and whether case does not matter.
    Attribute(String, char, String, bool),
    Root,
    Empty,
    Link,
    Checked,
    Disabled,
    Enabled,
    /// `an + b` among the siblings, from the end, and only those with the same name.
    Nth(i32, i32, bool, bool),
    Not(Vec<Selector>),
    Is(Vec<Selector>),
    /// Something that depends on a person, such as `:hover`, or on a state that a page without scripts never has.
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Join {
    Inside,
    Child,
    Next,
    Later,
}

/// A part of an element that has no element of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Before,
    After,
    /// The mark of a list item.
    Marker,
    /// Parts that this engine does not draw in another style. The rule is noted if it matters.
    Unknown,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    /// The last compound first, each with how it is joined to the one after it in this list.
    compounds: Vec<(Vec<Test>, Join)>,
    pub part: Option<Part>,
    pub weight: (u32, u32, u32),
}

impl Selector {
    /// None for a selector that is wrong or too new, which makes its rule count for nothing.
    pub fn parse(tokens: &[Tok]) -> Option<Selector> {
        let mut out = Selector { compounds: Vec::new(), part: None, weight: (0, 0, 0) };
        let mut rest = trim(tokens);
        if rest.is_empty() {
            return None;
        }
        let mut compounds: Vec<(Vec<Test>, Join)> = Vec::new();
        let mut current: Vec<Test> = Vec::new();
        let mut has_any = false;
        while let [first, after @ ..] = rest {
            rest = after;
            let join = match first {
                Tok::Space => match trim(rest) {
                    [Tok::Delim('>' | '+' | '~'), ..] => continue,
                    _ => Join::Inside,
                },
                Tok::Delim('>') => Join::Child,
                Tok::Delim('+') => Join::Next,
                Tok::Delim('~') => Join::Later,
                _ => {
                    rest = out.simple(first, rest, &mut current)?;
                    has_any = true;
                    continue;
                }
            };
            if !has_any || out.part.is_some() {
                return None;
            }
            has_any = false;
            compounds.push((std::mem::take(&mut current), join));
            rest = trim(rest);
        }
        if !has_any {
            return None;
        }
        compounds.push((current, Join::Inside));
        // Each compound keeps how the one before it in the text is joined to it.
        let joins: Vec<Join> = compounds.iter().map(|(_, j)| *j).collect();
        for (i, (tests, _)) in compounds.into_iter().enumerate().rev() {
            out.compounds.push((tests, if i > 0 { joins[i - 1] } else { Join::Inside }));
        }
        Some(out)
    }

    /// Reads one test and gives the tokens after it.
    fn simple<'a>(&mut self, first: &Tok, rest: &'a [Tok], into: &mut Vec<Test>) -> Option<&'a [Tok]> {
        if self.part.is_some() {
            return None;
        }
        match first {
            Tok::Delim('*') => {}
            Tok::Ident(name) if into.is_empty() => {
                into.push(Test::Tag(name.to_ascii_lowercase()));
                self.weight.2 += 1;
            }
            Tok::Hash(name) => {
                into.push(Test::Id(name.clone()));
                self.weight.0 += 1;
            }
            Tok::Delim('.') => {
                let [Tok::Ident(name), rest @ ..] = rest else { return None };
                into.push(Test::Class(name.clone()));
                self.weight.1 += 1;
                return Some(rest);
            }
            Tok::Square(inner) => {
                into.push(attribute(trim(inner))?);
                self.weight.1 += 1;
            }
            Tok::Colon => return self.pseudo(rest, into),
            _ => return None,
        }
        Some(rest)
    }

    fn pseudo<'a>(&mut self, rest: &'a [Tok], into: &mut Vec<Test>) -> Option<&'a [Tok]> {
        let (rest, is_part) = match rest {
            [Tok::Colon, rest @ ..] => (rest, true),
            rest => (rest, false),
        };
        let [first, rest @ ..] = rest else { return None };
        if let Tok::Func(name, inner) = first {
            if is_part {
                self.part = Some(Part::Unknown);
                return Some(rest);
            }
            let list = || commas(inner).map(Selector::parse).collect::<Option<Vec<_>>>();
            let nth = |from_end, same| {
                let (a, b) = nth(inner)?;
                Some(Test::Nth(a, b, from_end, same))
            };
            let test = match name.as_str() {
                "not" => Test::Not(list()?),
                "is" | "matches" | "-webkit-any" | "where" => {
                    // Parts that are not understood are left out here.
                    Test::Is(commas(inner).filter_map(Selector::parse).collect())
                }
                "nth-child" => nth(false, false)?,
                "nth-last-child" => nth(true, false)?,
                "nth-of-type" => nth(false, true)?,
                "nth-last-of-type" => nth(true, true)?,
                "lang" | "dir" | "has" => Test::Never,
                _ => return None,
            };
            match &test {
                Test::Not(list) | Test::Is(list) if name != "where" => {
                    let most = list.iter().map(|s| s.weight).max().unwrap_or_default();
                    self.weight.0 += most.0;
                    self.weight.1 += most.1;
                    self.weight.2 += most.2;
                }
                Test::Nth(..) => self.weight.1 += 1,
                _ => {}
            }
            into.push(test);
            return Some(rest);
        }
        let name = first.ident()?;
        let part = match name.as_str() {
            "before" => Some(Part::Before),
            "after" => Some(Part::After),
            "marker" if is_part => Some(Part::Marker),
            "first-line" | "first-letter" => Some(Part::Unknown),
            _ if is_part => Some(Part::Unknown),
            _ => None,
        };
        if part.is_some() {
            self.part = part;
            self.weight.2 += 1;
            return Some(rest);
        }
        let test = match name.as_str() {
            "root" => Test::Root,
            "empty" => Test::Empty,
            "link" | "any-link" => Test::Link,
            "checked" | "default" => Test::Checked,
            "disabled" => Test::Disabled,
            "enabled" => Test::Enabled,
            "first-child" => Test::Nth(0, 1, false, false),
            "last-child" => Test::Nth(0, 1, true, false),
            "first-of-type" => Test::Nth(0, 1, false, true),
            "last-of-type" => Test::Nth(0, 1, true, true),
            "only-child" => {
                into.push(Test::Nth(0, 1, false, false));
                Test::Nth(0, 1, true, false)
            }
            "only-of-type" => {
                into.push(Test::Nth(0, 1, false, true));
                Test::Nth(0, 1, true, true)
            }
            "hover" | "active" | "focus" | "focus-visible" | "focus-within" | "visited" | "target"
            | "indeterminate" | "invalid" | "valid" | "required" | "optional" | "read-only"
            | "read-write" | "placeholder-shown" | "autofill" | "-webkit-autofill" | "fullscreen"
            | "host" | "defined" | "open" | "modal" => Test::Never,
            _ => return None,
        };
        into.push(test);
        self.weight.1 += 1;
        Some(rest)
    }

    pub fn matches(&self, d: &Document, id: Id) -> bool {
        self.matches_from(d, id, 0)
    }

    fn matches_from(&self, d: &Document, id: Id, at: usize) -> bool {
        let (tests, join) = &self.compounds[at];
        if !tests.iter().all(|t| t.matches(d, id)) {
            return false;
        }
        if at + 1 == self.compounds.len() {
            return true;
        }
        let parent = |id: Id| d.nodes[id].parent.filter(|p| d.element(*p).is_some());
        match join {
            Join::Child => parent(id).is_some_and(|p| self.matches_from(d, p, at + 1)),
            Join::Inside => {
                let mut around = parent(id);
                while let Some(p) = around {
                    if self.matches_from(d, p, at + 1) {
                        return true;
                    }
                    around = parent(p);
                }
                false
            }
            Join::Next => d.earlier_siblings(id).next().is_some_and(|s| self.matches_from(d, s, at + 1)),
            Join::Later => d.earlier_siblings(id).any(|s| self.matches_from(d, s, at + 1)),
        }
    }

    /// A name, class or tag that an element must have, to skip most rules without a look at them.
    pub fn key(&self) -> Option<(char, &str)> {
        let tests = &self.compounds[0].0;
        let find = |f: fn(&Test) -> Option<(char, &str)>| tests.iter().find_map(f);
        find(|t| if let Test::Id(n) = t { Some(('#', n.as_str())) } else { None })
            .or_else(|| find(|t| if let Test::Class(n) = t { Some(('.', n.as_str())) } else { None }))
            .or_else(|| find(|t| if let Test::Tag(n) = t { Some(('t', n.as_str())) } else { None }))
    }
}

fn attribute(inner: &[Tok]) -> Option<Test> {
    let [Tok::Ident(name), rest @ ..] = inner else { return None };
    let name = name.to_ascii_lowercase();
    let rest = trim(rest);
    if rest.is_empty() {
        return Some(Test::Attribute(name, ' ', String::new(), false));
    }
    let (kind, rest) = match rest {
        [Tok::Delim('='), rest @ ..] => ('=', rest),
        [Tok::Delim(c @ ('~' | '|' | '^' | '$' | '*')), Tok::Delim('='), rest @ ..] => (*c, rest),
        _ => return None,
    };
    let (value, rest) = match trim(rest) {
        [Tok::Str(value) | Tok::Ident(value), rest @ ..] => (value.clone(), rest),
        [Tok::Num(value), rest @ ..] => (value.to_string(), rest),
        _ => return None,
    };
    let folds = matches!(trim(rest), [t] if t.is("i"));
    // The type of a field is compared without case in HTML.
    Some(Test::Attribute(name.clone(), kind, value, folds || name == "type"))
}

/// `2n+1`, `odd`, `-n + 3`, `4`.
fn nth(tokens: &[Tok]) -> Option<(i32, i32)> {
    let mut text = String::new();
    for t in tokens {
        match t {
            Tok::Space => {}
            Tok::Ident(name) => text.push_str(&name.to_ascii_lowercase()),
            Tok::Num(n) if !text.is_empty() && *n >= 0.0 && !text.ends_with(['+', '-']) => {
                text.push_str(&format!("+{n}"));
            }
            Tok::Num(n) => text.push_str(&n.to_string()),
            Tok::Dim(n, unit) => text.push_str(&format!("{n}{unit}")),
            Tok::Delim(c @ ('+' | '-')) => text.push(*c),
            _ => return None,
        }
    }
    match text.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let Some((a, b)) = text.split_once('n') else { return Some((0, text.parse().ok()?)) };
    let a = match a {
        "" | "+" => 1,
        "-" => -1,
        a => a.parse().ok()?,
    };
    let b = if b.is_empty() { 0 } else { b.trim_start_matches('+').parse().ok()? };
    Some((a, b))
}

impl Test {
    fn matches(&self, d: &Document, id: Id) -> bool {
        let Some(e) = d.element(id) else { return false };
        match self {
            Test::Tag(name) => (*e.name).eq_ignore_ascii_case(name),
            Test::Id(name) => e.attribute("id") == Some(name),
            Test::Class(name) => {
                e.attribute("class").is_some_and(|c| c.split_ascii_whitespace().any(|c| c == name))
            }
            Test::Attribute(name, kind, wanted, folds) => {
                let Some(own) = e.attribute(name) else { return false };
                let fold = |text: &str| if *folds { text.to_ascii_lowercase() } else { text.to_owned() };
                let (own, wanted) = (fold(own), fold(wanted));
                match kind {
                    ' ' => true,
                    '=' => own == wanted,
                    '~' => own.split_ascii_whitespace().any(|w| w == wanted),
                    '|' => own == wanted || own.starts_with(&format!("{wanted}-")),
                    _ if wanted.is_empty() => false,
                    '^' => own.starts_with(&wanted),
                    '$' => own.ends_with(&wanted),
                    _ => own.contains(&wanted),
                }
            }
            Test::Root => &*e.name == "html",
            Test::Empty => d.nodes[id].children.iter().all(|c| matches!(d.nodes[*c].kind, Kind::Other)),
            Test::Link => e.attribute("href").is_some() && matches!(&*e.name, "a" | "area"),
            Test::Checked => e.attribute("checked").is_some() || e.attribute("selected").is_some(),
            Test::Disabled => e.attribute("disabled").is_some(),
            Test::Enabled => {
                matches!(&*e.name, "input" | "button" | "select" | "textarea")
                    && e.attribute("disabled").is_none()
            }
            Test::Nth(a, b, from_end, same) => {
                let name = &e.name;
                let counts = |s: &Id| !same || d.element(*s).is_some_and(|o| o.name == *name);
                let before = if *from_end {
                    d.later_siblings(id).filter(counts).count()
                } else {
                    d.earlier_siblings(id).filter(counts).count()
                };
                let n = before as i32 + 1 - b;
                if *a == 0 { n == 0 } else { n % a == 0 && n / a >= 0 }
            }
            Test::Not(list) => !list.iter().any(|s| s.matches(d, id)),
            Test::Is(list) => list.iter().any(|s| s.matches(d, id)),
            Test::Never => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::css::tokens;
    use super::*;

    fn found(html: &str, selector: &str) -> String {
        let d = Document::parse(html);
        let s = Selector::parse(&tokens(selector)).unwrap_or_else(|| panic!("{selector}"));
        let ids = d.below(0).into_iter().filter(|id| s.matches(&d, *id));
        ids.filter_map(|id| d.attribute(id, "id").map(str::to_owned)).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn selectors_find_their_elements() {
        const PAGE: &str = "<!doctype html><div id=a class='x y'><p id=b>1</p><p id=c lang=en-US>2</p><i id=d></i>\
                            <p id=e><a id=f href=x.PDF>3</a></p></div><p id=g>";
        for (selector, wanted) in [
            ("p", "b c e g"),
            ("div p", "b c e"),
            ("body > p", "g"),
            (".x.y > p + p", "c"),
            ("#b ~ p", "c e"),
            ("[lang|=en]", "c"),
            ("a[href$='.pdf' i]", "f"),
            ("p:nth-child(2n)", "c e g"),
            ("p:nth-of-type(odd)", "b e g"),
            ("p:nth-child( -n + 2 )", "b c g"),
            ("p:last-of-type", "e g"),
            ("div :not(p):not(a)", "d"),
            (":is(i, a):empty", "d"),
            ("a:hover", ""),
            ("*:first-child", "a b f"),
        ] {
            assert_eq!(found(PAGE, selector), wanted, "{selector}");
        }
    }

    #[test]
    fn weights_and_errors() {
        let weight = |s: &str| Selector::parse(&tokens(s)).map(|s| s.weight);
        assert_eq!(weight("#a .b p:first-child::before"), Some((1, 2, 2)));
        assert_eq!(weight(":where(#a) p"), Some((0, 0, 1)));
        for wrong in ["", ">", "p >", "p:unknown", "..a", "p::before b", "[]"] {
            assert_eq!(weight(wrong), None, "{wrong}");
        }
    }
}
