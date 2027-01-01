//! Named actions with JSON arguments. The C ABI, the HTTP API and the MCP server share this table, so each of them can do
//! the same things.

use std::time::Duration;

use bareapk_control::{
    Failure, FailureKind, Intent, IntentKind, IntentValue, LogLevel, Network, Orientation, Phone, Request,
    Theme,
};
use schemars::JsonSchema;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};

use crate::{App, Element, Result};

/// What an action gives back.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    /// The result as JSON.
    pub json: Value,
    /// A picture, when the action makes one.
    pub png: Option<Vec<u8>>,
}

/// One thing that can be done to a running app.
pub struct Action {
    /// Its name, such as `tap`.
    pub name: &'static str,
    /// What it does, for people and for AI models.
    pub description: &'static str,
    /// Whether it only reads.
    pub read_only: bool,
    schema: fn() -> Value,
    run: fn(&App, Value) -> Result<Output>,
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Action").field("name", &self.name).finish_non_exhaustive()
    }
}

impl Action {
    /// JSON schema of the arguments.
    pub fn schema(&self) -> Value {
        (self.schema)()
    }

    /// Does it. `null` stands for no arguments.
    pub fn run(&self, app: &App, arguments: Value) -> Result<Output> {
        (self.run)(app, if arguments.is_null() { json!({}) } else { arguments })
    }
}

/// Everything that a client can send, with JSON schemas: the options of a start, the phone in its option `device`, the actions of an
/// app, and the methods that need no app.
pub fn describe() -> Value {
    let actions = ACTIONS.iter().map(|action| {
        json!({
            "name": action.name,
            "description": action.description,
            "read_only": action.read_only,
            "arguments": action.schema(),
        })
    });
    json!({ "start": schema::<crate::server::StartApp>(), "device": Phone::schema(), "actions": actions.collect::<Vec<_>>(), "methods": crate::methods::describe() })
}

/// All actions.
pub fn all() -> &'static [Action] {
    ACTIONS
}

/// Does the action with this name.
pub fn run(app: &App, name: &str, arguments: Value) -> Result<Output> {
    let action = ACTIONS.iter().find(|action| action.name == name);
    let missing = || Failure::new(FailureKind::NotFound, format!("there is no action named `{name}`"));
    action.ok_or_else(missing)?.run(app, arguments)
}

pub(crate) fn arguments<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|error| Failure::new(FailureKind::InvalidRequest, format!("wrong arguments: {error}")))
}

pub(crate) fn schema<T: JsonSchema>() -> Value {
    let mut schema = schemars::generate::SchemaSettings::draft2020_12()
        .with(|settings| {
            settings.meta_schema = None;
            settings.inline_subschemas = true;
        })
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value();
    if let Some(fields) = schema.as_object_mut() {
        fields.remove("title");
        fields.entry("properties").or_insert_with(|| Value::Object(Map::new()));
    }
    schema
}

fn data(json: Value) -> Result<Output> {
    Ok(Output { json, png: None })
}

fn picture(png: Vec<u8>) -> Result<Output> {
    Ok(Output { json: json!({ "ok": true }), png: Some(png) })
}

fn done(result: Result<()>) -> Result<Output> {
    result?;
    data(json!({ "ok": true }))
}

fn order(app: &App, request: Request) -> Result<Output> {
    done(app.request(request).map(drop))
}

