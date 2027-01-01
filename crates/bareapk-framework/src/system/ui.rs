//! Parts that the screens of the system are built from: lists, dialogs, texts.

use bareapk_vm::{Env, Ref, Thrown, Value};

use crate::callback::callback;
use crate::java;

/// The number of a resource of the platform. The class with these numbers has only those that its own code uses.
pub(crate) fn resource(env: &Env, kind: &str, name: &str) -> Result<i32, Thrown> {
    let class = "android/content/res/Resources";
    let resources: Ref = env.call_static(class, "getSystem", "()Landroid/content/res/Resources;", ())?;
    let types = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)I";
    let names = (env.new_string(name)?, env.new_string(kind)?, env.new_string("android")?);
    match env.call::<i32>(resources, "getIdentifier", types, names)? {
        0 => Err(env.throw_state(&format!("the platform has no {kind} {name}"))),
        id => Ok(id),
    }
}

/// A text of the platform in the language of the device.
pub(super) fn text(env: &Env, context: Ref, name: &str) -> Result<String, Thrown> {
    let id = resource(env, "string", name)?;
    let text: Ref = env.call(context, "getString", "(I)Ljava/lang/String;", (id,))?;
    env.string(text)
}

/// Pixels for a length that does not depend on the density.
pub(super) fn dp(env: &Env, context: Ref, length: i32) -> Result<i32, Thrown> {
    let resources: Ref = env.call(context, "getResources", "()Landroid/content/res/Resources;", ())?;
    let metrics: Ref = env.call(resources, "getDisplayMetrics", "()Landroid/util/DisplayMetrics;", ())?;
    Ok((length as f32 * env.field::<f32>(metrics, "density")?).round() as i32)
}

pub(super) fn intent(env: &Env, activity: Ref) -> Result<Ref, Thrown> {
    env.call(activity, "getIntent", "()Landroid/content/Intent;", ())
}

pub(super) fn resolver(env: &Env, context: Ref) -> Result<Ref, Thrown> {
    env.call(context, "getContentResolver", "()Landroid/content/ContentResolver;", ())
}

pub(super) fn text_extra(env: &Env, intent: Ref, name: &str) -> Result<Option<String>, Thrown> {
    let types = "(Ljava/lang/String;)Ljava/lang/CharSequence;";
    java::string(env, env.call(intent, "getCharSequenceExtra", types, (env.new_string(name)?,))?)
}

pub(super) fn object_extra(env: &Env, intent: Ref, name: &str) -> Result<Ref, Thrown> {
    let types = "(Ljava/lang/String;)Landroid/os/Parcelable;";
    env.call(intent, "getParcelableExtra", types, (env.new_string(name)?,))
}

pub(super) fn set_title(env: &Env, activity: Ref, title: &str) -> Result<(), Thrown> {
    env.call(activity, "setTitle", "(Ljava/lang/CharSequence;)V", (env.new_string(title)?,))
}

/// Ends a screen. `data` is an intent with the result, or null for a person who changed their mind.
pub(super) fn finish(env: &Env, activity: Ref, data: Ref) -> Result<(), Thrown> {
    if !data.is_null() {
        // `Activity.RESULT_OK`.
        env.call::<()>(activity, "setResult", "(ILandroid/content/Intent;)V", (-1, data))?;
    }
    env.call(activity, "finish", "()V", ())
}

/// A layout that puts its children below each other.
pub(super) fn column(env: &Env, activity: Ref) -> Result<Ref, Thrown> {
    let out = env.new_object("android/widget/LinearLayout", "(Landroid/content/Context;)V", (activity,))?;
    env.call::<()>(out, "setOrientation", "(I)V", (1,))?;
    // Bars of the system must not cover the content.
    env.call::<()>(out, "setFitsSystemWindows", "(Z)V", (true,))?;
    Ok(out)
}

pub(super) fn set_text(env: &Env, view: Ref, text: &str) -> Result<(), Thrown> {
    env.call(view, "setText", "(Ljava/lang/CharSequence;)V", (env.new_string(text)?,))
}

