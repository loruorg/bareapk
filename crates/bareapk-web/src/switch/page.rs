//! A page as the embedder sees it, whichever engine shows it.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::reply::{sure, sure_or};
use super::{Past, Switch};
use crate::page::*;
use crate::url;

impl Page for Switch {
    fn engine(&self) -> EngineKind {
        if self.state.lock().browser.is_some() { EngineKind::Browser } else { EngineKind::Small }
    }

    fn load(&self, load: Load) {
        if let Some(browser) = self.browser() {
            return browser.load(load);
        }
        if let Load::Url { url, .. } = &load
            && url::scheme(url).as_deref() == Some("javascript")
        {
            return self.in_browser("a script runs in it", move |page| page.load(load));
        }
        self.run(move |me| match me.browser() {
            Some(browser) => browser.load(load),
            None => me.show(load, None, 0),
        });
    }

    fn reload(&self) {
        if let Some(browser) = self.browser() {
            return browser.reload();
        }
        self.run(|me| {
            let page = {
                let state = me.state.lock();
                state.past.get(state.current).cloned().map(|p| (p, state.current))
            };
            if let Some((page, at)) = page {
                me.show(page.load, Some(at), page.scroll);
            }
        });
    }

    fn stop(&self) {
        if let Some(browser) = self.browser() {
            browser.stop();
        }
        self.state.lock().turn += 1;
    }

    fn go(&self, steps: i32) {
        if let Some(browser) = self.browser() {
            // Pages from before the browser came are loaded there too, as far as somebody goes back.
            let before = {
                let state = self.state.lock();
                state.past.clone()
            };
            if before.is_empty() || steps >= 0 {
                return browser.go(steps);
            }
            return self.run(move |me| me.go_back_over(browser, steps, &before));
        }
        self.run(move |me| {
            let page = {
                let state = me.state.lock();
                let at = usize::try_from(state.current as i64 + i64::from(steps)).ok();
                at.and_then(|at| state.past.get(at).cloned().map(|p| (p, at)))
            };
            if let Some((page, at)) = page {
                me.show(page.load, Some(at), page.scroll);
            }
        });
    }

    fn clear_history(&self, done: Reply<()>) {
        let event = {
            let mut state = self.state.lock();
            if state.browser.is_some() {
                state.past.clear();
                None
            } else {
                let at = state.current;
                state.past = state.past.get(at).cloned().into_iter().collect();
                state.current = 0;
                let entries = state.past.iter().map(|p| p.entry.clone()).collect();
                Some(Event::History { entries, current: 0 })
            }
        };
        if let Some(browser) = self.browser() {
            return browser.clear_history(done);
        }
        done(());
        if let Some(event) = event {
            self.client.event(event);
        }
    }

    fn restore(&self, entries: Vec<Entry>, current: usize) {
        if let Some(browser) = self.browser() {
            return browser.restore(entries, current);
        }
        self.run(move |me| {
            let load = |e: &Entry| Load::Url { url: e.url.clone(), headers: Headers::new() };
            let past = |e: Entry| Past { load: load(&e), entry: e, scroll: 0 };
            let Some(wanted) = entries.get(current).map(load) else { return };
            {
                let mut state = me.state.lock();
                state.past = entries.into_iter().map(past).collect();
                state.current = current;
            }
            me.show(wanted, Some(current), 0);
        });
    }

    fn set_settings(&self, settings: Settings) {
        let (is_new, browser) = {
            let mut state = self.state.lock();
            let is_new = state.settings != settings;
            state.settings = settings.clone();
            (is_new, state.browser.clone())
        };
        match browser {
            Some(browser) => browser.set_settings(settings),
            None if is_new => self.run(|me| me.refresh()),
            None => {}
        }
    }

    fn set_size(&self, size: Size) {
        let (is_new, browser) = {
            let mut state = self.state.lock();
            (std::mem::replace(&mut state.size, size) != size, state.browser.clone())
        };
        match browser {
            Some(browser) => browser.set_size(size),
            None if is_new => self.run(|me| me.refresh()),
            None => {}
        }
    }

