//! Content providers of the system: settings, documents and media, and empty ones for what this device has none of.

mod batch;
mod calendar;
mod calls;
mod contacts;
mod documents;
mod downloads;
mod empty;
mod given;
mod media;
mod messages;
mod once;
#[cfg(test)]
mod phone_tests;
mod rows;
pub(crate) mod settings;
mod single;
mod uri;

use std::collections::HashMap;
use std::sync::Arc;

use bareapk_apk::manifest::Component;
use bareapk_os::Fd;
use bareapk_vm::{Env, Global, Ref, Thrown};
use parking_lot::Mutex;

use crate::services::activity::apart::{self, Part};
use crate::session::{Session, session};
use crate::{java, processes};
pub(crate) use documents::{
    AUTHORITY as DOCUMENTS, create as create_document, id_of as document_id, mime_of,
    path_of as document_path,
};
pub(crate) use media::consent;
pub(super) use media::make_camera_sounds;
pub(crate) use messages::{FAILED as FAILED_MESSAGE, messages};
pub(crate) use uri::{Uri, decode, encode, fits_mime};

thread_local! {
    /// If the shell of the device asks now, which may more than an app.
    static FROM_SHELL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn is_from_shell() -> bool {
    FROM_SHELL.get()
}

/// Runs something with the rights of the shell, as `content insert` has them.
pub(crate) fn as_shell<R>(work: impl FnOnce() -> R) -> R {
    let before = FROM_SHELL.replace(true);
    let result = work();
    FROM_SHELL.set(before);
    result
}

/// Addresses that a person gave the app, which it may use without a permission for all of their kind. Each process may use them.
#[derive(Default)]
struct Granted(Mutex<Vec<String>>);

pub(crate) fn grant(env: &Env, address: &str) {
    session(env).state::<Granted>().0.lock().push(address.to_owned());
}

/// If an address is the granted one or lies below it.
fn covers(granted: &str, asked: &str) -> bool {
    asked.strip_prefix(granted).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// If a person gave the app this address or one above it, now or in an earlier run.
pub(crate) fn is_granted(env: &Env, address: &str) -> bool {
    session(env).state::<Granted>().0.lock().iter().any(|granted| covers(granted, address))
        || crate::services::grants::kept(env, |granted| covers(granted, address))
}

const INTERFACE: &str = "android/content/IContentProvider";

/// Data of the system behind an authority. A method that a provider does not have gives nothing and is counted.
pub(crate) trait Provider: Send + Sync + 'static {
    /// Gives a `Cursor`.
    fn query(&self, env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown>;

    /// The permissions to read and to write. Where there is none, every app may, or the provider has its own rules.
    fn permissions(&self) -> [Option<&'static str>; 2] {
        [None; 2]
    }

    fn mime(&self, _env: &Env, _uri: &Uri) -> Result<Option<String>, Thrown> {
        Ok(None)
    }

    /// Adds `ContentValues` and gives the `Uri` of the new row.
    fn insert(&self, env: &Env, uri: &Uri, _values: Ref) -> Result<Ref, Thrown> {
        unsupported(env, "insert", uri)
    }

    /// The same with the wishes that a caller adds to the values.
    fn insert_with(&self, env: &Env, uri: &Uri, values: Ref, _wishes: Ref) -> Result<Ref, Thrown> {
        self.insert(env, uri, values)
    }

    /// Runs several changes that belong together.
    fn together(&self, _env: &Env, changes: &mut dyn FnMut() -> Result<Ref, Thrown>) -> Result<Ref, Thrown> {
        changes()
    }

    /// Gives the number of changed rows.
    fn update(&self, env: &Env, uri: &Uri, _values: Ref, _query: &Query) -> Result<i32, Thrown> {
        unsupported(env, "update", uri)
    }

    fn delete(&self, env: &Env, uri: &Uri, _query: &Query) -> Result<i32, Thrown> {
        unsupported(env, "delete", uri)
    }

    fn open(&self, env: &Env, uri: &Uri, _mode: &str) -> Result<Fd, Thrown> {
        Err(env.throw("java/io/FileNotFoundException", &format!("No files supported by provider at {uri}")))
    }

    /// Opens another form of an item, such as a picture for a film. `None` when the item is there only as it is.
    fn open_as(&self, _env: &Env, _uri: &Uri, _mime: &str) -> Result<Option<Fd>, Thrown> {
        Ok(None)
    }

    /// An address that finds the item also after its number has changed, when the provider has such ones.
    fn lasting(&self, _env: &Env, _uri: &Uri) -> Result<Option<String>, Thrown> {
        Ok(None)
    }

    /// The item that an address of [`lasting`](Self::lasting) finds now.
    fn present(&self, _env: &Env, uri: &Uri) -> Result<Option<String>, Thrown> {
        Ok(Some(uri.text.clone()))
    }

    /// Runs a method of its own. The answer is a `Bundle` or null.
    fn call(&self, env: &Env, method: &str, _argument: Option<String>, _extras: Ref) -> Result<Ref, Thrown> {
        env.vm().note_missing(&format!("provider method {method}"));
        Ok(Ref::NULL)
    }
}

fn unsupported<T: Default>(env: &Env, what: &str, uri: &Uri) -> Result<T, Thrown> {
    env.vm().note_missing(&format!("{what} of content provider {}", uri.authority));
    Ok(T::default())
}

/// What a caller wants to see.
#[derive(Clone, Debug, Default)]
pub(crate) struct Query {
    /// None stands for all columns.
    pub columns: Option<Vec<String>>,
    pub selection: Option<String>,
    pub arguments: Vec<String>,
    /// `GROUP BY` with its columns, and perhaps `HAVING` with a condition.
    pub group: String,
    pub order: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    /// The wishes that a provider need not know. The answer names those that it followed.
    pub honored: Vec<&'static str>,
    /// `MediaStore.MATCH_*` for files that are pending, in the trash, and favourites.
    pub matches: [i64; 3],
}

fn texts(env: &Env, array: Ref) -> Result<Option<Vec<String>>, Thrown> {
    if array.is_null() { Ok(None) } else { java::strings(env, array).map(Some) }
}

impl Query {
    /// Reads the bundle of `ContentResolver.query`.
    fn read(env: &Env, columns: Ref, bundle: Ref) -> Result<Query, Thrown> {
        let mut out = Query { columns: texts(env, columns)?, ..Query::default() };
        if bundle.is_null() {
            return Ok(out);
        }
        let key = |name: &str| env.new_string(&format!("android:query-arg-{name}"));
        let text = |name: &str| {
            let value =
                env.call(bundle, "getString", "(Ljava/lang/String;)Ljava/lang/String;", (key(name)?,));
            java::string(env, value?)
        };
        let list = |name: &str| {
            let types = "(Ljava/lang/String;)[Ljava/lang/String;";
            texts(env, env.call(bundle, "getStringArray", types, (key(name)?,))?)
        };
        let number = |name: &str| {
            let key = key(name)?;
            if !env.call::<bool>(bundle, "containsKey", "(Ljava/lang/String;)Z", (key,))? {
                return Ok(None);
            }
            env.call::<i32>(bundle, "getInt", "(Ljava/lang/String;)I", (key,)).map(|n| Some(i64::from(n)))
        };
        out.selection = text("sql-selection")?;
        out.arguments = list("sql-selection-args")?.unwrap_or_default();
        let mut group = text("sql-group-by")?;
        if let Some(columns) = list("group-columns")? {
            out.honored.push("group-columns");
            group = Some(columns.join(", "));
        }
        if let Some(group) = group.filter(|g| !g.trim().is_empty()) {
            let having = text("sql-having")?.filter(|h| !h.trim().is_empty());
            out.group =
                format!(" GROUP BY {group}{}", having.map_or(String::new(), |h| format!(" HAVING {h}")));
        }
        out.order = text("sql-sort-order")?;
        if out.order.is_none()
            && let Some(columns) = list("sort-columns")?
        {
            out.honored.push("sort-columns");
            // `ContentResolver.QUERY_SORT_DIRECTION_DESCENDING`.
            let end = if number("sort-direction")? == Some(1) { " DESC" } else { "" };
            out.order = Some(columns.iter().map(|c| format!("{c}{end}")).collect::<Vec<_>>().join(", "));
        }
        (out.limit, out.offset) = (number("limit")?, number("offset")?);
        out.honored.extend(out.limit.map(|_| "limit"));
        out.honored.extend(out.offset.map(|_| "offset"));
        for (to, name) in out.matches.iter_mut().zip(["match-pending", "match-trashed", "match-favorite"]) {
            *to = number(name)?.unwrap_or(0);
        }
        Ok(out)
    }
}

/// A `MatrixCursor` with the wanted ones of the columns that a provider has.
pub(crate) fn table(
    env: &Env,
    query: &Query,
    all: &[&str],
    rows: impl IntoIterator<Item = Vec<(&'static str, Cell)>>,
) -> Result<Ref, Thrown> {
    let names: Vec<&str> = match &query.columns {
        Some(columns) => columns.iter().map(String::as_str).collect(),
        None => all.to_vec(),
    };
    let array = env.new_string_array(&names)?;
    let cursor = env.new_object("android/database/MatrixCursor", "([Ljava/lang/String;)V", (array,))?;
    for row in rows {
        let cells =
            java::array(env, "java/lang/Object", &names, |name| match row.iter().find(|(n, _)| n == name) {
                Some((_, Cell::Number(n))) => {
                    env.call_static("java/lang/Long", "valueOf", "(J)Ljava/lang/Long;", (*n,))
                }
                Some((_, Cell::Text(text))) => env.new_string(text),
                Some((_, Cell::Null)) | None => Ok(Ref::NULL),
            })?;
        env.call::<()>(cursor, "addRow", "([Ljava/lang/Object;)V", (cells,))?;
    }
    Ok(cursor)
}

#[derive(Clone, Debug)]
pub(crate) enum Cell {
    Null,
    Number(i64),
    Text(String),
}

/// A `ParcelFileDescriptor` that owns an open file.
pub(crate) fn file_object(env: &Env, fd: Fd) -> Result<Ref, Thrown> {
    let types = "(I)Landroid/os/ParcelFileDescriptor;";
    env.call_static("android/os/ParcelFileDescriptor", "adoptFd", types, (fd,))
}

/// An `AssetFileDescriptor` for all of a `ParcelFileDescriptor`.
fn whole(env: &Env, file: Ref) -> Result<Ref, Thrown> {
    // `AssetFileDescriptor.UNKNOWN_LENGTH`.
    let types = "(Landroid/os/ParcelFileDescriptor;JJ)V";
    env.new_object("android/content/res/AssetFileDescriptor", types, (file, 0i64, -1i64))
}

/// The object that apps talk to.
struct Transport(Box<dyn Provider>);

impl Transport {
    /// Refuses an app that may not read or not write here.
    fn check(&self, env: &Env, writes: bool, uri: &Uri) -> Result<(), Thrown> {
        let Some(needed) = self.0.permissions()[usize::from(writes)] else { return Ok(()) };
        let may = is_from_shell() || session(env).may(needed) || !writes && is_granted(env, &uri.text);
        if may {
            return Ok(());
        }
        let what = if writes { "writing" } else { "reading" };
        let text = format!(
            "Permission Denial: {what} provider uri {uri} requires {needed}, or grantUriPermission()"
        );
        Err(env.throw("java/lang/SecurityException", &text))
    }

    /// The address of a call that changes something.
    fn to_write(&self, env: &Env, uri: Ref) -> Result<Uri, Thrown> {
        let uri = Uri::read(env, uri)?;
        self.check(env, true, &uri).map(|()| uri)
    }

    fn query(&self, env: &Env, _: Ref, address: Ref, columns: Ref, bundle: Ref) -> Result<Ref, Thrown> {
        let uri = Uri::read(env, address)?;
        self.check(env, false, &uri)?;
        let cursor = self.0.query(env, &uri, &Query::read(env, columns, bundle)?)?;
        let resolver = batch::resolver(env)?;
        if !cursor.is_null() && !resolver.is_null() {
            // Who watches the cursor hears of changes behind this address.
            let types = "(Landroid/content/ContentResolver;Landroid/net/Uri;)V";
            env.call::<()>(cursor, "setNotificationUri", types, (resolver, address))?;
        }
        Ok(cursor)
    }

    fn mime(&self, env: &Env, _: Ref, uri: Ref) -> Result<Option<String>, Thrown> {
        self.0.mime(env, &Uri::read(env, uri)?)
    }

    /// Sends the type to a `RemoteCallback`.
    fn mime_later(&self, env: &Env, source: Ref, uri: Ref, callback: Ref) -> Result<(), Thrown> {
        let mime = java::text(env, self.mime(env, source, uri)?.as_deref())?;
        let out = env.new_object("android/os/Bundle", "()V", ())?;
        let key = env.new_string("result")?;
        env.call::<()>(out, "putString", "(Ljava/lang/String;Ljava/lang/String;)V", (key, mime))?;
        env.call(callback, "sendResult", "(Landroid/os/Bundle;)V", (out,))
    }

    fn mime_for_all(&self, env: &Env, uri: Ref, callback: Ref) -> Result<(), Thrown> {
        self.mime_later(env, Ref::NULL, uri, callback)
    }

    /// Finds the other address of an item with `find`, and sends it to a `RemoteCallback`.
    fn other_address(
        &self,
        env: &Env,
        uri: Ref,
        callback: Ref,
        find: impl FnOnce(&dyn Provider, &Uri) -> Result<Option<String>, Thrown>,
    ) -> Result<(), Thrown> {
        let found = find(&*self.0, &Uri::read(env, uri)?)?;
        let found = found.map_or(Ok(Ref::NULL), |text| Uri::object(env, &text))?;
        let out = env.new_object("android/os/Bundle", "()V", ())?;
        let key = env.new_string("result")?;
        env.call::<()>(out, "putParcelable", "(Ljava/lang/String;Landroid/os/Parcelable;)V", (key, found))?;
        env.call(callback, "sendResult", "(Landroid/os/Bundle;)V", (out,))
    }

    fn insert(&self, env: &Env, _: Ref, uri: Ref, values: Ref, wishes: Ref) -> Result<Ref, Thrown> {
        self.0.insert_with(env, &self.to_write(env, uri)?, values, wishes)
    }

    fn insert_all(&self, env: &Env, _: Ref, uri: Ref, values: Ref) -> Result<i32, Thrown> {
        let uri = self.to_write(env, uri)?;
        let mut count = 0;
        for one in env.elements::<Ref>(values)?.iter() {
            count += i32::from(!self.0.insert_with(env, &uri, one, Ref::NULL)?.is_null());
        }
        Ok(count)
    }

    fn update(&self, env: &Env, _: Ref, uri: Ref, values: Ref, bundle: Ref) -> Result<i32, Thrown> {
        self.0.update(env, &self.to_write(env, uri)?, values, &Query::read(env, Ref::NULL, bundle)?)
    }

    fn delete(&self, env: &Env, _: Ref, uri: Ref, bundle: Ref) -> Result<i32, Thrown> {
        self.0.delete(env, &self.to_write(env, uri)?, &Query::read(env, Ref::NULL, bundle)?)
    }

    fn open(&self, env: &Env, _: Ref, uri: Ref, mode: Option<String>) -> Result<Ref, Thrown> {
        let (uri, mode) = (Uri::read(env, uri)?, mode.as_deref().unwrap_or("r"));
        self.check(env, mode.contains('w'), &uri)?;
        let fd = self.0.open(env, &uri, mode)?;
        file_object(env, fd)
    }

    fn open_asset(&self, env: &Env, source: Ref, uri: Ref, mode: Option<String>) -> Result<Ref, Thrown> {
        let file = self.open(env, source, uri, mode)?;
        whole(env, file)
    }

    fn open_typed(&self, env: &Env, source: Ref, uri: Ref, mime: Option<String>) -> Result<Ref, Thrown> {
        match self.0.open_as(env, &Uri::read(env, uri)?, mime.as_deref().unwrap_or("*/*"))? {
            Some(fd) => whole(env, file_object(env, fd)?),
            None => self.open_asset(env, source, uri, Some("r".into())),
        }
    }

    /// The one type of an item, if the caller can read it.
    fn stream_types(&self, env: &Env, source: Ref, uri: Ref, wanted: Option<String>) -> Result<Ref, Thrown> {
        let mime = self.mime(env, source, uri)?;
        let fits = |m: &String| wanted.as_deref().is_none_or(|w| uri::fits_mime(w, m));
        mime.filter(fits).map_or(Ok(Ref::NULL), |m| env.new_string_array(&[m.as_str()]))
    }

    /// Runs operations one after the other. They ask a `ContentProvider`, and one stands in for this provider.
    fn run_all(&self, env: &Env, _: Ref, _authority: Ref, operations: Ref) -> Result<Ref, Thrown> {
        self.0.together(env, &mut || Self::run_each(env, operations))
    }

    fn run_each(env: &Env, operations: Ref) -> Result<Ref, Thrown> {
        let provider = batch::provider(env)?;
        let types = "(Landroid/content/ContentProvider;[Landroid/content/ContentProviderResult;I)\
                     Landroid/content/ContentProviderResult;";
        let class = "android/content/ContentProviderResult";
        let count: i32 = env.call(operations, "size", "()I", ())?;
        let results = env.new_object_array(env.find_class(class)?, count as usize)?;
        for i in 0..count {
            let one: Ref = env.call(operations, "get", "(I)Ljava/lang/Object;", (i,))?;
            let result = env.call(one, "apply", types, (provider, results, i))?;
            env.elements::<Ref>(results)?.set(i as usize, result);
        }
        Ok(results)
    }

    fn call(
        &self,
        env: &Env,
        _: Ref,
        _authority: Ref,
        method: String,
        argument: Option<String>,
        extras: Ref,
    ) -> Result<Ref, Thrown> {
        self.0.call(env, &method, argument, extras)
    }
}

/// Makes the object for a provider.
fn publish(env: &Env, name: &str, provider: Box<dyn Provider>) -> Result<Ref, Thrown> {
    type T = Transport;
    let class = format!("com/android/internal/service/provider_{}", name.replace(['.', '-'], "_"));
    let mut service = crate::services::object(env, &class, INTERFACE, Transport(provider))
        .method("query", T::query)
        .method("getType", T::mime)
        .method("getTypeAsync", T::mime_later)
        .method("getTypeAnonymousAsync", T::mime_for_all)
        .method("insert", T::insert)
        .method("bulkInsert", T::insert_all)
        .method("update", T::update)
        .method("delete", T::delete)
        .method("openFile", T::open)
        .method("openAssetFile", T::open_asset)
        .method("openTypedAssetFile", T::open_typed)
        .method("getStreamTypes", T::stream_types)
        .method("applyBatch", T::run_all)
        .method("call", T::call)
        .method("canonicalizeAsync", |t: &T, env: &Env, _: Ref, uri: Ref, callback: Ref| {
            t.other_address(env, uri, callback, |provider, uri| provider.lasting(env, uri))
        })
        .method("uncanonicalizeAsync", |t: &T, env: &Env, _: Ref, uri: Ref, callback: Ref| {
            t.other_address(env, uri, callback, |provider, uri| provider.present(env, uri))
        })
        .method("refresh", |_: &T, _: &Env| false)
        // `PackageManager.PERMISSION_GRANTED`: the app has asked for the permission when it got here.
        .method("checkUriPermission", |_: &T, _: &Env| 0)
        .method("createCancellationSignal", |_: &T, env: &Env| {
            let class = "android/os/CancellationSignal";
            env.call_static::<Ref>(class, "createTransport", "()Landroid/os/ICancellationSignal;", ())
        });
    if processes::can_have_others(&session(env)) {
        // The class that unpacks calls names the rows after it that it sends to another process.
        let name = class.replace('/', ".");
        service = service.method("getProviderName", move |_: &T, _: &Env| name.clone());
    }
    super::publish(env, service.build(env)?, INTERFACE)
}

/// Waits for the reminders of a calendar that an earlier session has made.
pub(crate) fn wait_for_reminders(env: &Env, session: &Arc<Session>) -> Result<(), Thrown> {
    if session.options.profile.join(calendar::FILE).exists() {
        calendar::calendar(env, session)?.wait_for_reminder(env)
    } else {
        Ok(())
    }
}

/// An account is gone, and with it the people and dates that belong to it.
pub(crate) fn forget_account(
    env: &Env,
    session: &Arc<Session>,
    name: &str,
    kind: &str,
) -> Result<(), Thrown> {
    let has = |file: &str| session.options.profile.join(file).exists();
    if has(contacts::FILE) {
        contacts::forget_account(env, session, name, kind)?;
    }
    if has(calendar::FILE) {
        calendar::calendar(env, session)?.forget_account(env, name, kind)?;
    }
    Ok(())
}

/// A list of the phone that a provider shows.
#[derive(Clone, Copy, Debug)]
pub(crate) enum List {
    Contacts,
    Messages,
    Calls,
    Calendar,
}

/// Brings the rows of a provider to what the phone has now, and tells who watches them.
pub(crate) fn phone_changed(env: &Env, list: List) -> Result<(), Thrown> {
    let session = session(env);
    match list {
        List::Contacts => contacts::contacts(env, &session)?.0.phone_changed(env),
        List::Messages => messages(env)?.phone_changed(env),
        List::Calls => single::calls(env, &session)?.phone_changed(env),
        List::Calendar => calendar::calendar(env, &session)?.phone_changed(env),
    }
}

/// The providers that run, by their authority.
#[derive(Default)]
struct Running(Mutex<HashMap<String, Arc<Global>>>);

/// The object for an authority of the system, or None if there is no such provider.
fn system(env: &Env, session: &Arc<Session>, authority: &str) -> Result<Option<Ref>, Thrown> {
    let running = env.vm().extension::<Running>();
    let known = running.0.lock().get(authority).cloned();
    if let Some(known) = known {
        return Ok(Some(known.get(env)));
    }
    let made = match authority {
        "settings" => settings::make(env, session)?,
        DOCUMENTS => publish(env, authority, Box::new(documents::Documents))?,
        "downloads" => publish(env, authority, Box::new(downloads::Downloads::new(env, session)?))?,
        "media" => publish(env, authority, Box::new(media::Media::new(env, session)?))?,
        contacts::AUTHORITY | "contacts" => {
            publish(env, authority, Box::new(contacts::contacts(env, session)?))?
        }
        calendar::AUTHORITY => {
            publish(env, authority, Box::new(calendar::Shown(calendar::calendar(env, session)?)))?
        }
        _ if single::kind(authority).is_some() => {
            let Some(single) = single::single(env, session, authority)? else { return Ok(None) };
            publish(env, authority, Box::new(single))?
        }
        _ if messages::AUTHORITIES.contains(&authority) => {
            publish(env, authority, Box::new(messages::Telephony(messages::messages(env)?)))?
        }
        _ if empty::has(authority) => publish(env, authority, Box::new(empty::Empty))?,
        _ => return Ok(None),
    };
    let mut all = running.0.lock();
    let kept = all.entry(authority.to_owned()).or_insert_with(|| Arc::new(env.global(made))).clone();
    drop(all);
    Ok(Some(kept.get(env)))
}

/// `ProviderInfo` of a provider of the system.
pub(crate) fn system_info(env: &Env, authority: &str) -> Result<Option<Ref>, Thrown> {
    let known =
        ["settings", DOCUMENTS, "downloads", "media", contacts::AUTHORITY, "contacts", calendar::AUTHORITY]
            .contains(&authority)
            || messages::AUTHORITIES.contains(&authority)
            || single::kind(authority).is_some();
    if !known && !empty::has(authority) {
        return Ok(None);
    }
    let info = env.new_object("android/content/pm/ProviderInfo", "()V", ())?;
    let package = format!("com.android.providers.{}", authority.rsplit('.').next().unwrap_or(authority));
    java::set_text(env, info, "authority", Some(authority))?;
    java::set_text(env, info, "name", Some(&format!("{package}.Provider")))?;
    java::set_text(env, info, "packageName", Some(&package))?;
    env.set_field(info, "exported", true)?;
    env.set_field(info, "grantUriPermissions", true)?;
    let app = env.new_object("android/content/pm/ApplicationInfo", "()V", ())?;
    java::set_text(env, app, "packageName", Some(&package))?;
    env.set_field(app, "uid", 1000)?;
    env.set_field(info, "applicationInfo", app)?;
    Ok(Some(info))
}

/// `ContentProviderHolder` for an authority, or null when no provider has it.
pub(crate) fn holder(env: &Env, session: &Arc<Session>, authority: &str) -> Result<Ref, Thrown> {
    let has = |p: &&Component| p.authorities.iter().any(|a| a == authority);
    let own = session.packages().into_iter().find(|app| app.manifest.providers.iter().any(|p| has(&p)));
    let (info, provider) = if let Some(app) = own
        && let Some(component) = app.manifest.providers.iter().find(has)
    {
        super::activity::loading::prepare(env, app.package())?;
        let info = super::package::info::component(env, &app, component, 0)?;
        apart::note(env, Part::Provider, info)?;
        (info, running(env, authority)?)
    } else if session.other().is_some() && authority != "settings" && system_info(env, authority)?.is_some() {
        // The others keep something in memory, such as what is being changed now. So there is one of each.
        return super::activity::providers::ask_first(env, authority);
    } else if let (Some(info), Some(object)) =
        (system_info(env, authority)?, system(env, session, authority)?)
    {
        (info, object)
    } else {
        env.vm().note_missing(&format!("content provider {authority}"));
        return Ok(Ref::NULL);
    };
    let text = "(Landroid/content/pm/ProviderInfo;)V";
    let holder = env.new_object("android/app/ContentProviderHolder", text, (info,))?;
    env.set_field(holder, "provider", provider)?;
    env.set_field(holder, "noReleaseNeeded", true)?;
    // The caller makes the provider itself when it gets none. Without this it waits for another process to do so.
    java::set_known(env, holder, "mLocal", true)?;
    Ok(holder)
}

/// The provider of an authority that runs already, or null.
fn running(env: &Env, authority: &str) -> Result<Ref, Thrown> {
    let types = "()Landroid/app/ActivityThread;";
    let thread: Ref = env.call_static("android/app/ActivityThread", "currentActivityThread", types, ())?;
    let types = "(Landroid/content/Context;Ljava/lang/String;IZ)Landroid/content/IContentProvider;";
    env.call(thread, "acquireExistingProvider", types, (Ref::NULL, env.new_string(authority)?, 0, true))
}

#[cfg(test)]
mod tests {
    use super::covers;

    #[test]
    fn a_grant_is_for_one_row() {
        let one = "content://com.android.contacts/data/1";
        assert!(covers(one, one) && covers(one, "content://com.android.contacts/data/1/x"));
        assert!(!covers(one, "content://com.android.contacts/data/12"));
        assert!(!covers(one, "content://com.android.contacts/data"));
    }
}
