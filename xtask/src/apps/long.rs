//! Keeps an app busy for a long time: `apps FOLDER [NAME...] --long SECONDS`.
//!
//! Some faults come only after a minute, for example when a thread of a pool ends whose memory was packed in the meantime. No script
//! lasts so long, and an app that rests does less.

use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::driver::{Driver, Refused};

const WIDTH: u32 = 720;
const HEIGHT: u32 = 1280;
/// How often the pictures of the app are counted.
const LOOK: Duration = Duration::from_millis(500);
/// An app with fewer pictures since the last look gets a touch. With fewer in two looks, the session takes it for one that rests.
const FEW: u64 = 4;
/// A touch can close an app. It starts again so often, each time for the whole time.
const STARTS: usize = 4;
/// How long the first picture may take on a computer with much other work.
const START: Duration = Duration::from_secs(60);

/// What an app has done.
#[derive(Debug, Default, PartialEq)]
pub struct Busy {
    seconds: f64,
    pictures: u64,
    looks: usize,
    /// How many looks have found an app that rests in spite of the touches.
    still: usize,
    starts: usize,
    /// The app has closed itself each time before the end.
    closes: bool,
    /// Memory after a third of the time and at the end, in MB.
    memory: [u64; 2],
}

impl Busy {
    /// Whether the app has rested so much, or lived so shortly, that the run says little.
    pub fn is_idle(&self) -> bool {
        self.closes || self.still * 2 > self.looks
    }
}

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.closes {
            return write!(f, "closes itself, {} times in a row", self.starts);
        }
        let share = self.still * 100 / self.looks.max(1);
        let rate = self.pictures as f64 / self.seconds.max(0.1);
        let [early, late] = self.memory;
        write!(f, "{:.0} s, {rate:.0} pictures/s, still for {share} %, {early} to {late} MB", self.seconds)?;
        if self.starts > 1 { write!(f, ", start number {}", self.starts) } else { Ok(()) }
    }
}

/// Fingers at places that look random and are the same in each run.
struct Touches(u64);

impl Touches {
    fn new(name: &str) -> Self {
        Self(
            name.bytes().fold(0x9e37_79b9_7f4a_7c15, |all, byte| {
                (all ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
            }),
        )
    }

    fn below(&mut self, end: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 32) as u32 % end
    }

    /// Buttons are pressed, lists move. The edges are left out, because the way back of most apps is there.
    fn next(&mut self) -> (&'static str, Value) {
        let (x, y) = (WIDTH / 8 + self.below(WIDTH * 3 / 4), HEIGHT / 4 + self.below(HEIGHT / 2));
        match self.below(4) {
            0 | 1 => ("tap_at", json!({ "x": x, "y": y })),
            2 => ("swipe", json!({ "from": [x, y], "to": [WIDTH - x, y], "duration_ms": 300 })),
            _ => ("swipe", json!({ "from": [x, y], "to": [x, HEIGHT - y], "duration_ms": 300 })),
        }
    }

    /// A tap on one of the views that can be pressed. Many pages have all of them near an edge.
    fn press(&mut self, tree: &Value) -> (&'static str, Value) {
        let mut middles = Vec::new();
        find_buttons(tree, &mut middles);
        let Some(count) = u32::try_from(middles.len()).ok().filter(|n| *n > 0) else { return self.next() };
        let (x, y) = middles[self.below(count) as usize];
        ("tap_at", json!({ "x": x, "y": y }))
    }
}

