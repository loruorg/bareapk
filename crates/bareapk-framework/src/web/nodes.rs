//! The parts of a page as nodes for assistive technology and for the controller of the session.

use std::sync::Weak;
use std::sync::mpsc::sync_channel;
use std::time::Duration;

use bareapk_vm::{Env, Kind, Ref, This, Thrown};
use bareapk_web::page::{Node, NodeAction, Role};

use super::view::{Slot, V, View};
use crate::java;

const CLASS: &str = "com/bareapk/web/NodeProvider";
const INFO: &str = "android/view/accessibility/AccessibilityNodeInfo";
/// `AccessibilityNodeProvider.HOST_VIEW_ID`.
const HOST: i32 = -1;
/// A page that is busy for longer has no parts now.
const PATIENCE: Duration = Duration::from_millis(1500);

type P = This<Weak<View>>;

pub(super) fn provider(view: &V, env: &Env) -> Result<Ref, Thrown> {
    let known = view.get(env, Slot::Nodes)?;
    if !known.is_null() {
        return Ok(known);
    }
    Kind::ensure(env, CLASS, || {
        Kind::new(CLASS, "android/view/accessibility/AccessibilityNodeProvider", &[])
            .method("createAccessibilityNodeInfo", |p: &P, env: &Env, id: i32| match p.upgrade() {
                Some(view) => info(env, &view, id),
                None => Ok(Ref::NULL),
            })
            .method("performAction", |p: &P, env: &Env, id: i32, action: i32, arguments: Ref| {
                match p.upgrade() {
                    Some(view) => act(env, &view, id, action, arguments),
                    None => Ok(false),
                }
            })
            .method("findFocus", |p: &P, env: &Env, _: i32| {
                let Some(view) = p.upgrade() else { return Ok(Ref::NULL) };
                let focused = view.known.lock().nodes.values().find(|n| n.is_focused).map(|n| n.id);
                focused.map_or(Ok(Ref::NULL), |id| info(env, &view, id))
            })
    })?;
    let made = env.new_of_kind(CLASS, "()V", (), view.weak())?;
    view.set(env, Slot::Nodes, made)?;
    Ok(made)
}

/// Reads the parts of the page again. The first one stands for the page itself.
fn refresh(env: &Env, view: &View) {
    let nodes = view.open_page().map(|page| {
        let (tell, told) = sync_channel(1);
        page.tree(Box::new(move |tree| {
            // The caller may have given up.
            let _ = tell.send(tree);
        }));
        env.blocking(|| told.recv_timeout(PATIENCE)).unwrap_or_default()
    });
    let mut known = view.known.lock();
    known.nodes.clear();
    let mut stack = nodes.unwrap_or_default();
    while let Some(node) = stack.pop() {
        stack.extend(node.children.iter().cloned());
        let id = if node.id == 0 { HOST } else { node.id };
        known.nodes.insert(id, node);
    }
}

fn class_of(role: Role, is_multiline: bool) -> &'static str {
    let _ = is_multiline;
    match role {
        Role::Group | Role::Link | Role::Cell | Role::Row | Role::ListItem | Role::Frame => {
            "android.view.View"
        }
        Role::Text | Role::Heading => "android.widget.TextView",
        Role::Button => "android.widget.Button",
        Role::Field => "android.widget.EditText",
        Role::CheckBox => "android.widget.CheckBox",
        Role::RadioButton => "android.widget.RadioButton",
        Role::Switch => "android.widget.ToggleButton",
        Role::Slider => "android.widget.SeekBar",
        Role::Choice => "android.widget.Spinner",
        Role::Option => "android.widget.CheckedTextView",
        Role::Picture => "android.widget.Image",
        Role::List => "android.widget.ListView",
        Role::Table => "android.widget.GridView",
        Role::Progress => "android.widget.ProgressBar",
        Role::Dialog => "android.app.Dialog",
        Role::Media => "android.view.View",
    }
}

fn info(env: &Env, view: &View, id: i32) -> Result<Ref, Thrown> {
    let Some(object) = view.java(env) else { return Ok(Ref::NULL) };
    if id == HOST {
        refresh(env, view);
    }
    let node = view.known.lock().nodes.get(&id).cloned();
    let text = "(Landroid/view/View;)Landroid/view/accessibility/AccessibilityNodeInfo;";
    let out: Ref = env.call_static(INFO, "obtain", text, (object,))?;
    if id == HOST {
        // What is true for every view, such as its place, comes from the platform.
        let text = "(Landroid/view/accessibility/AccessibilityNodeInfo;)V";
        env.call::<()>(object, "onInitializeAccessibilityNodeInfoInternal", text, (out,))?;
        put_text(env, out, "setClassName", Some("android.webkit.WebView"))?;
    } else if node.is_none() {
        return Ok(Ref::NULL);
    }
    let Some(node) = node else { return Ok(out) };
    let place: Ref = env.new_array::<i32>(2)?;
    env.call::<()>(object, "getLocationOnScreen", "([I)V", (place,))?;
    let place = env.read_array::<i32>(place)?;
    for child in &node.children {
        env.call::<()>(out, "addChild", "(Landroid/view/View;I)V", (object, child.id))?;
    }
    let set = |name: &str, on: bool| env.call::<()>(out, name, "(Z)V", (on,));
    set("setScrollable", node.is_scrollable)?;
    put_text(env, out, "setText", Some(&node.text).filter(|t| !t.is_empty()).map(String::as_str))?;
    if id == HOST {
        return Ok(out);
    }
    fill(env, out, object, id, &node, (place[0], place[1]))?;
    Ok(out)
}