fn to_json(value: impl serde::Serialize) -> Result<Output> {
    let failed = |error| Failure::new(FailureKind::Internal, format!("cannot write the answer: {error}"));
    data(serde_json::to_value(value).map_err(failed)?)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ShowWindow {
    /// XDG activation token of the window that the user works with. Wayland needs it, the other systems do not.
    activation_token: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Icon {
    /// Width and height in pixels, at most 1024.
    #[serde(default = "icon_size")]
    size: u32,
    /// ID of a shortcut, for its icon. One without an icon has that of the app.
    shortcut: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Point {
    /// Pixels from the left edge.
    x: f32,
    /// Pixels from the top edge.
    y: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Swipe {
    /// First point, `[x, y]` in pixels.
    from: (f32, f32),
    /// Last point, `[x, y]` in pixels.
    to: (f32, f32),
    #[serde(default = "three_hundred")]
    duration_ms: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Pinch {
    /// Middle between the fingers, `[x, y]` in pixels.
    center: (f32, f32),
    /// Distance of the fingers at the start, in pixels.
    start_distance: f32,
    /// Distance at the end. A larger one zooms in.
    end_distance: f32,
    #[serde(default = "three_hundred")]
    duration_ms: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Scroll {
    x: f32,
    y: f32,
    /// Wheel steps to the right.
    #[serde(default)]
    dx: f32,
    /// Wheel steps up.
    #[serde(default)]
    dy: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Press {
    /// `back`, `home`, `enter`, `tab`, `up`, a letter, a digit, or a number of `KeyEvent`.
    key: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TypeText {
    /// A new line does what the Enter key of the field does, such as a search.
    text: String,
    /// A view to tap first.
    selector: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TapNotification {
    /// Number of the notification.
    id: i32,
    /// Its tag, when it has one.
    tag: Option<String>,
    /// Label of a button. Without it, the notification itself is tapped.
    action: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DismissNotification {
    /// Number of the notification.
    id: i32,
    /// Its tag, when it has one.
    tag: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OpenShortcut {
    /// ID of the shortcut.
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnswerInstall {
    /// Number of the event `install_app`.
    number: u32,
    /// Why the other app is not installed. Without it, it is.
    error: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Find {
    /// `text=Save`, `id=toolbar & class=ImageButton`, `text~=save` (part of the text), `desc=`, `hint=`.
    selector: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WaitFor {
    /// `text=Save`, `id=toolbar & class=ImageButton`, `text~=save` (part of the text), `desc=`, `hint=`.
    selector: String,
    /// How long to wait for the view, in milliseconds.
    #[serde(default = "five_seconds")]
    timeout_ms: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Idle {
    /// How long the app has to be quiet.
    #[serde(default = "three_hundred")]
    quiet_ms: u64,
    #[serde(default = "five_seconds")]
    timeout_ms: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Url {
    /// A web address or a deep link.
    url: String,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Activity,
    Service,
    Broadcast,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Extra {
    Bool(bool),
    Int(i64),
    Float(f32),
    String(String),
    Strings(Vec<String>),
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SendIntent {
    #[serde(default = "activity")]
    kind: Kind,
    /// For example `android.intent.action.VIEW`.
    action: Option<String>,
    /// Address of the data.
    data: Option<String>,
    mime_type: Option<String>,
    /// Class name of the receiver, full or as `.Name`.
    component: Option<String>,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    flags: u32,
    #[serde(default)]
    extras: std::collections::BTreeMap<String, Extra>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Way {
    Portrait,
    Landscape,
    ReversePortrait,
    ReverseLandscape,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Rotate {
    orientation: Way,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Tilt {
    /// Degrees by which the right side of the screen goes down, from -90 to 90. Negative for the left side.
    #[serde(default)]
    right: f32,
    /// Degrees by which the upper side of the screen goes down, from -90 to 90. Negative for the lower side.
    #[serde(default)]
    forward: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetAcceleration {
    /// To the right side of the device, in meters per second squared.
    x: f32,
    /// To its upper side.
    y: f32,
    /// Out of its screen.
    z: f32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Resize {
    width: u32,
    height: u32,
    /// Dots per inch.
    density: u32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetTheme {
    /// Dark theme or light theme.
    dark: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetLocale {
    /// Language tag such as `de-DE`.
    locale: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetNetwork {
    /// False takes the device offline.
    #[serde(default = "yes")]
    online: bool,
    /// Proxy for all connections: `http://host:port` or `socks5://user:password@host:port`.
    proxy: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetLocation {
    latitude: f64,
    longitude: f64,
    /// Metres above the sea.
    #[serde(default)]
    altitude: f64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetBattery {
    /// 0 to 100.
    percent: u8,
    #[serde(default)]
    charging: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetDevice {
    /// The fields that change, in the form of the option `device` of a start. `null` takes a field back to its value without `device`, and
    /// a list is replaced as a whole. `x-live` in the schema of `device` lists what can change.
    device: Map<String, Value>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetPermission {
    /// Full name such as `android.permission.CAMERA`.
    permission: String,
    granted: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetClipboard {
    text: String,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Level {
    Verbose,
    Debug,
    Info,
    Warn,
    Error,
    Fatal,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Logs {
    /// Least important level.
    #[serde(default = "info")]
    level: Level,
    #[serde(default = "two_hundred")]
    limit: u32,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Shell {
    /// Command line for the shell of the device.
    command: String,
}

fn icon_size() -> u32 {
    192
}
fn five_seconds() -> u64 {
    5000
}
fn three_hundred() -> u64 {
    300
}
fn two_hundred() -> u32 {
    200
}
fn yes() -> bool {
    true
}
fn activity() -> Kind {
    Kind::Activity
}
fn info() -> Level {
    Level::Info
}

fn element(element: Element) -> Value {
    let mut node = element.into_node();
    node.children.clear();
    json!(node)
}

fn intent(arguments: SendIntent) -> Intent {
    let value = |extra| match extra {
        Extra::Bool(value) => IntentValue::Bool(value),
        Extra::Int(value) => i32::try_from(value).map_or(IntentValue::Long(value), IntentValue::Int),
        Extra::Float(value) => IntentValue::Float(value),
        Extra::String(value) => IntentValue::String(value),
        Extra::Strings(value) => IntentValue::Strings(value),
    };
    Intent {
        kind: match arguments.kind {
            Kind::Activity => IntentKind::Activity,
            Kind::Service => IntentKind::Service,
            Kind::Broadcast => IntentKind::Broadcast,
        },
        action: arguments.action,
        data: arguments.data,
        mime_type: arguments.mime_type,
        component: arguments.component,
        categories: arguments.categories,
        flags: arguments.flags,
        extras: arguments.extras.into_iter().map(|(name, extra)| (name, value(extra))).collect(),
    }
}

macro_rules! action {
    ($name:literal, $read_only:literal, $description:literal, $type:ty, |$app:ident, $input:pat_param| $body:expr) => {
        Action {
            name: $name,
            description: $description,
            read_only: $read_only,
            schema: schema::<$type>,
            run: |$app, value| {
                let $input = arguments::<$type>(value)?;
                $body
            },
        }
    };
}

// The formatter puts braces around long bodies.
#[allow(unused_braces)]
const ACTIONS: &[Action] = &[
    action!(
        "info",
        true,
        "Package, version, visible activity, screen size and state of the app.",
        Nothing,
        |app, Nothing {}| to_json(app.info()?)
    ),
    action!(
        "stats",
        true,
        "Memory, processor time, frames and threads of the app.",
        Nothing,
        |app, Nothing {}| { to_json(app.stats()?) }
    ),
    action!(
        "screenshot",
        true,
        "Takes a picture of the screen. Points for tap and swipe are pixels of this picture.",
        Nothing,
        |app, Nothing {}| {
            let (png, is_secure) = app.marked_screenshot()?;
            Ok(Output { json: json!({ "ok": true, "is_secure": is_secure }), png: Some(png) })
        }
    ),
    action!(
        "icon",
        true,
        "The icon of the app or of one of its shortcuts, as a picture.",
        Icon,
        |app, input| picture(app.icon(input.size, input.shortcut)?)
    ),
    action!(
        "view_tree",
        true,
        "All views on the screen with class, id, text, state and bounds. The top window comes last.",
        Nothing,
        |app, Nothing {}| { to_json(app.view_tree()?) }
    ),
    action!(
        "find",
        true,
        "All views that fit a selector. The list is empty when there is none.",
        Find,
        |app, input| { data(app.find_all(&input.selector)?.into_iter().map(element).collect()) }
    ),
    action!(
        "wait_for",
        true,
        "Waits until a view fits a selector, and returns it.",
        WaitFor,
        |app, input| {
            data(element(app.wait_for(&input.selector, Duration::from_millis(input.timeout_ms))?))
        }
    ),
    action!("wait_for_idle", true, "Waits until the app stops working and drawing.", Idle, |app, input| {
        done(
            app.wait_for_idle(Duration::from_millis(input.quiet_ms), Duration::from_millis(input.timeout_ms)),
        )
    }),
    action!("tap", false, "Taps a view. Waits for it when it is not there yet.", WaitFor, |app, input| done(
        app.wait_for(&input.selector, Duration::from_millis(input.timeout_ms))?.tap()
    )),
    action!("tap_at", false, "Taps a point.", Point, |app, input| done(app.tap(input.x, input.y))),
    action!("long_press", false, "Holds a finger on a view.", WaitFor, |app, input| {
        done(app.wait_for(&input.selector, Duration::from_millis(input.timeout_ms))?.long_press())
    }),
    action!("long_press_at", false, "Holds a finger on a point.", Point, |app, input| {
        done(app.long_press(input.x, input.y))
    }),
    action!(
        "swipe",
        false,
        "Moves a finger in a straight line, for example to scroll.",
        Swipe,
        |app, input| { done(app.swipe(input.from, input.to, Duration::from_millis(input.duration_ms))) }
    ),
    action!("pinch", false, "Moves two fingers apart or together.", Pinch, |app, input| {
        done(app.pinch(
            input.center,
            input.start_distance,
            input.end_distance,
            Duration::from_millis(input.duration_ms),
        ))
    }),
    action!("scroll", false, "Turns the mouse wheel at a point.", Scroll, |app, input| {
        order(app, Request::Scroll { x: input.x, y: input.y, dx: input.dx, dy: input.dy })
    }),
    action!("press_key", false, "Presses a key.", Press, |app, input| done(app.press(input.key.parse()?))),
    action!(
        "type_text",
        false,
        "Types text into the view that has the focus, or into the view of a selector.",
        TypeText,
        |app, input| match input.selector {
            Some(selector) => {
                done(app.wait_for(&selector, Duration::from_millis(five_seconds()))?.type_text(input.text))
            }
            None => done(app.type_text(input.text)),
        }
    ),
    action!("open_url", false, "Opens a web address or a deep link in the app.", Url, |app, input| done(
        app.open_url(input.url)
    )),
    action!(
        "send_intent",
        false,
        "Starts an activity or a service of the app, or sends it a broadcast.",
        SendIntent,
        |app, input| { done(app.send(intent(input))) }
    ),
    action!("rotate", false, "Holds the device in another way.", Rotate, |app, input| {
        done(app.rotate(match input.orientation {
            Way::Portrait => Orientation::Portrait,
            Way::Landscape => Orientation::Landscape,
            Way::ReversePortrait => Orientation::ReversePortrait,
            Way::ReverseLandscape => Orientation::ReverseLandscape,
        }))
    }),
    action!(
        "tilt",
        false,
        "Tilts the device, for games that are steered this way. It stays like this until the next tilt, and without numbers it lies flat.",
        Tilt,
        |app, input| done(app.tilt(input.right, input.forward))
    ),
    action!(
        "set_acceleration",
        false,
        "Sets what the accelerometer says. A device that lies flat has 0, 0 and 9.81.",
        SetAcceleration,
        |app, input| order(app, Request::SetAcceleration { x: input.x, y: input.y, z: input.z })
    ),
    action!("resize", false, "Changes size and density of the screen.", Resize, |app, input| {
        order(app, Request::Resize { width: input.width, height: input.height, density: input.density })
    }),
    action!("set_theme", false, "Switches between the dark and the light theme.", SetTheme, |app, input| {
        done(app.set_theme(if input.dark { Theme::Dark } else { Theme::Light }))
    }),
    action!("set_locale", false, "Changes the language of the device.", SetLocale, |app, input| {
        order(app, Request::SetLocale { locale: input.locale })
    }),
    action!(
        "set_network",
        false,
        "Takes the device offline or online, or sends it through a proxy.",
        SetNetwork,
        |app, input| {
            let network = match (input.online, input.proxy) {
                (false, _) => Network::Off,
                (true, Some(url)) => Network::Proxy { url },
                (true, None) => Network::Host,
            };
            order(app, Request::SetNetwork { network })
        }
    ),
    action!("set_location", false, "Sets the position that the app reads.", SetLocation, |app, input| {
        let SetLocation { latitude, longitude, altitude } = input;
        order(app, Request::SetLocation { latitude, longitude, altitude, accuracy: 10.0 })
    }),
    action!("set_battery", false, "Sets the battery level that the app reads.", SetBattery, |app, input| {
        order(app, Request::SetBattery { percent: input.percent, charging: input.charging })
    }),
    action!(
        "set_device",
        false,
        "Changes the phone that the app sees, such as its battery, its place or its network. The app hears of it at once.",
        SetDevice,
        |app, input| done(app.set_device(Value::Object(input.device)))
    ),
    action!(
        "get_device",
        true,
        "The phone that the app sees now: `device` in the form of the option of a start, and `not_supported`, the fields that the app sees \
            and that do nothing.",
        Nothing,
        |app, Nothing {}| {
            let (device, not_supported) = app.device()?;
            data(json!({ "device": device, "not_supported": not_supported }))
        }
    ),
    action!("set_permission", false, "Grants a permission or takes it back.", SetPermission, |app, input| {
        order(app, Request::SetPermission { permission: input.permission, granted: input.granted })
    }),
    action!("get_clipboard", true, "Text on the clipboard of the device.", Nothing, |app, Nothing {}| data(
        json!({ "text": app.clipboard()? })
    )),
    action!(
        "set_clipboard",
        false,
        "Puts text on the clipboard of the device.",
        SetClipboard,
        |app, input| { order(app, Request::SetClipboard { text: input.text }) }
    ),
    action!("notifications", true, "Notifications that the app shows.", Nothing, |app, Nothing {}| to_json(
        app.notifications()?
    )),
    action!(
        "tap_notification",
        false,
        "Taps a notification, or a button of it. `notifications` lists them.",
        TapNotification,
        |app, input| done(app.tap_notification(input.id, input.tag, input.action))
    ),
    action!(
        "dismiss_notification",
        false,
        "Removes a notification, as a person does who swipes it away.",
        DismissNotification,
        |app, input| done(app.dismiss_notification(input.id, input.tag))
    ),
    action!(
        "shortcuts",
        true,
        "What the app offers to open from outside, as a phone shows it when a person presses the icon of the app.",
        Nothing,
        |app, Nothing {}| to_json(app.shortcuts()?)
    ),
    action!(
        "open_shortcut",
        false,
        "Opens a shortcut of the app. `shortcuts` lists them.",
        OpenShortcut,
        |app, input| done(app.open_shortcut(input.id))
    ),
    action!(
        "answer_install",
        false,
        "Tells the app how the installation of another app has ended, after the event `install_app`.",
        AnswerInstall,
        |app, input| done(app.answer_install(input.number, input.error))
    ),
    action!("logs", true, "Last lines of the app's log, oldest first.", Logs, |app, input| {
        let level = match input.level {
            Level::Verbose => LogLevel::Verbose,
            Level::Debug => LogLevel::Debug,
            Level::Info => LogLevel::Info,
            Level::Warn => LogLevel::Warn,
            Level::Error => LogLevel::Error,
            Level::Fatal => LogLevel::Fatal,
        };
        to_json(app.logs(level, input.limit)?)
    }),
    action!("shell", false, "Runs a command in the shell of the device.", Shell, |app, input| {
        let (code, output) = app.shell(input.command)?;
        data(json!({ "code": code, "output": output }))
    }),
    action!("pause", false, "Freezes the app and keeps its state.", Nothing, |app, Nothing {}| done(
        app.pause()
    )),
    action!("resume", false, "Continues a paused app.", Nothing, |app, Nothing {}| done(app.resume())),
    action!(
        "show_window",
        false,
        "Restores the window of the app when it is minimized, and brings it to the front. Fails for an app without a window, \
            and where the system keeps another window in front.",
        ShowWindow,
        |app, input| done(app.show_window(input.activation_token))
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Clients in seven languages depend on these names.
    #[test]
    fn no_action_is_lost() {
        let names: Vec<_> = all().iter().map(|action| action.name).collect();
        let expected = "info stats screenshot icon view_tree find wait_for wait_for_idle tap tap_at long_press long_press_at swipe pinch scroll \
            press_key type_text open_url send_intent rotate tilt set_acceleration resize set_theme set_locale set_network set_location set_battery \
            set_device get_device set_permission get_clipboard set_clipboard notifications tap_notification dismiss_notification \
            shortcuts open_shortcut answer_install \
            logs shell pause resume show_window";
        assert_eq!(names, expected.split_whitespace().collect::<Vec<_>>());
    }

    #[test]
    fn schemas_describe_objects_and_names_are_unique() {
        let mut names: Vec<_> = all().iter().map(|action| action.name).collect();
        for action in all() {
            let schema = action.schema();
            assert_eq!(schema["type"], "object", "{}", action.name);
            assert!(schema["properties"].is_object(), "{}", action.name);
            assert!(!action.description.is_empty());
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all().len());
    }
}
