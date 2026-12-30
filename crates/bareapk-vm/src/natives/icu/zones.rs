//! Names of time zones for `java.text.DateFormatSymbols`.

use crate::object::Ref;
use crate::{Env, Registry, Thrown};

/// Zones that ICU calls "GMT+00:00". Android shows a name for them.
const UTC: [&str; 8] = ["Etc/UCT", "Etc/UTC", "Etc/Universal", "Etc/Zulu", "UCT", "UTC", "Universal", "Zulu"];

const NAMES: &str = "android/icu/text/TimeZoneNames";
const TYPE: &str = "android/icu/text/TimeZoneNames$NameType";

/// Each row starts with the identifier of a zone. The long and the short name follow, for winter and for summer. A name
/// that does not exist stays null, and the Java code puts an offset there.
fn fill(env: &Env, language: Ref, rows: Ref) -> Result<(), Thrown> {
    let locale = env.call_static::<Ref>(
        "android/icu/util/ULocale",
        "forLanguageTag",
        "(Ljava/lang/String;)Landroid/icu/util/ULocale;",
        (language,),
    )?;
    let names: Ref = env.call_static(
        NAMES,
        "getInstance",
        "(Landroid/icu/util/ULocale;)Landroid/icu/text/TimeZoneNames;",
        (locale,),
    )?;
    let types = env.ref_vec();
    for name in ["LONG_STANDARD", "SHORT_STANDARD", "LONG_DAYLIGHT", "SHORT_DAYLIGHT"] {
        types.push(env.static_field(TYPE, name)?);
    }
    let types = types.to_array(env.find_class(TYPE)?)?;
    let now: i64 = env.call_static("java/lang/System", "currentTimeMillis", "()J", ())?;
    let descriptor = "(Ljava/lang/String;[Landroid/icu/text/TimeZoneNames$NameType;J[Ljava/lang/String;I)V";
    let get = env.method(env.find_class(NAMES)?, "getDisplayNames", descriptor)?;
    let utc = env.new_string("UTC")?;
    for row in env.elements::<Ref>(rows)?.to_vec() {
        let cells = env.elements::<Ref>(row)?;
        let zone = cells.get(0);
        if UTC.contains(&env.string(zone)?.as_str()) {
            (1..5).for_each(|i| cells.set(i, utc));
        } else {
            env.invoke::<()>(get, names, (zone, types, now, row, 1))?;
        }
    }
    Ok(())
}

pub(super) fn register(reg: &mut Registry) {
    reg.class("com/android/icu/text/TimeZoneNamesNative").method(
        "fillZoneStringsNative",
        "(Ljava/lang/String;[[Ljava/lang/String;)V",
        fill,
    );
}
