//! The library `androidx.webkit` in an app. It reaches the web view through `InvocationHandler`s, so that both sides can have
//! different versions of the interfaces between them. Methods go by their names here.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};

use bareapk_vm::{Env, Kind, NativeCode, Ref, This, Thrown};
use bareapk_web::page::Message;

use super::messages::{self, Hearer};
use super::view::{View, origin_uri};
use super::{give, on_main, uri, web};
use crate::java;

/// The class that the library looks for, and its one method.
const ENTRY: &str = "org/chromium/support_lib_glue/SupportLibReflectionUtil";
const HANDLER: &str = "com/bareapk/web/Handler";
const INVOCATION: &str = "java/lang/reflect/InvocationHandler";
const INTERFACES: &str = "org.chromium.support_lib_boundary.";

/// What this web view can do, by the names of the library.
const FEATURES: [&str; 36] = [
    "ALGORITHMIC_DARKENING",
    "CREATE_WEB_MESSAGE_CHANNEL",
    "DISABLED_ACTION_MODE_MENU_ITEMS",
    "DOCUMENT_START_SCRIPT:1",
    "FORCE_DARK",
    "FORCE_DARK_BEHAVIOR",
    "GET_COOKIE_INFO",
    "GET_WEB_CHROME_CLIENT",
    "GET_WEB_VIEW_CLIENT",
    "MULTI_PROCESS_QUERY",
    "OFF_SCREEN_PRERASTER",
    "POST_WEB_MESSAGE",
    "RECEIVE_HTTP_ERROR",
    "RECEIVE_WEB_RESOURCE_ERROR",
    "SAFE_BROWSING_ALLOWLIST",
    "SAFE_BROWSING_ENABLE",
    "SAFE_BROWSING_PRIVACY_POLICY_URL",
    "SAFE_BROWSING_WHITELIST",
    "SERVICE_WORKER_BASIC_USAGE",
    "SERVICE_WORKER_BLOCK_NETWORK_LOADS",
    "SERVICE_WORKER_CACHE_MODE",
    "SERVICE_WORKER_CONTENT_ACCESS",
    "SERVICE_WORKER_FILE_ACCESS",
    "SHOULD_OVERRIDE_WITH_REDIRECTS",
    "START_SAFE_BROWSING",
    "VISUAL_STATE_CALLBACK",
    "WEB_MESSAGE_ARRAY_BUFFER",
    "WEB_MESSAGE_CALLBACK_ON_MESSAGE",
    "WEB_MESSAGE_GET_MESSAGE_PAYLOAD",
    "WEB_MESSAGE_LISTENER",
    "WEB_MESSAGE_PORT_CLOSE",
    "WEB_MESSAGE_PORT_POST_MESSAGE",
    "WEB_MESSAGE_PORT_SET_MESSAGE_CALLBACK",
    "WEB_RESOURCE_ERROR_GET_CODE",
    "WEB_RESOURCE_ERROR_GET_DESCRIPTION",
    "WEB_RESOURCE_REQUEST_IS_REDIRECT",
];

type Answer = Box<dyn Fn(&Env, &str, &[Ref]) -> Result<Ref, Thrown> + Send + Sync>;

/// Makes the class that the library looks for.
pub(super) fn prepare(env: &Env) -> Result<(), Thrown> {
    Kind::<()>::ensure(env, ENTRY, || {
        let code = NativeCode::raw(|env, _, _| factory(env).map(|r| u64::from(r.offset())));
        Kind::new(ENTRY, "java/lang/Object", &[]).static_method(
            "createWebViewProviderFactory",
            &[],
            "Ljava/lang/reflect/InvocationHandler;",
            code,
        )
    })
}

/// An `InvocationHandler` whose methods are a Rust function.
fn handler(
    env: &Env,
    answer: impl Fn(&Env, &str, &[Ref]) -> Result<Ref, Thrown> + Send + Sync + 'static,
) -> Result<Ref, Thrown> {
    type H = This<Answer>;
    Kind::ensure(env, HANDLER, || {
        Kind::new(HANDLER, "java/lang/Object", &[INVOCATION]).method(
            "invoke",
            |h: &H, env: &Env, _: Ref, method: Ref, arguments: Ref| {
                let name = env.string(env.call(method, "getName", "()Ljava/lang/String;", ())?)?;
                let arguments: Vec<Ref> = if arguments.is_null() {
                    Vec::new()
                } else {
                    env.elements::<Ref>(arguments)?.iter().collect()
                };
                h(env, &name, &arguments)
            },
        )
    })?;
    env.new_of_kind(HANDLER, "()V", (), Box::new(answer) as Answer)
}