fn put_text(env: &Env, info: Ref, name: &str, text: Option<&str>) -> Result<(), Thrown> {
    let text = java::text(env, text)?;
    env.call(info, name, "(Ljava/lang/CharSequence;)V", (text,))
}

fn fill(env: &Env, info: Ref, view: Ref, id: i32, node: &Node, place: (i32, i32)) -> Result<(), Thrown> {
    env.call::<()>(info, "setSource", "(Landroid/view/View;I)V", (view, id))?;
    env.call::<()>(info, "setParent", "(Landroid/view/View;)V", (view,))?;
    let package: Ref = {
        let context: Ref = env.call(view, "getContext", "()Landroid/content/Context;", ())?;
        env.call(context, "getPackageName", "()Ljava/lang/String;", ())?
    };
    env.call::<()>(info, "setPackageName", "(Ljava/lang/CharSequence;)V", (package,))?;
    put_text(env, info, "setClassName", Some(class_of(node.role, false)))?;
    let [left, top, right, bottom] = node.bounds;
    let edges = (left + place.0, top + place.1, right + place.0, bottom + place.1);
    let rect = env.new_object("android/graphics/Rect", "(IIII)V", edges)?;
    env.call::<()>(info, "setBoundsInScreen", "(Landroid/graphics/Rect;)V", (rect,))?;
    let set = |name: &str, on: bool| env.call::<()>(info, name, "(Z)V", (on,));
    set("setVisibleToUser", true)?;
    set("setEnabled", !node.is_disabled)?;
    set("setClickable", node.is_clickable)?;
    set("setFocusable", node.is_focusable)?;
    set("setFocused", node.is_focused)?;
    set("setSelected", node.is_selected)?;
    set("setEditable", node.is_editable)?;
    set("setPassword", node.is_password)?;
    set("setHeading", node.role == Role::Heading)?;
    set("setCheckable", node.checked.is_some())?;
    set("setChecked", node.checked == Some(true))?;
    if !node.hint.is_empty() {
        put_text(env, info, "setHintText", Some(&node.hint))?;
    }
    if !node.name.is_empty() {
        let name = env.new_string(&node.name)?;
        env.call::<()>(info, "setViewIdResourceName", "(Ljava/lang/String;)V", (name,))?;
    }
    let mut actions = Vec::new();
    if node.is_clickable {
        actions.push(action::CLICK);
    }
    if node.is_focusable {
        actions.push(if node.is_focused { action::CLEAR_FOCUS } else { action::FOCUS });
    }
    if node.is_scrollable {
        actions.extend([action::SCROLL_FORWARD, action::SCROLL_BACKWARD]);
    }
    if node.is_editable {
        actions.extend([action::SET_TEXT, action::SET_SELECTION]);
    }
    for action in actions {
        env.call::<()>(info, "addAction", "(I)V", (action,))?;
    }
    Ok(())
}

/// `AccessibilityNodeInfo.ACTION_*`.
mod action {
    pub const FOCUS: i32 = 0x1;
    pub const CLEAR_FOCUS: i32 = 0x2;
    pub const CLICK: i32 = 0x10;
    pub const LONG_CLICK: i32 = 0x20;
    pub const SCROLL_FORWARD: i32 = 0x1000;
    pub const SCROLL_BACKWARD: i32 = 0x2000;
    pub const SET_SELECTION: i32 = 0x2_0000;
    pub const SET_TEXT: i32 = 0x20_0000;
    /// `R.id.accessibilityActionShowOnScreen`.
    pub const SHOW: i32 = 0x0102_0036;
}

fn act(env: &Env, view: &View, id: i32, action: i32, arguments: Ref) -> Result<bool, Thrown> {
    let Some(page) = view.open_page() else { return Ok(false) };
    let number = |name: &str| -> Result<usize, Thrown> {
        if arguments.is_null() {
            return Ok(0);
        }
        let name = env.new_string(name)?;
        Ok(env.call::<i32>(arguments, "getInt", "(Ljava/lang/String;)I", (name,))?.max(0) as usize)
    };
    let what = match action {
        action::CLICK => NodeAction::Click,
        action::LONG_CLICK => NodeAction::LongClick,
        action::FOCUS => NodeAction::Focus,
        action::CLEAR_FOCUS => NodeAction::ClearFocus,
        action::SCROLL_FORWARD => NodeAction::ScrollForward,
        action::SCROLL_BACKWARD => NodeAction::ScrollBackward,
        action::SHOW => NodeAction::ScrollIntoView,
        action::SET_SELECTION => NodeAction::SetSelection(
            number("ACTION_ARGUMENT_SELECTION_START_INT")?,
            number("ACTION_ARGUMENT_SELECTION_END_INT")?,
        ),
        action::SET_TEXT if !arguments.is_null() => {
            let name = env.new_string("ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE")?;
            let text = "(Ljava/lang/String;)Ljava/lang/CharSequence;";
            let text: Ref = env.call(arguments, "getCharSequence", text, (name,))?;
            NodeAction::SetText(java::string(env, text)?.unwrap_or_default())
        }
        _ => return Ok(false),
    };
    page.act(if id == HOST { 0 } else { id }, what);
    Ok(true)
}
