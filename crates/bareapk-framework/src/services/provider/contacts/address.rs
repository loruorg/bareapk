//! What the addresses of `ContactsContract` name, and what can be done there.

use bareapk_sql::Value;

use super::super::Uri;
use super::super::rows::Condition;
use super::schema::{EMAIL, MEMBER, PHONE, POSTAL, SIP};
use super::search;

/// People that a phone shows first are in this order.
const BY_NAME: &str = "sort_key COLLATE LOCALIZED";

/// What can be changed at an address.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Contacts,
    Raw,
    Data,
    Groups,
    Settings,
    /// What a program that synchronizes remembers of an account.
    SyncState,
    /// If somebody can be reached now, and what that person says.
    Status,
    /// Which raw contacts belong to the same person.
    Joins,
    Directories,
    /// How often something was used. Nobody counts that any more.
    Usage,
}

/// What a question needs besides the view.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Need {
    Nothing,
    /// The people that a text finds, with the reason.
    Found(String),
    /// The rows with a phone number.
    Caller(String),
    /// People who can be the same person as one, or as somebody with other names.
    Similar(i64),
    /// The lists of people that apps offer.
    Directories,
    /// The parts of a name from the parameters.
    Name,
    /// A file with the people behind some keys.
    Card(String),
    /// It can only be opened or changed.
    NoQuestion,
}

/// A file behind an address.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum File {
    None,
    /// The small picture in a row.
    Photo,
    /// The large picture.
    Display,
    /// The large picture of a raw contact, which can also be written.
    Own(i64),
    /// The large picture with a number.
    Stored(i64),
    Card,
}

#[derive(Clone, Debug)]
pub(super) struct Address {
    /// A view that can be asked.
    pub view: &'static str,
    pub condition: Condition,
    pub order: &'static str,
    pub need: Need,
    pub kind: Option<Kind>,
    /// The letters of `insert`, `update` and `delete`, as far as they are allowed.
    may: &'static str,
    pub file: File,
    /// The row of another table that a new row belongs to.
    pub owner: Option<i64>,
    /// If the address is about the owner of the device.
    pub is_profile: bool,
    /// A person or number stands there once, also with several equal rows.
    pub is_once: bool,
}

impl Address {
    pub fn may_insert(&self) -> bool {
        self.may.contains('i')
    }

    pub fn may_update(&self) -> bool {
        self.may.contains('u')
    }

    pub fn may_delete(&self) -> bool {
        self.may.contains('d')
    }

    fn may(self, kind: Kind, may: &'static str) -> Address {
        Address { kind: Some(kind), may, ..self }
    }

    fn by_name(self) -> Address {
        Address { order: BY_NAME, ..self }
    }

    fn needs(self, need: Need) -> Address {
        Address { need, ..self }
    }

    fn file(self, file: File) -> Address {
        Address { file, ..self }
    }

    fn once(self) -> Address {
        Address { is_once: true, ..self }
    }

    fn and(mut self, sql: &str, values: Vec<Value>) -> Address {
        let own = &self.condition.sql;
        self.condition.sql = if own.is_empty() { sql.to_owned() } else { format!("({own}) AND ({sql})") };
        self.condition.values.extend(values);
        self
    }
}

fn at(view: &'static str, sql: impl Into<String>, values: Vec<Value>) -> Address {
    Address {
        view,
        condition: Condition::new(sql, values),
        order: "",
        need: Need::Nothing,
        kind: None,
        may: "",
        file: File::None,
        owner: None,
        is_profile: false,
        is_once: false,
    }
}

/// Everybody but the owner of the device.
fn all(view: &'static str) -> Address {
    let of_owner = match view {
        "contacts" | "strequents" | "all_data" | "person_entities" | "suggestions" => "is_user_profile",
        "all_raws" | "entities" | "status_updates" => "raw_contact_is_user_profile",
        _ => return at(view, "", Vec::new()),
    };
    at(view, format!("{of_owner} = 0"), Vec::new())
}

