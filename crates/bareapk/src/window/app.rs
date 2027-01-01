//! The thread of the window: turns what the host says into orders for the app, and what the app says into the window.

use std::{
    sync::{Arc, OnceLock, Weak, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use bareapk_control::{
    Engine, EngineHost, Event, Failure, FailureKind, KeyAction, PointerAction, PointerShape, Reply, Request,
    SessionInfo, SessionOptions, Theme, WindowSize, WindowState,
};
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalPosition, LogicalSize, PhysicalSize},
    event::{
        DeviceEvent, DeviceId, ElementState, Ime, MouseButton, MouseScrollDelta, StartCause, TouchPhase,
        WindowEvent,
    },
    event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy},
    monitor::MonitorHandle,
    window::{CursorIcon, Fullscreen, Window, WindowId},
};

use crate::links::{self, Links};

use super::{
    Host, Note, Opened, RunSession, Shared,
    awake::Awake,
    beat::{Beats, Refreshes},
    captured::Captured,
    clipboard::Clipboard,
    drops,
    front::{self, Front},
    icon,
    keys::{self, Modifiers, Shortcut},
    notices::Notices,
    orders::Orders,
    pointer::Pointers,
    saved::{File, Saved},
    show::Screen,
    title,
    view::{View, first_size},
};

/// `KeyEvent.KEYCODE_BACK`.
const BACK: i32 = 4;
/// A window whose app draws nothing appears after this time.
const PATIENCE: Duration = Duration::from_millis(1500);
/// The app hears of a new size when it has not changed for this time, because it can start again for each.
const SETTLE: Duration = Duration::from_millis(80);
/// The same for another density, which makes most apps start again. Steps of the zoom follow each other within this time.
const CALM: Duration = Duration::from_millis(400);
/// A window that has a picture hears its scale within this time.
const SCALE_COMES: Duration = Duration::from_millis(500);
/// A pinch with the wheel ends after this time without a step.
const PINCH_END: Duration = Duration::from_millis(250);
/// The change of size for one step of the wheel.
const PINCH_STEP: f64 = 0.12;
/// How long the app may take to save its state when the window closes.
const LAST_WORD: Duration = Duration::from_secs(3);
/// The part of the height of the host's screen that a new window may fill.
const ROOM: f64 = 0.88;
/// Refreshes in a second of a monitor that does not say them.
const USUAL_RATE: f32 = 60.0;

pub struct App {
    options: SessionOptions,
    controller: Arc<dyn EngineHost>,
    session: Option<RunSession>,
    proxy: EventLoopProxy<Note>,
    shared: Shared,
    thread: Option<JoinHandle<()>>,
    opened: Option<Opened>,
    window: Option<Arc<Window>>,
    file: File,
    saved: Saved,
    pointers: Pointers,
    captured: Captured,
    modifiers: Modifiers,
    clipboard: Clipboard,
    awake: Awake,
    links: Links,
    /// None when the user has not asked for them.
    notices: Option<Notices>,
    engine: Option<Arc<dyn Engine>>,
    /// The same for links from a browser, which come on another thread.
    linked: Arc<OnceLock<Weak<dyn Engine>>>,
    info: Option<SessionInfo>,
    /// The name of the app, as soon as it is known.
    name: Option<String>,
    /// Dots per inch of a screen that does not follow the window.
    density: u32,
    /// When the window appears without a picture.
    appear: Option<Instant>,
    /// When the app hears of the size of the window.
    resize: Option<Instant>,
    end_pinch: Option<Instant>,
    hidden: bool,
    front: Front,
    result: Option<Result<(), Failure>>,
}

