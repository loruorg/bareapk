//! What the embedder wants from a page in the browser.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::super::second::{Order, script_in};
use super::super::trips::{Document, Own};
use super::super::{events, requests};
use super::{Core, State};
use crate::page::*;
use crate::url::scheme;

const SCALE: &str = "visualViewport.scale";
/// How long a finger rests for a long click.
const HOLD: Duration = Duration::from_millis(700);

impl Core {
    /// Loads the pictures that the settings allow only now. Apps let the words of a page come first in this way.
    fn load_kept_back(&self) {
        let urls: Vec<String> = {
            let mut state = self.state.lock();
            let State { settings, kept_back, .. } = &mut *state;
            kept_back.extract_if(|url| !requests::keeps_back(settings, url)).collect()
        };
        if !urls.is_empty() {
            self.ask_agent(format!("bareapk.loadPictures({})", json!(urls)), |_| {});
        }
    }

    fn load_again(&self) {
        let (place, entry) = {
            let state = self.state.lock();
            let entry = state.entries.get(state.current).map(|(id, _)| *id);
            let form = entry.and_then(|id| state.forms.get(&id)).and_then(|form| form.body.clone());
            (state.place.clone(), entry.map(|id| (id, form)))
        };
        if let Some((id, form)) = entry {
            self.go_or_load(id, form.map_or(Own::Entry(id), |body| Own::Post { body }));
        }
        if let Some(place) = place {
            self.finish_scripts();
            place.send("Page.reload", json!({}));
        }
    }

    /// Goes where the embedder wants. `is_second` if a browser has ended on the way there.
    pub(in super::super) fn go_to(&self, load: Load, is_second: bool) {
        self.need(move |me, place| {
            if let Load::Url { url, .. } = &load
                && let Some(script) = script_in(url)
            {
                return me.run_script(place, decode_percent(script), None);
            }
            me.state.lock().order = Order::of(&load, is_second);
            match load {
                Load::Url { url, headers } if scheme(&url).as_deref() == Some("data") => {
                    me.load_from_address(place, &url, headers);
                }
                Load::Url { url, headers } => me.navigate(place, &url, Own::Url { headers }, None),
                Load::Post { url, body } => {
                    me.navigate(place, &url, Own::Post { body: Arc::new(body) }, None)
                }
                Load::Data { body, mime, base, history } => {
                    let shown = history.unwrap_or_else(|| "about:blank".into());
                    let (body, encoding) = (Arc::new(body), Some("utf-8".into()));
                    me.load_data(
                        place,
                        Document { body, mime, encoding, known: "about:blank".into(), shown },
                        base,
                    );
                }
            }
        });
    }
}

impl Page for Core {
    fn engine(&self) -> EngineKind {
        EngineKind::Browser
    }

    fn load(&self, load: Load) {
        self.go_to(load, false);
    }

    fn reload(&self) {
        self.need(|me, _| {
            let is_form = {
                let state = me.state.lock();
                state.entries.get(state.current).is_some_and(|(id, _)| state.forms.contains_key(id))
            };
            if !is_form {
                return me.load_again();
            }
            let weak = me.me.clone();
            let reply = Box::new(move |is_sent| {
                if let Some(me) = weak.upgrade().filter(|_| is_sent) {
                    me.when_there(|me, _| me.load_again());
                }
            });
            me.client.ask(Question::Resubmit { reply });
        });
    }

    fn stop(&self) {
        self.when_there(|_, place| place.send("Page.stopLoading", json!({})));
    }

    fn go(&self, steps: i32) {
        self.when_there(move |me, place| {
            let target = {
                let state = me.state.lock();
                let at = usize::try_from(state.current as i64 + i64::from(steps));
                at.ok().and_then(|at| state.entries.get(at)).map(|(id, _)| *id)
            };
            if let Some(id) = target {
                me.go_to_entry(place, id);
            }
        });
    }

    fn clear_history(&self, done: Reply<()>) {
        self.when_there(move |me, place| {
            // The current entry stays, also in the browser.
            let _ = place.call("Page.resetNavigationHistory", json!({}));
            me.state.lock().first_entry = None;
            done(());
            me.read_history(place, Vec::new());
        });
    }