    fn set_sight(&self, sight: Sight) {
        self.state.lock().sight = sight;
        if let Some(browser) = self.browser() {
            browser.set_sight(sight);
        }
    }

    fn set_location(&self, at: Option<Location>) {
        if let Some(browser) = self.browser() {
            browser.set_location(at);
        }
    }

    fn set_motion(&self, motion: Motion) {
        self.state.lock().motion = motion;
        if let Some(browser) = self.browser() {
            browser.set_motion(motion);
        }
    }

    fn set_focused(&self, focused: bool) {
        self.state.lock().is_focused = focused;
        if let Some(browser) = self.browser() {
            browser.set_focused(focused);
        }
    }

    fn picture(&self) -> Picture {
        match self.browser().map(|b| b.picture()) {
            Some(Picture::None) | None => self.small_picture(),
            Some(picture) => {
                // From here on nobody needs the page of the small engine.
                let old = self.state.lock().now.take();
                drop(old);
                picture
            }
        }
    }

    fn input(&self, input: Input) {
        if let Some(browser) = self.browser() {
            return browser.input(input);
        }
        match input {
            Input::Touch { action, fingers } => self.touch(action, &fingers),
            Input::Wheel { dy, .. } => {
                let y = self.state.lock().scroll + dy.round() as i32;
                self.move_to(y);
            }
            Input::Key(key) if !key.is_down => self.key_done(key.id, false),
            Input::Key(key) => {
                let (y, room) = {
                    let state = self.state.lock();
                    (state.scroll, state.size.height as i32)
                };
                let line = (40.0 * self.state.lock().size.density) as i32;
                let step = room * 7 / 8;
                let has_moved = match key.key.as_str() {
                    "ArrowDown" => self.move_to(y + line),
                    "ArrowUp" => self.move_to(y - line),
                    "PageDown" | " " => self.move_to(y + step),
                    "PageUp" => self.move_to(y - step),
                    "Home" => self.move_to(0),
                    "End" => self.move_to(i32::MAX),
                    _ => false,
                };
                self.key_done(key.id, has_moved);
            }
            _ => {}
        }
    }

    fn scroll_to(&self, x: i32, y: i32) {
        if let Some(browser) = self.browser() {
            return browser.scroll_to(x, y);
        }
        self.state.lock().fling = None;
        self.move_to(y);
    }

    fn zoom_by(&self, factor: f32, around: Option<(f32, f32)>) {
        self.in_browser("somebody zooms", move |page| page.zoom_by(factor, around));
    }

    fn evaluate(&self, script: String, reply: Option<Reply<String>>) {
        let reply = reply.map(|reply| sure_or(reply, || "null".into()));
        self.in_browser("a script runs in it", move |page| page.evaluate(script, reply));
    }

    fn add_object(&self, name: String, id: u64, methods: Vec<String>) {
        self.state.lock().kept.objects.insert(name.clone(), (id, methods.clone()));
        if let Some(browser) = self.browser() {
            browser.add_object(name, id, methods);
        }
    }

    fn remove_object(&self, name: String) {
        self.state.lock().kept.objects.remove(&name);
        if let Some(browser) = self.browser() {
            browser.remove_object(name);
        }
    }

    fn add_script(&self, id: u64, script: String, origins: Vec<String>) {
        self.state.lock().kept.scripts.insert(id, (script.clone(), origins.clone()));
        if let Some(browser) = self.browser() {
            browser.add_script(id, script, origins);
        }
    }

    fn remove_script(&self, id: u64) {
        self.state.lock().kept.scripts.remove(&id);
        if let Some(browser) = self.browser() {
            browser.remove_script(id);
        }
    }

    fn listen(&self, id: u64, name: String, origins: Vec<String>) {
        self.state.lock().kept.listeners.insert(name.clone(), (id, origins.clone()));
        if let Some(browser) = self.browser() {
            browser.listen(id, name, origins);
        }
    }