impl App {
    pub fn new(
        options: SessionOptions,
        controller: Arc<dyn EngineHost>,
        session: RunSession,
        proxy: EventLoopProxy<Note>,
    ) -> Self {
        let density = options.display.density;
        let file = File::in_profile(&options.profile);
        let saved = file.read();
        let view = View {
            window: (0, 0),
            scale: 1.0,
            hint: None,
            zoom: saved.zoom.unwrap_or(1.0),
            fixed: options.fixed_screen,
            screen: (options.display.width, options.display.height),
        };
        let links = Links::new(&options);
        Self {
            options,
            controller,
            session: Some(session),
            proxy,
            shared: Shared {
                screen: Arc::new(Screen::new(view)),
                is_known: Arc::new(OnceLock::new()),
                beats: Arc::new(Beats::default()),
                orders: Arc::new(Orders::default()),
            },
            thread: None,
            opened: None,
            window: None,
            file,
            saved,
            pointers: Pointers::default(),
            captured: Captured::default(),
            modifiers: Modifiers::default(),
            clipboard: Clipboard::default(),
            awake: Awake::default(),
            links,
            notices: None,
            engine: None,
            linked: Arc::default(),
            info: None,
            name: None,
            density,
            appear: None,
            resize: None,
            end_pinch: None,
            hidden: false,
            front: Front::default(),
            result: None,
        }
    }

    /// How the session ended.
    pub fn result(mut self) -> Result<(), Failure> {
        self.finish();
        self.result.unwrap_or(Ok(()))
    }

    fn order(&self, order: Request) {
        self.shared.orders.give(order);
    }

    /// Starts the session, which does not wait for the window.
    fn start(&mut self, size: PhysicalSize<u32>, monitor: Option<&MonitorHandle>) {
        let Some(session) = self.session.take() else { return };
        let mut options = self.options.clone();
        if let Some(rate) = monitor.and_then(rate_of) {
            options.display.refresh_rate = (rate / bareapk_control::every(rate) as f32).max(30.0);
        }
        if !options.fixed_screen {
            let wish = self.view().wish_for(size.width, size.height);
            (options.display.width, options.display.height) = (wish.width, wish.height);
            options.display.density = wish.density;
            options.orientation = Default::default();
        }
        self.density = options.display.density;
        let (tell, opened) = mpsc::channel();
        self.opened = Some(tell);
        let host = Host {
            next: Arc::clone(&self.controller),
            screen: Arc::clone(&self.shared.screen),
            beats: Arc::clone(&self.shared.beats),
            window: self.proxy.clone(),
            is_known: Arc::clone(&self.shared.is_known),
        };
        let (note, proxy) = (self.proxy.clone(), self.proxy.clone());
        let work = move || {
            let ready = move |engine: &Arc<dyn Engine>| {
                let _ = proxy.send_event(Note::Ready(Arc::clone(engine)));
                let gone = || Failure::new(FailureKind::Ended, "the window was closed");
                opened.recv().unwrap_or_else(|_| Err(gone()))
            };
            let result = session(options, Arc::new(host), Box::new(ready));
            let _ = note.send_event(Note::Over(result));
        };
        match thread::Builder::new().name("session".into()).spawn(work) {
            Ok(thread) => self.thread = Some(thread),
            Err(error) => {
                let text = format!("the host gives no thread for the app: {error}");
                self.result = Some(Err(Failure::new(FailureKind::Internal, text)));
            }
        }
    }