/// Asks a handler from here.
fn answer(env: &Env, handler: Ref, name: &str, arguments: &[Ref]) -> Result<Ref, Thrown> {
    match env.value_of::<Answer>(handler)? {
        Some(own) => own(env, name, arguments),
        None => Ok(Ref::NULL),
    }
}

fn missing(env: &Env, part: &str, name: &str) -> Ref {
    env.vm().note_missing(&format!("androidx.webkit {part}.{name}"));
    Ref::NULL
}

fn argument(arguments: &[Ref], index: usize) -> Ref {
    arguments.get(index).copied().unwrap_or(Ref::NULL)
}

fn text(env: &Env, arguments: &[Ref], index: usize) -> Result<String, Thrown> {
    Ok(java::string(env, argument(arguments, index))?.unwrap_or_default())
}

fn number(env: &Env, object: Ref) -> i64 {
    match (!object.is_null()).then(|| env.unbox(object)).flatten() {
        Some(bareapk_vm::Value::Long(n)) => n,
        Some(bareapk_vm::Value::Int(n)) => n.into(),
        Some(bareapk_vm::Value::Boolean(b)) => b.into(),
        _ => 0,
    }
}

fn integer(env: &Env, value: i32) -> Result<Ref, Thrown> {
    env.box_value(bareapk_vm::Value::Int(value))
}

fn factory(env: &Env) -> Result<Ref, Thrown> {
    handler(env, |env, name, arguments| match name {
        "getSupportedFeatures" => env.new_string_array(&FEATURES),
        "createWebView" => match view_of(env, argument(arguments, 0))? {
            Some(view) => page(env, view),
            None => Err(env.throw_state("the WebView has no provider")),
        },
        "getWebkitToCompatConverter" => handler(env, convert),
        "getStatics" => handler(env, statics),
        "getServiceWorkerController" => {
            let own = env.global(super::background::service_workers(env)?);
            handler(env, move |env, name, arguments| match name {
                "getServiceWorkerWebSettings" => {
                    let text = "()Landroid/webkit/ServiceWorkerWebSettings;";
                    pass_on(env, env.call(own.get(env), name, text, ())?)
                }
                _ => {
                    let _ = arguments;
                    Ok(missing(env, "ServiceWorkerController", name))
                }
            })
        }
        "setSupportLibraryVersion" => Ok(Ref::NULL),
        _ => Ok(missing(env, "WebViewProviderFactory", name)),
    })
}

/// A handler that calls the method with the same name of an object of the platform.
fn pass_on(env: &Env, object: Ref) -> Result<Ref, Thrown> {
    let object = env.global(object);
    handler(env, move |env, name, arguments| {
        let own = object.get(env);
        let class = env.class_of(own).object();
        let all: Ref = env.call(class, "getMethods", "()[Ljava/lang/reflect/Method;", ())?;
        for method in env.elements::<Ref>(all)?.iter() {
            let found = env.string(env.call(method, "getName", "()Ljava/lang/String;", ())?)?;
            let count: i32 = env.call(method, "getParameterCount", "()I", ())?;
            if found == name && count as usize == arguments.len() {
                return invoke(env, method, own, arguments);
            }
        }
        Ok(missing(env, "settings", name))
    })
}

fn invoke(env: &Env, method: Ref, on: Ref, arguments: &[Ref]) -> Result<Ref, Thrown> {
    let list = env.ref_vec();
    arguments.iter().for_each(|a| list.push(*a));
    let list = list.to_array(env.find_class("java/lang/Object")?)?;
    env.call::<()>(method, "setAccessible", "(Z)V", (true,))?;
    env.call(method, "invoke", "(Ljava/lang/Object;[Ljava/lang/Object;)Ljava/lang/Object;", (on, list))
}

