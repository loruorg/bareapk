//! The contacts that the phone has from the start. They belong to no account, like the people that a person adds on a phone without
//! one.

use bareapk_control::Phone;
use bareapk_control::phone::Contact;
use bareapk_sql::Value;
use bareapk_vm::{Env, Thrown};

use super::super::Uri;
use super::super::given::{List, follow};
use super::super::rows::{Row, Store};
use super::address::Kind;
use super::schema::{EMAIL, NAME, PHONE};
use super::{AUTHORITY, Contacts, search};

/// `Phone.TYPE_MOBILE` and `Email.TYPE_HOME`, which a phone proposes first.
pub(in super::super) const MOBILE: i64 = 2;
const HOME: i64 = 1;

/// The rows that tell about a contact.
fn rows_of(contact: &Contact) -> Vec<Row> {
    let row = |mime: &str, text: &str, kind: Option<i64>| -> Row {
        let all =
            [("mimetype", Some(mime.into())), ("data1", Some(text.into())), ("data2", kind.map(Value::Int))];
        all.into_iter().filter_map(|(name, value)| Some((name.to_owned(), value?))).collect()
    };
    let name = Some(&contact.name).filter(|name| !name.is_empty()).map(|name| row(NAME, name, None));
    let numbers = contact.numbers.iter().flatten().map(|number| row(PHONE, number, Some(MOBILE)));
    let emails = contact.emails.iter().flatten().map(|email| row(EMAIL, email, Some(HOME)));
    name.into_iter().chain(numbers).chain(emails).collect()
}

/// If two ways to write a number reach the same phone.
pub(in super::super) fn is_same_number(a: &str, b: &str) -> bool {
    search::is_same(&search::digits(a), &search::digits(b))
}

/// The name that the phone has for a number.
pub(in super::super) fn name_of(phone: &Phone, number: &str) -> Option<String> {
    let asked = search::digits(number);
    let has = |contact: &&Contact| {
        contact.numbers.iter().flatten().any(|own| search::is_same(&search::digits(own), &asked))
    };
    phone.contacts.iter().flatten().find(has).map(|contact| contact.name.clone())
}

impl List for Contacts {
    type Entry = Contact;

    fn store(&self) -> &Store {
        &self.store
    }

    fn entries(&self) -> Vec<Contact> {
        self.session.device.phone().contacts.clone().unwrap_or_default()
    }

    fn add(&self, env: &Env, contact: &Contact) -> Result<i64, Thrown> {
        let uri = Uri::parse(&format!("content://{AUTHORITY}/raw_contacts"));
        let address = Self::known(env, &uri)?;
        let add = |kind, row| Self::add(self, env, &uri, &address, kind, row, false);
        let raw = add(Kind::Raw, Row::new())?.unwrap_or_default();
        for mut row in rows_of(contact) {
            row.push(("raw_contact_id".to_owned(), Value::Int(raw)));
            add(Kind::Data, row)?;
        }
        Ok(raw)
    }

    fn remove(&self, env: &Env, raw: i64) -> Result<(), Thrown> {
        self.pending.lock().has_old_photos = true;
        self.erase(env, Kind::Raw, raw, true)
    }

    fn at_once(&self, env: &Env, work: &dyn Fn() -> Result<(), Thrown>) -> Result<(), Thrown> {
        self.change_quietly(env, work).map(drop)
    }
}

impl Contacts {
    /// Brings the people to those that the phone has now, and tells who watches them.
    pub(in super::super) fn phone_changed(&self, env: &Env) -> Result<(), Thrown> {
        follow(env, self)?;
        Self::tell(env)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::provider::rows::text_of;

    #[test]
    fn a_contact_has_rows() {
        let contact = Contact {
            name: "Ada Example".into(),
            numbers: Some(vec!["+1 555 555 0101".into(), "+1 555 555 0102".into()]),
            emails: Some(vec!["ada@example.org".into()]),
        };
        let rows = rows_of(&contact);
        let of = |column: &str| {
            rows.iter().map(|row| text_of(row, column).unwrap_or_default()).collect::<Vec<_>>()
        };
        assert_eq!(of("mimetype"), [NAME, PHONE, PHONE, EMAIL]);
        assert_eq!(of("data1"), ["Ada Example", "+1 555 555 0101", "+1 555 555 0102", "ada@example.org"]);
        assert_eq!(of("data2"), ["", "2", "2", "1"]);

        let phone = Phone { contacts: Some(vec![contact]), ..Phone::default() };
        assert_eq!(name_of(&phone, "5555550102").as_deref(), Some("Ada Example"));
        assert_eq!(name_of(&phone, "+15555550103"), None);
        assert!(is_same_number("+1 555 555 0101", "555-555-0101") && !is_same_number("100", "+100"));
    }
}
