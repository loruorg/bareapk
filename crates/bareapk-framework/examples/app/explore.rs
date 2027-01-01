//! Uses an app as a person who sees it for the first time: taps what can be tapped, types, scrolls, goes back, turns the
//! device and starts it again.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bareapk_control::{Engine, KeyAction, Orientation, PointerAction, Reply, Request, ViewNode};

/// `KEYCODE_BACK`
const BACK: i32 = 4;
/// Words on buttons that lead further into an app.
const FORWARD: [&str; 18] = [
    "allow",
    "ok",
    "next",
    "continue",
    "accept",
    "agree",
    "got it",
    "skip",
    "start",
    "done",
    "yes",
    "get started",
    "later",
    "close",
    "finish",
    "add",
    "new",
    "save",
];
/// Words that lead out of the app or end what is seen.
const AWAY: [&str; 12] = [
    "exit",
    "quit",
    "uninstall",
    "log out",
    "share",
    "rate",
    "donate",
    "privacy",
    "website",
    "deny",
    "decline",
    "cancel",
];

pub struct Explorer<'e> {
    engine: &'e dyn Engine,
    /// Views that were tapped already.
    tapped: HashSet<String>,
    pictures: Option<PathBuf>,
    count: usize,
}

/// What a step was, for the log.
type Step = Result<String, String>;

impl<'e> Explorer<'e> {
    pub fn new(engine: &'e dyn Engine, pictures: Option<&Path>) -> Explorer<'e> {
        Explorer { engine, tapped: HashSet::new(), pictures: pictures.map(Path::to_owned), count: 0 }
    }

    fn ask(&self, request: Request) -> Result<(Reply, Vec<u8>), String> {
        let name = format!("{request:?}");
        self.engine.handle(request).map_err(|e| format!("{}: {e}", name.chars().take(60).collect::<String>()))
    }

    pub fn wait(&self, quiet: u64, most: u64) {
        // An app that never rests is used as it is.
        let _ = self.ask(Request::WaitForIdle { quiet_ms: quiet, timeout_ms: most });
    }

    /// Saves the present picture beside the first one.
    pub fn picture(&mut self, name: &str) {
        let Some(file) = &self.pictures else { return };
        self.count += 1;
        let file = file.with_extension(format!("{:02}-{name}.png", self.count));
        if let Ok((_, png)) = self.ask(Request::Screenshot { raw: false, hide_secure: false }) {
            let _ = std::fs::write(file, png);
        }
    }

    fn windows(&self) -> Result<Vec<ViewNode>, String> {
        match self.ask(Request::ViewTree)?.0 {
            Reply::ViewTree { windows } => Ok(windows),
            other => Err(format!("no view tree: {other:?}")),
        }
    }

    fn touch(&self, action: PointerAction, x: f32, y: f32) -> Result<(), String> {
        self.ask(Request::Pointer { action, id: 0, x, y, pressure: 1.0 }).map(|_| ())
    }

    fn tap(&self, node: &ViewNode) -> Result<(), String> {
        let b = &node.bounds;
        let (x, y) = ((b.left + b.right) as f32 / 2.0, (b.top + b.bottom) as f32 / 2.0);
        self.touch(PointerAction::Down, x, y)?;
        std::thread::sleep(Duration::from_millis(30));
        self.touch(PointerAction::Up, x, y)
    }

    fn drag(&self, node: &ViewNode) -> Result<(), String> {
        let b = &node.bounds;
        let x = (b.left + b.right) as f32 / 2.0;
        let (from, to) =
            (b.top as f32 + (b.bottom - b.top) as f32 * 0.8, b.top as f32 + (b.bottom - b.top) as f32 * 0.2);
        self.touch(PointerAction::Down, x, from)?;
        for i in 1..=10 {
            std::thread::sleep(Duration::from_millis(12));
            self.touch(PointerAction::Move, x, from + (to - from) * i as f32 / 10.0)?;
        }
        self.touch(PointerAction::Up, x, to)
    }

    pub fn back(&self) -> Step {
        self.ask(Request::Key { action: KeyAction::Press, code: BACK, meta: 0 }).map(|_| "back".to_owned())
    }

    pub fn turn(&self, orientation: Orientation) -> Step {
        let text = format!("turn {orientation:?}");
        self.ask(Request::Rotate { orientation }).map(|_| text)
    }

    /// Touches the middle of the screen, where a game or a drawing is. None if that was done here before.
    pub fn play(&mut self) -> Option<Step> {
        let windows = self.windows().ok()?;
        let top = windows.last()?;
        let largest = top.iter().filter(|n| n.children.is_empty()).max_by_key(|n| {
            i64::from(n.bounds.right - n.bounds.left) * i64::from(n.bounds.bottom - n.bounds.top)
        })?;
        for i in 0..3 {
            let name = format!("play {i} {} {}", largest.class, largest.id.clone().unwrap_or_default());
            if self.tapped.insert(name.clone()) {
                let done = if i == 1 { self.drag(largest) } else { self.tap(largest) };
                return Some(done.map(|()| name));
            }
        }
        None
    }

    /// Does the next thing that a curious person would do. None if there is nothing new.
    pub fn step(&mut self) -> Option<Step> {
        let windows = match self.windows() {
            Ok(windows) => windows,
            Err(e) => return Some(Err(e)),
        };
        // Only the window on top gets touches.
        let top = windows.last()?;
        let text_of = |n: &ViewNode| {
            let own = n.text.clone().or(n.description.clone()).or(n.hint.clone());
            own.or_else(|| n.iter().find_map(|c| c.text.clone().or(c.description.clone())))
                .unwrap_or_default()
        };
        let name_of =
            |n: &ViewNode| format!("{} {} {}", n.class, n.id.clone().unwrap_or_default(), text_of(n));
        let is_seen =
            |n: &ViewNode| n.bounds.right > n.bounds.left && n.bounds.bottom > n.bounds.top && n.enabled;
        let nodes: Vec<&ViewNode> = top.iter().filter(|n| is_seen(n)).collect();
        if let Some(field) = nodes.iter().find(|n| n.editable && !self.tapped.contains(&name_of(n))) {
            self.tapped.insert(name_of(field));
            let done = self.tap(field).and_then(|()| {
                self.wait(100, 2000);
                self.ask(Request::Text { text: "hello 1".to_owned() }).map(|_| ())
            });
            return Some(done.map(|()| format!("type into {}", name_of(field))));
        }
        let new: Vec<&&ViewNode> = nodes
            .iter()
            .filter(|n| n.clickable && !n.editable && !self.tapped.contains(&name_of(n)))
            .collect();
        let score = |n: &ViewNode| {
            let text = text_of(n).to_lowercase();
            if AWAY.iter().any(|w| text.contains(w)) {
                return 3;
            }
            i32::from(!FORWARD.iter().any(|w| text == *w || text.starts_with(&format!("{w} "))))
        };
        if let Some(node) = new.into_iter().min_by_key(|n| score(n)).filter(|n| score(n) < 3) {
            self.tapped.insert(name_of(node));
            return Some(self.tap(node).map(|()| format!("tap {}", name_of(node))));
        }
        let list = nodes
            .iter()
            .find(|n| n.scrollable && !self.tapped.contains(&format!("scroll {}", name_of(n))))?;
        self.tapped.insert(format!("scroll {}", name_of(list)));
        Some(self.drag(list).map(|()| format!("scroll {}", name_of(list))))
    }
}