fn number(text: &str) -> Option<i64> {
    text.parse().ok()
}

fn one(view: &'static str, column: &str, id: &str) -> Option<Address> {
    Some(at(view, format!("{column} = {}", number(id)?), Vec::new()))
}

/// The raw contacts in a key. None when it is no key.
pub(super) fn of_key(key: &str) -> Option<Vec<i64>> {
    let part = |part: &str| {
        let rest = part.trim_start_matches(|c: char| c.is_ascii_digit());
        // Keys of phones have a name or the name that a server gives there. Nobody has those here.
        let id = rest.strip_prefix(['i', 'e', 'n', 'r'])?;
        Some(if rest.starts_with('r') { id.parse().unwrap_or(0) } else { 0 })
    };
    key.split('.').map(part).collect()
}

/// The condition for the person behind a key.
fn by_key(column: &str, key: &str) -> Option<String> {
    let raws: Vec<String> = of_key(key)?.iter().map(i64::to_string).collect();
    let raws = raws.join(", ");
    Some(format!("{column} IN (SELECT contact_id FROM raw_contacts WHERE _id IN ({raws}))"))
}

fn of_types(types: &[&str]) -> (String, Vec<Value>) {
    let marks = vec!["?"; types.len()].join(", ");
    (format!("mimetype IN ({marks})"), types.iter().map(|t| Value::from(*t)).collect())
}

/// Rows of some types.
fn data(types: &[&str]) -> Address {
    let (sql, values) = of_types(types);
    all("all_data").and(&sql, values).by_name()
}

const CALLABLE: [&str; 2] = [PHONE, SIP];
const CONTACTABLE: [&str; 2] = [PHONE, EMAIL];

/// The types behind the second part of an address such as `data/phones`.
fn types(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "phones" => &[PHONE],
        "emails" => &[EMAIL],
        "postals" => &[POSTAL],
        "callables" => &CALLABLE,
        "contactables" => &CONTACTABLE,
        _ => return None,
    })
}

/// Numbers and addresses of the people whose name or firm has a text, and those that begin with it themselves.
fn data_with(kind: &str, text: &str) -> Option<Address> {
    let address = data(types(kind)?).once();
    let nobody = address.clone().and("0", Vec::new());
    if kind == "contactables" {
        let Some(found) = search::people("words", text) else { return Some(nobody) };
        let sql = format!("contact_id IN (SELECT _id FROM people WHERE {})", found.sql);
        return Some(address.and(&sql, found.values));
    }
    let mut sql = Vec::new();
    let mut values = Vec::new();
    if let Some(found) = search::people("called", text) {
        sql.push(format!("contact_id IN (SELECT _id FROM people WHERE {})", found.sql));
        values.extend(found.values);
    }
    let start = text.trim().replace(['%', '_'], "");
    if !start.is_empty() && kind != "phones" {
        sql.push(format!("(mimetype <> '{PHONE}' AND data1 LIKE ?)"));
        values.push(Value::from(format!("{start}%").as_str()));
    }
    if search::is_number(text) {
        sql.push("_id IN (SELECT _id FROM data WHERE digits LIKE ?)".into());
        values.push(Value::from(format!("{}%", search::digits(text)).as_str()));
    }
    Some(if sql.is_empty() { nobody } else { address.and(&sql.join(" OR "), values) })
}

fn emails_of(text: &str) -> Address {
    data(&[EMAIL]).and("data1 = ? COLLATE NOCASE", vec![Value::from(text.trim())])
}

