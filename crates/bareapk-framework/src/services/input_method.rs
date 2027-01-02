//! `IInputMethodManager`: keyboards that the app itself has. Without one, or while none is chosen, a phone without a keyboard
//! is what the app sees, and a controller types into the text field directly.
//!
//! The setting `default_input_method` names the keyboard, as on a phone.

use std::sync::{Arc, OnceLock};

use bareapk_apk::manifest::Component;
use bareapk_control::Event;
use bareapk_vm::{Env, Global, Invocation, Ref, Thrown, Value};
use parking_lot::Mutex;

use super::activity::loading;
use super::activity::services::{Ask, BIND_AUTO_CREATE, services};
use super::given::{Given, binder_of, unless_gone};
use super::package::others;
use super::provider::settings;
use super::{Context, at_caller};
use crate::app::InstalledApp;
use crate::callback::far_callback;
use crate::java;
use crate::natives::os::{binder, remote};
use crate::session::{Session, app_user, session};

const ACTION: &str = "android.view.InputMethod";
const PACKAGE: &str = "com/android/internal/inputmethod/";
/// `Settings.Secure.DEFAULT_INPUT_METHOD` and `ENABLED_INPUT_METHODS`.
pub(crate) const CHOSEN: &str = "default_input_method";
const ENABLED: &str = "enabled_input_methods";
const TABLE: &str = "secure";
/// `InputMethod.SHOW_EXPLICIT`.
const EXPLICIT: i32 = 1;
/// `WindowManager.LayoutParams.SOFT_INPUT_MASK_STATE` and the two values that open a keyboard.
const MASK_STATE: i32 = 0xf;
const STATE_VISIBLE: [i32; 2] = [4, 5];
/// The values that close the keyboard of the window before: `UNSPECIFIED`, `HIDDEN` and `ALWAYS_HIDDEN`.
const STATE_HIDDEN: [i32; 3] = [0, 2, 3];

/// `InputBindResult.ResultCode`.
const WITH_SESSION: i32 = 0;
const WAITING: i32 = 2;

/// The text field that has the focus. It can be in another process, and the keyboard in a third one.
struct Field {
    /// `IInputMethodClient`, `IRemoteInputConnection` and `EditorInfo`.
    client: Given,
    connection: Given,
    info: Global,
    pid: i32,
}

/// A keyboard whose service runs.
#[derive(Clone)]
struct Keyboard {
    class: String,
    /// `IInputMethod`.
    method: Arc<Global>,
    /// `IInputMethodSession`, once the keyboard has made one.
    session: Option<Arc<Global>>,
    /// The process that it is bound to.
    client: Option<Given>,
}

#[derive(Default)]
struct State {
    keyboard: Option<Keyboard>,
    /// The class of a service that is being bound, and the object that hears of it.
    binding: Option<(String, Arc<Global>)>,
    field: Option<Arc<Field>>,
    /// The window that had the focus last.
    window: Option<Global>,
    sequence: i32,
    /// If the keyboard is to be on the screen.
    shown: bool,
}

pub(crate) struct Keyboards {
    session: Arc<Session>,
    state: Mutex<State>,
    /// The token of the window of a keyboard.
    token: OnceLock<Global>,
}

#[derive(Default)]
struct Slot(OnceLock<Arc<Keyboards>>);

pub(crate) fn keyboards(env: &Env) -> Arc<Keyboards> {
    let make = || {
        let session = crate::session::session(env);
        Arc::new(Keyboards { session, state: Mutex::default(), token: OnceLock::new() })
    };
    env.vm().extension::<Slot>().0.get_or_init(make).clone()
}

fn constant(env: &Env, name: &str) -> Result<Ref, Thrown> {
    env.static_field(&format!("{PACKAGE}InputBindResult"), name)
}

/// Answers an `AndroidFuture` of a call.
fn complete(env: &Env, call: &Invocation<'_>, value: Ref) -> Result<(), Thrown> {
    let last = call.len().checked_sub(1).and_then(|n| call.arg(n));
    if let Some(Value::Ref(future)) = last
        && !future.is_null()
    {
        env.call::<bool>(future, "complete", "(Ljava/lang/Object;)Z", (value,))?;
    }
    Ok(())
}

fn is_keyboard(service: &Component) -> bool {
    service.filters.iter().any(|f| f.actions.iter().any(|a| a == ACTION))
}