    fn open(&mut self, events: &ActiveEventLoop) -> Result<(), String> {
        let monitor = events.primary_monitor().or_else(|| events.available_monitors().next());
        let scale = monitor.as_ref().map_or(1.0, MonitorHandle::scale_factor);
        let room = monitor.as_ref().map_or((1280.0, 800.0), |m| {
            let size = m.size().to_logical::<f64>(scale);
            (size.width, size.height * ROOM)
        });
        let turned = matches!(
            self.options.orientation,
            bareapk_control::Orientation::Landscape | bareapk_control::Orientation::ReverseLandscape
        );
        let usual = first_size(self.options.display, turned, self.options.fixed_screen, room);
        // A picture that is scaled needs a window of its own shape.
        let (width, height) = self.saved.size.filter(|_| !self.options.fixed_screen).unwrap_or(usual);
        let size = LogicalSize::new(width, height);
        self.shared.screen.change(|v| v.scale = scale);
        if let Some(theme) = events.system_theme().filter(|_| self.options.follow_theme) {
            self.options.theme = theme_of(theme);
        }
        self.start(size.to_physical(scale), monitor.as_ref());

        let theme = match self.options.theme {
            _ if self.options.follow_theme => None,
            Theme::Light => Some(winit::window::Theme::Light),
            Theme::Dark => Some(winit::window::Theme::Dark),
        };
        let mut attributes = Window::default_attributes()
            .with_title(title::first(&self.options))
            .with_inner_size(size)
            .with_min_inner_size(LogicalSize::new(120.0, 120.0))
            .with_theme(theme)
            .with_maximized(self.saved.maximized)
            .with_visible(false);
        // Task bars on Linux name an entry after this, and put windows with the same one together.
        #[cfg(not(any(target_os = "macos", windows)))]
        if let Some(title) = title::given(&self.options) {
            attributes =
                winit::platform::x11::WindowAttributesExtX11::with_name(attributes, title, "bareapk");
        }
        let place = self.saved.place.filter(|at| is_on_a_monitor(events, *at));
        if let Some((x, y)) = place {
            attributes = attributes.with_position(LogicalPosition::new(x, y));
        }
        let window = Arc::new(events.create_window(attributes).map_err(|error| error.to_string())?);
        #[cfg(windows)]
        if place.is_none() && !self.saved.maximized {
            super::room::keep_on_screen(&window);
        }
        let hint = scale_to_come(events, &window);
        let (real, scale) = (window.inner_size(), window.scale_factor());
        let know = |v: &mut View| {
            (v.window, v.scale, v.hint) = ((real.width, real.height), scale, hint);
        };
        self.shared.screen.change(know);
        // From here on the app can start.
        let _ = self.shared.is_known.set(());
        self.shared.screen.open(&window)?;
        self.shared.beats.follow(&window, monitor.as_ref().and_then(rate_of).unwrap_or(USUAL_RATE));
        self.shared.screen.change(know);
        self.notices = self.options.host_notifications.then(|| Notices::new(&window));
        self.window = Some(Arc::clone(&window));
        self.appear = Some(Instant::now() + PATIENCE);
        self.settle();
        self.order(Request::Redraw);
        Ok(())
    }

    /// The title of the window. On Linux the window itself cannot tell it.
    fn title(&self) -> String {
        let known = title::given(&self.options).or_else(|| self.name.clone());
        known.unwrap_or_else(|| title::first(&self.options))
    }

    fn view(&self) -> View {
        self.shared.screen.view()
    }

    fn give_input(&mut self, work: impl FnOnce(&mut Pointers, &View, &mut dyn FnMut(Request))) {
        let view = self.view();
        let orders = &self.shared.orders;
        work(&mut self.pointers, &view, &mut |request| orders.give(request));
    }

    /// The window has a new size, scale or zoom. A screen that follows it changes after a moment.
    fn resized(&mut self, change: impl FnOnce(&mut View)) {
        let density = |app: &Self| app.view().wish_for(1, 1).density;
        let before = density(self);
        if self.shared.screen.change(change) {
            self.order(Request::Redraw);
        }
        let end = Instant::now() + if density(self) == before { SETTLE } else { CALM };
        self.resize = self.resize.max(Some(end));
    }

    fn settle(&mut self) {
        self.resize = None;
        if self.appear.is_none() && self.view().hint.is_some() {
            self.shared.screen.change(|v| v.hint = None);
        }
        if let Some(wish) = self.view().wish() {
            self.fit(wish);
        }
    }

    fn fit(&self, WindowSize { width, height, density }: WindowSize) {
        self.order(Request::FitWindow { width, height, density });
    }

    /// Dots per inch of the app's screen.
    fn density(&self) -> u32 {
        let view = self.view();
        if view.fixed { self.density } else { view.density() }
    }