/// The middles of the visible views that react to a tap, without the way back in the corner.
fn find_buttons(tree: &Value, middles: &mut Vec<(u64, u64)>) {
    const CORNER: u64 = 112;
    let side =
        |name: &str, end: u32| tree["bounds"][name].as_f64().unwrap_or(0.0).clamp(0.0, end.into()) as u64;
    let (left, right) = (side("left", WIDTH), side("right", WIDTH));
    let (top, bottom) = (side("top", HEIGHT), side("bottom", HEIGHT));
    let middle = ((left + right) / 2, (top + bottom) / 2);
    let is_visible = right > left + 1 && bottom > top + 1;
    if tree["clickable"] == true && is_visible && (middle.0 > CORNER || middle.1 > CORNER) {
        middles.push(middle);
    }
    let children = tree.as_array().or_else(|| tree["children"].as_array());
    children.into_iter().flatten().for_each(|child| find_buttons(child, middles));
}

/// Runs an app without a network for so long. The error tells how it has ended. An error with one of the texts in `allowed` is
/// the app's own, so it starts again as if it had closed itself.
pub fn run(
    driver: &mut Driver,
    name: &str,
    apk: &Path,
    own: &Value,
    allowed: &[String],
    time: Duration,
) -> Result<Busy, String> {
    let mut start = json!({
        "apk": apk, "width": WIDTH, "height": HEIGHT, "density": 320, "locale": "en-US", "offline": true,
    });
    if let (Some(start), Some(own)) = (start.as_object_mut(), own.as_object()) {
        start.extend(own.clone());
    }
    let mut touches = Touches::new(name);
    for starts in 1..=STARTS {
        let from = driver.event_count();
        let running = driver.ask("start", &start).map_err(|e| format!("the start: {e}"))?;
        let app = running["id"].as_str().ok_or("the start gives no number")?.to_owned();
        let is_first = |e: &Value| e["event"] == "first_frame" || e["event"] == "ended";
        driver.event(from, START, is_first).ok_or("no picture after a minute")?;
        let begin = Instant::now();
        match keep_busy(driver, &app, &mut touches, time) {
            Ok(busy) => {
                driver.ask("stop", &json!({ "app": app })).map_err(|e| format!("the end: {e}"))?;
                return Ok(Busy { starts, ..busy });
            }
            Err(refused) => {
                let ended = driver.event(from, Duration::from_secs(2), |e| e["event"] == "ended");
                let end = ended.map_or(Value::Null, |(_, event)| event);
                let closes = closes_itself(&end, allowed);
                if !closes {
                    let after = begin.elapsed().as_secs_f64();
                    let why = end["trace"].as_str().map_or_else(|| refused.to_string(), str::to_owned);
                    return Err(format!("it has ended after {after:.0} s: {why}"));
                }
            }
        }
    }
    Ok(Busy { starts: STARTS, closes: true, ..Busy::default() })
}

fn closes_itself(end: &Value, allowed: &[String]) -> bool {
    let trace = end["trace"].as_str().unwrap_or_default();
    end["reason"] == "stopped"
        || end["reason"] == "finished" && end["code"] == 0
        || allowed.iter().any(|text| trace.contains(text.as_str()))
}