    fn stop_listening(&self, name: String) {
        self.state.lock().kept.listeners.remove(&name);
        if let Some(browser) = self.browser() {
            browser.stop_listening(name);
        }
    }

    fn open_channel(&self, first: u64, second: u64) {
        self.in_browser("messages go to it", move |page| page.open_channel(first, second));
    }

    fn post_to_port(&self, port: u64, message: Message) {
        self.in_browser("messages go to it", move |page| page.post_to_port(port, message));
    }

    fn close_port(&self, port: u64) {
        if let Some(browser) = self.browser() {
            browser.close_port(port);
        }
    }

    fn post_to_window(&self, message: Message, origin: String) {
        self.in_browser("messages go to it", move |page| page.post_to_window(message, origin));
    }

    fn find(&self, text: String) {
        if let Some(browser) = self.browser() {
            return browser.find(text);
        }
        self.run(move |me| {
            me.state.lock().words = text;
            me.refresh();
            me.mark(0);
        });
    }

    fn find_next(&self, forward: bool) {
        if let Some(browser) = self.browser() {
            return browser.find_next(forward);
        }
        self.run(move |me| {
            let next = {
                let state = me.state.lock();
                let count = state.now.as_ref().map_or(0, |n| n.drawn.found());
                if count == 0 {
                    return;
                }
                let step = if forward { 1 } else { count - 1 };
                (state.current_word + step) % count
            };
            me.mark(next);
        });
    }

    fn clear_find(&self) {
        if let Some(browser) = self.browser() {
            return browser.clear_find();
        }
        self.run(|me| {
            if !std::mem::take(&mut me.state.lock().words).is_empty() {
                me.refresh();
            }
        });
    }

    fn hit(&self, x: f32, y: f32, reply: Reply<Hit>) {
        if let Some(browser) = self.browser() {
            return browser.hit(x, y, sure(reply));
        }
        let hit = self.hit_at(x, y);
        reply(Hit { link: hit.link, link_text: hit.text, picture: hit.picture, is_editable: hit.is_field });
    }

    fn has_pictures(&self, reply: Reply<bool>) {
        match self.browser() {
            Some(browser) => browser.has_pictures(sure(reply)),
            None => reply(self.state.lock().now.as_ref().is_some_and(|n| n.source.has_pictures())),
        }
    }

    fn tree(&self, reply: Reply<Vec<Node>>) {
        if let Some(browser) = self.browser() {
            return browser.tree(sure(reply));
        }
        let tree = {
            let mut state = self.state.lock();
            let (scroll, height) = (state.scroll, state.size.height as i32);
            state.now.as_mut().and_then(|now| {
                let mut root = now.source.clone().tree(&mut now.drawn)?;
                root.is_scrollable = now.drawn.height as i32 > height;
                move_up(&mut root, scroll);
                Some(root)
            })
        };
        reply(tree.into_iter().collect());
    }

    fn act(&self, node: i32, action: NodeAction) {
        if let Some(browser) = self.browser() {
            return browser.act(node, action);
        }
        let me = self.me.clone();
        self.tree(Box::new(move |tree| {
            let Some(me) = me.upgrade() else { return };
            let found = tree.first().and_then(|root| find(root, node)).cloned();
            let Some(found) = found else { return };
            let [left, top, right, bottom] = found.bounds;
            let (y, room) = {
                let state = me.state.lock();
                (state.scroll, state.size.height as i32)
            };
            match action {
                NodeAction::Click if !found.url.is_empty() => {
                    let base = me.state.lock().now.as_ref().map(|n| n.source.base.clone());
                    let link = url::resolve(&base.unwrap_or_default(), &found.url);
                    me.run(move |me| me.follow(link));
                }
                NodeAction::Click => {
                    let at = ((left + right) as f32 / 2.0, (top + bottom) as f32 / 2.0);
                    me.run(move |me| me.tap(at.0, at.1));
                }
                NodeAction::ScrollForward => drop(me.move_to(y + room * 7 / 8)),
                NodeAction::ScrollBackward => drop(me.move_to(y - room * 7 / 8)),
                NodeAction::ScrollIntoView => drop(me.move_to(y + top - room / 3)),
                NodeAction::SetText(_) | NodeAction::SetSelection(..) => {
                    let at = ((left + right) as f32 / 2.0, (top + bottom) as f32 / 2.0);
                    me.run(move |me| me.tap(at.0, at.1));
                }
                _ => {}
            }
        }));
    }