/// Calls a method of an interface of the library through the handler that the app gave.
fn call(env: &Env, to: Ref, interface: &str, name: &str, arguments: &[Ref]) -> Result<Ref, Thrown> {
    let loader: Ref =
        env.call(env.class_of(to).object(), "getClassLoader", "()Ljava/lang/ClassLoader;", ())?;
    let full = format!("{INTERFACES}{interface}BoundaryInterface").replace('.', "/");
    let class = env.find_class_in(loader, &full)?.object();
    let all: Ref = env.call(class, "getMethods", "()[Ljava/lang/reflect/Method;", ())?;
    for method in env.elements::<Ref>(all)?.iter() {
        if env.string(env.call(method, "getName", "()Ljava/lang/String;", ())?)? != name {
            continue;
        }
        let list = env.ref_vec();
        arguments.iter().for_each(|a| list.push(*a));
        let list = list.to_array(env.find_class("java/lang/Object")?)?;
        let text = "(Ljava/lang/Object;Ljava/lang/reflect/Method;[Ljava/lang/Object;)Ljava/lang/Object;";
        return env.call(to, "invoke", text, (Ref::NULL, method, list));
    }
    Err(env.throw("java/lang/NoSuchMethodException", &format!("{full}.{name}")))
}

fn view_of(env: &Env, object: Ref) -> Result<Option<Arc<View>>, Thrown> {
    let provider: Ref = env.field(object, "mProvider")?;
    Ok(env.value_of::<Arc<View>>(provider)?.map(|v| Arc::clone(&v)))
}

fn statics(env: &Env, name: &str, arguments: &[Ref]) -> Result<Ref, Thrown> {
    match name {
        "getSafeBrowsingPrivacyPolicyUrl" => uri(env, "about:blank"),
        "initSafeBrowsing" => {
            give(env, argument(arguments, 1), super::boolean(env, false)?)?;
            Ok(Ref::NULL)
        }
        "setSafeBrowsingAllowlist" | "setSafeBrowsingWhitelist" => {
            give(env, argument(arguments, 1), super::boolean(env, true)?)?;
            Ok(Ref::NULL)
        }
        "isMultiProcessEnabled" => super::boolean(env, true),
        "getVariationsHeader" => env.new_string(""),
        _ => Ok(missing(env, "Statics", name)),
    }
}

/// `WebkitToCompatConverter`: views of platform objects with the methods that the library knows.
fn convert(env: &Env, name: &str, arguments: &[Ref]) -> Result<Ref, Thrown> {
    let from = argument(arguments, 0);
    match name {
        "convertCookieManager" => handler(env, |env, name, arguments| match name {
            "getCookieInfo" => {
                let url = text(env, arguments, 0)?;
                let web = web(env);
                let all = env.blocking(|| {
                    web.host.read_cookies();
                    web.host.cookies().get(&url)
                });
                let pairs = all.iter().flat_map(|a| a.split("; "));
                java::list(env, pairs, |pair| env.new_string(pair))
            }
            _ => Ok(missing(env, "CookieManager", name)),
        }),
        // The library can also ask for the way back, from its handler to the object of the platform.
        _ if !from.is_null() && env.is_instance(from, env.find_class(INVOCATION)?) => {
            Ok(missing(env, "WebkitToCompatConverter", name))
        }
        "convertSettings" => {
            let settings = env.global(from);
            let platform = env.global(pass_on(env, from)?);
            handler(env, move |env, name, arguments| {
                let view = env.value_of::<Arc<View>>(settings.get(env))?;
                match (name, view) {
                    ("setForceDarkBehavior", Some(view)) => {
                        let how = number(env, argument(arguments, 0)) as i32;
                        view.dark_behavior.store(how, Ordering::Relaxed);
                        view.tell_settings();
                        Ok(Ref::NULL)
                    }
                    ("getForceDarkBehavior", Some(view)) => {
                        integer(env, view.dark_behavior.load(Ordering::Relaxed))
                    }
                    _ => answer(env, platform.get(env), name, arguments),
                }
            })
        }
        "convertServiceWorkerSettings"
        | "convertWebResourceError"
        | "convertWebResourceRequest"
        | "convertSafeBrowsingResponse"
        | "convertWebMessagePort" => pass_on(env, from),
        _ => Ok(missing(env, "WebkitToCompatConverter", name)),
    }
}