fn of_profile(parts: &[&str]) -> Option<Address> {
    let own = |view, column: &str| at(view, format!("{column} = 1"), Vec::new());
    let people = |view| own(view, "is_user_profile");
    let raws = |view| own(view, "raw_contact_is_user_profile");
    let one = |address: Address, column: &str, id: &str| {
        Some(address.and(&format!("{column} = {}", number(id)?), Vec::new()))
    };
    let found = match *parts {
        [] => people("contacts").may(Kind::Contacts, "u"),
        ["entities"] => people("person_entities"),
        ["data"] => people("all_data").may(Kind::Data, "ud"),
        ["data", id] => one(people("all_data"), "_id", id)?.may(Kind::Data, "d"),
        ["photo"] => people("all_data").and("_id = photo_id", Vec::new()),
        ["display_photo"] => people("contacts").needs(Need::NoQuestion).file(File::Display),
        ["as_vcard"] => people("contacts").needs(Need::Card(String::new())).file(File::Card),
        ["raw_contacts"] => raws("all_raws").may(Kind::Raw, "iud"),
        ["raw_contacts", id] => one(raws("all_raws"), "_id", id)?.may(Kind::Raw, "d"),
        ["raw_contacts", id, "data"] => Address {
            owner: Some(number(id)?),
            ..one(people("all_data"), "raw_contact_id", id)?.may(Kind::Data, "iu")
        },
        ["raw_contacts", id, "entity"] => one(raws("entities"), "_id", id)?,
        ["raw_contact_entities"] => raws("entities"),
        ["status_updates"] => raws("status_updates").may(Kind::Status, "iud"),
        _ => return None,
    };
    Some(Address { is_profile: true, ..found })
}

fn of_contacts(parts: &[&str]) -> Option<Address> {
    let photo = |address: Address| address.and("_id = photo_id", Vec::new()).file(File::Photo);
    let display = |address: Address| address.needs(Need::NoQuestion).file(File::Display);
    // What stands behind a person.
    let more = |more: &str, condition: &dyn Fn(&str) -> String| {
        Some(match more {
            "data" => at("all_data", condition("contact_id"), Vec::new()),
            "entities" => {
                let order = "raw_contact_id";
                Address { order, ..at("person_entities", condition("contact_id"), Vec::new()) }
            }
            "photo" => photo(at("all_data", condition("contact_id"), Vec::new())),
            "display_photo" => display(at("contacts", condition("_id"), Vec::new())),
            _ => return None,
        })
    };
    let found = |text: &str| at("found_people", "", Vec::new()).by_name().needs(Need::Found(text.into()));
    Some(match *parts {
        [] => all("contacts").may(Kind::Contacts, "ud"),
        ["enterprise"] | ["filter" | "filter_enterprise"] => all("contacts"),
        ["filter" | "filter_enterprise", text] => found(text),
        ["starred"] => all("contacts").and("starred = 1", Vec::new()).by_name(),
        ["strequent"] => all("strequents").by_name(),
        ["strequent", "filter", text] => {
            let address = all("strequents").by_name();
            match search::people("words", text) {
                Some(people) => {
                    let sql = format!("_id IN (SELECT _id FROM people WHERE {})", people.sql);
                    address.and(&sql, people.values)
                }
                None => address,
            }
        }
        // Phones do not count any more who is called often.
        ["frequent"] => all("strequents").and("0", Vec::new()),
        ["delete_usage"] => all("contacts").needs(Need::NoQuestion).may(Kind::Usage, "d"),
        ["group", title] => {
            let sql = format!(
                "_id IN (SELECT r.contact_id FROM raw_contacts r JOIN data d ON d.raw_contact_id = r._id JOIN groups g ON \
                 g._id = d.data1 WHERE d.mimetype = '{MEMBER}' AND g.title = ? AND g.deleted = 0)"
            );
            all("contacts").and(&sql, vec![Value::from(title)]).by_name()
        }
        ["as_vcard" | "as_multi_vcard", keys] => {
            let keys = keys.to_owned();
            at("contacts", "", Vec::new()).needs(Need::Card(keys)).file(File::Card)
        }
        ["lookup", key] => at("contacts", by_key("_id", key)?, Vec::new()).may(Kind::Contacts, "ud"),
        ["lookup", key, id] if number(id).is_some() => {
            // The number is a hint. The key counts when it finds somebody else.
            let by_key = by_key("_id", key)?;
            at("contacts", by_key, Vec::new()).may(Kind::Contacts, "ud")
        }
        ["lookup", key, rest] | ["lookup", key, _, rest] => {
            by_key("_id", key)?;
            more(rest, &|column| by_key(column, key).unwrap_or_default())?
        }
        [id] => one("contacts", "_id", id)?.may(Kind::Contacts, "ud"),
        [id, "suggestions"] | [id, "suggestions", _] => {
            at("contacts", "", Vec::new()).needs(Need::Similar(number(id)?))
        }
        [id, rest] => {
            let id = number(id)?;
            more(rest, &|column| format!("{column} = {id}"))?
        }
        _ => return None,
    })
}

