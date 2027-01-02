//! Named methods with JSON arguments that need no running app. The driver, the C ABI, the HTTP API and the MCP server share
//! this table, as they share that of the actions.

use std::path::PathBuf;

use bareapk_control::{Failure, FailureKind};
use bareapk_image::{Abi, License};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppPackage, Result, Runtime,
    actions::{arguments, schema},
    browser,
    setup::{OnSetup, Setup, SetupEvent},
};

/// Something that a program can ask without an app.
pub struct Method {
    /// Its name, such as `inspect`.
    pub name: &'static str,
    /// What it does, for people and for AI models.
    pub description: &'static str,
    /// Whether it only reads.
    pub read_only: bool,
    /// Whether it takes long and sends events meanwhile.
    pub has_events: bool,
    schema: fn() -> Value,
    run: fn(&Runtime, Value, OnSetup) -> Result<Value>,
}

impl std::fmt::Debug for Method {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Method").field("name", &self.name).finish_non_exhaustive()
    }
}

impl Method {
    /// JSON schema of the arguments.
    pub fn schema(&self) -> Value {
        (self.schema)()
    }

    /// Does it. `null` stands for no arguments. `on_event` gets the events of a method that has some, and returns false to
    /// cancel it.
    pub fn run(&self, runtime: &Runtime, arguments: Value, on_event: OnSetup) -> Result<Value> {
        (self.run)(runtime, if arguments.is_null() { json!({}) } else { arguments }, on_event)
    }
}

/// All methods.
pub fn all() -> &'static [Method] {
    METHODS
}

/// The method with this name.
pub fn find(name: &str) -> Result<&'static Method> {
    let method = METHODS.iter().find(|method| method.name == name);
    method.ok_or_else(|| Failure::new(FailureKind::NotFound, format!("there is no method `{name}`")))
}

