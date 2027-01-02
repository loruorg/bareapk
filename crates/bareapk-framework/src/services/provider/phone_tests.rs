//! The lists of the phone in all four providers, from one start of an app to the next.

use std::sync::Arc;

use bareapk_sql::Value;
use bareapk_vm::Env;
use parking_lot::Mutex;
use serde_json::{Value as Json, json};

use super::given::List as _;
use super::rows::Store;
use super::{List, calendar, contacts, messages, phone_changed, single};
use crate::session::{Session, session};

/// The rows of a question, each as one text.
fn ask(env: &Env, store: &Store, sql: &str) -> Vec<String> {
    let rows =
        store.sql(env, sql, &[]).unwrap_or_else(|thrown| panic!("{}", env.describe(env.catch(thrown))));
    let text = |value: &Value| if value.is_null() { "-".into() } else { value.to_text().text().into_owned() };
    rows.iter().map(|row| row.iter().map(text).collect::<Vec<_>>().join(" ")).collect()
}

/// What the files of the four providers say at a new start.
#[derive(Debug, PartialEq)]
struct Seen {
    people: Vec<String>,
    messages: Vec<String>,
    calls: Vec<String>,
    events: Vec<String>,
}

fn start(env: &Env, session: &Arc<Session>, more: [&str; 4]) -> Seen {
    let ask = |store: &Store, sql: &str, more: &str| {
        if !more.is_empty() {
            ask(env, store, more);
        }
        ask(env, store, sql)
    };
    let opened = || -> Result<Seen, bareapk_vm::Thrown> {
        let [own_people, own_messages, own_calls, own_events] = more;
        let people = contacts::open(env, session)?;
        let messages = messages::open(env, session.clone())?;
        let calls = single::open_calls(env, session)?;
        let events = calendar::open(env, session)?;
        let seen = Seen {
            people: ask(people.store(), "SELECT _id, display_name FROM contacts ORDER BY _id", own_people),
            messages: ask(
                messages.store(),
                "SELECT s._id, body, (SELECT count(*) FROM thread) FROM sms s ORDER BY s._id",
                own_messages,
            ),
            calls: ask(calls.store(), "SELECT _id, number, name FROM calls ORDER BY _id", own_calls),
            events: ask(events.store(), "SELECT _id, title FROM all_events ORDER BY _id", own_events),
        };
        // The last one to use a file writes it out.
        env.blocking(|| drop((people, messages, calls, events)));
        Ok(seen)
    };
    opened().unwrap_or_else(|thrown| panic!("{}", env.describe(env.catch(thrown))))
}

fn change(env: &Env, json: &Json) {
    let change = session(env).device.change_phone(json).unwrap();
    for (name, list) in [
        ("contacts", List::Contacts),
        ("messages", List::Messages),
        ("calls", List::Calls),
        ("calendar", List::Calendar),
    ] {
        if change.has(name) {
            let told = phone_changed(env, list);
            told.unwrap_or_else(|thrown| panic!("{name}: {}", env.describe(env.catch(thrown))));
        }
    }
}

fn lists(number: &str, names: &[&str]) -> Json {
    let all = |make: &dyn Fn(&str, usize) -> Json| {
        names.iter().enumerate().map(|(n, name)| make(name, n)).collect::<Json>()
    };
    json!({
        "contacts": all(&|name, _| json!({ "name": name, "numbers": [number] })),
        "messages": all(&|name, n| json!({ "number": name, "text": format!("from {name}"), "at": 1000 * (n + 1) })),
        "calls": all(&|name, n| json!({ "number": format!("{number}{n}"), "at": 1000 + name.len(), "kind": "missed" })),
        "calendar": all(&|name, n| json!({ "title": name, "starts_at": n, "ends_at": n + 1 })),
    })
}

/// Tests share the folder of the profile.
static ONE: Mutex<()> = Mutex::new(());

/// Makes the folder of the profile, without files of the four providers.
fn clear(session: &Session) {
    let profile = &session.options.profile;
    std::fs::create_dir_all(profile).unwrap();
    for file in [contacts::FILE, calendar::FILE, "messages.db", "calls.db"] {
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(profile.join(format!("{file}{end}")));
        }
    }
}