fn of_data(parts: &[&str]) -> Option<Address> {
    Some(match *parts {
        [] => all("all_data").may(Kind::Data, "iud"),
        ["usagefeedback", _] => all("all_data").needs(Need::NoQuestion).may(Kind::Usage, "u"),
        ["emails", "lookup" | "lookup_enterprise"] => data(&[EMAIL]).and("0", Vec::new()),
        ["emails", "lookup" | "lookup_enterprise", text] => emails_of(text),
        [kind, "filter" | "filter_enterprise"] => data(types(kind)?),
        [kind, "filter" | "filter_enterprise", text] => data_with(kind, text)?,
        [kind] if types(kind).is_some() => data(types(kind)?),
        [kind, id] => {
            types(kind)?;
            one("all_data", "_id", id)?.may(Kind::Data, "ud")
        }
        [id] => one("all_data", "_id", id)?.may(Kind::Data, "ud").file(File::Photo),
        _ => return None,
    })
}

pub(super) fn address(uri: &Uri) -> Option<Address> {
    let parts = uri.parts();
    let has = |name: &str| uri.parameters.iter().any(|(k, v)| k == name && v != "false" && v != "0");
    Some(match parts[..] {
        ["contacts", "strequent"] if has("strequent_phone_only") => {
            data(&CALLABLE).and("starred = 1", Vec::new())
        }
        ["contacts", ref rest @ ..] => of_contacts(rest)?,
        ["contacts_corp", id, "photo" | "display_photo"] => {
            // Nobody has a profile for work here.
            one("contacts", "_id", id)?.and("0", Vec::new()).needs(Need::NoQuestion).file(File::Display)
        }
        ["raw_contacts"] => all("all_raws").may(Kind::Raw, "iud"),
        ["raw_contacts", id] => one("all_raws", "_id", id)?.may(Kind::Raw, "ud"),
        ["raw_contacts", id, "data"] => Address {
            owner: Some(number(id)?),
            ..one("all_data", "raw_contact_id", id)?.may(Kind::Data, "iu")
        },
        ["raw_contacts", id, "entity"] => one("entities", "_id", id)?,
        ["raw_contacts", id, "display_photo"] => {
            one("all_raws", "_id", id)?.needs(Need::NoQuestion).file(File::Own(number(id)?))
        }
        ["raw_contact_entities"] => all("entities"),
        ["data", ref rest @ ..] => of_data(rest)?,
        ["data_enterprise", "phones"] => data(&[PHONE]),
        ["phone_lookup" | "phone_lookup_enterprise"] => at("phone_lookup", "0", Vec::new()),
        ["phone_lookup" | "phone_lookup_enterprise", text] if has("sip") => {
            at("sip_lookup", "data1 = ? COLLATE NOCASE", vec![Value::from(text)])
        }
        ["phone_lookup" | "phone_lookup_enterprise", text] => {
            at("phone_lookup", "", Vec::new()).needs(Need::Caller(text.into()))
        }
        ["groups"] => at("all_groups", "", Vec::new()).may(Kind::Groups, "iud"),
        ["groups", id] => one("all_groups", "_id", id)?.may(Kind::Groups, "ud"),
        ["groups_summary"] => at("counted_groups", "", Vec::new()),
        ["settings"] => at("all_settings", "", Vec::new()).may(Kind::Settings, "iud"),
        ["aggregation_exceptions"] => at("all_joins", "", Vec::new()).may(Kind::Joins, "u"),
        ["status_updates"] => all("status_updates").may(Kind::Status, "iud"),
        ["status_updates", id] => one("status_updates", "presence_data_id", id)?,
        ["syncstate"] | ["profile", "syncstate"] => {
            at("syncstate", "", Vec::new()).may(Kind::SyncState, "iud")
        }
        ["syncstate", id] | ["profile", "syncstate", id] => {
            one("syncstate", "_id", id)?.needs(Need::NoQuestion).may(Kind::SyncState, "ud")
        }
        ["profile", ref rest @ ..] => of_profile(rest)?,
        ["directories"] => {
            at("directories", "", Vec::new()).needs(Need::Directories).may(Kind::Directories, "u")
        }
        ["directories_enterprise"] => at("directories", "", Vec::new()).needs(Need::Directories),
        ["directories" | "directories_enterprise", id] => {
            one("directories", "_id", id)?.needs(Need::Directories)
        }
        ["search_suggest_query"] => all("suggestions").by_name(),
        ["search_suggest_query", text] => {
            let address = all("suggestions").by_name();
            match search::people("words", text) {
                Some(people) => {
                    let sql = format!("_id IN (SELECT _id FROM people WHERE {})", people.sql);
                    address.and(&sql, people.values)
                }
                None => address.and("0", Vec::new()),
            }
        }
        ["search_suggest_shortcut", key] => {
            at("suggestions", "suggest_shortcut_id = ?", vec![Value::from(key)])
        }
        ["complete_name"] => at("contacts", "0", Vec::new()).needs(Need::Name),
        ["provider_status"] => at("provider_status", "", Vec::new()),
        ["photo_dimensions"] => at("photo_dimensions", "", Vec::new()),
        ["display_photo", id] => {
            at("contacts", "", Vec::new()).needs(Need::NoQuestion).file(File::Stored(number(id)?))
        }
        ["deleted_contacts"] => at("deleted_contacts", "", Vec::new()),
        ["deleted_contacts", id] => one("deleted_contacts", "contact_id", id)?,
        _ => return None,
    })
}

