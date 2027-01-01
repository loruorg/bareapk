//! The views on the screen, as assistive technology sees them.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bareapk_control::{Bounds, Failure, ViewNode};
use bareapk_vm::{Env, Ref, Thrown};

use super::Runtime;
use crate::java;
use crate::natives::view::surface;
use crate::services::accessibility::accessibility;
use crate::services::window::{self, InSight};

/// `AccessibilityNodeProvider.HOST_VIEW_ID`.
const HOST: i32 = -1;
/// `View.NO_ID`.
const NO_ID: i32 = -1;
/// Deeper trees come only from views that contain themselves.
const MOST_DEPTH: usize = 400;
/// An app that paints its widgets by itself describes them some frames after it has heard that somebody reads them.
const PATIENCE: Duration = Duration::from_millis(500);
const PAUSE: Duration = Duration::from_millis(20);

/// Runs `each` for the root view of every window, the lowest first.
pub(super) fn each_root(env: &Env, each: impl FnMut(Ref) -> Result<(), Thrown>) -> Result<(), Thrown> {
    let class = "android/view/WindowManagerGlobal";
    let global: Ref = env.call_static(class, "getInstance", "()Landroid/view/WindowManagerGlobal;", ())?;
    let windows = window::windows_of(env.vm());
    let (roots, mut places) = (env.ref_vec(), Vec::new());
    java::for_each(env, env.field(global, "mRoots")?, |root| {
        let view: Ref = env.field(root, "mView")?;
        if !view.is_null() {
            let own: Ref = env.field(root, "mWindow")?;
            // The platform keeps them in the order in which they were made. A dialog can be older than its activity.
            places.push(windows.as_ref().and_then(|w| w.place_of(env, own)));
            roots.push(view);
        }
        Ok(())
    })?;
    let mut order: Vec<usize> = (0..places.len()).collect();
    order.sort_by_key(|i| places[*i]);
    order.into_iter().filter_map(|i| roots.get(i)).try_for_each(each)
}

/// The views of all windows that a person sees.
#[derive(Clone, Default, PartialEq)]
struct Tree {
    /// The lowest window first.
    windows: Vec<ViewNode>,
    /// The place of the window with the focus.
    focused: Option<usize>,
}

/// The views of the windows of one process, each with its place among the windows of all.
#[derive(Default)]
struct Part {
    windows: Vec<(usize, ViewNode)>,
    /// There is a surface whose content no view describes.
    paints: bool,
}

/// The views of all windows, the lowest window first.
pub(super) fn read(runtime: &Runtime) -> Result<Vec<ViewNode>, Failure> {
    read_tree(runtime).map(|tree| tree.windows)
}

/// The views of the window with the focus. A toast can lie above it, and so can other windows that take no keys. While no
/// window has the focus, the highest one counts.
pub(super) fn read_in_use(runtime: &Runtime) -> Result<Option<ViewNode>, Failure> {
    let mut tree = read_tree(runtime)?;
    let place = tree.focused.or_else(|| tree.windows.len().checked_sub(1));
    Ok(place.map(|place| tree.windows.swap_remove(place)))
}

fn read_tree(runtime: &Runtime) -> Result<Tree, Failure> {
    let (first, is_told) = tree(runtime, true)?;
    let (mut now, end) = (first.clone(), Instant::now() + PATIENCE);
    while is_told && now == first && Instant::now() < end {
        std::thread::sleep(PAUSE);
        now = tree(runtime, false)?.0;
    }
    Ok(now)
}