    fn restore(&self, entries: Vec<Entry>, current: usize) {
        // The browser cannot take a history, so the pages before the current one are loaded when somebody goes back.
        if let Some(entry) = entries.get(current) {
            self.load(Load::Url { url: entry.url.clone(), headers: Vec::new() });
        }
    }

    fn set_settings(&self, settings: Settings) {
        if !settings.needs_gesture_for_media && !self.host.allow_sound() {
            let text = "the sound of this page waits for a touch, because the browser started for a page that wants that";
            self.client.event(Event::Note(text.into()));
        }
        let is_new = {
            let mut state = self.state.lock();
            let is_new = state.settings != settings;
            state.settings = settings;
            is_new && state.place.is_some()
        };
        if is_new {
            self.when_there(|me, place| {
                me.apply_settings(place);
                me.apply_size(place);
                me.install_scripts(place);
                me.load_kept_back();
            });
        }
    }

    fn set_size(&self, size: Size) {
        let is_new = {
            let mut state = self.state.lock();
            state.old_sizes = 0;
            std::mem::replace(&mut state.size, size) != size
        };
        if is_new {
            self.when_there(|me, place| {
                me.apply_size(place);
                me.cast(place);
            });
        }
    }

    fn set_sight(&self, sight: Sight) {
        let was = {
            let mut state = self.state.lock();
            if sight == Sight::Hidden {
                state.flow.is_hidden();
            }
            std::mem::replace(&mut state.sight, sight)
        };
        if was != sight {
            self.when_there(|me, place| me.apply_sight(place));
        }
    }

    fn set_location(&self, at: Option<Location>) {
        if self.state.lock().knows_location {
            self.when_there(move |me, place| me.tell_location(place, at));
        }
    }

    fn set_motion(&self, motion: Motion) {
        let was = std::mem::replace(&mut self.state.lock().motion, motion);
        if was != motion {
            self.when_there(|me, place| me.apply_motion(place));
        }
    }

    fn set_focused(&self, focused: bool) {
        {
            let mut state = self.state.lock();
            if !focused && state.focus.is_none() {
                return;
            }
            state.focus = Some(focused);
        }
        self.when_there(|me, place| me.apply_focus(place));
    }

    fn picture(&self) -> Picture {
        self.picture.lock().clone()
    }

    fn input(&self, input: Input) {
        self.when_there(move |me, place| me.send_input(place, input));
    }

    fn scroll_to(&self, x: i32, y: i32) {
        let density = self.state.lock().size.density.max(0.1);
        let (x, y) = (x as f32 / density, y as f32 / density);
        // The visible part can be smaller than the window when the page is zoomed.
        self.ask_agent(
            format!(
                "scrollTo({{left:{x}/visualViewport.scale,top:{y}/visualViewport.scale,behavior:'instant'}})"
            ),
            |_| {},
        );
    }

    fn zoom_by(&self, factor: f32, around: Option<(f32, f32)>) {
        self.when_there(move |me, place| {
            let (size, density) = (me.state.lock().size, me.host.density().max(0.1));
            let (x, y) = around.unwrap_or((size.width as f32 / 2.0, size.height as f32 / 2.0));
            let params = json!({ "x": x / density, "y": y / density, "scaleFactor": factor,
                "relativeSpeed": 8000, "gestureSourceType": "touch" });
            let (weak, place) = (me.me.clone(), place.clone());
            me.ask_agent(SCALE.into(), move |before| {
                let next = place.clone();
                place.ask("Input.synthesizePinchGesture", params, move |_| {
                    let Some(me) = weak.upgrade() else { return };
                    me.ask_agent(SCALE.into(), move |after| {
                        let (Some(before), Some(after)) = (before.as_f64(), after.as_f64()) else { return };
                        // A page that has just come takes no gesture yet.
                        if (after - before).abs() < 0.001 {
                            let scale = json!({ "pageScaleFactor": before * f64::from(factor) });
                            next.send("Emulation.setPageScaleFactor", scale);
                        }
                    });
                });
            });
        });
    }

    fn evaluate(&self, script: String, reply: Option<Reply<String>>) {
        self.need(move |me, place| me.run_script(place, script, reply));
    }

