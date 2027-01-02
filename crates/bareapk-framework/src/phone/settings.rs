//! The tables of `Settings`: what somebody has given there, and what other fields of the phone say in them.

use std::collections::BTreeMap;
use std::sync::Arc;

use bareapk_control::Phone;
use bareapk_control::phone::{Change, SETTINGS as OF_FIELDS};
use bareapk_vm::{Env, Thrown, Vm};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::Part;
use crate::services::provider::settings;
use crate::session::{Session, session};

pub(super) const SETTINGS: Part = Part { works: &["settings"], fill, ..Part::new("settings") };

/// A row of a table: the table, the name and the value.
pub(crate) type Row = (&'static str, String, String);

/// A value of a field as its setting has it.
fn text_of(field: &str, value: &Value) -> Option<String> {
    Some(match (field, value) {
        (_, Value::Null) => return None,
        ("region.is_24_hour", value) => if *value == true { "24" } else { "12" }.to_owned(),
        // `Settings.Secure.LOCATION_MODE_HIGH_ACCURACY`.
        ("place.is_on", value) => if *value == true { "3" } else { "0" }.to_owned(),
        (_, Value::Bool(value)) => u8::from(*value).to_string(),
        (_, Value::String(value)) => value.clone(),
        (_, value) => value.to_string(),
    })
}

/// The number of the phone that an app sees. Apps with the same signer see the same one, and all others another one.
fn own_android_id(session: &Session, of_phone: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(of_phone.as_bytes());
    match session.app.signature.as_ref().and_then(|signature| signature.present().next()) {
        Some(signer) => hash.update(signer),
        None => hash.update(session.app.package().as_bytes()),
    }
    hash.finalize()[..8].iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What the phone says in the tables. It wins over what an app has written there before.
pub(crate) fn rows(session: &Session, phone: &Phone) -> Vec<Row> {
    if *phone == Phone::default() {
        return Vec::new();
    }
    // A phone that could start is a JSON object.
    let json = phone.to_json().unwrap_or_default();
    let mut all: Vec<Row> = Vec::new();
    for (table, name, field) in OF_FIELDS {
        let value = field.split('.').fold(&json, |value, name| &value[name]);
        let text = match *field {
            "identity.android_id" => value.as_str().map(|id| own_android_id(session, id)),
            // A phone without a name of its own has that of its model.
            "identity.name" if value.is_null() => phone.identity.model.clone(),
            "screen.navigation_bar_height" => Some(session.device.state().navigation_mode().to_string()),
            field => text_of(field, value),
        };
        all.extend(text.map(|text| (*table, (*name).to_owned(), text)));
    }
    let own = &phone.settings;
    for (table, rows) in [("global", &own.global), ("secure", &own.secure), ("system", &own.system)] {
        all.extend(rows.iter().map(|(name, value)| (table, name.clone(), value.clone())));
    }
    all
}

fn fill(vm: &Arc<Vm>, _: &Session, phone: &mut Phone) {
    let Some(all) = settings::of(vm) else { return };
    let taken =
        |table: &str, name: &str| OF_FIELDS.iter().any(|(of, known, _)| (*of, *known) == (table, name));
    let read = |table: &str| -> BTreeMap<String, String> {
        all.all(table).into_iter().filter(|(name, _)| !taken(table, name)).collect()
    };
    let tables = &mut phone.settings;
    (tables.global, tables.secure, tables.system) = (read("global"), read("secure"), read("system"));
}

/// Brings a change of any part into the tables, and tells who watches them.
pub(super) fn follow(env: &Env, change: &Change) -> Result<(), Thrown> {
    let session = session(env);
    let Some(settings) = settings::of(env.vm()) else { return Ok(()) };
    for (table, name) in settings.take_phone(&rows(&session, &change.phone)) {
        settings::changed(env, table, &name)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_field_has_the_form_of_its_setting() {
        for (field, value, text) in [
            ("region.is_24_hour", json!(false), Some("12")),
            ("place.is_on", json!(true), Some("3")),
            ("bluetooth.is_on", json!(true), Some("1")),
            ("region.font_scale", json!(1.15), Some("1.15")),
            ("identity.name", json!("Kitchen"), Some("Kitchen")),
            ("screen.brightness", json!(null), None),
        ] {
            assert_eq!(text_of(field, &value).as_deref(), text, "{field}");
        }
    }
}
