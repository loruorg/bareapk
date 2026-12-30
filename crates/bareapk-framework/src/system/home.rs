//! The home screen: the app with its icon and shortcuts, its widgets, its tiles, its notifications and the services that a
//! phone switches on in its settings. An app without an activity for the home screen starts here. For the others it is behind
//! the home key.

use std::sync::Arc;

use bareapk_vm::{Env, Global, Ref, Thrown, Value};
use parking_lot::Mutex;

use super::ui;
use crate::callback::callback;
use crate::java;
use crate::services::input_method::keyboards;
use crate::services::notification;
use crate::services::shortcut;
use crate::services::tiles::{self, Face};
use crate::services::widgets::{self, widgets};
use crate::services::{accessibility, bound};
use crate::session::session;

/// Number of this host of widgets.
const HOST: i32 = 1;
/// The request code for the settings of a widget is its number and this.
const CONFIGURE: i32 = 0x1_0000;
const RESULT_OK: i32 = -1;
/// `AppWidgetProviderInfo.WIDGET_FEATURE_RECONFIGURABLE`.
const RECONFIGURABLE: i32 = 1;

/// The home screen that is open.
struct Page {
    activity: Global,
    /// `AppWidgetHost`.
    host: Option<Global>,
    /// The part of the screen that is made again after each change.
    content: Global,
    /// A text field to try a keyboard, when the app has one. It stays when the content is made again.
    trial: Option<Global>,
}

#[derive(Default)]
struct Open(Mutex<Option<Arc<Page>>>);

fn page(env: &Env) -> Option<Arc<Page>> {
    env.vm().extension::<Open>().0.lock().clone()
}

type Tap = Box<dyn Fn(&Env) -> Result<(), Thrown> + Send + Sync>;

/// Size of the text in sp and of the icon in dp.
#[derive(Clone, Copy)]
struct EntryLook {
    text: f32,
    icon: i32,
}

const APP: EntryLook = EntryLook { text: 20.0, icon: 48 };
const SHORTCUT: EntryLook = EntryLook { text: 16.0, icon: 32 };

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    // `Window.FEATURE_NO_TITLE`: the name of the app is the first line of the content.
    env.call::<bool>(activity, "requestWindowFeature", "(I)Z", (1,))?;
    let scroll = env.new_object("android/widget/ScrollView", "(Landroid/content/Context;)V", (activity,))?;
    env.call::<()>(scroll, "setFitsSystemWindows", "(Z)V", (true,))?;
    let content = ui::column(env, activity)?;
    ui::add(env, scroll, content)?;
    let host = if widgets::exist(env.vm()) {
        let types = "(Landroid/content/Context;I)V";
        let host = env.new_object("android/appwidget/AppWidgetHost", types, (activity, HOST))?;
        Some(env.global(host))
    } else {
        None
    };
    let trial = if keyboards(env).all().next().is_some() { Some(trial(env, activity)?) } else { None };
    let page = Page { activity: env.global(activity), host, content: env.global(content), trial };
    let page = Arc::new(page);
    *env.vm().extension::<Open>().0.lock() = Some(page);
    ui::show(env, activity, scroll)
}

/// The screen comes to the front.
pub(super) fn resume(env: &Env, _activity: Ref) -> Result<(), Thrown> {
    let Some(page) = page(env) else { return Ok(()) };
    page.fill(env)?;
    if let Some(host) = &page.host {
        env.call::<()>(host.get(env), "startListening", "()V", ())?;
    }
    notification::on_change(env, Some(Arc::new(refresh)));
    tiles::tiles(env).open(env, Arc::new(refresh))
}

/// The screen goes away.
pub(super) fn pause(env: &Env, _activity: Ref) -> Result<(), Thrown> {
    notification::on_change(env, None);
    if let Some(host) = page(env).as_ref().and_then(|p| p.host.as_ref()) {
        env.call::<()>(host.get(env), "stopListening", "()V", ())?;
    }
    tiles::tiles(env).close(env)
}