    /// The app has another size than the window, because it wants to be held in another way.
    fn follow(&mut self, width: u32, height: u32) {
        let Some(window) = &self.window else { return };
        let view = self.view();
        let turned = (width > height) != (view.window.0 > view.window.1);
        // The size of the window changes soon, and then the app has its say again.
        if !turned || self.resize.is_some() {
            return;
        }
        if window.fullscreen().is_none() && !window.is_maximized() {
            let _ = window.request_inner_size(PhysicalSize::new(view.window.1, view.window.0));
        } else if !view.fixed {
            let (width, height) = view.insisting();
            self.fit(view.wish_for(width, height));
        }
    }

    fn key(&mut self, events: &ActiveEventLoop, event: &winit::event::KeyEvent) {
        let down = event.state == ElementState::Pressed;
        let full = self.window.as_ref().and_then(|w| w.fullscreen());
        if down && let Some(shortcut) = keys::shortcut(event, self.modifiers, full.as_ref()) {
            if !event.repeat || matches!(shortcut, Shortcut::Zoom(_)) {
                self.shortcut(events, shortcut);
            }
            return;
        }
        let text = if down { keys::text(event, self.modifiers) } else { None };
        let code = keys::code(event);
        if code == 0 && text.is_none() {
            return;
        }
        self.order(Request::Keyboard { down, code, meta: self.modifiers.meta, text });
    }

    fn shortcut(&mut self, events: &ActiveEventLoop, shortcut: Shortcut) {
        let Some(window) = self.window.clone() else { return };
        match shortcut {
            Shortcut::FullScreen => {
                let full = window.fullscreen().is_none();
                window.set_fullscreen(full.then_some(Fullscreen::Borderless(None)));
            }
            Shortcut::LeaveFullScreen => window.set_fullscreen(None),
            Shortcut::Rotate => {
                let size = window.inner_size();
                let _ = window.request_inner_size(PhysicalSize::new(size.height, size.width));
            }
            Shortcut::Scaling => {
                self.density = self.density();
                self.resized(|v| v.fixed = !v.fixed);
            }
            Shortcut::Zoom(steps) => {
                self.resized(|v| v.zoom_by(steps));
                self.saved.zoom = Some(self.view().zoom);
            }
            Shortcut::Close => self.close(events),
        }
    }

    fn wheel(&mut self, delta: MouseScrollDelta) {
        if self.captured.is_on() {
            return self.order(self.captured.wheel(delta));
        }
        let density = self.density();
        if self.modifiers.ctrl && !cfg!(target_os = "macos") {
            let steps = match delta {
                MouseScrollDelta::LineDelta(_, y) => f64::from(y),
                MouseScrollDelta::PixelDelta(by) => by.y / 60.0,
            };
            self.give_input(|p, view, mut give| p.pinch(view, density, steps * PINCH_STEP, &mut give));
            self.end_pinch = Some(Instant::now() + PINCH_END);
            return;
        }
        self.give_input(|p, view, mut give| match delta {
            MouseScrollDelta::LineDelta(x, y) => p.wheel(view, (x.into(), y.into()), &mut give),
            MouseScrollDelta::PixelDelta(by) => p.glide(view, density, (by.x, by.y), &mut give),
        });
    }

    fn mouse(&mut self, state: ElementState, button: MouseButton) {
        let down = state == ElementState::Pressed;
        if self.captured.is_on() {
            let order = self.captured.button(button, down);
            return self.order(order);
        }
        match button {
            MouseButton::Left => self.give_input(|p, view, mut give| p.button(view, down, &mut give)),
            MouseButton::Right | MouseButton::Back if down => {
                self.order(Request::Key { action: KeyAction::Press, code: BACK, meta: 0 });
            }
            _ => {}
        }
    }