/// The name of a keyboard in the settings.
pub(crate) fn id_of(package: &str, class: &str) -> String {
    let short = class.strip_prefix(package).filter(|rest| rest.starts_with('.')).unwrap_or(class);
    format!("{package}/{short}")
}

impl Keyboards {
    /// The keyboards in the manifest of the app.
    pub fn all(&self) -> impl Iterator<Item = &Component> {
        self.session.app.manifest.services.iter().filter(|c| is_keyboard(c))
    }

    /// Packages and classes of all keyboards, also of those that tools bring.
    fn known(&self) -> Vec<(String, String)> {
        let packages = self.session.packages();
        let of_package = |app: &Arc<InstalledApp>| {
            let own = app.manifest.services.iter().filter(|c| is_keyboard(c));
            own.map(|c| (app.package().to_owned(), c.name.clone())).collect::<Vec<_>>()
        };
        packages.iter().flat_map(of_package).collect()
    }

    fn package_of(&self, class: &str) -> String {
        let known = self.known().into_iter().find(|(_, name)| name == class);
        known.map_or_else(|| self.session.app.package().to_owned(), |(package, _)| package)
    }

    fn id(&self, class: &str) -> String {
        id_of(&self.package_of(class), class)
    }

    pub fn ids(&self) -> Vec<String> {
        self.known().iter().map(|(package, class)| id_of(package, class)).collect()
    }

    /// The class of the keyboard that the setting names.
    pub fn chosen(&self, env: &Env) -> Option<String> {
        // Most apps have no keyboard, and this runs each time that a window gets the focus.
        let known = self.known();
        if known.is_empty() {
            return None;
        }
        let all = settings::of(env.vm())?.all(TABLE);
        let id = all.into_iter().find(|(name, _)| name == CHOSEN)?.1;
        let (package, class) = id.split_once('/')?;
        let class = if class.starts_with('.') { format!("{package}{class}") } else { class.to_owned() };
        known.iter().any(|(p, c)| p == package && *c == class).then_some(class)
    }

    /// Chooses a keyboard, or none.
    pub fn choose(&self, env: &Env, class: Option<&str>) -> Result<(), Thrown> {
        let id = class.map_or_else(|| settings::no_keyboard(&session(env)), |c| self.id(c));
        if let Some(settings) = settings::of(env.vm()) {
            settings.set(TABLE, CHOSEN, Some(&id));
            settings.set(TABLE, ENABLED, Some(&id));
        }
        settings::changed(env, TABLE, CHOSEN)
    }

    /// The setting names another keyboard now. The text field that has the focus gets it at once.
    pub fn changed(&self, env: &Env) -> Result<(), Thrown> {
        if self.chosen(env).is_none() {
            self.hide(env)?;
        }
        let field = self.state.lock().field.clone();
        // The app asks again for the keyboard of its text field.
        field.map_or(Ok(()), |field| {
            let text = "scheduleStartInputIfNecessary";
            field.client.tell(env, |client| env.call(client, text, "(Z)V", (false,)))
        })
    }

    /// A process with text fields is there. Nothing may reach its field after its end.
    fn add_client(&self, env: &Env, client: Ref) -> Result<(), Thrown> {
        let pid = binder::calling_pid(env);
        Given::new(env, client).when_gone(env, move |env| {
            let own = keyboards(env);
            let is_gone = own.state.lock().field.take_if(|field| field.pid == pid).is_some();
            if let Some(thrown) = is_gone.then(|| own.hide(env).err()).flatten() {
                env.catch(thrown);
            }
        })
    }

    fn token(&self, env: &Env) -> Result<Ref, Thrown> {
        if let Some(token) = self.token.get() {
            return Ok(token.get(env));
        }
        let made = env.new_object("android/os/Binder", "()V", ())?;
        Ok(self.token.get_or_init(|| env.global(made)).get(env))
    }

