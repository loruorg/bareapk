//! `IAccessibilityServiceConnection`: what a service asks the system for. Questions about views go to the window that has them,
//! which answers the service by itself.

use std::sync::Arc;

use bareapk_vm::{Env, Global, JavaType, Ref, Thrown};

use super::{A, TOOL, gesture};
use crate::java;
use crate::natives::os::binder;
use crate::services::activity;

/// `AccessibilityService.GLOBAL_ACTION_BACK` and `GLOBAL_ACTION_HOME`, with their keys.
const GLOBAL_KEYS: [(i32, i32); 2] = [(1, 4), (2, 3)];
/// `AccessibilityServiceInfo.CAPABILITY_CAN_RETRIEVE_WINDOW_CONTENT` and `CAPABILITY_CAN_PERFORM_GESTURES`.
const CAN_READ: i32 = 1;
const CAN_TOUCH: i32 = 0x20;
/// `AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS`, `FLAG_REPORT_VIEW_IDS` and
/// `FLAG_RETRIEVE_INTERACTIVE_WINDOWS`.
const ALL_VIEWS: i32 = 0x2;
const VIEW_IDS: i32 = 0x10;
const WINDOWS: i32 = 0x40;

const NODES: &str = "android/view/accessibility/AccessibilityNodeInfo";
const ANSWER: &str = "Landroid/view/accessibility/IAccessibilityInteractionConnectionCallback;";
/// How the parameters of a question to a window end: who asks, and how the screen is magnified.
const END: &str = "IIJLandroid/view/MagnificationSpec;[F";

/// The value behind `IAccessibilityServiceConnection`.
struct Connection {
    all: A,
    class: String,
    /// The name of this connection for the other side.
    number: i32,
}

/// Who asks, and where the answer goes: the number of the question, `IAccessibilityInteractionConnectionCallback`, and the
/// number of the thread that waits.
#[derive(Clone, Copy)]
struct Asker {
    question: i32,
    answer: Ref,
    thread: i64,
}

impl Connection {
    fn info(&self, env: &Env) -> Ref {
        let state = self.all.state.lock();
        let own = state.running.iter().find(|r| r.class == self.class);
        own.map_or(Ref::NULL, |r| r.info.get(env))
    }

    /// The service changes what it wants to hear. Its name and rights stay.
    fn set_info(&self, env: &Env, new: Ref) -> Result<(), Thrown> {
        let own = self.info(env);
        if own.is_null() || new.is_null() {
            return Ok(());
        }
        for name in ["eventTypes", "feedbackType", "flags"] {
            env.set_field(own, name, env.field::<i32>(new, name)?)?;
        }
        env.set_field(own, "notificationTimeout", env.field::<i64>(new, "notificationTimeout")?)?;
        env.set_field(own, "packageNames", env.field::<Ref>(new, "packageNames")?)
    }

    fn global_action(&self, env: &Env, action: i32) -> Result<bool, Thrown> {
        let Some((_, code)) = GLOBAL_KEYS.iter().find(|(a, _)| *a == action) else { return Ok(false) };
        crate::engine::input::press_key(env, *code)?;
        Ok(true)
    }

    /// If the manifest of the service lets it do something.
    fn can(&self, env: &Env, capability: i32) -> Result<bool, Thrown> {
        let info = self.info(env);
        Ok(!info.is_null() && env.call::<i32>(info, "getCapabilities", "()I", ())? & capability != 0)
    }

    fn gesture(&self, env: &Env, number: i32, steps: Ref) -> Result<(), Thrown> {
        let client = {
            let state = self.all.state.lock();
            state.running.iter().find(|r| r.class == self.class).and_then(|r| r.client.clone())
        };
        let Some(client) = client else { return Ok(()) };
        if self.can(env, CAN_TOUCH)? {
            return gesture::start(env, client, number, steps);
        }
        env.call(client.get(env), "onPerformGestureResult", "(IZ)V", (number, false))
    }

    /// The way to the views of a window, or none if the service may not see them.
    fn views(&self, env: &Env, window: i32) -> Result<Option<Arc<Global>>, Thrown> {
        if self.can(env, CAN_READ)? { self.all.windows.views(env, window) } else { Ok(None) }
    }

    /// Flags of a question that the service has set once for all of them.
    fn flags(&self, env: &Env) -> Result<i32, Thrown> {
        let wanted: i32 = env.field(self.info(env), "flags")?;
        let mut flags = 0;
        for (bit, name) in [
            (ALL_VIEWS, "FLAG_SERVICE_REQUESTS_INCLUDE_NOT_IMPORTANT_VIEWS"),
            (VIEW_IDS, "FLAG_SERVICE_REQUESTS_REPORT_VIEW_IDS"),
        ] {
            if wanted & bit != 0 {
                flags |= env.static_field::<i32>(NODES, name)?;
            }
        }
        Ok(flags)
    }