/// A paragraph with room around it.
pub(super) fn paragraph(env: &Env, activity: Ref, content: &str) -> Result<Ref, Thrown> {
    let view = env.new_object("android/widget/TextView", "(Landroid/content/Context;)V", (activity,))?;
    set_text(env, view, content)?;
    env.call::<()>(view, "setTextSize", "(F)V", (16.0f32,))?;
    let (side, top) = (dp(env, activity, 16)?, dp(env, activity, 12)?);
    env.call::<()>(view, "setPadding", "(IIII)V", (side, top, side, top))?;
    Ok(view)
}

pub(super) fn button(
    env: &Env,
    activity: Ref,
    label: &str,
    run: impl Fn(&Env) -> Result<(), Thrown> + Send + Sync + 'static,
) -> Result<Ref, Thrown> {
    let view = env.new_object("android/widget/Button", "(Landroid/content/Context;)V", (activity,))?;
    set_text(env, view, label)?;
    let listener =
        callback(env, "android/view/View$OnClickListener", move |env, _| run(env).map(|()| Value::Void))?;
    env.call::<()>(view, "setOnClickListener", "(Landroid/view/View$OnClickListener;)V", (listener,))?;
    Ok(view)
}

pub(super) fn add(env: &Env, parent: Ref, child: Ref) -> Result<(), Thrown> {
    env.call(parent, "addView", "(Landroid/view/View;)V", (child,))
}

/// Lets the bar above a screen have dark signs while the theme is light.
pub(super) fn fit_bars(env: &Env, activity: Ref) -> Result<(), Thrown> {
    if crate::session::session(env).device.state().is_dark() {
        return Ok(());
    }
    let window: Ref = env.call(activity, "getWindow", "()Landroid/view/Window;", ())?;
    // A screen that has done its work without showing anything has no view, and the platform fails without one.
    if env.call::<Ref>(window, "peekDecorView", "()Landroid/view/View;", ())?.is_null() {
        return Ok(());
    }
    let bars: Ref = env.call(window, "getInsetsController", "()Landroid/view/WindowInsetsController;", ())?;
    if bars.is_null() {
        return Ok(());
    }
    // `WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS`.
    env.call(bars, "setSystemBarsAppearance", "(II)V", (8, 8))
}

/// Shows a view as the content of a screen.
pub(super) fn show(env: &Env, activity: Ref, view: Ref) -> Result<(), Thrown> {
    env.call(activity, "setContentView", "(Landroid/view/View;)V", (view,))
}

/// Shows a short text over all screens for a moment.
pub(super) fn toast(env: &Env, context: Ref, text: &str) -> Result<(), Thrown> {
    let types = "(Landroid/content/Context;Ljava/lang/CharSequence;I)Landroid/widget/Toast;";
    let toast: Ref =
        env.call_static("android/widget/Toast", "makeText", types, (context, env.new_string(text)?, 0))?;
    env.call(toast, "show", "()V", ())
}

/// A list of texts. `tapped` gets the number of a line.
pub(super) fn list(
    env: &Env,
    activity: Ref,
    tapped: impl Fn(&Env, usize) -> Result<(), Thrown> + Send + Sync + 'static,
) -> Result<Ref, Thrown> {
    let view = env.new_object("android/widget/ListView", "(Landroid/content/Context;)V", (activity,))?;
    let listener = callback(env, "android/widget/AdapterView$OnItemClickListener", move |env, call| {
        tapped(env, call.get::<i32>(env, 2)?.max(0) as usize).map(|()| Value::Void)
    })?;
    let types = "(Landroid/widget/AdapterView$OnItemClickListener;)V";
    env.call::<()>(view, "setOnItemClickListener", types, (listener,))?;
    Ok(view)
}

/// Puts new texts into a list.
pub(super) fn fill(env: &Env, activity: Ref, list: Ref, lines: &[String]) -> Result<(), Thrown> {
    let row = resource(env, "layout", "simple_list_item_1")?;
    let types = "(Landroid/content/Context;I[Ljava/lang/Object;)V";
    let adapter =
        env.new_object("android/widget/ArrayAdapter", types, (activity, row, env.new_string_array(lines)?))?;
    env.call(list, "setAdapter", "(Landroid/widget/ListAdapter;)V", (adapter,))
}

/// What a person did with a dialog.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Answer {
    Yes,
    No,
    Item(usize),
    /// Closed without a choice.
    Away,
}