    /// A window has the focus. It can have a text field or none.
    fn start(&self, env: &Env, asked: &Asked) -> Result<Ref, Thrown> {
        if self.session.options.window {
            let area =
                if asked.connection.is_null() { None } else { at_caller(env, crate::engine::editor_area)? };
            self.session.host.event(Event::Editor { area });
        }
        let class = self.chosen(env);
        if asked.connection.is_null() || asked.info.is_null() {
            self.state.lock().field = None;
            if class.is_none() {
                return constant(env, "NO_IME");
            }
            self.hide(env)?;
            return constant(env, "NO_EDITOR");
        }
        let field = Arc::new(Field {
            client: Given::new(env, asked.client),
            connection: Given::new(env, asked.connection),
            info: env.global(asked.info),
            pid: binder::calling_pid(env),
        });
        let Some(class) = class else {
            // A keyboard that somebody chooses later begins with this field.
            self.state.lock().field = Some(field);
            return constant(env, "NO_IME");
        };
        let is_other = {
            let mut state = self.state.lock();
            let is_other = state.window.as_ref().is_none_or(|window| window.get(env) != asked.window);
            state.window = Some(env.global(asked.window));
            is_other
        };
        if is_other && STATE_HIDDEN.contains(&(asked.soft_mode & MASK_STATE)) {
            self.hide(env)?;
        }
        let keyboard = {
            let mut state = self.state.lock();
            state.sequence += 1;
            state.field = Some(field.clone());
            state.shown |= STATE_VISIBLE.contains(&(asked.soft_mode & MASK_STATE));
            state.keyboard.clone().filter(|k| k.class == class)
        };
        match keyboard {
            Some(keyboard) => {
                self.give(env, &keyboard, &field)?;
                self.result(env, &keyboard)
            }
            None => {
                self.run(env, &class)?;
                let sequence = self.state.lock().sequence;
                self.new_result(env, WAITING, Ref::NULL, &class, sequence)
            }
        }
    }

    fn result(&self, env: &Env, keyboard: &Keyboard) -> Result<Ref, Thrown> {
        let sequence = self.state.lock().sequence;
        let session = keyboard.session.as_ref().map_or(Ref::NULL, |s| s.get(env));
        let code = if session.is_null() { WAITING } else { WITH_SESSION };
        self.new_result(env, code, session, &keyboard.class, sequence)
    }

    fn new_result(
        &self,
        env: &Env,
        code: i32,
        session: Ref,
        class: &str,
        sequence: i32,
    ) -> Result<Ref, Thrown> {
        let text = format!(
            "(IL{PACKAGE}IInputMethodSession;Landroid/util/SparseArray;Landroid/view/InputChannel;Ljava/lang/String;ILandroid/graphics/Matrix;Z)V"
        );
        let id = env.new_string(&self.id(class))?;
        let arguments = (code, session, Ref::NULL, Ref::NULL, id, sequence, Ref::NULL, false);
        env.new_object(&format!("{PACKAGE}InputBindResult"), &text, arguments)
    }