/// The activity that sets a widget up has ended. Without its yes the widget goes away again.
pub(super) fn result(env: &Env, _activity: Ref, request: i32, code: i32, _data: Ref) -> Result<(), Thrown> {
    let is_new = request & 1 != 0;
    let id = (request - CONFIGURE) / 2;
    if request >= CONFIGURE
        && is_new
        && code != RESULT_OK
        && let Some(host) = page(env).as_ref().and_then(|p| p.host.as_ref())
    {
        env.call::<()>(host.get(env), "deleteAppWidgetId", "(I)V", (id,))?;
    }
    Ok(())
}

fn trial(env: &Env, activity: Ref) -> Result<Global, Thrown> {
    let field = env.new_object("android/widget/EditText", "(Landroid/content/Context;)V", (activity,))?;
    let hint = env.new_string("Try the keyboard here")?;
    env.call::<()>(field, "setHint", "(Ljava/lang/CharSequence;)V", (hint,))?;
    // As wide as the screen, and as high as its text.
    let place = env.new_object("android/widget/LinearLayout$LayoutParams", "(II)V", (-1, -2))?;
    let side = ui::dp(env, activity, 12)?;
    env.call::<()>(place, "setMargins", "(IIII)V", (side, 0, side, 0))?;
    env.call::<()>(field, "setLayoutParams", "(Landroid/view/ViewGroup$LayoutParams;)V", (place,))?;
    Ok(env.global(field))
}

fn refresh(env: &Env) -> Result<(), Thrown> {
    page(env).map_or(Ok(()), |page| page.fill(env))
}

impl Page {
    fn activity(&self, env: &Env) -> Ref {
        self.activity.get(env)
    }

    fn add(&self, env: &Env, view: Ref) -> Result<(), Thrown> {
        ui::add(env, self.content.get(env), view)
    }

    fn heading(&self, env: &Env, text: &str) -> Result<(), Thrown> {
        let view = ui::paragraph(env, self.activity(env), text)?;
        let bold: Ref = env.static_field("android/graphics/Typeface", "DEFAULT_BOLD")?;
        env.call::<()>(view, "setTypeface", "(Landroid/graphics/Typeface;)V", (bold,))?;
        self.add(env, view)
    }

    fn button(&self, env: &Env, row: Ref, label: &str, tap: Tap) -> Result<(), Thrown> {
        ui::add(env, row, ui::button(env, self.activity(env), label, move |env| tap(env))?)
    }

    fn row(&self, env: &Env) -> Result<Ref, Thrown> {
        let row = env.new_object(
            "android/widget/LinearLayout",
            "(Landroid/content/Context;)V",
            (self.activity(env),),
        )?;
        let side = ui::dp(env, self.activity(env), 12)?;
        env.call::<()>(row, "setPadding", "(IIII)V", (side, 0, side, 0))?;
        self.add(env, row)?;
        Ok(row)
    }

    /// A switch with a text, over the whole width.
    fn switch(
        &self,
        env: &Env,
        text: &str,
        on: bool,
        changed: impl Fn(&Env, bool) -> Result<(), Thrown> + Send + Sync + 'static,
    ) -> Result<(), Thrown> {
        let activity = self.activity(env);
        let view = env.new_object("android/widget/Switch", "(Landroid/content/Context;)V", (activity,))?;
        ui::set_text(env, view, text)?;
        env.call::<()>(view, "setTextSize", "(F)V", (16.0f32,))?;
        env.call::<()>(view, "setChecked", "(Z)V", (on,))?;
        let (side, top) = (ui::dp(env, activity, 16)?, ui::dp(env, activity, 12)?);
        env.call::<()>(view, "setPadding", "(IIII)V", (side, top, side, top))?;
        let listener =
            callback(env, "android/widget/CompoundButton$OnCheckedChangeListener", move |env, call| {
                changed(env, call.get::<bool>(env, 1)?).map(|()| Value::Void)
            })?;
        let types = "(Landroid/widget/CompoundButton$OnCheckedChangeListener;)V";
        env.call::<()>(view, "setOnCheckedChangeListener", types, (listener,))?;
        self.add(env, view)
    }