/// `WebViewProvider` of the library.
fn page(env: &Env, view: Arc<View>) -> Result<Ref, Thrown> {
    let me = view.weak();
    handler(env, move |env, name, arguments| {
        let Some(view) = me.upgrade() else { return Ok(Ref::NULL) };
        match name {
            "insertVisualStateCallback" => {
                let (id, callback) = (argument(arguments, 0), env.global(argument(arguments, 1)));
                let id = env.global(id);
                let vm = view.web.vm();
                view.page().when_drawn(Box::new(move |()| {
                    on_main(&vm, move |env| {
                        let arguments = [id.get(env)];
                        call(env, callback.get(env), "VisualStateCallback", "onComplete", &arguments)
                            .map(|_| ())
                    });
                }));
                Ok(Ref::NULL)
            }
            "createWebMessageChannel" => {
                let ports = env.ref_vec();
                for number in messages::channel(&view) {
                    ports.push(port(env, &view, number)?);
                }
                ports.to_array(env.find_class(INVOCATION)?)
            }
            "postMessageToMainFrame" => {
                let message = read(env, argument(arguments, 0))?;
                let origin = messages::origin_of(env, argument(arguments, 1))?;
                view.page().post_to_window(message, origin);
                Ok(Ref::NULL)
            }
            "addWebMessageListener" => {
                let (id, name) = (view.number(), text(env, arguments, 0)?);
                let hearer = Hearer::Listener(Arc::new(env.global(argument(arguments, 2))));
                messages::set_hearer(env, &view, id, hearer)?;
                view.page().listen(id, name, texts(env, argument(arguments, 1))?);
                Ok(Ref::NULL)
            }
            "removeWebMessageListener" => {
                view.page().stop_listening(text(env, arguments, 0)?);
                Ok(Ref::NULL)
            }
            "addDocumentStartJavaScript" => {
                let id = view.number();
                view.page().add_script(id, text(env, arguments, 0)?, texts(env, argument(arguments, 1))?);
                let me = view.weak();
                handler(env, move |env, name, _| match (name, me.upgrade()) {
                    ("remove", Some(view)) => {
                        view.page().remove_script(id);
                        Ok(Ref::NULL)
                    }
                    _ => Ok(missing(env, "ScriptHandler", name)),
                })
            }
            "getWebViewClient" => view.get(env, super::view::Slot::Client),
            "getWebChromeClient" => view.get(env, super::view::Slot::ChromeClient),
            _ => Ok(missing(env, "WebViewProvider", name)),
        }
    })
}

/// A `String[]` or a collection of texts.
fn texts(env: &Env, list: Ref) -> Result<Vec<String>, Thrown> {
    if list.is_null() {
        return Ok(Vec::new());
    }
    let array: Ref = if env.class_of(list).is_array() {
        list
    } else {
        env.call(list, "toArray", "()[Ljava/lang/Object;", ())?
    };
    let mut out = Vec::new();
    for item in env.elements::<Ref>(array)?.iter() {
        out.extend(java::string(env, item)?);
    }
    Ok(out)
}

fn port(env: &Env, view: &View, number: u64) -> Result<Ref, Thrown> {
    let me: Weak<View> = view.weak();
    handler(env, move |env, name, arguments| {
        let Some(view) = me.upgrade() else { return Ok(Ref::NULL) };
        match name {
            "postMessage" => view.page().post_to_port(number, read(env, argument(arguments, 0))?),
            "close" => messages::close(&view, number),
            "setWebMessageCallback" => {
                let global = |r: Ref| (!r.is_null()).then(|| Arc::new(env.global(r)));
                match global(argument(arguments, 0)) {
                    Some(callback) => {
                        let hearer = Hearer::Library(callback, global(argument(arguments, 1)));
                        messages::set_hearer(env, &view, number, hearer)?;
                    }
                    None => messages::forget_hearer(&view, number),
                }
            }
            // The number, for messages that carry this port.
            "hashCode" => return integer(env, number as i32),
            _ => return Ok(missing(env, "WebMessagePort", name)),
        }
        Ok(Ref::NULL)
    })
}