    /// Starts the service of a keyboard.
    fn run(&self, env: &Env, class: &str) -> Result<(), Thrown> {
        let old = {
            let mut state = self.state.lock();
            if state.binding.as_ref().is_some_and(|(c, _)| c == class) {
                return Ok(());
            }
            state.keyboard = None;
            state.binding.take()
        };
        if let Some((_, connection)) = old {
            services(env).unbind(env, connection.get(env), None)?;
        }
        let intent =
            env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (env.new_string(ACTION)?,))?;
        // A person who chooses the keyboard of an app that was stopped wants it to run.
        let package = self.package_of(class);
        loading::allow(&self.session, &package);
        let (package, name) = (env.new_string(&package)?, env.new_string(class)?);
        let text = "(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;";
        env.call::<Ref>(intent, "setClassName", text, (package, name))?;
        let own = class.to_owned();
        let connection = far_callback(env, "android/app/IServiceConnection", move |env, call| {
            if call.method().name() == "connected" {
                let binder: Ref = call.get(env, 1)?;
                if !binder.is_null() {
                    keyboards(env).connected(env, &own, binder)?;
                }
            }
            Ok(Value::zero(call.method().shorty()[0]))
        })?;
        self.state.lock().binding = Some((class.to_owned(), Arc::new(env.global(connection))));
        services(env).bind(env, intent, connection, &Ask::plain(BIND_AUTO_CREATE)).map(drop)
    }

    /// The process of a keyboard has ended. The next text field starts it again, so the service need not come back by itself.
    fn lost(&self, env: &Env, class: &str) -> Result<(), Thrown> {
        let (_keyboard, binding) = {
            let mut state = self.state.lock();
            let keyboard = state.keyboard.take_if(|keyboard| keyboard.class == class);
            (keyboard, state.binding.take_if(|(binding, _)| binding == class))
        };
        let Some((_, connection)) = binding else { return Ok(()) };
        services(env).unbind(env, connection.get(env), None).map(drop)
    }

    fn connected(&self, env: &Env, class: &str, binder: Ref) -> Result<(), Thrown> {
        let own = class.to_owned();
        remote::when_gone(env, binder, move |env| {
            if let Err(thrown) = keyboards(env).lost(env, &own) {
                env.catch(thrown);
            }
        })?;
        let types = format!("(Landroid/os/IBinder;)L{PACKAGE}IInputMethod;");
        let method: Ref =
            env.call_static(&format!("{PACKAGE}IInputMethod$Stub"), "asInterface", &types, (binder,))?;
        let token = self.token(env)?;
        let parameters = env.new_object(&format!("{PACKAGE}IInputMethod$InitParams"), "()V", ())?;
        env.set_field(parameters, "token", token)?;
        env.set_field(parameters, "privilegedOperations", operations(env)?)?;
        let text = format!("(L{PACKAGE}IInputMethod$InitParams;)V");
        env.call::<()>(method, "initializeInternal", &text, (parameters,))?;
        let keyboard = Keyboard {
            class: class.to_owned(),
            method: Arc::new(env.global(method)),
            session: None,
            client: None,
        };
        let field = {
            let mut state = self.state.lock();
            state.keyboard = Some(keyboard.clone());
            state.field.clone()
        };
        let own = class.to_owned();
        let name = format!("{PACKAGE}IInputMethodSessionCallback");
        let created = far_callback(env, &name, move |env, call| {
            if call.method().name() == "sessionCreated" {
                keyboards(env).session_created(env, &own, call.get(env, 0)?)?;
            }
            Ok(Value::zero(call.method().shorty()[0]))
        })?;
        let text = format!("(Landroid/view/InputChannel;L{name};)V");
        env.call::<()>(method, "createSession", &text, (Ref::NULL, created))?;
        field.map_or(Ok(()), |field| self.give(env, &keyboard, &field))
    }

    /// The app tells the session about the cursor and the text.
    fn session_created(&self, env: &Env, class: &str, session: Ref) -> Result<(), Thrown> {
        let (keyboard, field) = {
            let mut state = self.state.lock();
            let field = state.field.clone();
            let Some(keyboard) = state.keyboard.as_mut().filter(|k| k.class == class) else { return Ok(()) };
            keyboard.session = Some(Arc::new(env.global(session)));
            (keyboard.clone(), field)
        };
        let Some(field) = field else { return Ok(()) };
        let result = self.result(env, &keyboard)?;
        let text = format!("(L{PACKAGE}InputBindResult;)V");
        field.client.tell(env, |client| env.call(client, "onBindMethod", &text, (result,)))
    }

    /// Connects a keyboard with a text field.
    fn give(&self, env: &Env, keyboard: &Keyboard, field: &Field) -> Result<(), Thrown> {
        unless_gone(env, self.connect(env, keyboard, field))?;
        let shown = self.state.lock().shown;
        if shown { self.show(env).map(drop) } else { Ok(()) }
    }

    fn connect(&self, env: &Env, keyboard: &Keyboard, field: &Field) -> Result<(), Thrown> {
        let (method, connection) = (keyboard.method.get(env), field.connection.get(env));
        let before = {
            let mut state = self.state.lock();
            let own = state.keyboard.as_mut().filter(|own| own.class == keyboard.class);
            own.and_then(|own| own.client.replace(field.client.clone()))
        };
        // It belongs to one process at a time, whichever of its fields has the focus.
        if !before.as_ref().is_some_and(|client| client.is(env, &field.client)) {
            if before.is_some() {
                env.call::<()>(method, "unbindInput", "()V", ())?;
            }
            let text = "(Landroid/view/inputmethod/InputConnection;Landroid/os/IBinder;II)V";
            let who = (Ref::NULL, binder_of(env, connection), app_user(env) as i32, field.pid);
            let binding = env.new_object("android/view/inputmethod/InputBinding", text, who)?;
            env.call::<()>(method, "bindInput", "(Landroid/view/inputmethod/InputBinding;)V", (binding,))?;
        }
        let parameters = env.new_object(&format!("{PACKAGE}IInputMethod$StartInputParams"), "()V", ())?;
        env.set_field(parameters, "startInputToken", env.new_object("android/os/Binder", "()V", ())?)?;
        env.set_field(parameters, "remoteInputConnection", connection)?;
        env.set_field(parameters, "editorInfo", field.info.get(env))?;
        let text = format!("(L{PACKAGE}IInputMethod$StartInputParams;)V");
        env.call(method, "startInput", &text, (parameters,))
    }

    /// Opens the keyboard now, or as soon as it runs. False when there is none.
    fn show(&self, env: &Env) -> Result<bool, Thrown> {
        if self.chosen(env).is_none() {
            return Ok(false);
        }
        let keyboard = {
            let mut state = self.state.lock();
            state.shown = true;
            state.keyboard.clone()
        };
        if let Some(keyboard) = keyboard {
            self.tell(env, &keyboard, "showSoftInput", EXPLICIT)?;
        }
        Ok(true)
    }

    fn hide(&self, env: &Env) -> Result<bool, Thrown> {
        let keyboard = {
            let mut state = self.state.lock();
            if !std::mem::take(&mut state.shown) {
                return Ok(false);
            }
            state.keyboard.clone()
        };
        if let Some(keyboard) = keyboard {
            self.tell(env, &keyboard, "hideSoftInput", 0)?;
        }
        Ok(true)
    }

    fn tell(&self, env: &Env, keyboard: &Keyboard, name: &str, flags: i32) -> Result<(), Thrown> {
        let text =
            "(Landroid/os/IBinder;Landroid/view/inputmethod/ImeTracker$Token;ILandroid/os/ResultReceiver;)V";
        let window = env.new_object("android/os/Binder", "()V", ())?;
        let arguments = (window, Ref::NULL, flags, Ref::NULL);
        unless_gone(env, env.call(keyboard.method.get(env), name, text, arguments))
    }

    /// The activity with the settings of a keyboard, if it has one.
    pub fn settings(&self, env: &Env, class: &str) -> Result<Option<String>, Thrown> {
        let mut found = None;
        java::for_each(env, self.infos(env)?, |info| {
            let name = java::string(env, env.call(info, "getServiceName", "()Ljava/lang/String;", ())?)?;
            if name.as_deref() == Some(class) {
                let settings = env.call(info, "getSettingsActivity", "()Ljava/lang/String;", ())?;
                found = java::string(env, settings)?.filter(|s| !s.is_empty());
            }
            Ok(())
        })?;
        Ok(found)
    }

    /// `InputMethodInfo` objects. A keyboard whose description cannot be read is left out, as on a phone.
    fn infos(&self, env: &Env) -> Result<Ref, Thrown> {
        let app: Ref = env.call_static(
            "android/app/ActivityThread",
            "currentApplication",
            "()Landroid/app/Application;",
            (),
        )?;
        let manager: Ref = env.call(app, "getPackageManager", "()Landroid/content/pm/PackageManager;", ())?;
        let intent =
            env.new_object("android/content/Intent", "(Ljava/lang/String;)V", (env.new_string(ACTION)?,))?;
        // `PackageManager.GET_META_DATA`.
        let found: Ref = env.call(
            manager,
            "queryIntentServices",
            "(Landroid/content/Intent;I)Ljava/util/List;",
            (intent, 0x80),
        )?;
        let list = env.new_object("java/util/ArrayList", "()V", ())?;
        // The one of the phone is chosen, so each app finds it, also one that does not see its package.
        let of_phone = others::keyboard(env)?;
        let package = |service: Ref| java::text_field(env, env.field(service, "serviceInfo")?, "packageName");
        let own = of_phone.map(package).transpose()?.flatten();
        let add = |service: Ref| {
            let text = "(Landroid/content/Context;Landroid/content/pm/ResolveInfo;)V";
            match env.new_object("android/view/inputmethod/InputMethodInfo", text, (app, service)) {
                Ok(info) => env.call::<bool>(list, "add", "(Ljava/lang/Object;)Z", (info,)).map(drop),
                Err(thrown) => {
                    let why = env.describe(env.catch(thrown));
                    env.vm().os().log_line(
                        5,
                        "InputMethodManager",
                        &format!("a keyboard is left out: {why}"),
                    );
                    Ok(())
                }
            }
        };
        java::for_each(env, found, |service| {
            let is_double = own.is_some() && package(service)? == own;
            if is_double { Ok(()) } else { add(service) }
        })?;
        of_phone.map_or(Ok(()), add)?;
        Ok(list)
    }
}