/// The part of the address that says where a new row is.
pub(super) fn home(kind: Kind, address: &Address) -> &'static str {
    match kind {
        Kind::Raw if address.is_profile => "profile/raw_contacts",
        Kind::Raw => "raw_contacts",
        Kind::Data if address.is_profile => "profile/data",
        Kind::Data => "data",
        Kind::Groups => "groups",
        Kind::Settings => "settings",
        Kind::SyncState => "syncstate",
        Kind::Status => "status_updates",
        Kind::Contacts | Kind::Joins | Kind::Directories | Kind::Usage => "contacts",
    }
}

/// The type of what an address names. Rows of the table `data` have their own.
pub(super) fn mime(uri: &Uri) -> Option<&'static str> {
    Some(match uri.parts()[..] {
        ["contacts", "as_vcard" | "as_multi_vcard", _] | ["profile", "as_vcard"] => "text/x-vcard",
        ["contacts", .., "photo" | "display_photo"] | ["display_photo", _] => "image/jpeg",
        ["contacts", _, "data"]
        | ["contacts", "lookup", _, "data"]
        | ["contacts", "lookup", _, _, "data"] => "vnd.android.cursor.dir/data",
        ["contacts"] | ["contacts", "filter" | "strequent" | "frequent" | "starred" | "group", ..] => {
            "vnd.android.cursor.dir/contact"
        }
        ["contacts", "lookup", _] | ["contacts", "lookup", _, _] | ["contacts", _] | ["profile"] => {
            "vnd.android.cursor.item/contact"
        }
        ["raw_contacts"] | ["profile", "raw_contacts"] => "vnd.android.cursor.dir/raw_contact",
        ["raw_contacts", _] | ["profile", "raw_contacts", _] => "vnd.android.cursor.item/raw_contact",
        ["raw_contacts", _, "data"] | ["data"] => "vnd.android.cursor.dir/data",
        ["raw_contact_entities"] => "vnd.android.cursor.dir/raw_contact_entity",
        ["data", "phones"] | ["data", "phones", "filter", ..] => "vnd.android.cursor.dir/phone_v2",
        ["data", "emails"] | ["data", "emails", "filter" | "lookup", ..] => "vnd.android.cursor.dir/email_v2",
        ["data", "postals"] => "vnd.android.cursor.dir/postal-address_v2",
        ["data", "phones", _] => PHONE,
        ["data", "emails", _] => EMAIL,
        ["data", "postals", _] => POSTAL,
        ["phone_lookup", ..] => "vnd.android.cursor.dir/phone_lookup",
        ["groups"] => "vnd.android.cursor.dir/group",
        ["groups", _] => "vnd.android.cursor.item/group",
        ["aggregation_exceptions"] => "vnd.android.cursor.dir/aggregation_exception",
        ["settings"] => "vnd.android.cursor.dir/setting",
        ["status_updates"] => "vnd.android.cursor.dir/status-update",
        ["directories"] => "vnd.android.cursor.dir/contact_directories",
        ["directories", _] => "vnd.android.cursor.item/contact_directory",
        ["provider_status"] => "vnd.android.cursor.dir/provider_status",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(path: &str) -> Option<Address> {
        address(&Uri::parse(&format!("content://com.android.contacts/{path}")))
    }

    #[test]
    fn addresses_have_views() {
        let sql = |path: &str| of(path).unwrap().condition.sql;
        assert_eq!(
            (of("contacts").unwrap().view, sql("contacts").as_str()),
            ("contacts", "is_user_profile = 0")
        );
        assert_eq!(sql("contacts/7"), "_id = 7");
        assert_eq!(of("contacts/7/data").unwrap().view, "all_data");
        assert!(sql("contacts/lookup/0r7.0r9/3/data").contains("contact_id IN (SELECT contact_id FROM"));
        assert!(sql("contacts/lookup/0r7.0r9").contains("_id IN (7, 9)"));
        assert_eq!(of("data/phones").unwrap().condition.values, [Value::from(PHONE)]);
        assert_eq!(of("contacts/filter/ada").unwrap().need, Need::Found("ada".into()));
        assert!(of("contacts/x").is_none() && of("moon").is_none() && of("contacts/lookup/XXX").is_none());
        assert_eq!(of("contacts/1/display_photo").unwrap().need, Need::NoQuestion);
        assert!(of("profile/data").unwrap().is_profile);
    }

    #[test]
    fn addresses_say_what_is_allowed() {
        let may = |path: &str| {
            let a = of(path).unwrap();
            [a.may_insert(), a.may_update(), a.may_delete()]
        };
        assert_eq!(may("contacts"), [false, true, true]);
        assert_eq!(may("raw_contacts/1/data"), [true, true, false]);
        assert_eq!(may("deleted_contacts"), [false; 3]);
        assert_eq!(may("data/usagefeedback/1,2"), [false, true, false]);
        assert_eq!(may("profile/raw_contacts/1"), [false, false, true]);
    }

    #[test]
    fn keys_have_raw_contacts() {
        assert_eq!(of_key("0r7.12r9"), Some(vec![7, 9]));
        assert_eq!(of_key("nlookup"), Some(vec![0]));
        assert_eq!(of_key("0r7-2A4C"), Some(vec![0]));
        assert_eq!((of_key("XXX"), of_key("")), (None, None));
    }

    #[test]
    fn numbers_and_names_find_rows() {
        let address = of("data/phones/filter/030%201").unwrap();
        assert!(address.condition.sql.contains("called LIKE ?") && address.is_once);
        assert_eq!(address.condition.values.last(), Some(&Value::from("0301%")));
        assert!(of("data/phones/filter/ada").unwrap().condition.sql.contains("people"));
        assert_eq!(
            mime(&Uri::parse("content://com.android.contacts/contacts/lookup/0r1/1")).unwrap(),
            "vnd.android.cursor.item/contact"
        );
    }
}
