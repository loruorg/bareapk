use bareapk_control::{Failure, FailureKind, ViewNode};

/// Describes a view: `text=Save`, `id=toolbar & class=ImageButton`, `text~=save`.
///
/// Fields are `text`, `desc`, `hint`, `id` and `class`. `=` compares the whole value, `~=` looks for a part of it and
/// ignores case. An `id` can leave out the package, a `class` can leave out the Java package. Parts are joined with `&`.
/// Text without a field matches the text or the description. A part `nth=2` takes the second view that fits. `checked=true`
/// and `checked=false` find switches and boxes by their state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selector {
    parts: Vec<Part>,
    /// Only the view with this number, from 1.
    nth: Option<usize>,
    source: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Part {
    field: Field,
    contains: bool,
    value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Any,
    Text,
    Description,
    Hint,
    Id,
    Class,
    Checked,
}

impl std::str::FromStr for Selector {
    type Err = Failure;

    fn from_str(source: &str) -> Result<Self, Failure> {
        let mut nth = None;
        let mut parts = Vec::new();
        for text in source.split(" & ") {
            match text.trim().strip_prefix("nth=") {
                Some(number) => {
                    let bad = "`nth` needs a number from 1, for example `class=Button & nth=2`";
                    let number = number.trim().parse().ok().filter(|n| *n > 0);
                    nth = Some(number.ok_or_else(|| Failure::new(FailureKind::InvalidRequest, bad))?);
                }
                None => parts.push(part(text)?),
            }
        }
        if parts.is_empty() {
            return Err(Failure::new(FailureKind::InvalidRequest, "`nth` stands beside another part"));
        }
        Ok(Self { parts, nth, source: source.to_owned() })
    }
}

fn part(source: &str) -> Result<Part, Failure> {
    let source = source.trim();
    let named = source.split_once('=').and_then(|(name, value)| {
        let (name, contains) = name.strip_suffix('~').map_or((name, false), |name| (name, true));
        let field = match name.trim() {
            "text" => Field::Text,
            "desc" | "description" => Field::Description,
            "hint" => Field::Hint,
            "id" => Field::Id,
            "class" => Field::Class,
            "checked" if matches!(value.trim(), "true" | "false") => Field::Checked,
            _ => return None,
        };
        Some(Part { field, contains, value: value.trim().to_owned() })
    });
    let part = named.unwrap_or_else(|| Part { field: Field::Any, contains: false, value: source.to_owned() });
    if part.value.is_empty() {
        return Err(Failure::new(
            FailureKind::InvalidRequest,
            "a selector needs a value, for example `text=Save` or `id=toolbar`",
        ));
    }
    Ok(part)
}

impl Selector {
    /// Whether a view fits, without its number.
    pub fn matches(&self, node: &ViewNode) -> bool {
        self.parts.iter().all(|part| part.matches(node))
    }

    /// The first fitting view that can be seen, the top window first.
    pub fn find<'a>(&self, windows: &'a [ViewNode]) -> Option<&'a ViewNode> {
        let nodes = windows.iter().rev().flat_map(ViewNode::iter);
        nodes.filter(|node| !node.bounds.is_empty() && self.matches(node)).nth(self.nth.map_or(0, |n| n - 1))
    }

    /// All fitting views that can be seen, the top window first.
    pub fn find_all<'a>(&self, windows: &'a [ViewNode]) -> Vec<&'a ViewNode> {
        if self.nth.is_some() {
            return self.find(windows).into_iter().collect();
        }
        let nodes = windows.iter().rev().flat_map(ViewNode::iter);
        nodes.filter(|node| !node.bounds.is_empty() && self.matches(node)).collect()
    }
}

impl std::fmt::Display for Selector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.source)
    }
}

impl Part {
    fn matches(&self, node: &ViewNode) -> bool {
        let test = |value: &Option<String>| value.as_deref().is_some_and(|value| self.test(value));
        match self.field {
            Field::Any => test(&node.text) || test(&node.description),
            Field::Text => test(&node.text),
            Field::Description => test(&node.description),
            Field::Hint => test(&node.hint),
            Field::Id => node
                .id
                .as_deref()
                .is_some_and(|id| self.test(id) || id.rsplit('/').next().is_some_and(|id| self.test(id))),
            Field::Checked => node.checkable && node.checked.to_string() == self.value,
            Field::Class => {
                self.test(&node.class)
                    || node.class.rsplit(['.', '$']).next().is_some_and(|class| self.test(class))
            }
        }
    }

    fn test(&self, value: &str) -> bool {
        if self.contains {
            value.to_lowercase().contains(&self.value.to_lowercase())
        } else {
            value == self.value
        }
    }
}

#[cfg(test)]
mod tests {
    use bareapk_control::Bounds;

    use super::*;

    fn node() -> ViewNode {
        ViewNode {
            class: "android.widget.Button".into(),
            id: Some("com.example:id/save".into()),
            text: Some("Save = keep".into()),
            description: Some("Saves the note".into()),
            bounds: Bounds { left: 0, top: 0, right: 10, bottom: 10 },
            ..ViewNode::default()
        }
    }

    #[test]
    fn selectors() {
        for (text, fits) in [
            ("text=Save = keep", true),
            ("Save = keep", true),
            ("Saves the note", true),
            ("text=save", false),
            ("text~=SAVE", true),
            ("id=save", true),
            ("id=com.example:id/save", true),
            ("class=Button & id=save", true),
            ("class=TextView & id=save", false),
            ("hint~=a", false),
            ("checked=true", false),
            ("checked=false", false),
        ] {
            assert_eq!(text.parse::<Selector>().unwrap().matches(&node()), fits, "{text}");
        }
        let switch = ViewNode { checkable: true, checked: true, ..node() };
        let fits = |text: &str| text.parse::<Selector>().unwrap().matches(&switch);
        assert!(fits("class=Button & checked=true") && !fits("checked=false"));
        assert!("text=".parse::<Selector>().is_err());
        assert!("".parse::<Selector>().is_err());
    }

    #[test]
    fn hidden_views_are_not_found() {
        let hidden = ViewNode { bounds: Bounds::default(), ..node() };
        let selector: Selector = "id=save".parse().unwrap();
        assert!(selector.find(std::slice::from_ref(&hidden)).is_none());
        let root = ViewNode { children: vec![hidden, node()], ..ViewNode::default() };
        assert_eq!(selector.find(std::slice::from_ref(&root)), Some(&node()));
        let other = ViewNode { text: Some("Other".into()), ..node() };
        let root = ViewNode { children: vec![node(), other.clone()], ..ViewNode::default() };
        let windows = [root];
        let second: Selector = "id=save & nth=2".parse().unwrap();
        assert_eq!((second.find(&windows), second.find_all(&windows)), (Some(&other), vec![&other]));
        assert!("id=save & nth=3".parse::<Selector>().unwrap().find(&windows).is_none());
        assert!("nth=2".parse::<Selector>().is_err() && "id=save & nth=0".parse::<Selector>().is_err());
    }
}