pub(crate) fn describe() -> Vec<Value> {
    let method = |method: &Method| {
        json!({
            "name": method.name,
            "description": method.description,
            "read_only": method.read_only,
            "has_events": method.has_events,
            "arguments": method.schema(),
        })
    };
    METHODS.iter().map(method).collect()
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Inspect {
    /// Path of an APK, or of an archive with split APKs (`.apks`, `.xapk`, `.apkm`).
    apk: PathBuf,
    /// Split APKs of the same app.
    #[serde(default)]
    splits: Vec<PathBuf>,
    /// Width and height of the icon in pixels, at most 1024. Without it the answer has no icon.
    icon_size: Option<u32>,
}

/// A processor type whose libraries can be added.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
enum Type {
    #[serde(rename = "arm64-v8a")]
    Arm64,
    #[serde(rename = "x86_64")]
    X64,
    #[serde(rename = "armeabi-v7a")]
    Arm32,
}

impl From<Type> for Abi {
    fn from(kind: Type) -> Self {
        match kind {
            Type::Arm64 => Self::Arm64V8a,
            Type::X64 => Self::X86_64,
            Type::Arm32 => Self::ArmeabiV7a,
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Platform {
    /// Ask also for the libraries for this processor type.
    abi: Option<Type>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GetPlatform {
    /// The user has read the text of `license` and accepts it.
    accept_license: bool,
    /// Get also the libraries for this processor type.
    abi: Option<Type>,
    /// Get a browser for the web pages of apps when this computer has none. It does so when this is absent.
    browser: Option<bool>,
}

fn to_json(value: impl serde::Serialize) -> Result<Value> {
    serde_json::to_value(value)
        .map_err(|error| Failure::new(FailureKind::Internal, format!("cannot write the answer: {error}")))
}

fn inspect(_: &Runtime, value: Value, _: OnSetup) -> Result<Value> {
    let Inspect { apk, splits, icon_size } = arguments(value)?;
    to_json(AppPackage::inspect(&[&[apk][..], &splits].concat(), icon_size)?)
}

fn platform(runtime: &Runtime, value: Value, _: OnSetup) -> Result<Value> {
    let Platform { abi } = arguments(value)?;
    to_json(runtime.platform_status(abi.map(Abi::from)))
}

fn license(runtime: &Runtime, value: Value, _: OnSetup) -> Result<Value> {
    let Nothing {} = arguments(value)?;
    let License { id, mut text } = runtime.platform_license()?;
    // Whoever shows the text shows all that a setup would download.
    if runtime.browser_status().download_size > 0 {
        text = format!("{text}\n\n{}", browser::terms().text);
    }
    Ok(json!({ "id": id, "text": text }))
}

fn setup(runtime: &Runtime, value: Value, on_event: OnSetup) -> Result<Value> {
    let GetPlatform { accept_license, abi, browser } = arguments(value)?;
    if !accept_license {
        let text = "Google's license is not accepted. Show the text of `license` to the user, and send `accept_license` as \
            true when they agree";
        return Err(Failure::new(FailureKind::InvalidRequest, text));
    }
    let abi = abi.map(Abi::from);
    let what = Setup { abi, without_browser: browser == Some(false), vulkan: true, ..Setup::default() };
    runtime.set_up(&what, &mut |_| true, on_event)?;
    to_json(runtime.platform_status(abi))
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Forget {
    /// Path of the APK or archive that apps were started with. The file can be gone already.
    apk: PathBuf,
}

fn forget(runtime: &Runtime, value: Value, _: OnSetup) -> Result<Value> {
    let Forget { apk } = arguments(value)?;
    Ok(json!({ "forgotten": runtime.forget(apk)? }))
}

fn cancel_setup(runtime: &Runtime, value: Value, _: OnSetup) -> Result<Value> {
    let Nothing {} = arguments(value)?;
    Ok(json!({ "cancelled": runtime.cancel_setup() }))
}

const METHODS: &[Method] = &[
    Method {
        name: "inspect",
        description: "What an APK file is, without starting it: package, name, version, permissions, signers and icon.",
        read_only: true,
        has_events: false,
        schema: schema::<Inspect>,
        run: inspect,
    },
    Method {
        name: "platform",
        description: "Whether the Android platform files are installed, which apps need, and a browser, which their web pages need. `setup` gets both.",
        read_only: true,
        has_events: false,
        schema: schema::<Platform>,
        run: platform,
    },
    Method {
        name: "license",
        description: "Google's license for the platform files. The user has to accept it before `setup`.",
        read_only: true,
        has_events: false,
        schema: schema::<Nothing>,
        run: license,
    },
    Method {
        name: "setup",
        description: "Gets what is missing: the platform files from Google, about 700 MB, a browser for web pages, about 200 MB, and on a Mac Vulkan for games, 5 MB from GitHub.",
        read_only: false,
        has_events: true,
        schema: schema::<GetPlatform>,
        run: setup,
    },
    Method {
        name: "cancel_setup",
        description: "Cancels a setup. The next one goes on with the download.",
        read_only: false,
        has_events: false,
        schema: schema::<Nothing>,
        run: cancel_setup,
    },
    Method {
        name: "forget",
        description: "Removes what BareAPK keeps of an APK to start it faster. The data of the app in its profiles stays.",
        read_only: false,
        has_events: false,
        schema: schema::<Forget>,
        run: forget,
    },
];

/// Starts a method with events in a thread of its own. `on_event` gets the events and the failure as [`SetupEvent::Failed`].
pub(crate) fn run_later(
    method: &'static Method,
    runtime: Runtime,
    arguments: Value,
    mut on_event: impl FnMut(SetupEvent) -> bool + Send + 'static,
) {
    std::thread::spawn(move || {
        if let Err(error) = method.run(&runtime, arguments, &mut on_event) {
            on_event(SetupEvent::Failed { error });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> (tempfile::TempDir, Runtime) {
        let folder = tempfile::tempdir().unwrap();
        let runtime = Runtime::in_folder(folder.path()).unwrap().with_image(folder.path());
        (folder, runtime)
    }

    /// Clients in seven languages depend on these names.
    #[test]
    fn no_method_is_lost() {
        let names: Vec<_> = all().iter().map(|method| method.name).collect();
        assert_eq!(names, ["inspect", "platform", "license", "setup", "cancel_setup", "forget"]);
        assert!(all().iter().all(|method| method.schema()["type"] == "object"));
    }

    #[test]
    fn nothing_is_downloaded_without_consent() {
        let (_folder, runtime) = runtime();
        let ask = |name: &str, arguments| find(name)?.run(&runtime, arguments, &mut |_| true);
        let refused = ask("setup", json!({ "accept_license": false })).unwrap_err();
        assert!(
            refused.kind == FailureKind::InvalidRequest && refused.message.contains("`license`"),
            "{refused}"
        );
        assert_eq!(ask("setup", json!({})).unwrap_err().kind, FailureKind::InvalidRequest);
        assert_eq!(ask("cancel_setup", Value::Null).unwrap(), json!({ "cancelled": false }));
        assert_eq!(ask("platform", json!({ "abi": "mips" })).unwrap_err().kind, FailureKind::InvalidRequest);
        assert_eq!(ask("platform", json!({ "abi": "x86_64" })).unwrap()["reason"], "missing");
        assert_eq!(ask("forget", json!({ "apk": "/no/such.apk" })).unwrap(), json!({ "forgotten": false }));
        assert_eq!(ask("none", Value::Null).unwrap_err().kind, FailureKind::NotFound);
        assert_eq!(
            ask("inspect", json!({ "apk": "/no/such.apk" })).unwrap_err().kind,
            FailureKind::InvalidRequest
        );
    }
}