    /// The packages whose views can answer. The platform gives a view of any other one the first name of these.
    fn packages(&self, env: &Env) -> Result<Ref, Thrown> {
        let all = self.all.session.packages();
        let names: Vec<&str> = all.iter().map(|app| app.package()).chain([crate::system::PACKAGE]).collect();
        env.new_string_array(&names)
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn node(
        &self,
        env: &Env,
        window: i32,
        node: i64,
        question: i32,
        answer: Ref,
        flags: i32,
        thread: i64,
        arguments: Ref,
    ) -> Result<Ref, Thrown> {
        let Some(views) = self.views(env, window)? else { return Ok(Ref::NULL) };
        let null = Ref::NULL;
        let flags = flags | self.flags(env)?;
        let types = format!("(JLandroid/graphics/Region;I{ANSWER}{END}Landroid/os/Bundle;)V");
        let process = binder::calling_pid(env);
        let all = (node, null, question, answer, flags, process, thread, null, null, arguments);
        env.call::<()>(views.get(env), "findAccessibilityNodeInfoByAccessibilityId", &types, all)?;
        self.packages(env)
    }

    /// A question whose second value is a text, or the number of a focus or a direction.
    fn search<T: JavaType>(
        &self,
        env: &Env,
        name: &str,
        window: i32,
        node: i64,
        (kind, wanted): (&str, T),
        asker: Asker,
    ) -> Result<Ref, Thrown> {
        let Some(views) = self.views(env, window)? else { return Ok(Ref::NULL) };
        let (null, flags) = (Ref::NULL, self.flags(env)?);
        let types = format!("(J{kind}Landroid/graphics/Region;I{ANSWER}{END})V");
        let process = binder::calling_pid(env);
        let Asker { question, answer, thread } = asker;
        let all = (node, wanted, null, question, answer, flags, process, thread, null, null);
        env.call::<()>(views.get(env), name, &types, all)?;
        self.packages(env)
    }

    #[allow(clippy::too_many_arguments)] // The interface has them.
    fn act(
        &self,
        env: &Env,
        window: i32,
        node: i64,
        action: i32,
        arguments: Ref,
        question: i32,
        answer: Ref,
        thread: i64,
    ) -> Result<bool, Thrown> {
        activity::touched(env.vm());
        let Some(views) = self.views(env, window)? else { return Ok(false) };
        let types = format!("(JILandroid/os/Bundle;I{ANSWER}IIJ)V");
        let (flags, process) = (self.flags(env)?, binder::calling_pid(env));
        let all = (node, action, arguments, question, answer, flags, process, thread);
        env.call::<()>(views.get(env), "performAccessibilityAction", &types, all)?;
        Ok(true)
    }

    /// If the service has asked for the list of windows.
    fn sees_windows(&self, env: &Env) -> Result<bool, Thrown> {
        Ok(self.can(env, CAN_READ)? && env.field::<i32>(self.info(env), "flags")? & WINDOWS != 0)
    }

    fn windows(&self, env: &Env) -> Result<Ref, Thrown> {
        if self.sees_windows(env)? {
            return self.all.windows.infos(env, self.number);
        }
        let class = "android/view/accessibility/AccessibilityWindowInfo$WindowListSparseArray";
        env.new_object(class, "()V", ())
    }

    fn window(&self, env: &Env, id: i32) -> Result<Ref, Thrown> {
        if self.sees_windows(env)? { self.all.windows.info(env, id, self.number) } else { Ok(Ref::NULL) }
    }

    fn disable(&self, env: &Env) -> Result<(), Thrown> {
        if self.class == TOOL {
            self.all.disconnect_tool(env)
        } else {
            self.all.switch(env, &self.class, false)
        }
    }
}

pub(super) fn make(env: &Env, all: A, class: String, number: i32) -> Result<Ref, Thrown> {
    type C = Connection;
    const INTERFACE: &str = "android/accessibilityservice/IAccessibilityServiceConnection";
    const TEXT: &str = "Ljava/lang/String;";
    let name = format!("com/android/internal/service/accessibility_connection_{number}");
    let service = crate::services::object(env, &name, INTERFACE, C { all, class, number })
        .otherwise(java::empty)
        .method("getServiceInfo", |c: &C, env: &Env| c.info(env))
        .method("setServiceInfo", C::set_info)
        .method("performGlobalAction", C::global_action)
        .method("disableSelf", C::disable)
        .method("setOnKeyEventResult", |c: &C, env: &Env, handled: bool, sequence: i32| {
            c.all.key_done(env, handled, sequence);
        })
        .method("findAccessibilityNodeInfoByAccessibilityId", C::node)
        .method(
            "findAccessibilityNodeInfosByText",
            |c: &C, env: &Env, window: i32, node: i64, text: Ref, question: i32, answer: Ref, thread: i64| {
                let asker = Asker { question, answer, thread };
                c.search(env, "findAccessibilityNodeInfosByText", window, node, (TEXT, text), asker)
            },
        )
        .method(
            "findAccessibilityNodeInfosByViewId",
            |c: &C, env: &Env, window: i32, node: i64, id: Ref, question: i32, answer: Ref, thread: i64| {
                let asker = Asker { question, answer, thread };
                c.search(env, "findAccessibilityNodeInfosByViewId", window, node, (TEXT, id), asker)
            },
        )
        .method(
            "findFocus",
            |c: &C,
             env: &Env,
             window: i32,
             node: i64,
             focus: i32,
             question: i32,
             answer: Ref,
             thread: i64| {
                let asker = Asker { question, answer, thread };
                c.search(env, "findFocus", window, node, ("I", focus), asker)
            },
        )
        .method(
            "focusSearch",
            |c: &C, env: &Env, window: i32, node: i64, way: i32, question: i32, answer: Ref, thread: i64| {
                let asker = Asker { question, answer, thread };
                c.search(env, "focusSearch", window, node, ("I", way), asker)
            },
        )
        .method("performAccessibilityAction", C::act)
        .method("dispatchGesture", C::gesture)
        .method("getWindows", C::windows)
        .method("getWindow", C::window)
        .method("setAttributionTag", |_: &C, _: &Env| {})
        .method("setCacheEnabled", |_: &C, _: &Env| {})
        .method("isAccessibilityButtonAvailable", |_: &C, _: &Env| false)
        .method("isFingerprintGestureDetectionAvailable", |_: &C, _: &Env| false)
        .method("getMagnificationScale", |_: &C, _: &Env| 1.0f32)
        .method("getOverlayWindowToken", |_: &C, env: &Env| env.new_object("android/os/Binder", "()V", ()))
        .build(env)?;
    crate::services::publish(env, service, INTERFACE)
}