/// `IInputMethodPrivilegedOperations`: what a keyboard asks the system for.
fn operations(env: &Env) -> Result<Ref, Thrown> {
    far_callback(env, &format!("{PACKAGE}IInputMethodPrivilegedOperations"), |env, call| {
        let own = keyboards(env);
        let no = || env.call_static("java/lang/Boolean", "valueOf", "(Z)Ljava/lang/Boolean;", (false,));
        match call.method().name().as_ref() {
            "hideMySoftInput" => {
                own.hide(env)?;
                complete(env, call, Ref::NULL)?;
            }
            "showMySoftInput" => {
                own.show(env)?;
                complete(env, call, Ref::NULL)?;
            }
            "shouldOfferSwitchingToNextInputMethod"
            | "switchToPreviousInputMethod"
            | "switchToNextInputMethod" => {
                complete(env, call, no()?)?;
            }
            "createInputContentUriToken" | "setInputMethod" | "setInputMethodAndSubtype" => {
                complete(env, call, Ref::NULL)?;
            }
            // Reports of the keyboard, for a status bar and statistics that this device does not have.
            "setImeWindowStatusAsync"
            | "reportStartInputAsync"
            | "updateStatusIconAsync"
            | "reportFullscreenModeAsync"
            | "notifyUserActionAsync"
            | "applyImeVisibilityAsync"
            | "resetStylusHandwriting"
            | "onStylusHandwritingReady" => {}
            "asBinder" => return Ok(Value::Ref(Ref::NULL)),
            _ => env.vm().note_missing(&call.method().full_name()),
        }
        Ok(Value::zero(call.method().shorty()[0]))
    })
}