    fn happened(&mut self, event: Event) {
        match event {
            Event::Resized { width, height } => self.follow(width, height),
            Event::OpenUrl { url } => self.open_url(&url),
            Event::Clipboard => {
                if let Some(engine) = self.engine.clone() {
                    self.clipboard.take_from(engine);
                }
            }
            Event::Notifications { .. } => {
                if let (Some(notices), Some(engine)) = (&self.notices, self.engine.clone()) {
                    notices.update(self.title(), engine);
                }
            }
            Event::Background => {
                if let Some(window) = &self.window {
                    window.set_minimized(true);
                }
            }
            Event::Pointer { shape } => {
                let Some(window) = &self.window else { return };
                self.captured.show(window, shape != PointerShape::Hidden);
                window.set_cursor(cursor(shape));
            }
            Event::PointerCapture { on } => {
                self.give_input(|p, _, mut give| p.cancel(&mut give));
                if let Some(window) = &self.window {
                    self.captured.want(window, on);
                }
            }
            Event::KeepAwake { on } => self.awake.want(on, !self.hidden),
            Event::Editor { area } => {
                let Some(window) = &self.window else { return };
                window.set_ime_allowed(area.is_some());
                if let Some(area) = area {
                    let (view, place) = (self.view(), self.view().place());
                    let ratio = view.ratio().max(f64::MIN_POSITIVE);
                    let at = |pixels: i32, start: u32| f64::from(pixels) / ratio + f64::from(start);
                    let position =
                        winit::dpi::PhysicalPosition::new(at(area.left, place.left), at(area.top, place.top));
                    let size = |pixels: i32| (f64::from(pixels) / ratio).max(1.0);
                    let size = PhysicalSize::new(size(area.right - area.left), size(area.bottom - area.top));
                    window.set_ime_cursor_area(position, size);
                }
            }
            _ => {}
        }
    }

    /// The browser of the host shows a page of the app. A link from there comes to the app, and then its window comes to the front.
    fn open_url(&self, url: &str) {
        let (engine, window) = (Arc::clone(&self.linked), self.proxy.clone());
        let take = move |link: String, activation_token| {
            let gone = || Failure::new(FailureKind::Ended, "the app has ended");
            let engine = engine.get().and_then(Weak::upgrade).ok_or_else(gone)?;
            engine.handle(Request::Send(links::intent(link)))?;
            let (tell, answer) = mpsc::channel();
            window.send_event(Note::Front(front::Wish { activation_token, tell })).map_err(|_| gone())?;
            // The app has its link, also when the system keeps another window in front.
            let _ = answer.recv();
            Ok(())
        };
        let controller = Arc::clone(&self.controller);
        let tell = move |text| controller.event(Event::Log(links::line(text)));
        self.links.open(url, Box::new(take), tell);
    }

    fn ready(&mut self, engine: Arc<dyn Engine>) {
        if let (Some(window), Ok((Reply::Info(info), _))) = (&self.window, engine.handle(Request::Info)) {
            self.name = Some(title::line(&info.label)).filter(|name| !name.is_empty());
            if title::given(&self.options).is_none()
                && let Some(name) = &self.name
            {
                window.set_title(name);
            }
            self.info = Some(info);
        }
        if let Err(error) = self.shared.orders.follow(Arc::clone(&engine)) {
            let text = format!("the host gives no thread for input: {error}");
            self.result = Some(Err(Failure::new(FailureKind::Internal, text)));
        }
        // The window has one session.
        let _ = self.linked.set(Arc::downgrade(&engine));
        self.engine = Some(engine);
        if self.appear.is_none() {
            // The first picture was faster.
            self.find_icon();
        }
    }

    fn appear(&mut self) {
        // An app that needed longer than the window waits has its first picture later.
        if self.appear.take().is_some()
            && let Some(window) = &self.window
        {
            window.set_visible(true);
            #[cfg(not(any(target_os = "macos", windows)))]
            super::front::watch(window, &self.proxy);
            self.tell(WindowState::Shown);
        }
        if self.view().hint.is_some() {
            self.resize = Some(Instant::now() + SCALE_COMES);
        }
        self.find_icon();
    }