#[test]
fn rows_of_the_phone_stand_beside_others() {
    let _one = ONE.lock();
    let Some(env) = crate::tests::runtime() else { return };
    let (env, session) = (&*env, session(&env));
    clear(&session);
    let nothing = || [""; 4];
    let all = |people: &[&str], messages: &[&str], calls: &[&str], events: &[&str]| {
        let [people, messages, calls, events] =
            [people, messages, calls, events].map(|list| list.iter().map(|s| (*s).to_owned()).collect());
        Seen { people, messages, calls, events }
    };

    // Without lists nothing is there, and the files have no table for them.
    assert_eq!(start(env, &session, nothing()), all(&[], &[], &[], &[]));
    let base = contacts::open(env, &session).unwrap_or_else(|_| panic!("no people"));
    assert_eq!(ask(env, base.store(), "SELECT name FROM sqlite_master WHERE name = 'given'"), [""; 0]);
    env.blocking(|| drop(base));

    change(env, &lists("+1555555010", &["Ada", "Bob", "Bob"]));
    let first = all(
        &["1 Ada", "2 Bob", "3 Bob"],
        &["1 from Ada 2", "2 from Bob 2", "3 from Bob 2"],
        &["1 +15555550100 -", "2 +15555550101 -", "3 +15555550102 -"],
        &["1 Ada", "2 Bob", "3 Bob"],
    );
    assert_eq!(start(env, &session, nothing()), first);
    // An app adds rows, and deletes one of the phone.
    let own = [
        "INSERT INTO raw_contacts (contact_id, display_name) VALUES (NULL, 'own')",
        "INSERT INTO sms (thread_id, body) VALUES (1, 'own')",
        "INSERT INTO calls (number, date) VALUES ('own', 1)",
        "INSERT INTO events (calendar_id, title) VALUES (1, 'own')",
    ];
    start(env, &session, own);
    start(
        env,
        &session,
        [
            "",
            "DELETE FROM sms WHERE _id = 1",
            "DELETE FROM calls WHERE _id = 1",
            "DELETE FROM events WHERE _id = 1",
        ],
    );
    let second = all(
        &["1 Ada", "2 Bob", "3 Bob"],
        &["2 from Bob 2", "3 from Bob 2", "4 own 2"],
        &["2 +15555550101 -", "3 +15555550102 -", "4 own -"],
        &["2 Bob", "3 Bob", "4 own"],
    );
    assert_eq!(start(env, &session, nothing()), second);

    // One of two equal entries goes, and a new one comes. The others keep their numbers.
    change(env, &lists("+1555555010", &["Ada", "Bob", "Cleo"]));
    let third = all(
        &["1 Ada", "2 Bob", "4 Cleo"],
        &["2 from Bob 3", "4 own 3", "5 from Cleo 3"],
        &["2 +15555550101 -", "4 own -", "5 +15555550102 -"],
        &["2 Bob", "4 own", "5 Cleo"],
    );
    assert_eq!(start(env, &session, nothing()), third);

    let none = json!({ "contacts": null, "messages": [], "calls": null, "calendar": [] });
    change(env, &none);
    assert_eq!(start(env, &session, nothing()), all(&[], &["4 own 1"], &["4 own -"], &["4 own"]));

    // A conversation stays the same one when all its messages are others.
    let conversation = |text: &str| {
        change(env, &json!({ "messages": [{ "number": "+15555550101", "text": text, "at": 5 }] }));
        let messages = messages::messages(env).unwrap_or_else(|_| panic!("no messages"));
        ask(env, messages.store(), "SELECT thread_id FROM sms WHERE address = '+15555550101'")
    };
    assert_eq!(conversation("one"), conversation("two"));
    clear(&session);
}

/// A long list must not hold up the first question of an app.
#[test]
#[ignore = "only its time says something"]
fn long_lists_are_quick() {
    let _one = ONE.lock();
    let Some(env) = crate::tests::runtime() else { return };
    clear(&session(&env));
    let numbers: Vec<String> = (0..1000).map(|n| format!("+1555555{n:04}")).collect();
    let all = |make: &dyn Fn(&str, usize) -> Json| {
        numbers.iter().enumerate().map(|(n, number)| make(number, n)).collect::<Json>()
    };
    for (name, list) in [
        (
            "contacts",
            all(
                &|number, n| json!({ "name": format!("Person {n}"), "numbers": [number], "emails": ["a@b"] }),
            ),
        ),
        ("messages", all(&|number, n| json!({ "number": number, "text": "hello", "at": n }))),
        ("calls", all(&|number, n| json!({ "number": number, "at": n, "kind": "missed" }))),
        ("calendar", all(&|_, n| json!({ "title": "Lunch", "starts_at": n, "ends_at": n }))),
    ] {
        for (list, what) in [(list, "come"), (Json::Null, "go")] {
            let begun = std::time::Instant::now();
            change(&env, &json!({ name: list }));
            eprintln!("1000 {name} {what} in {:?}", begun.elapsed());
        }
    }
    clear(&session(&env));
}
