//! What Android adds to SQLite: orders of texts by language, and functions for phone numbers.

use std::cmp::Ordering;
use std::sync::{Arc, Weak};

use bareapk_os::Os;
use bareapk_sql::{Collation, Connection, Error, Result, Value};
use bareapk_vm::{Env, Ref, Vm};
use icu_collator::options::{CollatorOptions, Strength};
use icu_collator::{CollatorBorrowed, CollatorPreferences};
use parking_lot::Mutex;

const PHONES: &str = "android/telephony/PhoneNumberUtils";

fn by_language(name: &str, locale: &str, strength: Option<Strength>) -> Result<Collation> {
    // `zh@collation=stroke` is the older form of `zh-u-co-stroke`.
    let locale = locale.replace('_', "-").replace("@collation=", "-u-co-");
    let locale = locale.parse::<icu_locale::Locale>().unwrap_or(icu_locale::Locale::UNKNOWN);
    let mut options = CollatorOptions::default();
    options.strength = strength;
    let collator = CollatorBorrowed::try_new(CollatorPreferences::from(&locale), options)
        .map_err(|e| Error::new(bareapk_sql::code::ERROR, format!("no order for {locale}: {e}")))?;
    let compare = move |a: &[u8], b: &[u8]| -> Ordering {
        // Most texts differ early in plain letters, but only the collator knows their order.
        collator.compare_utf8(a, b)
    };
    Ok(Collation::Custom(name.into(), Arc::new(compare)))
}

/// `LOCALIZED`: letters of a language without a difference of case or accents.
pub(super) fn localized(connection: &mut Connection, locale: &str) -> Result<()> {
    connection.add_collation(by_language("LOCALIZED", locale, Some(Strength::Primary))?);
    Ok(())
}

/// Orders of texts that a statement has asked for with `icu_load_collation`: the locale and the new name.
pub(super) type Loaded = Arc<Mutex<Vec<(String, String)>>>;

/// Adds the orders that the last statement has asked for.
pub(super) fn add_loaded(connection: &mut Connection, loaded: &Loaded) -> Result<()> {
    let new = std::mem::take(&mut *loaded.lock());
    new.iter().try_for_each(|(locale, name)| {
        connection.add_collation(by_language(name, locale, None)?);
        Ok(())
    })
}

/// Runs Java code from the inside of a statement.
fn in_java<T>(
    vm: &Weak<Vm>,
    inner: impl FnOnce(&Env) -> std::result::Result<T, bareapk_vm::Thrown>,
) -> Result<T> {
    let failed = |text: &str| Error::new(bareapk_sql::code::ERROR, text);
    let vm = vm.upgrade().ok_or_else(|| failed("the runtime has ended"))?;
    let env = vm.current().ok_or_else(|| failed("the thread has no Java"))?;
    let result = env.managed(|| env.ignore(inner(env)));
    result.ok_or_else(|| failed("an exception was thrown by a function"))
}

fn text_of(value: &Value) -> Option<String> {
    (!value.is_null()).then(|| value.to_text().text().into_owned())
}

fn phones_equal(vm: &Weak<Vm>, args: &[Value]) -> Result<Value> {
    let (Some(a), Some(b)) = (text_of(&args[0]), text_of(&args[1])) else { return Ok(Value::Null) };
    let is_strict = args.get(2).is_some_and(|s| s.to_int() != 0);
    let name = if is_strict { "compareStrictly" } else { "compareLoosely" };
    let equal = in_java(vm, |env| {
        let (a, b) = (env.new_string(&a)?, env.new_string(&b)?);
        env.call_static::<bool>(PHONES, name, "(Ljava/lang/String;Ljava/lang/String;)Z", (a, b))
    })?;
    Ok(equal.into())
}

/// Whether a whole text fits a pattern of `java.util.regex`.
fn regexp(vm: &Weak<Vm>, args: &[Value]) -> Result<Value> {
    let (Some(pattern), Some(text)) = (text_of(&args[0]), text_of(&args[1])) else { return Ok(Value::Null) };
    let fits = in_java(vm, |env| {
        let (pattern, text) = (env.new_string(&pattern)?, env.new_string(&text)?);
        let descriptor = "(Ljava/lang/String;Ljava/lang/CharSequence;)Z";
        env.call_static::<bool>("java/util/regex/Pattern", "matches", descriptor, (pattern, text))
    })?;
    Ok(fits.into())
}

/// Deletes a file of the shared storage, as triggers of old apps do.
fn delete_file(os: &Os, path: &str) -> Value {
    let is_shared = ["/storage/", "/sdcard/"].iter().any(|start| path.starts_with(start));
    if !is_shared || path.contains("/../") {
        return Value::Null;
    }
    os.unlink(path).is_ok().into()
}

/// Adds all functions that each connection of Android has.
pub(super) fn register(connection: &mut Connection, vm: &Arc<Vm>, locale: &str) -> Result<Loaded> {
    connection.use_unicode();
    let loaded = Loaded::default();
    let new = loaded.clone();
    connection.add_function("icu_load_collation", Some(2), false, move |a| {
        if let (Some(locale), Some(name)) = (text_of(&a[0]), text_of(&a[1])) {
            new.lock().push((locale, name));
        }
        Ok(Value::Null)
    });
    connection.add_collation(by_language("UNICODE", locale, None)?);
    for count in 2..=4 {
        let vm = Arc::downgrade(vm);
        connection.add_function("PHONE_NUMBERS_EQUAL", Some(count), true, move |a| phones_equal(&vm, a));
    }
    let own = Arc::downgrade(vm);
    connection.add_function("_PHONE_NUMBER_STRIPPED_REVERSED", Some(1), true, move |a| {
        let Some(number) = text_of(&a[0]) else { return Ok(Value::Null) };
        let result = in_java(&own, |env| {
            let number = env.new_string(&number)?;
            let descriptor = "(Ljava/lang/String;)Ljava/lang/String;";
            let result = env.call_static::<Ref>(PHONES, "getStrippedReversed", descriptor, (number,))?;
            crate::java::string(env, result)
        })?;
        Ok(result.into())
    });
    let own = Arc::downgrade(vm);
    connection.add_function("regexp", Some(2), true, move |a| regexp(&own, a));
    let os = vm.os().clone();
    connection.add_function("_DELETE_FILE", Some(1), false, move |a| {
        Ok(text_of(&a[0]).map_or(Value::Null, |path| delete_file(&os, &path)))
    });
    Ok(loaded)
}