/// Reads a message that the library wrote.
fn read(env: &Env, message: Ref) -> Result<Message, Thrown> {
    let ask = |interface: &str, of: Ref, name: &str| call(env, of, interface, name, &[]);
    let mut out = Message::default();
    // Older versions of the library have no payload.
    let payload = match ask("WebMessage", message, "getMessagePayload") {
        Ok(payload) => payload,
        Err(thrown) => {
            env.catch(thrown);
            Ref::NULL
        }
    };
    if !payload.is_null() && number(env, ask("WebMessagePayload", payload, "getType")?) == 1 {
        let bytes = ask("WebMessagePayload", payload, "getAsArrayBuffer")?;
        out.bytes = Some(env.read_array::<i8>(bytes)?.into_iter().map(|b| b as u8).collect());
    } else {
        out.text = Some(java::string(env, ask("WebMessage", message, "getData")?)?.unwrap_or_default());
    }
    let ports = ask("WebMessage", message, "getPorts")?;
    if !ports.is_null() {
        for port in env.elements::<Ref>(ports)?.iter() {
            // Every port is a handler from here, and it tells its number.
            let object = env.find_class("java/lang/Object")?.object();
            let name = env.new_string("hashCode")?;
            let none = env.new_object_array(env.find_class("java/lang/Class")?, 0)?;
            let text = "(Ljava/lang/String;[Ljava/lang/Class;)Ljava/lang/reflect/Method;";
            let method: Ref = env.call(object, "getMethod", text, (name, none))?;
            let text = "(Ljava/lang/Object;Ljava/lang/reflect/Method;[Ljava/lang/Object;)Ljava/lang/Object;";
            let id: Ref = env.call(port, "invoke", text, (Ref::NULL, method, Ref::NULL))?;
            out.ports.push(number(env, id) as u64);
        }
    }
    Ok(out)
}

/// A message for the library.
fn write(env: &Env, view: &View, message: Message) -> Result<Ref, Thrown> {
    let me = view.weak();
    handler(env, move |env, name, _| match name {
        "getData" => java::text(env, message.text.as_deref()),
        "getSupportedFeatures" => env.new_string_array(&["WEB_MESSAGE_GET_MESSAGE_PAYLOAD"]),
        "getPorts" => {
            let ports = env.ref_vec();
            if let Some(view) = me.upgrade() {
                for number in &message.ports {
                    ports.push(port(env, &view, *number)?);
                }
            }
            ports.to_array(env.find_class(INVOCATION)?)
        }
        "getMessagePayload" => {
            let (words, bytes) = (message.text.clone(), message.bytes.clone());
            handler(env, move |env, name, _| match name {
                "getType" => integer(env, i32::from(bytes.is_some())),
                "getAsString" => java::text(env, words.as_deref()),
                "getAsArrayBuffer" => {
                    let bytes: Vec<i8> = bytes.iter().flatten().map(|b| *b as i8).collect();
                    env.new_array_from(&bytes)
                }
                "getSupportedFeatures" => env.new_string_array::<&str>(&[]),
                _ => Ok(missing(env, "WebMessagePayload", name)),
            })
        }
        _ => Ok(missing(env, "WebMessage", name)),
    })
}

/// `WebMessageCallback.onMessage` of the library.
pub(super) fn port_message(
    env: &Env,
    view: &View,
    callback: Ref,
    number: u64,
    message: &Message,
) -> Result<(), Thrown> {
    let arguments = [port(env, view, number)?, write(env, view, message.clone())?];
    call(env, callback, "WebMessageCallback", "onMessage", &arguments).map(|_| ())
}

/// `WebMessageListener.onPostMessage`.
pub(super) fn listener_message(
    env: &Env,
    view: &View,
    listener: Ref,
    message: &Message,
) -> Result<(), Thrown> {
    let Some(object) = view.java(env) else { return Ok(()) };
    let (me, answer) = (view.weak(), message.answer);
    let reply = handler(env, move |env, name, arguments| match name {
        "postMessage" | "postMessageWithPayload" => {
            if let Some(view) = me.upgrade() {
                let text = Some(text(env, arguments, 0)?);
                view.page().post_to_port(answer, Message { text, ..Message::default() });
            }
            Ok(Ref::NULL)
        }
        // The library keeps an object of its own beside this one.
        "getOrCreatePeer" => env.call(argument(arguments, 0), "call", "()Ljava/lang/Object;", ()),
        "getSupportedFeatures" => env.new_string_array::<&str>(&[]),
        _ => Ok(missing(env, "JsReplyProxy", name)),
    })?;
    let arguments = [
        object,
        write(env, view, message.clone())?,
        origin_uri(env, &message.origin)?,
        super::boolean(env, message.is_main_frame)?,
        reply,
    ];
    call(env, listener, "WebMessageListener", "onPostMessage", &arguments).map(|_| ())
}