/// The arguments of `startInputOrWindowGainedFocus` that count here.
struct Asked {
    client: Ref,
    /// The token of the window.
    window: Ref,
    soft_mode: i32,
    info: Ref,
    connection: Ref,
}

type K = Arc<Keyboards>;

/// The language in which a person types: that of the device, because the keyboard of the computer does not tell its own.
fn subtype(env: &Env) -> Result<Ref, Thrown> {
    let tag = session(env).device.state().locale.clone();
    let builder = "android/view/inputmethod/InputMethodSubtype$InputMethodSubtypeBuilder";
    let made = env.new_object(builder, "()V", ())?;
    let set = format!("(Ljava/lang/String;)L{builder};");
    for (method, text) in [
        ("setSubtypeLocale", tag.replace('-', "_").as_str()),
        ("setLanguageTag", tag.as_str()),
        ("setSubtypeMode", "keyboard"),
    ] {
        env.call::<Ref>(made, method, &set, (env.new_string(text)?,))?;
    }
    env.call(made, "build", "()Landroid/view/inputmethod/InputMethodSubtype;", ())
}

pub(super) fn make(env: &Env, context: &Context) -> Result<Ref, Thrown> {
    context
        .service(keyboards(env))
        .method("addClient", |k: &K, env: &Env, client: Ref| k.add_client(env, client))
        .method(
            "startInputOrWindowGainedFocus",
            |k: &K,
             env: &Env,
             _reason: i32,
             client: Ref,
             window: Ref,
             _flags: i32,
             soft_mode: i32,
             _window_flags: i32,
             info: Ref,
             connection: Ref| {
                k.start(env, &Asked { client, window, soft_mode, info, connection })
            },
        )
        .method("showSoftInput", |k: &K, env: &Env| k.show(env))
        .method("hideSoftInput", |k: &K, env: &Env| k.hide(env))
        .method("getInputMethodList", |k: &K, env: &Env| k.infos(env))
        .method("getEnabledInputMethodList", |k: &K, env: &Env| {
            if k.chosen(env).is_some() {
                k.infos(env)
            } else {
                env.new_object("java/util/ArrayList", "()V", ())
            }
        })
        .method("getEnabledInputMethodSubtypeList", |_: &K, env: &Env| {
            env.new_object("java/util/ArrayList", "()V", ())
        })
        .method("getCurrentInputMethodSubtype", |_: &K, env: &Env| subtype(env))
        .method("getInputMethodWindowVisibleHeight", |_: &K, _: &Env| 0)
        // Nobody reads statistics about the keyboard. The app knows that this can be null.
        .method("getImeTrackerService", |_: &K, _: &Env| Ref::NULL)
        .method("isImeTraceEnabled", |_: &K, _: &Env| false)
        .method("reportPerceptibleAsync", |_: &K, _: &Env| {})
        .build(env)
}
