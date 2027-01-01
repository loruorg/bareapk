//! `WebBackForwardList`, and the state of a view that outlives its activity.

use bareapk_vm::{Env, Kind, Ref, This, Thrown};
use bareapk_web::page::Entry;
use serde::{Deserialize, Serialize};

use super::view::View;

const LIST: &str = "com/android/webview/chromium/BackForwardList";
const ITEM: &str = "com/android/webview/chromium/HistoryItem";
/// Name of the state in a `Bundle`, as the web view of a phone has it.
const STATE: &str = "WEBVIEW_CHROMIUM_STATE";

#[derive(Clone, Default)]
struct List {
    entries: Vec<Entry>,
    current: usize,
}

/// What a `Bundle` keeps.
#[derive(Serialize, Deserialize)]
struct Saved {
    current: usize,
    /// Address, first address and title.
    entries: Vec<(String, String, String)>,
}

fn item(env: &Env, entry: Option<&Entry>) -> Result<Ref, Thrown> {
    type I = This<Entry>;
    let Some(entry) = entry else { return Ok(Ref::NULL) };
    Kind::ensure(env, ITEM, || {
        Kind::new(ITEM, "android/webkit/WebHistoryItem", &[])
            .method("getId", |_: &I, _: &Env| -1)
            .method("getUrl", |i: &I, _: &Env| i.url.clone())
            .method("getOriginalUrl", |i: &I, _: &Env| i.original_url.clone())
            .method("getTitle", |i: &I, _: &Env| i.title.clone())
            .method("getFavicon", |_: &I, _: &Env| Ref::NULL)
            .method("clone", |i: &I, env: &Env| item(env, Some(i)))
    })?;
    env.new_of_kind(ITEM, "()V", (), entry.clone())
}

fn make(env: &Env, list: List) -> Result<Ref, Thrown> {
    type L = This<List>;
    Kind::ensure(env, LIST, || {
        Kind::new(LIST, "android/webkit/WebBackForwardList", &[])
            .method("getSize", |l: &L, _: &Env| l.entries.len() as i32)
            .method(
                "getCurrentIndex",
                |l: &L, _: &Env| {
                    if l.entries.is_empty() { -1 } else { l.current as i32 }
                },
            )
            .method("getCurrentItem", |l: &L, env: &Env| item(env, l.entries.get(l.current)))
            .method("getItemAtIndex", |l: &L, env: &Env, index: i32| {
                item(env, usize::try_from(index).ok().and_then(|i| l.entries.get(i)))
            })
            .method("clone", |l: &L, env: &Env| make(env, List::clone(l)))
    })?;
    env.new_of_kind(LIST, "()V", (), list)
}

/// `copyBackForwardList`.
pub(super) fn list(env: &Env, view: &View) -> Result<Ref, Thrown> {
    let list = {
        let known = view.known.lock();
        List { entries: known.entries.clone(), current: known.current }
    };
    make(env, list)
}

/// `saveState`. Null when there is nothing to save.
pub(super) fn save(env: &Env, view: &View, out: Ref) -> Result<Ref, Thrown> {
    let saved = {
        let known = view.known.lock();
        let entry = |e: &Entry| (e.url.clone(), e.original_url.clone(), e.title.clone());
        Saved { current: known.current, entries: known.entries.iter().map(entry).collect() }
    };
    if saved.entries.is_empty() || out.is_null() {
        return Ok(Ref::NULL);
    }
    let bytes: Vec<i8> =
        serde_json::to_vec(&saved).unwrap_or_default().into_iter().map(|b| b as i8).collect();
    let pair = (env.new_string(STATE)?, env.new_array_from(&bytes)?);
    env.call::<()>(out, "putByteArray", "(Ljava/lang/String;[B)V", pair)?;
    list(env, view)
}

/// `restoreState`. The current entry is loaded again.
pub(super) fn restore(env: &Env, view: &View, from: Ref) -> Result<Ref, Thrown> {
    if from.is_null() {
        return Ok(Ref::NULL);
    }
    let bytes: Ref = env.call(from, "getByteArray", "(Ljava/lang/String;)[B", (env.new_string(STATE)?,))?;
    if bytes.is_null() {
        return Ok(Ref::NULL);
    }
    let bytes: Vec<u8> = env.read_array::<i8>(bytes)?.into_iter().map(|b| b as u8).collect();
    let Ok(saved) = serde_json::from_slice::<Saved>(&bytes) else { return Ok(Ref::NULL) };
    let entries: Vec<Entry> = saved
        .entries
        .into_iter()
        .map(|(url, original_url, title)| Entry { url, original_url, title })
        .collect();
    if saved.current >= entries.len() {
        return Ok(Ref::NULL);
    }
    {
        let mut known = view.known.lock();
        (known.entries, known.current, known.is_loading) = (entries.clone(), saved.current, true);
    }
    view.page().restore(entries, saved.current);
    list(env, view)
}