    fn tell(&self, state: WindowState) {
        self.controller.event(Event::Window { state });
    }

    /// The icon comes after the first picture, so that nobody waits for it.
    fn find_icon(&mut self) {
        let (Some(info), Some(engine)) = (self.info.take(), self.engine.clone()) else { return };
        let (profile, window) = (self.options.profile.clone(), self.proxy.clone());
        thread::spawn(move || {
            if let Some(icon) = icon::find(&profile, &info, &engine) {
                // A window that is gone needs no icon.
                let _ = window.send_event(Note::Icon(icon));
            }
        });
    }

    /// The user has dropped a file on the window: an app opens, everything else goes to the shared folder.
    fn dropped(&mut self, file: std::path::PathBuf) {
        if drops::is_app(&file) {
            self.controller.event(Event::OpenApp { path: file });
        } else if let Some(folder) = self.options.shared_folder.clone() {
            let controller = Arc::clone(&self.controller);
            thread::spawn(move || {
                if let Err(error) = drops::share(&file, &folder) {
                    let text = format!("Cannot copy {} to the shared folder: {error}", file.display());
                    controller.event(Event::Toast { text });
                }
            });
        }
    }

    /// The user closes the window. The app saves its state while nobody sees it.
    fn close(&mut self, events: &ActiveEventLoop) {
        if let Some(window) = &self.window {
            window.set_visible(false);
        }
        events.exit();
    }

    fn remember(&mut self) {
        let Some(window) = &self.window else { return };
        let scale = window.scale_factor();
        self.saved.maximized = window.is_maximized();
        if window.fullscreen().is_none() && !self.saved.maximized && !self.hidden {
            let size = window.inner_size().to_logical::<f64>(scale);
            if !self.options.fixed_screen && size.width >= 1.0 && size.height >= 1.0 {
                self.saved.size = Some((size.width, size.height));
            }
            let place = window.outer_position().ok().map(|p| p.to_logical::<f64>(scale));
            self.saved.place = place.map(|p| (p.x, p.y)).or(self.saved.place);
        }
        self.file.write(&self.saved);
    }

    /// Ends the session and waits until it has saved its state.
    fn finish(&mut self) {
        self.remember();
        // A session that waits for a window hears that none comes.
        let _ = self.shared.is_known.set(());
        self.opened = None;
        self.links.end();
        self.shared.orders.close();
        self.shared.beats.leave();
        self.shared.screen.close();
        if self.window.take().is_some() {
            self.tell(WindowState::Closed);
        }
        let Some(thread) = self.thread.take() else { return };
        if let Some(engine) = self.engine.take()
            && !thread.is_finished()
        {
            let stop = thread::Builder::new().spawn(move || {
                crate::lock::ending();
                engine.handle(Request::Stop)
            });
            // Without a thread for the order, the end of the process stops the app.
            drop(stop);
        }
        let end = Instant::now() + LAST_WORD;
        while !thread.is_finished() && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn set_hidden(&mut self, hidden: bool) {
        if std::mem::replace(&mut self.hidden, hidden) != hidden {
            self.awake.seen(!hidden);
            self.order(Request::Visible { visible: !hidden });
            // Until the first picture there is nothing to see.
            if self.appear.is_none() {
                self.tell(if hidden { WindowState::Minimized } else { WindowState::Shown });
            }
        }
    }
}

/// Refreshes in a second.
fn rate_of(monitor: &MonitorHandle) -> Option<f32> {
    monitor.refresh_rate_millihertz().map(|rate| rate as f32 / 1000.0)
}

fn theme_of(theme: winit::window::Theme) -> Theme {
    match theme {
        winit::window::Theme::Light => Theme::Light,
        winit::window::Theme::Dark => Theme::Dark,
    }
}

fn cursor(shape: PointerShape) -> CursorIcon {
    use {CursorIcon as C, PointerShape as P};
    match shape {
        P::Hidden | P::Arrow => C::Default,
        P::ContextMenu => C::ContextMenu,
        P::Hand => C::Pointer,
        P::Help => C::Help,
        P::Wait => C::Wait,
        P::Cell => C::Cell,
        P::Cross => C::Crosshair,
        P::Text => C::Text,
        P::VerticalText => C::VerticalText,
        P::Alias => C::Alias,
        P::Copy => C::Copy,
        P::NoDrop => C::NoDrop,
        P::AllScroll => C::AllScroll,
        P::LeftRight => C::EwResize,
        P::UpDown => C::NsResize,
        P::TopRight => C::NeswResize,
        P::TopLeft => C::NwseResize,
        P::ZoomIn => C::ZoomIn,
        P::ZoomOut => C::ZoomOut,
        P::Grab => C::Grab,
        P::Grabbing => C::Grabbing,
    }
}

/// A window on Wayland says 1 until it is on a screen. The largest scale of all screens is the best guess: a picture with too
/// many pixels still looks right, and most hosts have one scale.
#[cfg(not(any(target_os = "macos", windows)))]
fn scale_to_come(events: &ActiveEventLoop, window: &Window) -> Option<f64> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let is_wayland = window.window_handle().is_ok_and(|w| matches!(w.as_raw(), RawWindowHandle::Wayland(_)));
    let largest = events.available_monitors().map(|m| m.scale_factor()).fold(1.0, f64::max);
    (is_wayland && window.scale_factor() == 1.0 && largest > 1.0).then_some(largest)
}