    fn when_drawn(&self, reply: Reply<()>) {
        match self.browser() {
            Some(browser) => browser.when_drawn(sure(reply)),
            None => self.run(move |_| reply(())),
        }
    }

    fn archive(&self, reply: Reply<Option<Vec<u8>>>) {
        let reply = sure(reply);
        self.in_browser("it is saved as a file", move |page| page.archive(reply));
    }

    fn print(&self, paper: (f32, f32), reply: Reply<Option<Vec<u8>>>) {
        let reply = sure(reply);
        self.in_browser("it is printed", move |page| page.print(paper, reply));
    }

    fn is_touch_free(&self, reply: Reply<bool>) {
        match self.browser() {
            Some(browser) => browser.is_touch_free(sure(reply)),
            // Without scripts a page cannot use a touch.
            None => reply(true),
        }
    }

    fn select_at(&self, x: f32, y: f32, reply: Reply<bool>) {
        if let Some(browser) = self.browser() {
            return browser.select_at(x, y, sure(reply));
        }
        if !self.hit_at(x, y).has_words {
            return reply(false);
        }
        let reply = sure(reply);
        self.in_browser("somebody selects words", move |page| page.select_at(x, y, reply));
    }

    fn select_to(&self, x: f32, y: f32) {
        if let Some(browser) = self.browser() {
            browser.select_to(x, y);
        }
    }

    fn select_all(&self) {
        self.in_browser("somebody selects words", |page| page.select_all());
    }

    fn clear_selection(&self) {
        if let Some(browser) = self.browser() {
            browser.clear_selection();
        }
    }

    fn exit_fullscreen(&self) {
        if let Some(browser) = self.browser() {
            browser.exit_fullscreen();
        }
    }

    fn adopt(&self, window: Window) {
        if self.browser().is_none() {
            self.hand_over(None, None);
        }
        if let Some(browser) = self.browser() {
            browser.adopt(window);
        }
    }

    fn clear_cache(&self) {
        if let Some(browser) = self.browser() {
            browser.clear_cache();
        }
    }

    fn close(&self) {
        if self.is_closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut state = self.state.lock();
        state.now = None;
        state.past.clear();
        if let Some(browser) = state.browser.take() {
            browser.close();
        }
    }
}

impl Switch {
    fn key_done(&self, id: u64, is_used: bool) {
        if id != 0 {
            self.client.event(Event::KeyDone { id, is_used });
        }
    }

    /// Goes back from pages of the browser to those that were there before it.
    fn go_back_over(&self, browser: Arc<dyn Page>, steps: i32, before: &[Past]) {
        let inside = self.state.lock().browser_place as i64;
        let to = before.len() as i64 + inside + i64::from(steps);
        if to >= before.len() as i64 {
            return browser.go(steps);
        }
        let Some(page) = usize::try_from(to).ok().and_then(|at| before.get(at)) else { return };
        // The browser goes on from here, so what came after this page is no longer in the history.
        self.state.lock().past.truncate(to as usize);
        browser.clear_history(Box::new(|()| {}));
        browser.load(page.load.clone());
    }
}

fn move_up(node: &mut Node, by: i32) {
    if node.id != 0 {
        node.bounds[1] -= by;
        node.bounds[3] -= by;
    }
    node.children.iter_mut().for_each(|c| move_up(c, by));
}

fn find(node: &Node, id: i32) -> Option<&Node> {
    if node.id == id { Some(node) } else { node.children.iter().find_map(|c| find(c, id)) }
}