#[derive(Default)]
pub(super) struct Dialog<'a> {
    pub title: &'a str,
    pub message: Option<&'a str>,
    /// Lies below the message.
    pub view: Option<Ref>,
    /// The text field in which the enter key means yes.
    pub last_field: Option<Ref>,
    pub items: &'a [String],
    pub yes: Option<&'a str>,
    pub no: Option<&'a str>,
}

fn dialog_theme(env: &Env) -> Result<i32, Thrown> {
    resource(env, "style", "Theme.DeviceDefault.Dialog.Alert.DayNight")
}

/// The context for the view of a dialog. The theme of the screen below can be another one.
pub(super) fn in_dialog(env: &Env, activity: Ref) -> Result<Ref, Thrown> {
    let types = "(Landroid/content/Context;I)V";
    env.new_object("android/view/ContextThemeWrapper", types, (activity, dialog_theme(env)?))
}

/// Shows a dialog over an activity.
pub(super) fn dialog(
    env: &Env,
    activity: Ref,
    dialog: &Dialog,
    answer: impl Fn(&Env, Answer) -> Result<(), Thrown> + Send + Sync + 'static,
) -> Result<(), Thrown> {
    const CLICK: &str = "android/content/DialogInterface$OnClickListener";
    const BUILDER: &str = "Landroid/app/AlertDialog$Builder;";
    const TEXT: &str = "Ljava/lang/CharSequence;";
    let theme = dialog_theme(env)?;
    let builder = env.new_object(
        "android/app/AlertDialog$Builder",
        "(Landroid/content/Context;I)V",
        (activity, theme),
    )?;
    let answer = std::sync::Arc::new(answer);
    let clicked = answer.clone();
    let click = callback(env, CLICK, move |env, call| {
        let what = match call.get::<i32>(env, 1)? {
            // `DialogInterface.BUTTON_POSITIVE` and `BUTTON_NEGATIVE`.
            -1 => Answer::Yes,
            n if n < 0 => Answer::No,
            n => Answer::Item(n as usize),
        };
        clicked(env, what).map(|()| Value::Void)
    })?;
    let set = |name: &str, text: &str| {
        env.call::<Ref>(builder, name, &format!("({TEXT}){BUILDER}"), (env.new_string(text)?,))
    };
    set("setTitle", dialog.title)?;
    if let Some(message) = dialog.message {
        set("setMessage", message)?;
    }
    if let Some(view) = dialog.view {
        env.call::<Ref>(builder, "setView", &format!("(Landroid/view/View;){BUILDER}"), (view,))?;
    }
    if !dialog.items.is_empty() {
        let items = env.new_string_array(dialog.items)?;
        env.call::<Ref>(builder, "setItems", &format!("([{TEXT}L{CLICK};){BUILDER}"), (items, click))?;
    }
    for (name, label) in [("setPositiveButton", dialog.yes), ("setNegativeButton", dialog.no)] {
        if let Some(label) = label {
            let label = env.new_string(label)?;
            env.call::<Ref>(builder, name, &format!("({TEXT}L{CLICK};){BUILDER}"), (label, click))?;
        }
    }
    let cancel = callback(env, "android/content/DialogInterface$OnCancelListener", move |env, _| {
        answer(env, Answer::Away).map(|()| Value::Void)
    })?;
    let types = format!("(Landroid/content/DialogInterface$OnCancelListener;){BUILDER}");
    env.call::<Ref>(builder, "setOnCancelListener", &types, (cancel,))?;
    let shown: Ref = env.call(builder, "show", "()Landroid/app/AlertDialog;", ())?;
    let Some(field) = dialog.last_field else { return Ok(()) };
    let shown = env.global(shown);
    let enter = callback(env, "android/widget/TextView$OnEditorActionListener", move |env, call| {
        // A key is heard twice, when it goes down and when it comes up. Only the first time counts.
        let key: Ref = call.get(env, 2)?;
        if key.is_null() || env.call::<i32>(key, "getAction", "()I", ())? == 0 {
            let yes: Ref = env.call(shown.get(env), "getButton", "(I)Landroid/widget/Button;", (-1,))?;
            env.call::<bool>(yes, "performClick", "()Z", ())?;
        }
        Ok(Value::Boolean(true))
    })?;
    let types = "(Landroid/widget/TextView$OnEditorActionListener;)V";
    env.call(field, "setOnEditorActionListener", types, (enter,))
}