/// The views of all processes, and if an app has heard for the first time that somebody reads them.
fn tree(runtime: &Runtime, tells: bool) -> Result<(Tree, bool), Failure> {
    let seen = Arc::new(runtime.on_main(|env| window::windows(env).in_sight(env))?);
    let (mut windows, mut is_told) = (Vec::new(), false);
    for vm in runtime.with_windows() {
        let seen = seen.clone();
        let (part, told) = runtime.on_main_of(&vm, move |env| {
            let part = part(env, &seen)?;
            let told = tells && part.paints && accessibility(env).read(env)?;
            Ok((part, told))
        })?;
        windows.extend(part.windows);
        is_told |= told;
    }
    windows.sort_by_key(|(place, _)| *place);
    let focused = windows.iter().position(|(place, _)| seen[*place].focused);
    Ok((Tree { windows: windows.into_iter().map(|(_, view)| view).collect(), focused }, is_told))
}

/// The views of this process in the windows that a person sees.
fn part(env: &Env, seen: &[InSight]) -> Result<Part, Thrown> {
    let mut out = Part::default();
    each_root(env, |root| {
        if !env.call::<bool>(root, "isShown", "()Z", ())? {
            return Ok(());
        }
        let owner: Ref = env.call(root, "getViewRootImpl", "()Landroid/view/ViewRootImpl;", ())?;
        // Between its removal and its end, a view has no window.
        if owner.is_null() {
            return Ok(());
        }
        let layer = surface::number_of(env, env.field(owner, "mSurfaceControl")?)?;
        if let Some(place) = seen.iter().position(|window| Some(window.layer) == layer) {
            out.windows.push((place, view(env, root, 0, &mut out.paints)?));
        }
        Ok(())
    })?;
    Ok(out)
}

fn view(env: &Env, object: Ref, depth: usize, paints: &mut bool) -> Result<ViewNode, Thrown> {
    const INFO: &str = "Landroid/view/accessibility/AccessibilityNodeInfo;";
    let text = "()Landroid/view/accessibility/AccessibilityNodeProvider;";
    let provider: Ref = env.call(object, "getAccessibilityNodeProvider", text, ())?;
    // A provider can describe a page beside the screen as if it were on it. The view itself knows better.
    let rect = env.new_object("android/graphics/Rect", "()V", ())?;
    let is_there: bool = env.call(object, "getGlobalVisibleRect", "(Landroid/graphics/Rect;)Z", (rect,))?;
    let mut node = if provider.is_null() {
        for surface in ["android/view/SurfaceView", "android/view/TextureView"] {
            *paints |= env.class_of(object).is_subclass_of(env.find_class(surface)?);
        }
        let info: Ref = env.call(object, "createAccessibilityNodeInfo", &format!("(){INFO}"), ())?;
        node(env, info)?
    } else {
        let limits = (!is_there).then(Bounds::default);
        virtual_node(env, provider, HOST, limits, depth)?.unwrap_or_default()
    };
    if !is_there {
        node.bounds = Bounds::default();
    }
    node.id = resource_name(env, object)?;
    let group = env.find_class("android/view/ViewGroup")?;
    if depth < MOST_DEPTH && env.class_of(object).is_subclass_of(group) {
        let has_items = reacts_to_items(env, object)?;
        let count: i32 = env.call(object, "getChildCount", "()I", ())?;
        for n in 0..count {
            let child: Ref = env.call(object, "getChildAt", "(I)Landroid/view/View;", (n,))?;
            // `View.VISIBLE`.
            if !child.is_null() && env.call::<i32>(child, "getVisibility", "()I", ())? == 0 {
                let mut child = view(env, child, depth + 1, paints)?;
                child.clickable |= has_items && child.enabled;
                node.children.push(child);
            }
        }
    }
    Ok(node)
}

/// If a list listens for taps on its items, which are then the ones that can be tapped.
fn reacts_to_items(env: &Env, object: Ref) -> Result<bool, Thrown> {
    let list = env.find_class("android/widget/AdapterView")?;
    if !env.class_of(object).is_subclass_of(list) {
        return Ok(false);
    }
    let text = "()Landroid/widget/AdapterView$OnItemClickListener;";
    Ok(!env.call::<Ref>(object, "getOnItemClickListener", text, ())?.is_null())
}

