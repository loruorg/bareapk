use std::time::{Duration, Instant};

use bareapk_control::ViewNode;

use crate::{App, Result};

/// How long a field can take to get the focus after a tap.
const FOCUS: Duration = Duration::from_secs(1);
const PAUSE: Duration = Duration::from_millis(20);

/// A view that was on the screen when it was found.
#[derive(Clone, Debug)]
pub struct Element {
    app: App,
    node: ViewNode,
}

impl std::ops::Deref for Element {
    type Target = ViewNode;

    fn deref(&self) -> &ViewNode {
        &self.node
    }
}

impl Element {
    pub(super) fn new(app: &App, node: &ViewNode) -> Self {
        Self { app: app.clone(), node: node.clone() }
    }

    /// Taps its middle.
    pub fn tap(&self) -> Result<()> {
        let (x, y) = self.node.bounds.center();
        self.app.tap(x, y)
    }

    /// Holds a finger on its middle.
    pub fn long_press(&self) -> Result<()> {
        let (x, y) = self.node.bounds.center();
        self.app.long_press(x, y)
    }

    /// Taps it, then types.
    pub fn type_text(&self, text: impl Into<String>) -> Result<()> {
        self.tap()?;
        // A field of a web page gets the focus a moment after the tap, and what is typed before that is lost.
        let end = Instant::now() + FOCUS;
        while self.node.editable && Instant::now() < end {
            let windows = self.app.view_tree()?;
            if windows.iter().flat_map(ViewNode::iter).any(|node| has_focus(&self.node, node)) {
                break;
            }
            std::thread::sleep(PAUSE);
        }
        self.app.type_text(text)
    }

    /// The view itself.
    pub fn into_node(self) -> ViewNode {
        self.node
    }
}

/// If a node is the tapped field, and has the focus. A keyboard can have moved it up.
fn has_focus(field: &ViewNode, node: &ViewNode) -> bool {
    let edges = |n: &ViewNode| (n.bounds.left, n.bounds.right);
    node.focused && node.class == field.class && node.id == field.id && edges(node) == edges(field)
}

#[cfg(test)]
mod tests {
    use bareapk_control::Bounds;

    use super::*;

    #[test]
    fn the_focus_is_that_of_the_field() {
        let field = |id: &str, top: i32, focused: bool| ViewNode {
            class: "android.widget.EditText".into(),
            id: Some(id.into()),
            bounds: Bounds { left: 0, top, right: 100, bottom: top + 20 },
            focused,
            ..ViewNode::default()
        };
        let tapped = field("name", 50, false);
        assert!(has_focus(&tapped, &field("name", 30, true)));
        assert!(!has_focus(&tapped, &field("name", 50, false)));
        assert!(!has_focus(&tapped, &field("mail", 50, true)));
    }
}
