use bareapk_control::ViewNode;

use crate::{App, Result};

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
        self.app.type_text(text)
    }

    /// The view itself.
    pub fn into_node(self) -> ViewNode {
        self.node
    }
}