    /// Makes the content again.
    fn fill(&self, env: &Env) -> Result<(), Thrown> {
        env.call::<()>(self.content.get(env), "removeAllViews", "()V", ())?;
        self.app(env)?;
        self.shortcuts(env)?;
        self.notifications(env)?;
        self.widgets(env)?;
        self.tiles(env)?;
        self.keyboards(env)?;
        self.services(env)
    }

    /// The keyboards of the app. One of them can be in use.
    fn keyboards(&self, env: &Env) -> Result<(), Thrown> {
        let Some(trial) = &self.trial else { return Ok(()) };
        let own = keyboards(env);
        let chosen = own.chosen(env);
        self.heading(env, "Keyboards")?;
        for component in own.all() {
            let label = component.attributes.text(bareapk_apk::manifest::attr::LABEL);
            let label = label.unwrap_or_else(|| session(env).app.label.clone());
            let class = component.name.clone();
            let on = chosen.as_deref() == Some(component.name.as_str());
            self.switch(env, &label, on, move |env, on| {
                keyboards(env).choose(env, on.then_some(class.as_str()))?;
                refresh(env)
            })?;
            if let Some(settings) = own.settings(env, &component.name)? {
                let row = self.row(env)?;
                self.button(env, row, "Settings", Box::new(move |env| open_part(env, &settings)))?;
            }
        }
        self.add(env, trial.get(env))
    }

    /// The icon of the app. It opens the app.
    fn app(&self, env: &Env) -> Result<(), Thrown> {
        let session = session(env);
        let packages: Ref =
            env.call(self.activity(env), "getPackageManager", "()Landroid/content/pm/PackageManager;", ())?;
        let types = "(Landroid/content/pm/PackageManager;)Landroid/graphics/drawable/Drawable;";
        let info: Ref = env.call(
            bound::application(env)?,
            "getApplicationInfo",
            "()Landroid/content/pm/ApplicationInfo;",
            (),
        )?;
        let icon: Ref = env.call(info, "loadIcon", types, (packages,))?;
        let open: Tap = Box::new(|env| crate::services::activity::stack(env).open_main(env));
        let open = session.app.manifest.main_activity().map(|_| open);
        self.entry(env, &session.app.label, icon, APP, open)
    }

    /// The shortcuts of the app, which a phone shows after a long press on the icon.
    fn shortcuts(&self, env: &Env) -> Result<(), Thrown> {
        for one in shortcut::infos(env)? {
            let icon = shortcut::icon(env, &one.id)?;
            let open: Tap = Box::new(move |env| shortcut::open(env, &one.id).map(|_| ()));
            self.entry(env, one.long_label.as_deref().unwrap_or(&one.label), icon, SHORTCUT, Some(open))?;
        }
        Ok(())
    }

    /// A line with an icon that opens something.
    fn entry(
        &self,
        env: &Env,
        label: &str,
        icon: Ref,
        look: EntryLook,
        open: Option<Tap>,
    ) -> Result<(), Thrown> {
        let activity = self.activity(env);
        let view = ui::paragraph(env, activity, label)?;
        env.call::<()>(view, "setTextSize", "(F)V", (look.text,))?;
        // `Gravity.CENTER_VERTICAL`.
        env.call::<()>(view, "setGravity", "(I)V", (16,))?;
        if !icon.is_null() {
            let size = ui::dp(env, activity, look.icon)?;
            env.call::<()>(icon, "setBounds", "(IIII)V", (0, 0, size, size))?;
            const ICON: &str = "Landroid/graphics/drawable/Drawable;";
            let types = format!("({ICON}{ICON}{ICON}{ICON})V");
            let icons = (icon, Ref::NULL, Ref::NULL, Ref::NULL);
            env.call::<()>(view, "setCompoundDrawablesRelative", &types, icons)?;
            env.call::<()>(view, "setCompoundDrawablePadding", "(I)V", (ui::dp(env, activity, 16)?,))?;
        }
        if let Some(open) = open {
            let open = callback(env, "android/view/View$OnClickListener", move |env, _| {
                open(env).map(|()| Value::Void)
            })?;
            let types = "(Landroid/view/View$OnClickListener;)V";
            env.call::<()>(view, "setOnClickListener", types, (open,))?;
        }
        self.add(env, view)
    }

