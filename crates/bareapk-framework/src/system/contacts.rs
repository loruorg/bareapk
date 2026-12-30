//! The people that the device knows. A person adds, changes and deletes them here, and picks one for an app.

use std::sync::Arc;

use bareapk_vm::{Env, Ref, Thrown};

use super::form::{self, delete, insert, rows};
use super::ui;
use crate::java;
use crate::services::provider::{Uri, grant};

const HOME: &str = "content://com.android.contacts";
const NAME: &str = "vnd.android.cursor.item/name";
const PHONE: &str = "vnd.android.cursor.item/phone_v2";
const EMAIL: &str = "vnd.android.cursor.item/email_v2";

#[derive(Clone, Debug, Default, PartialEq)]
struct Person {
    /// Numbers of the contact and of the raw contact behind it. They are 0 for a new one.
    id: i64,
    raw: i64,
    key: String,
    name: String,
    phone: String,
    email: String,
    /// Numbers of the rows with the phone and the mail address.
    rows: [i64; 2],
}

/// What a screen was opened for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Wish {
    Look,
    PickPerson,
    PickPhone,
    PickEmail,
    /// Add a person for the app.
    New,
}

fn wish(action: &str, about: &str) -> Wish {
    match action.rsplit('.').next().unwrap_or_default() {
        "INSERT" | "INSERT_OR_EDIT" | "SHOW_OR_CREATE_CONTACT" => Wish::New,
        "PICK" | "GET_CONTENT" if about.contains("phone") => Wish::PickPhone,
        "PICK" | "GET_CONTENT" if about.contains("email") => Wish::PickEmail,
        "PICK" | "GET_CONTENT" => Wish::PickPerson,
        _ => Wish::Look,
    }
}

/// If an intent with this type or address is about people.
pub(super) fn is_about(about: &str) -> bool {
    const TYPES: [&str; 6] = ["contact", "person", "phone", "phone_v2", "email_v2", "raw_contact"];
    let kind = about.strip_prefix("vnd.android.cursor.").and_then(|rest| rest.split_once('/'));
    kind.is_some_and(|(_, kind)| TYPES.contains(&kind))
        || about.starts_with(HOME)
        || about.starts_with("content://contacts")
}

fn people(env: &Env) -> Result<Vec<Person>, Thrown> {
    let number = |text: &str| text.parse().unwrap_or(0);
    let columns = ["_id", "name_raw_contact_id", "lookup", "display_name"];
    let order = Some("display_name COLLATE NOCASE");
    let mut all: Vec<Person> = Vec::new();
    for row in rows(env, &format!("{HOME}/contacts"), &columns, None, order)? {
        let [id, raw, key, name] = &row[..] else { continue };
        let (key, name) = (key.clone(), name.clone());
        all.push(Person { id: number(id), raw: number(raw), key, name, ..Person::default() });
    }
    let columns = ["_id", "contact_id", "mimetype", "data1"];
    let wanted = Some(format!("mimetype IN ('{PHONE}', '{EMAIL}')"));
    for row in rows(env, &format!("{HOME}/data"), &columns, wanted, Some("_id"))? {
        let [id, contact, kind, value] = &row[..] else { continue };
        let Some(person) = all.iter_mut().find(|p| p.id == number(contact)) else { continue };
        let at = usize::from(kind == EMAIL);
        // The first one of each kind is shown.
        if person.rows[at] == 0 {
            person.rows[at] = number(id);
            if at == 0 { person.phone = value.clone() } else { person.email = value.clone() }
        }
    }
    Ok(all)
}

fn save(env: &Env, old: &Person, new: &Person) -> Result<i64, Thrown> {
    let raw = match old.raw {
        0 => insert(env, &format!("{HOME}/raw_contacts"), &[("starred", 'i', "0".into())])?.unwrap_or(0),
        raw => raw,
    };
    let kinds =
        [(NAME, &old.name, &new.name), (PHONE, &old.phone, &new.phone), (EMAIL, &old.email, &new.email)];
    for (kind, before, value) in kinds {
        if before == value {
            continue;
        }
        let own = match kind {
            PHONE => format!("_id = {}", old.rows[0]),
            EMAIL => format!("_id = {}", old.rows[1]),
            _ => format!("raw_contact_id = {raw} AND mimetype = '{kind}'"),
        };
        delete(env, &format!("{HOME}/data"), Some(own))?;
        if !value.is_empty() {
            let mut values = vec![
                ("raw_contact_id", 'l', raw.to_string()),
                ("mimetype", 's', kind.into()),
                ("data1", 's', value.clone()),
            ];
            if kind == PHONE {
                // `Phone.TYPE_MOBILE`.
                values.push(("data2", 'i', "2".into()));
            }
            insert(env, &format!("{HOME}/data"), &values)?;
        }
    }
    Ok(raw)
}

/// Gives the app what it asked for. It may read this one without the permission for all.
fn give(env: &Env, activity: Ref, address: &str) -> Result<(), Thrown> {
    grant(env, address);
    let intent = env.new_object("android/content/Intent", "()V", ())?;
    let types = "(Landroid/net/Uri;)Landroid/content/Intent;";
    env.call::<Ref>(intent, "setData", types, (Uri::object(env, address)?,))?;
    // `Intent.FLAG_GRANT_READ_URI_PERMISSION`.
    env.call::<Ref>(intent, "addFlags", "(I)Landroid/content/Intent;", (1,))?;
    ui::finish(env, activity, intent)
}

fn address_of(person: &Person) -> String {
    format!("{HOME}/contacts/lookup/{}/{}", person.key, person.id)
}