/// The part of an area that lies in another one.
fn cut(area: Bounds, to: Bounds) -> Bounds {
    let (left, top) = (area.left.max(to.left), area.top.max(to.top));
    let (right, bottom) = (area.right.min(to.right), area.bottom.min(to.bottom));
    if left < right && top < bottom { Bounds { left, top, right, bottom } } else { Bounds::default() }
}

/// A node that no view stands for, for example a part of a web page. A person sees at most what lies in `limits`.
fn virtual_node(
    env: &Env,
    provider: Ref,
    id: i32,
    limits: Option<Bounds>,
    depth: usize,
) -> Result<Option<ViewNode>, Thrown> {
    let text = "(I)Landroid/view/accessibility/AccessibilityNodeInfo;";
    let info: Ref = env.call(provider, "createAccessibilityNodeInfo", text, (id,))?;
    if info.is_null() {
        return Ok(None);
    }
    let mut out = node(env, info)?;
    out.bounds = limits.map_or(out.bounds, |limits| cut(out.bounds, limits));
    // The parts of a button end where it ends. Those of other nodes can stand out.
    let inner = if out.clickable { out.bounds } else { limits.unwrap_or(out.bounds) };
    let name: Ref = env.call(info, "getViewIdResourceName", "()Ljava/lang/String;", ())?;
    out.id = java::string(env, name)?.filter(|name| !name.is_empty());
    let count: i32 = env.call(info, "getChildCount", "()I", ())?;
    for n in 0..count.min(if depth < MOST_DEPTH { i32::MAX } else { 0 }) {
        // The high half is the number of the part, the low half that of the view.
        let child = (env.call::<i64>(info, "getChildId", "(I)J", (n,))? >> 32) as i32;
        if child != HOST {
            out.children.extend(virtual_node(env, provider, child, Some(inner), depth + 1)?);
        }
    }
    Ok(Some(out))
}

fn node(env: &Env, info: Ref) -> Result<ViewNode, Thrown> {
    if info.is_null() {
        return Ok(ViewNode::default());
    }
    let is = |name: &str| env.call::<bool>(info, name, "()Z", ());
    let text = |name: &str| java::string(env, env.call(info, name, "()Ljava/lang/CharSequence;", ())?);
    let rect = env.new_object("android/graphics/Rect", "()V", ())?;
    env.call::<()>(info, "getBoundsInScreen", "(Landroid/graphics/Rect;)V", (rect,))?;
    let edge = |name: &str| env.field::<i32>(rect, name);
    Ok(ViewNode {
        class: text("getClassName")?.unwrap_or_default(),
        id: None,
        text: text("getText")?,
        hint: text("getHintText")?,
        description: text("getContentDescription")?,
        bounds: Bounds {
            left: edge("left")?,
            top: edge("top")?,
            right: edge("right")?,
            bottom: edge("bottom")?,
        },
        clickable: is("isClickable")?,
        focusable: is("isFocusable")?,
        focused: is("isFocused")?,
        enabled: is("isEnabled")?,
        checkable: is("isCheckable")?,
        checked: is("isChecked")?,
        selected: is("isSelected")?,
        scrollable: is("isScrollable")?,
        editable: is("isEditable")?,
        password: is("isPassword")?,
        children: Vec::new(),
    })
}

/// `package:id/name`, or None for a view without a number or with one that no resource has.
fn resource_name(env: &Env, view: Ref) -> Result<Option<String>, Thrown> {
    let id: i32 = env.call(view, "getId", "()I", ())?;
    if id == NO_ID {
        return Ok(None);
    }
    let resources: Ref = env.call(view, "getResources", "()Landroid/content/res/Resources;", ())?;
    if resources.is_null() {
        return Ok(None);
    }
    match env.call::<Ref>(resources, "getResourceName", "(I)Ljava/lang/String;", (id,)) {
        Ok(name) => java::string(env, name),
        Err(thrown) => {
            // `Resources.NotFoundException`: views can have numbers that the app made up.
            env.catch(thrown);
            Ok(None)
        }
    }
}