    fn notifications(&self, env: &Env) -> Result<(), Thrown> {
        let Some(all) = notification::of(env.vm()) else { return Ok(()) };
        let infos = all.infos(env)?;
        if infos.is_empty() {
            return Ok(());
        }
        self.heading(env, "Notifications")?;
        for one in infos {
            let text = [one.title.as_str(), one.text.as_str()].join("\n");
            let view = ui::paragraph(env, self.activity(env), text.trim())?;
            let (id, tag) = (one.id, one.tag.clone());
            let open = callback(env, "android/view/View$OnClickListener", move |env, _| {
                notification::act(env, id, tag.as_deref(), None).map(|_| Value::Void)
            })?;
            let types = "(Landroid/view/View$OnClickListener;)V";
            env.call::<()>(view, "setOnClickListener", types, (open,))?;
            self.add(env, view)?;
            let row = self.row(env)?;
            for (at, label) in one.actions.iter().enumerate() {
                let tag = one.tag.clone();
                let act = move |env: &Env| notification::act(env, id, tag.as_deref(), Some(at)).map(|_| ());
                self.button(env, row, label, Box::new(act))?;
            }
            if !one.ongoing {
                let tag = one.tag.clone();
                let away = move |env: &Env| notification::dismiss(env, id, tag.as_deref()).map(|_| ());
                self.button(env, row, "Dismiss", Box::new(away))?;
            }
        }
        Ok(())
    }

    fn widgets(&self, env: &Env) -> Result<(), Thrown> {
        let Some(host) = &self.host else { return Ok(()) };
        let host = host.get(env);
        let activity = self.activity(env);
        let types = "(Landroid/content/Context;)Landroid/appwidget/AppWidgetManager;";
        let manager: Ref =
            env.call_static("android/appwidget/AppWidgetManager", "getInstance", types, (activity,))?;
        let offered: Ref = env.call(manager, "getInstalledProviders", "()Ljava/util/List;", ())?;
        if env.call::<i32>(offered, "size", "()I", ())? == 0 {
            return Ok(());
        }
        self.heading(env, "Widgets")?;
        let ids: Ref = env.call(host, "getAppWidgetIds", "()[I", ())?;
        for id in env.elements::<i32>(ids)?.to_vec() {
            self.widget(env, host, manager, id)?;
        }
        java::for_each(env, offered, |info| {
            let name: Ref = env.field(info, "label")?;
            let label = java::string(env, name)?.unwrap_or_default();
            let (row, info) = (self.row(env)?, env.global(info));
            let add = move |env: &Env| match page(env) {
                Some(page) => page.add_widget(env, info.get(env)),
                None => Ok(()),
            };
            self.button(env, row, &format!("Add {label}"), Box::new(add))
        })
    }