fn show_all(env: &Env, activity: Ref, wish: Wish) -> Result<(), Thrown> {
    ui::set_title(env, activity, if wish == Wish::Look { "Contacts" } else { "Choose a contact" })?;
    let mut all = people(env)?;
    match wish {
        Wish::PickPhone => all.retain(|p| !p.phone.is_empty()),
        Wish::PickEmail => all.retain(|p| !p.email.is_empty()),
        _ => {}
    }
    let content = ui::column(env, activity)?;
    let screen = env.global(activity);
    let add = move |env: &Env| edit(env, screen.get(env), Person::default(), wish);
    ui::add(env, content, ui::button(env, activity, "Add contact", add)?)?;
    if all.is_empty() {
        ui::add(env, content, ui::paragraph(env, activity, "No contacts yet.")?)?;
    }
    let lines: Vec<String> = all
        .iter()
        .map(|p| {
            let more = if wish == Wish::PickEmail { &p.email } else { &p.phone };
            [p.name.as_str(), more.as_str()].join("\n").trim().to_owned()
        })
        .collect();
    let screen = env.global(activity);
    let list = ui::list(env, activity, move |env, at| {
        let Some(person) = all.get(at) else { return Ok(()) };
        let activity = screen.get(env);
        match wish {
            Wish::PickPerson => give(env, activity, &address_of(person)),
            Wish::PickPhone => give(env, activity, &format!("{HOME}/data/{}", person.rows[0])),
            Wish::PickEmail => give(env, activity, &format!("{HOME}/data/{}", person.rows[1])),
            Wish::Look | Wish::New => edit(env, activity, person.clone(), wish),
        }
    })?;
    ui::fill(env, activity, list, &lines)?;
    ui::add(env, content, list)?;
    ui::show(env, activity, content)
}

/// The form for a new or a known person.
fn edit(env: &Env, activity: Ref, person: Person, wish: Wish) -> Result<(), Thrown> {
    ui::set_title(env, activity, if person.raw == 0 { "New contact" } else { "Edit contact" })?;
    let (scroll, content) = form::page(env, activity)?;
    let name = form::field(env, activity, content, ("Name", &person.name, form::NAME))?;
    let phone = form::field(env, activity, content, ("Phone", &person.phone, form::PHONE))?;
    let email = form::field(env, activity, content, ("Email", &person.email, form::EMAIL))?;
    let screen = Arc::new(env.global(activity));
    // What an app proposes for a new person is not stored yet.
    let old = if person.raw == 0 { Person::default() } else { person.clone() };
    let own = screen.clone();
    let keep = move |env: &Env| {
        let new = Person {
            name: form::value(env, &name)?,
            phone: form::value(env, &phone)?,
            email: form::value(env, &email)?,
            ..Person::default()
        };
        let activity = own.get(env);
        // A person without anything is none. For a known one this must be said with `Delete`.
        if [&new.name, &new.phone, &new.email].iter().all(|t| t.is_empty()) {
            return Ok(());
        }
        let raw = save(env, &old, &new)?;
        if wish == Wish::New {
            let made = people(env)?.into_iter().find(|p| p.raw == raw).unwrap_or_default();
            return give(env, activity, &address_of(&made));
        }
        show_all(env, activity, wish)
    };
    ui::add(env, content, ui::button(env, activity, "Save", keep)?)?;
    if person.raw != 0 {
        let own = screen.clone();
        let remove = move |env: &Env| {
            delete(env, &format!("{HOME}/raw_contacts/{}", person.raw), None)?;
            show_all(env, own.get(env), wish)
        };
        ui::add(env, content, ui::button(env, activity, "Delete", remove)?)?;
    }
    let cancel = move |env: &Env| match wish {
        Wish::New => ui::finish(env, screen.get(env), Ref::NULL),
        _ => show_all(env, screen.get(env), wish),
    };
    ui::add(env, content, ui::button(env, activity, "Cancel", cancel)?)?;
    ui::show(env, activity, scroll)
}

pub(super) fn open(env: &Env, activity: Ref) -> Result<(), Thrown> {
    let intent = ui::intent(env, activity)?;
    let action = java::text_field(env, intent, "mAction")?.unwrap_or_default();
    let kind = java::text_field(env, intent, "mType")?;
    let address = java::string(env, env.field(intent, "mData")?)?;
    let wish = wish(&action, &format!("{} {}", kind.unwrap_or_default(), address.unwrap_or_default()));
    if wish != Wish::New {
        return show_all(env, activity, wish);
    }
    // `ContactsContract.Intents.Insert`.
    let extra = |name: &str| Ok::<_, Thrown>(ui::text_extra(env, intent, name)?.unwrap_or_default());
    let person =
        Person { name: extra("name")?, phone: extra("phone")?, email: extra("email")?, ..Person::default() };
    edit(env, activity, person, Wish::New)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intents_say_what_they_want() {
        let pick = "android.intent.action.PICK";
        assert_eq!(wish(pick, "vnd.android.cursor.dir/phone_v2"), Wish::PickPhone);
        assert_eq!(wish(pick, " content://com.android.contacts/data/emails"), Wish::PickEmail);
        assert_eq!(wish(pick, " content://com.android.contacts/contacts"), Wish::PickPerson);
        assert_eq!(wish("android.intent.action.INSERT", "vnd.android.cursor.dir/contact"), Wish::New);
        assert_eq!(wish("android.intent.action.MAIN", ""), Wish::Look);
        assert!(
            is_about("vnd.android.cursor.dir/contact")
                && is_about("content://com.android.contacts/contacts/1")
        );
        assert!(!is_about("vnd.android.cursor.dir/event") && !is_about("content://media/external/images"));
    }
}