/// Windows on other systems know their scale from the start.
#[cfg(any(target_os = "macos", windows))]
fn scale_to_come(_: &ActiveEventLoop, _: &Window) -> Option<f64> {
    None
}

/// Whether the title bar of a window at this place can be reached.
fn is_on_a_monitor(events: &ActiveEventLoop, (x, y): (f64, f64)) -> bool {
    events.available_monitors().any(|m| {
        let (at, size) = (m.position(), m.size());
        let scale = m.scale_factor();
        let (at, size) = (at.to_logical::<f64>(scale), size.to_logical::<f64>(scale));
        (at.x - 100.0..at.x + size.width - 60.0).contains(&x)
            && (at.y - 10.0..at.y + size.height - 60.0).contains(&y)
    })
}

impl ApplicationHandler<Note> for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.window.is_some() || self.session.is_none() {
            return;
        }
        let opened = self.open(events);
        let failed = opened.map_err(|error| {
            let text =
                format!("cannot open a window here: {error}. Use --headless to run the app without one");
            Failure::new(FailureKind::Unsupported, text)
        });
        let _ = self.shared.is_known.set(());
        if let Some(tell) = &self.opened {
            // The session is gone when nobody listens, and says why by itself.
            let _ = tell.send(failed.clone());
        }
        if self.result.is_some() {
            events.exit();
        }
    }

    fn user_event(&mut self, events: &ActiveEventLoop, note: Note) {
        match note {
            Note::Happened(event) => self.happened(event),
            Note::Ready(engine) => self.ready(engine),
            Note::Shown => self.appear(),
            Note::Icon(icon) => {
                if let Some(window) = &self.window {
                    icon::show(window, &icon);
                }
            }
            Note::Leave(tell) => {
                let left = self.window.as_ref().is_some_and(|w| self.shared.screen.leave_card(w).is_ok());
                self.order(Request::Redraw);
                let _ = tell.send(left);
            }
            Note::Card(gpu) => {
                if let Some(window) = &self.window {
                    self.shared.screen.take_card(window, &gpu);
                    self.order(Request::Redraw);
                }
            }
            Note::Front(wish) => {
                if let Some(window) = &self.window {
                    self.front.want(window, self.appear.is_some(), wish);
                }
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            Note::Minimized(minimized) => self.set_hidden(minimized),
            Note::Over(result) => {
                self.result = Some(result);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.close(events),
            WindowEvent::Resized(size) => {
                self.set_hidden(size.width == 0 || size.height == 0);
                if !self.hidden {
                    self.resized(|v| v.window = (size.width, size.height));
                }
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.resized(|v| (v.scale, v.hint) = (scale_factor, None));
            }
            // On X11 it only tells that others lie above, also for a window that appears below them. `front::watch` hears there
            // when the user minimizes it, and on Windows it gets no size.
            #[cfg(target_os = "macos")]
            WindowEvent::Occluded(hidden) => {
                // A window that only lies behind others can be watched in a preview, so the app goes on.
                let gone = self.window.as_ref().is_some_and(|w| {
                    w.is_minimized() == Some(true) || (self.appear.is_none() && w.is_visible() == Some(false))
                });
                self.set_hidden(hidden && gone);
            }
            WindowEvent::ThemeChanged(theme) if self.options.follow_theme => {
                self.order(Request::SetTheme { theme: theme_of(theme) });
            }
            WindowEvent::DroppedFile(file) => self.dropped(file),
            WindowEvent::RedrawRequested => self.order(Request::Redraw),
            WindowEvent::Focused(focused) => {
                if let Some(window) = &self.window {
                    self.captured.follow(window, focused);
                }
                if focused {
                    self.front.reached();
                    self.clipboard.give_to(&self.shared.orders);
                } else {
                    self.give_input(|p, _, mut give| p.cancel(&mut give));
                }
                self.order(Request::Focus { focused });
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = Modifiers::from(&modifiers),
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } => self.key(events, &event),
            WindowEvent::Ime(Ime::Preedit(text, _)) => self.order(Request::Compose { text }),
            WindowEvent::Ime(Ime::Commit(text)) => self.order(Request::Text { text }),
            WindowEvent::CursorMoved { position, .. } if !self.captured.is_on() => {
                self.give_input(|p, view, mut give| p.moved(view, position.x, position.y, &mut give));
            }
            WindowEvent::CursorLeft { .. } => self.give_input(|p, _, mut give| p.left(&mut give)),
            WindowEvent::MouseInput { state, button, .. } => self.mouse(state, button),
            WindowEvent::MouseWheel { delta, .. } => self.wheel(delta),
            WindowEvent::PinchGesture { delta, phase, .. } => {
                let density = self.density();
                self.give_input(|p, view, mut give| match phase {
                    TouchPhase::Started | TouchPhase::Moved => p.pinch(view, density, delta, &mut give),
                    TouchPhase::Ended | TouchPhase::Cancelled => p.end_pinch(density, &mut give),
                });
            }
            WindowEvent::Touch(touch) => {
                let action = match touch.phase {
                    TouchPhase::Started => PointerAction::Down,
                    TouchPhase::Moved => PointerAction::Move,
                    TouchPhase::Ended => PointerAction::Up,
                    TouchPhase::Cancelled => PointerAction::Cancel,
                };
                let force = touch.force.map_or(1.0, |f| f.normalized()).clamp(0.0, 1.0);
                let at = (touch.location.x, touch.location.y);
                self.give_input(|p, view, mut give| p.touch(view, action, touch.id, at, force, &mut give));
            }
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = event
            && let Some(order) = self.captured.moved(delta)
        {
            self.order(order);
        }
    }

    fn new_events(&mut self, _: &ActiveEventLoop, _: StartCause) {
        let now = Instant::now();
        let due = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if due(self.appear) {
            self.appear();
        }
        if due(self.resize) {
            self.settle();
        }
        if due(self.front.end()) {
            self.front.give_up(self.window.as_deref());
        }
        if due(self.end_pinch) {
            self.end_pinch = None;
            let density = self.density();
            self.give_input(|p, _, mut give| p.end_pinch(density, &mut give));
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let next = [self.appear, self.resize, self.end_pinch, self.front.end()].into_iter().flatten().min();
        events.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        // The menu of macOS can end the process after this call.
        self.finish();
    }
}