    /// A widget with the buttons for it.
    fn widget(&self, env: &Env, host: Ref, manager: Ref, id: i32) -> Result<(), Thrown> {
        let types = "(I)Landroid/appwidget/AppWidgetProviderInfo;";
        let info: Ref = env.call(manager, "getAppWidgetInfo", types, (id,))?;
        if info.is_null() {
            // The app does not have this widget any more.
            return env.call(host, "deleteAppWidgetId", "(I)V", (id,));
        }
        let activity = self.activity(env);
        let types = "(Landroid/content/Context;ILandroid/appwidget/AppWidgetProviderInfo;)\
                     Landroid/appwidget/AppWidgetHostView;";
        let view: Ref = env.call(host, "createView", types, (activity, id, info))?;
        let [width, height] = self.widget_size(env, info)?;
        let (width, height) = (ui::dp(env, activity, width)?, ui::dp(env, activity, height)?);
        let place = env.new_object("android/widget/LinearLayout$LayoutParams", "(II)V", (width, height))?;
        // `Gravity.CENTER_HORIZONTAL`.
        env.set_field(place, "gravity", 1)?;
        let types = "(Landroid/view/View;Landroid/view/ViewGroup$LayoutParams;)V";
        env.call::<()>(self.content.get(env), "addView", types, (view, place))?;
        let row = self.row(env)?;
        let configure: Ref = env.field(info, "configure")?;
        if !configure.is_null() && env.field::<i32>(info, "widgetFeatures")? & RECONFIGURABLE != 0 {
            let configure = env.global(configure);
            let set_up = move |env: &Env| match page(env) {
                Some(page) => page.configure(env, configure.get(env), id, false),
                None => Ok(()),
            };
            self.button(env, row, "Set up", Box::new(set_up))?;
        }
        let remove = move |env: &Env| {
            if let Some(host) = page(env).as_ref().and_then(|p| p.host.as_ref()) {
                env.call::<()>(host.get(env), "deleteAppWidgetId", "(I)V", (id,))?;
            }
            refresh(env)
        };
        self.button(env, row, "Remove", Box::new(remove))
    }

    /// Width and height of a widget in dp: whole cells of a home screen, as many as it wants, but not wider than this one.
    fn widget_size(&self, env: &Env, info: Ref) -> Result<[i32; 2], Thrown> {
        let state = session(env).device.state();
        let (left, _, right, _) = state.app_frame();
        let one = state.scale();
        let length = |name: &str| Ok::<i32, Thrown>((env.field::<i32>(info, name)? as f32 / one) as i32);
        let cells = |name: &str| env.field::<i32>(info, name);
        let width = widget_length(length("minWidth")?, cells("targetCellWidth")?, 73);
        let height = widget_length(length("minHeight")?, cells("targetCellHeight")?, 118);
        let most = ((right - left) as f32 / one) as i32 - 32;
        Ok([width.min(most.max(40)), height])
    }

    fn add_widget(&self, env: &Env, info: Ref) -> Result<(), Thrown> {
        let Some(host) = &self.host else { return Ok(()) };
        let id: i32 = env.call(host.get(env), "allocateAppWidgetId", "()I", ())?;
        let [width, height] = self.widget_size(env, info)?;
        let options = env.new_object("android/os/Bundle", "()V", ())?;
        for (name, value) in [
            ("appWidgetMinWidth", width),
            ("appWidgetMinHeight", height),
            ("appWidgetMaxWidth", width),
            ("appWidgetMaxHeight", height),
            // `WIDGET_CATEGORY_HOME_SCREEN`.
            ("appWidgetCategory", 1),
        ] {
            env.call::<()>(options, "putInt", "(Ljava/lang/String;I)V", (env.new_string(name)?, value))?;
        }
        let size = env.new_object("android/util/SizeF", "(FF)V", (width as f32, height as f32))?;
        let sizes = java::list(env, [size], Ok)?;
        let types = "(Ljava/lang/String;Ljava/util/ArrayList;)V";
        let name = env.new_string("appWidgetSizes")?;
        env.call::<()>(options, "putParcelableArrayList", types, (name, sizes))?;
        let class = crate::services::package::component_name(env, env.field(info, "provider")?)?;
        let class = class.map(|(_, class)| class).unwrap_or_default();
        widgets(env).bind(env, id, &class, options)?;
        let configure: Ref = env.field(info, "configure")?;
        if configure.is_null() { refresh(env) } else { self.configure(env, configure, id, true) }
    }