fn keep_busy(driver: &mut Driver, app: &str, touches: &mut Touches, time: Duration) -> Result<Busy, Refused> {
    let mut act = |action: &str, arguments: &Value| {
        driver.ask("act", &json!({ "app": app, "action": action, "arguments": arguments }))
    };
    let number = |stats: &Value, name: &str| stats[name].as_u64().unwrap_or(0);
    let (begin, mut busy) = (Instant::now(), Busy::default());
    let first = number(&act("stats", &json!({}))?, "frames");
    let (mut before, mut last) = (first, FEW);
    // The touch since the last look, and one that has moved something.
    let (mut touch, mut good) = (None, None);
    while begin.elapsed() < time {
        std::thread::sleep(LOOK);
        let stats = act("stats", &json!({}))?;
        let now = number(&stats, "frames");
        busy.looks += 1;
        busy.pictures = now.saturating_sub(first);
        let memory = number(&stats, "memory_bytes") >> 20;
        if begin.elapsed() < time / 3 {
            busy.memory[0] = memory;
        }
        busy.memory[1] = memory;
        let new = now.saturating_sub(before);
        busy.still += usize::from(new + last < FEW);
        if new < FEW {
            let (action, arguments) = match good.take() {
                Some(touch) => touch,
                // The last one has moved nothing.
                None if touch.is_some() => touches.press(&act("view_tree", &json!({}))?),
                None => touches.next(),
            };
            act(action, &arguments)?;
            touch = Some((action, arguments));
        } else if let Some(touch) = touch.take() {
            // It comes again when the app gets quiet.
            good = Some(touch);
        }
        (before, last) = (now, new);
    }
    Ok(Busy { seconds: begin.elapsed().as_secs_f64(), ..busy })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touches_stay_on_the_screen() {
        let (mut touches, mut again) = (Touches::new("a.b"), Touches::new("a.b"));
        let mut kinds = std::collections::BTreeSet::new();
        for _ in 0..500 {
            let (action, arguments) = touches.next();
            assert_eq!((action, arguments.clone()), again.next());
            let is_inside = |x: &Value, y: &Value| {
                (1..u64::from(WIDTH)).contains(&x.as_u64().unwrap())
                    && (1..u64::from(HEIGHT)).contains(&y.as_u64().unwrap())
            };
            if action == "tap_at" {
                assert!(is_inside(&arguments["x"], &arguments["y"]), "{arguments}");
            } else {
                for end in ["from", "to"] {
                    assert!(is_inside(&arguments[end][0], &arguments[end][1]), "{arguments}");
                }
            }
            kinds.insert(action);
        }
        assert_eq!(kinds.len(), 2);
    }

    #[test]
    fn views_at_the_edge_are_pressed() {
        let view = |clickable: bool, left: i32, top: i32, right: i32, bottom: i32, children: Value| {
            let bounds = json!({ "left": left, "top": top, "right": right, "bottom": bottom });
            json!({ "clickable": clickable, "bounds": bounds, "children": children })
        };
        let back = view(true, 0, 0, 112, 112, json!([]));
        let below = view(true, 0, 1300, 720, 1400, json!([]));
        let next = view(true, 160, 1098, 560, 1316, json!([]));
        let text = view(false, 0, 200, 720, 900, json!([]));
        let page = |children: Value| view(false, 0, 0, 720, 1280, children);
        let mut touches = Touches::new("a.b");
        let press = touches.press(&page(json!([back, page(json!([text, next])), below])));
        assert_eq!(press, ("tap_at", json!({ "x": 360, "y": 1189 })));
        // Without such a view, a finger goes anywhere.
        let mut same = Touches::new("a.b");
        assert_eq!(Touches::new("a.b").press(&json!([page(json!([back, text]))])), same.next());
    }

    #[test]
    fn a_crash_is_no_end_by_the_app() {
        let allowed = ["no such page".to_owned()];
        assert!(closes_itself(&json!({ "reason": "finished", "code": 0 }), &[]));
        assert!(!closes_itself(&json!({ "reason": "finished", "code": 1 }), &allowed));
        let crash = json!({ "reason": "crashed", "trace": "java.lang.Error: no such page\n\tat a.b" });
        assert!(!closes_itself(&crash, &[]));
        assert!(closes_itself(&crash, &allowed));
    }

    #[test]
    fn an_app_that_stands_still_proves_nothing() {
        let busy = Busy {
            seconds: 130.0,
            pictures: 7800,
            looks: 260,
            still: 13,
            starts: 1,
            closes: false,
            memory: [80, 82],
        };
        assert!(!busy.is_idle());
        assert_eq!(busy.to_string(), "130 s, 60 pictures/s, still for 5 %, 80 to 82 MB");
        assert!(Busy { still: 131, ..busy }.is_idle());
        let closed = Busy { starts: 4, closes: true, ..Busy::default() };
        assert!(closed.is_idle());
        assert_eq!(closed.to_string(), "closes itself, 4 times in a row");
    }
}