    fn add_object(&self, name: String, id: u64, methods: Vec<String>) {
        self.state.lock().objects.insert(name, (id, methods));
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn remove_object(&self, name: String) {
        self.state.lock().objects.remove(&name);
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn add_script(&self, id: u64, script: String, origins: Vec<String>) {
        self.state.lock().scripts.insert(id, (script, origins));
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn remove_script(&self, id: u64) {
        self.state.lock().scripts.remove(&id);
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn listen(&self, id: u64, name: String, origins: Vec<String>) {
        self.state.lock().listeners.insert(name, (id, origins));
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn stop_listening(&self, name: String) {
        self.state.lock().listeners.remove(&name);
        self.when_there(|me, place| me.install_scripts(place));
    }

    fn open_channel(&self, first: u64, second: u64) {
        let peers = &mut self.state.lock().channels.peers;
        peers.insert(first, second);
        peers.insert(second, first);
    }

    fn post_to_port(&self, port: u64, message: Message) {
        let (context, target) = {
            let channels = &mut self.state.lock().channels;
            channels.moved.extend(&message.ports);
            if let Some((context, listener)) = channels.answers.get(&port) {
                (Some(*context), *listener)
            } else if let Some(peer) = channels.peers.get(&port).copied() {
                if !channels.moved.contains(&peer) {
                    // Both ends belong to the embedder.
                    let client = self.client.clone();
                    return self.host.run(move |_| client.message(peer, message));
                }
                (None, peer)
            } else {
                (None, port)
            }
        };
        self.call_objects(context, format!("post({target},{})", message_json(&message)));
    }

    fn close_port(&self, port: u64) {
        let target = self.state.lock().channels.peers.remove(&port).unwrap_or(port);
        self.call_objects(None, format!("close({target})"));
    }

    fn post_to_window(&self, message: Message, origin: String) {
        self.state.lock().channels.moved.extend(&message.ports);
        self.call_objects(None, format!("window({},{})", message_json(&message), json!(origin)));
    }

    fn find(&self, text: String) {
        self.find_with(format!("bareapk.find({})", json!(text)));
    }

    fn find_next(&self, forward: bool) {
        self.find_with(format!("bareapk.findNext({forward})"));
    }

    fn clear_find(&self) {
        self.ask_agent("bareapk.clearFind()".into(), |_| {});
    }

    fn hit(&self, x: f32, y: f32, reply: Reply<Hit>) {
        let me = self.me.clone();
        self.ask_agent(self.at_place("hit", x, y), move |hit| {
            let text = |name: &str| hit[name].as_str().map(str::to_owned);
            let known = |url: String| me.upgrade().map_or_else(|| url.clone(), |me| me.known(&url));
            reply(Hit {
                link: text("link").map(known),
                link_text: text("text").unwrap_or_default(),
                picture: text("picture"),
                is_editable: hit["edit"].as_bool().unwrap_or_default(),
            });
        });
    }

    fn has_pictures(&self, reply: Reply<bool>) {
        self.ask_agent("bareapk.hasPictures()".into(), move |v| reply(v.as_bool().unwrap_or_default()));
    }

    fn tree(&self, reply: Reply<Vec<Node>>) {
        let density = self.state.lock().size.density.max(0.1);
        let me = self.me.clone();
        self.ask_agent("bareapk.tree()".into(), move |root| {
            if let Some(me) = me.upgrade().filter(|_| !root.is_null()) {
                me.state.lock().told = Some(Instant::now());
            }
            reply(if root.is_null() { Vec::new() } else { vec![events::node(&root, density)] });
        });
    }

    fn act(&self, node: i32, action: NodeAction) {
        let (name, value) = match &action {
            NodeAction::SetText(text) => ("SetText".into(), json!(text)),
            NodeAction::SetSelection(start, end) => ("SetSelection".into(), json!([start, end])),
            NodeAction::LongClick => ("Click".into(), Value::Null),
            other => (format!("{other:?}"), Value::Null),
        };
        let (me, density) = (self.me.clone(), self.state.lock().size.density.max(0.1));
        self.ask_agent(format!("bareapk.act({node},{name:?},{value})"), move |at| {
            // A tap goes the way of a finger, so that the page sees what it expects.
            let (Some(x), Some(y), Some(me)) = (at[0].as_f64(), at[1].as_f64(), me.upgrade()) else { return };
            let finger = Finger { id: 0, x: x as f32 * density, y: y as f32 * density, pressure: 1.0 };
            me.input(Input::Touch { action: TouchAction::Down, fingers: vec![finger] });
            let up = Input::Touch { action: TouchAction::Up, fingers: Vec::new() };
            if action != NodeAction::LongClick {
                return me.input(up);
            }
            let weak = me.me.clone();
            me.host.later.run_at(Instant::now() + HOLD, move || {
                if let Some(me) = weak.upgrade() {
                    me.input(up);
                }
            });
        });
    }

    fn when_drawn(&self, reply: Reply<()>) {
        let me = self.me.clone();
        // Two frames later the document of this moment is in a picture, if it looks different at all.
        self.ask_agent("1".into(), move |_| {
            let Some(me) = me.upgrade() else { return reply(()) };
            me.when_there(move |me, place| {
                let script = "new Promise(d=>requestAnimationFrame(()=>requestAnimationFrame(()=>d(1))))";
                let _ = place.call("Runtime.evaluate", json!({ "expression": script, "awaitPromise": true }));
                me.state.lock().drawn.push(reply);
                me.cast(place);
            });
        });
    }

    fn archive(&self, reply: Reply<Option<Vec<u8>>>) {
        self.when_there(move |_, place| {
            let done = place.call("Page.captureSnapshot", json!({ "format": "mhtml" }));
            reply(done.ok().and_then(|d| Some(d["data"].as_str()?.as_bytes().to_vec())));
        });
    }

    fn print(&self, (width, height): (f32, f32), reply: Reply<Option<Vec<u8>>>) {
        self.when_there(move |_, place| {
            let params = json!({ "paperWidth": width, "paperHeight": height, "printBackground": false });
            let done = place.call("Page.printToPDF", params);
            use base64::Engine;
            let file =
                done.ok().and_then(|d| base64::prelude::BASE64_STANDARD.decode(d["data"].as_str()?).ok());
            reply(file);
        });
    }

    fn is_touch_free(&self, reply: Reply<bool>) {
        self.ask_agent("bareapk.isTouchFree()".into(), move |is_free| {
            reply(is_free.as_bool().unwrap_or(true))
        });
    }

    fn select_at(&self, x: f32, y: f32, reply: Reply<bool>) {
        self.ask_agent(self.at_place("selectAt", x, y), move |is_there| {
            reply(is_there.as_bool().unwrap_or_default())
        });
    }

    fn select_to(&self, x: f32, y: f32) {
        self.ask_agent(self.at_place("selectTo", x, y), |_| {});
    }

    fn select_all(&self) {
        self.ask_agent("bareapk.selectAll()".into(), |_| {});
    }

    fn clear_selection(&self) {
        self.ask_agent("bareapk.clearSelection()".into(), |_| {});
    }

    fn exit_fullscreen(&self) {
        self.evaluate("document.exitFullscreen()".into(), None);
    }

    fn adopt(&self, window: Window) {
        let place = window.0.place;
        let me = self.me.clone();
        self.host.run(move |_| {
            if let Some(me) = me.upgrade() {
                me.settle(&place);
                // It can share this with the page that has opened it.
                me.find_window(&place);
            }
        });
    }

    fn clear_cache(&self) {
        self.when_there(|_, place| place.send("Network.clearBrowserCache", json!({})));
    }

    fn close(&self) {
        if self.is_closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let place = {
            let mut state = self.state.lock();
            state.forget_waiting();
            state.place.take()
        };
        *self.picture.lock() = Picture::None;
        if let (Some(place), Some(me)) = (place, self.me.upgrade()) {
            self.host.run(move |_| me.leave(&place));
        }
    }
}

fn message_json(message: &Message) -> Value {
    use base64::Engine;
    let bytes = message.bytes.as_ref().map(|b| base64::prelude::BASE64_STANDARD.encode(b));
    json!({ "text": message.text, "bytes": bytes, "ports": message.ports })
}

fn decode_percent(text: &str) -> String {
    crate::url::decode_percent(text.as_bytes())
        .map_or_else(|| text.to_owned(), |bytes| String::from_utf8(bytes).unwrap_or_else(|_| text.to_owned()))
}