    fn configure(&self, env: &Env, configure: Ref, id: i32, is_new: bool) -> Result<(), Thrown> {
        let intent = widgets::configuration_intent(env, configure, id)?;
        let request = CONFIGURE + id * 2 + i32::from(is_new);
        env.call(
            self.activity(env),
            "startActivityForResult",
            "(Landroid/content/Intent;I)V",
            (intent, request),
        )
    }

    fn tiles(&self, env: &Env) -> Result<(), Thrown> {
        let faces = tiles::tiles(env).faces(env)?;
        if faces.is_empty() {
            return Ok(());
        }
        self.heading(env, "Quick settings")?;
        for Face { class, label, detail, state } in faces {
            let text = detail.filter(|d| !d.is_empty()).map_or(label.clone(), |d| format!("{label}\n{d}"));
            let tap = move |env: &Env, _on: bool| {
                tiles::tiles(env).click(env, &class)?;
                // The service says what the tile is after the tap.
                Ok(())
            };
            // `Tile.STATE_ACTIVE`.
            self.switch(env, &text, state == 2, tap)?;
        }
        Ok(())
    }

    /// What the settings of a phone switch on.
    fn services(&self, env: &Env) -> Result<(), Thrown> {
        let all = accessibility::accessibility(env);
        let found: Vec<_> = all.components().cloned().collect();
        if found.is_empty() {
            return Ok(());
        }
        self.heading(env, "Accessibility")?;
        for component in found {
            let info = all.info(env, &component)?;
            let class = component.name.clone();
            let label = component.attributes.text(bareapk_apk::manifest::attr::LABEL);
            let label = label.unwrap_or_else(|| session(env).app.label.clone());
            let on = all.is_on(&class);
            self.switch(env, &label, on, move |env, on| {
                accessibility::accessibility(env).switch(env, &class, on)
            })?;
            let packages: Ref = env.call(
                self.activity(env),
                "getPackageManager",
                "()Landroid/content/pm/PackageManager;",
                (),
            )?;
            let types = "(Landroid/content/pm/PackageManager;)Ljava/lang/String;";
            let about = java::string(env, env.call(info, "loadDescription", types, (packages,))?)?;
            if let Some(about) = about.filter(|a| !a.is_empty()) {
                self.add(env, ui::paragraph(env, self.activity(env), &about)?)?;
            }
            let settings: Ref = env.call(info, "getSettingsActivityName", "()Ljava/lang/String;", ())?;
            if let Some(settings) = java::string(env, settings)?.filter(|s| !s.is_empty()) {
                let row = self.row(env)?;
                self.button(env, row, "Settings", Box::new(move |env| open_part(env, &settings)))?;
            }
        }
        Ok(())
    }
}

/// Opens an activity of the app by its name.
fn open_part(env: &Env, name: &str) -> Result<(), Thrown> {
    let session = session(env);
    let class = session.app.full_name(name);
    let intent = bound::intent_for(env, &session, "android.intent.action.MAIN", &class)?;
    match page(env) {
        Some(page) => env.call(page.activity(env), "startActivity", "(Landroid/content/Intent;)V", (intent,)),
        None => Ok(()),
    }
}

/// The length of a widget for a number of cells, or for the cells that a smallest length needs. A cell has `cell` dp with
/// 16 dp between it and the next one.
fn widget_length(least: i32, cells: i32, cell: i32) -> i32 {
    let needed = (least + 16 + cell - 1) / cell;
    if cells > 0 { cells * cell - 16 } else { needed.max(1) * cell - 16 }
}

#[cfg(test)]
mod tests {
    use super::widget_length;

    #[test]
    fn widgets_have_whole_cells() {
        assert_eq!(
            [widget_length(40, 0, 73), widget_length(110, 0, 73), widget_length(0, 0, 73)],
            [57, 130, 57]
        );
        assert_eq!([widget_length(250, 4, 73), widget_length(40, 2, 118)], [276, 220]);
    }
}
