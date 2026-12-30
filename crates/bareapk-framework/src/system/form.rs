//! Forms on the screens of the system, and the rows of content providers behind them.

use std::sync::Arc;

use bareapk_shell::{Content, Row};
use bareapk_vm::{Env, Global, Ref, Thrown, Value};

use super::ui;
use crate::callback::callback;
use crate::java;
use crate::services::provider::as_shell;

/// `InputType` for names, telephone numbers, mail addresses and plain text.
pub(super) const NAME: i32 = 0x2061;
pub(super) const PHONE: i32 = 3;
pub(super) const EMAIL: i32 = 0x21;
pub(super) const TEXT: i32 = 0x4001;

/// Asks a provider with the rights of the device: the person who looks at the screen may see everything.
pub(super) fn ask(env: &Env, question: Content) -> Result<Vec<Row>, Thrown> {
    as_shell(|| crate::engine::ask_provider(env, question))
}

/// Rows with the wanted columns, as texts.
pub(super) fn rows(
    env: &Env,
    uri: &str,
    columns: &[&str],
    selection: Option<String>,
    order: Option<&str>,
) -> Result<Vec<Vec<String>>, Thrown> {
    let question = Content::Query {
        uri: uri.to_owned(),
        columns: columns.iter().map(|c| (*c).to_owned()).collect(),
        selection,
        order: order.map(str::to_owned),
    };
    let all = ask(env, question)?.into_iter();
    Ok(all.map(|row| row.into_iter().map(|(_, value)| value.unwrap_or_default()).collect()).collect())
}

/// Adds a row and gives its number.
pub(super) fn insert(env: &Env, uri: &str, values: &[(&str, char, String)]) -> Result<Option<i64>, Thrown> {
    let values =
        values.iter().map(|(name, kind, value)| ((*name).to_owned(), *kind, value.clone())).collect();
    let made = ask(env, Content::Insert { uri: uri.to_owned(), values })?;
    let uri = made.into_iter().flatten().next().and_then(|(_, uri)| uri);
    Ok(uri.and_then(|uri| uri.rsplit('/').next()?.parse().ok()))
}

pub(super) fn delete(env: &Env, uri: &str, selection: Option<String>) -> Result<(), Thrown> {
    ask(env, Content::Delete { uri: uri.to_owned(), selection }).map(drop)
}

/// A page that can be longer than the screen: the view for the screen, and the column for its parts.
pub(super) fn page(env: &Env, activity: Ref) -> Result<(Ref, Ref), Thrown> {
    let scroll = env.new_object("android/widget/ScrollView", "(Landroid/content/Context;)V", (activity,))?;
    env.call::<()>(scroll, "setFitsSystemWindows", "(Z)V", (true,))?;
    let column = ui::column(env, activity)?;
    ui::add(env, scroll, column)?;
    Ok((scroll, column))
}

/// Adds a text field to a form.
pub(super) fn field(
    env: &Env,
    activity: Ref,
    form: Ref,
    (label, value, kind): (&str, &str, i32),
) -> Result<Arc<Global>, Thrown> {
    let view = env.new_object("android/widget/EditText", "(Landroid/content/Context;)V", (activity,))?;
    env.call::<()>(view, "setHint", "(Ljava/lang/CharSequence;)V", (env.new_string(label)?,))?;
    env.call::<()>(view, "setInputType", "(I)V", (kind,))?;
    ui::set_text(env, view, value)?;
    // As wide as the screen, and as high as its text.
    let place = env.new_object("android/widget/LinearLayout$LayoutParams", "(II)V", (-1, -2))?;
    let (side, top) = (ui::dp(env, activity, 12)?, ui::dp(env, activity, 4)?);
    env.call::<()>(place, "setMargins", "(IIII)V", (side, top, side, top))?;
    let types = "(Landroid/view/View;Landroid/view/ViewGroup$LayoutParams;)V";
    env.call::<()>(form, "addView", types, (view, place))?;
    Ok(Arc::new(env.global(view)))
}

pub(super) fn value(env: &Env, field: &Global) -> Result<String, Thrown> {
    let text: Ref = env.call(field.get(env), "getText", "()Landroid/text/Editable;", ())?;
    Ok(java::string(env, text)?.unwrap_or_default().trim().to_owned())
}

/// A moment on the clock of the device: year, month from 0, day, hour and minute.
type Clock = [i32; 5];

/// `Calendar.YEAR`, `MONTH`, `DAY_OF_MONTH`, `HOUR_OF_DAY` and `MINUTE`.
const FIELDS: [i32; 5] = [1, 2, 5, 11, 12];

pub(super) fn clock(env: &Env, time: i64) -> Result<Clock, Thrown> {
    let calendar: Ref = env.call_static("java/util/Calendar", "getInstance", "()Ljava/util/Calendar;", ())?;
    env.call::<()>(calendar, "setTimeInMillis", "(J)V", (time,))?;
    let mut out = [0; 5];
    for (value, field) in out.iter_mut().zip(FIELDS) {
        *value = env.call(calendar, "get", "(I)I", (field,))?;
    }
    Ok(out)
}

pub(super) fn time(env: &Env, [year, month, day, hour, minute]: Clock) -> Result<i64, Thrown> {
    let types = "(IIIII)V";
    let calendar = env.new_object("java/util/GregorianCalendar", types, (year, month, day, hour, minute))?;
    env.call(calendar, "getTimeInMillis", "()J", ())
}

/// Lets a person choose a day, and then a time if it matters.
pub(super) fn choose_time(
    env: &Env,
    activity: Ref,
    now: i64,
    with_hours: bool,
    chosen: impl Fn(&Env, i64) -> Result<(), Thrown> + Send + Sync + 'static,
) -> Result<(), Thrown> {
    const DATE: &str = "android/app/DatePickerDialog$OnDateSetListener";
    const TIME: &str = "android/app/TimePickerDialog$OnTimeSetListener";
    let [year, month, day, hour, minute] = clock(env, now)?;
    let (screen, chosen) = (env.global(activity), Arc::new(chosen));
    let on_date = callback(env, DATE, move |env, call| {
        let date = [call.get::<i32>(env, 1)?, call.get(env, 2)?, call.get(env, 3)?];
        let chosen = chosen.clone();
        let finish = move |env: &Env, hour: i32, minute: i32| {
            chosen(env, time(env, [date[0], date[1], date[2], hour, minute])?)
        };
        if !with_hours {
            return finish(env, hour, minute).map(|()| Value::Void);
        }
        let on_time = callback(env, TIME, move |env, call| {
            finish(env, call.get(env, 1)?, call.get(env, 2)?).map(|()| Value::Void)
        })?;
        let activity = screen.get(env);
        let types = "(Landroid/content/Context;)Z";
        let has_24: bool =
            env.call_static("android/text/format/DateFormat", "is24HourFormat", types, (activity,))?;
        let types = format!("(Landroid/content/Context;L{TIME};IIZ)V");
        let args = (activity, on_time, hour, minute, has_24);
        let dialog = env.new_object("android/app/TimePickerDialog", &types, args)?;
        env.call::<()>(dialog, "show", "()V", ()).map(|()| Value::Void)
    })?;
    let types = format!("(Landroid/content/Context;L{DATE};III)V");
    let dialog =
        env.new_object("android/app/DatePickerDialog", &types, (activity, on_date, year, month, day))?;
    env.call(dialog, "show", "()V", ())
}
