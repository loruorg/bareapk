//! The list of calls that the phone has from the start.

use bareapk_control::Phone;
use bareapk_control::phone::{Call, CallKind};
use bareapk_sql::Value;
use bareapk_vm::{Env, Thrown};

use super::contacts;
use super::given::{List, dialed, follow, time};
use super::rows::{Row, Store};
use super::single::Single;
use crate::natives::database;
use crate::services::telephony;

/// `CallLog.Calls.INCOMING_TYPE`, `OUTGOING_TYPE` and `MISSED_TYPE`.
fn type_of(kind: CallKind) -> i64 {
    match kind {
        CallKind::Incoming => 1,
        CallKind::Outgoing => 2,
        CallKind::Missed => 3,
    }
}

/// The service of a phone for calls over its card.
const SERVICE: &str = "com.android.phone/com.android.services.telephony.TelephonyConnectionService";
/// `CallLog.Calls.USER_MISSED_NO_ANSWER`.
const NO_ANSWER: i64 = 0x10000;

fn row_of(phone: &Phone, call: &Call, card: Option<i32>, country: Option<&str>) -> Row {
    let is_missed = call.kind == CallKind::Missed;
    let mut row = vec![
        ("number", Value::from(dialed(&call.number).as_str())),
        ("date", Value::Int(time(call.at))),
        ("duration", Value::Int(time(call.seconds.unwrap_or_default()))),
        ("type", Value::Int(type_of(call.kind))),
        // A person has looked at the list since.
        ("new", Value::from(!is_missed)),
        ("countryiso", Value::from(country)),
    ];
    if is_missed {
        row.extend([("is_read", Value::Int(1)), ("missed_reason", Value::Int(NO_ANSWER))]);
    }
    if let Some(name) = contacts::name_of(phone, &call.number) {
        row.extend([("name", Value::from(name.as_str())), ("numbertype", Value::Int(contacts::MOBILE))]);
    }
    if let Some(card) = card {
        row.extend([
            ("subscription_component_name", Value::from(SERVICE)),
            ("subscription_id", Value::from(card.to_string().as_str())),
            ("phone_account_address", Value::from(phone.sim.number.as_deref())),
        ]);
    }
    row.into_iter().map(|(name, value)| (name.to_owned(), value)).collect()
}

/// The country of the network, or that of the language.
fn country(env: &Env, phone: &Phone) -> Result<Option<String>, Thrown> {
    if let Some(country) = &phone.sim.country {
        return Ok(Some(country.to_uppercase()));
    }
    let locale = database::locale(env)?;
    let is_country = |part: &&str| part.len() == 2 && part.bytes().all(|b| b.is_ascii_uppercase());
    Ok(locale.split('-').skip(1).find(is_country).map(str::to_owned))
}

impl List for Single {
    type Entry = Call;

    fn store(&self) -> &Store {
        &self.store
    }

    fn entries(&self) -> Vec<Call> {
        let mut all = self.session.device.phone().calls.clone().unwrap_or_default();
        all.sort_by_key(|call| call.at);
        all
    }

    fn add(&self, env: &Env, call: &Call) -> Result<i64, Thrown> {
        let phone = self.session.device.phone();
        let country = country(env, &phone)?;
        let row = row_of(&phone, call, telephony::card_of(&self.session.device), country.as_deref());
        let id = self.store.insert(env, "calls", &row)?;
        self.stamp(env, id).map(|()| id)
    }

    fn remove(&self, env: &Env, row: i64) -> Result<(), Thrown> {
        self.store.sql(env, "DELETE FROM calls WHERE _id = ?", &[Value::Int(row)]).map(drop)
    }
}

impl Single {
    /// Brings the calls to those that the phone has now, and tells who watches them.
    pub(super) fn phone_changed(&self, env: &Env) -> Result<(), Thrown> {
        follow(env, self)?;
        self.told(env)
    }
}

#[cfg(test)]
mod tests {
    use bareapk_control::phone::Contact;

    use super::*;
    use crate::services::provider::rows::text_of;

    #[test]
    fn a_call_has_the_name_of_its_contact() {
        let ada = Contact {
            name: "Ada Example".into(),
            numbers: Some(vec!["+1 555 555 0101".into()]),
            emails: None,
        };
        let phone = Phone { contacts: Some(vec![ada]), ..Phone::default() };
        let call = Call { number: "555-555-0101".into(), at: 5, seconds: Some(61), kind: CallKind::Outgoing };
        let row = row_of(&phone, &call, None, Some("US"));
        let of = |name: &str| text_of(&row, name).unwrap_or_default();
        let columns = ["number", "date", "duration", "type", "name", "countryiso", "subscription_id"];
        assert_eq!(columns.map(of), ["5555550101", "5", "61", "2", "Ada Example", "US", ""]);

        let call = Call { number: "+15555550199".into(), at: 5, seconds: None, kind: CallKind::Missed };
        let row = row_of(&phone, &call, Some(1), None);
        let of = |name: &str| text_of(&row, name).unwrap_or_default();
        let columns = ["duration", "type", "new", "is_read", "name", "subscription_id"];
        assert_eq!(columns.map(of), ["0", "3", "0", "1", "", "1"]);
    }
}
