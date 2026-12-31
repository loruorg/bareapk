//! Answers that no table has: people who fit a text, callers, and the lists of people that apps offer.

use bareapk_apk::manifest::MetaData;
use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::super::rows::{Condition, Row, set, text_of};
use super::super::{Cell, Query, Uri, batch, encode, table};
use super::address::Address;
use super::schema::PHONE;
use super::{Contacts, names, parameter, search};
use crate::java;

/// The `<meta-data>` of a provider that offers a list of people, such as those of a company.
const META: &str = "android.content.ContactDirectory";
/// `Directory.DEFAULT` and `LOCAL_INVISIBLE` come before those of apps.
const FIRST_OF_APPS: i64 = 2;

/// Lets `fill` add something to the extras of a cursor.
pub(super) fn add_extras(
    env: &Env,
    cursor: Ref,
    fill: impl FnOnce(Ref) -> Result<(), Thrown>,
) -> Result<(), Thrown> {
    let old: Ref = env.call(cursor, "getExtras", "()Landroid/os/Bundle;", ())?;
    let extras = env.new_object("android/os/Bundle", "(Landroid/os/Bundle;)V", (old,))?;
    fill(extras)?;
    env.call(cursor, "setExtras", "(Landroid/os/Bundle;)V", (extras,))
}

/// A row with all parts of the name in the parameters of an address.
pub(super) fn whole_name(env: &Env, uri: &Uri, query: &Query) -> Result<Ref, Thrown> {
    const COLUMNS: [&str; 6] = ["data1", "data4", "data2", "data5", "data3", "data6"];
    let mut row = Row::new();
    for column in COLUMNS {
        if let Some(value) = parameter(uri, column) {
            set(&mut row, column, Value::from(value));
        }
    }
    names::complete(&mut row, &Row::new());
    let cells = COLUMNS.map(|c| (c, text_of(&row, c).map_or(Cell::Null, Cell::Text)));
    table(env, query, &COLUMNS, [cells.to_vec()])
}

impl Contacts {
    /// Puts the people that a text finds into the table `found`, with what shows the reason.
    pub(super) fn find(&self, env: &Env, text: &str, is_plain: bool) -> Result<(), Thrown> {
        const ROWS: usize = 100;
        self.store.sql(env, "DELETE FROM temp.found", &[])?;
        let Some(condition) = search::people("p.words", text) else { return Ok(()) };
        let sql = format!(
            "SELECT p._id, n.display_name, p.content FROM people p JOIN raw_contacts n ON n._id = p.name_raw_contact_id WHERE \
             p.is_profile = 0 AND ({})",
            condition.sql
        );
        let found = self.store.sql(env, &sql, &condition.values)?;
        for some in found.chunks(ROWS) {
            let marks = vec!["(?, ?)"; some.len()].join(", ");
            let values: Vec<Value> = some
                .iter()
                .flat_map(|row| {
                    let name = if row[1].is_null() { "".into() } else { row[1].to_text() };
                    let snippet = search::snippet(&name.text(), &row[2].to_text().text(), text, is_plain);
                    [row[0].clone(), snippet.into()]
                })
                .collect();
            self.store.sql(env, &format!("INSERT INTO temp.found VALUES {marks}"), &values)?;
        }
        Ok(())
    }

    /// The rows with a phone number. Those with the same digits come alone, if there are some.
    pub(super) fn callers(&self, env: &Env, number: &str) -> Result<Vec<i64>, Thrown> {
        let asked = search::digits(number);
        let (column, value) = search::tail(&asked).map_or(("digits", asked.as_str()), |tail| ("tail", tail));
        let sql = format!("SELECT _id, digits, data4 FROM data WHERE mimetype = '{PHONE}' AND {column} = ?");
        let rows = self.store.sql(env, &sql, &[Value::from(value)])?;
        let of = |row: &Vec<Value>, at: usize| {
            if row[at].is_null() { String::new() } else { search::digits(&row[at].to_text().text()) }
        };
        let numbers = |fits: &dyn Fn(&Vec<Value>) -> bool| -> Vec<i64> {
            rows.iter().filter(|row| fits(row)).map(|row| row[0].to_int()).collect()
        };
        let same = numbers(&|row| of(row, 1) == asked || of(row, 2) == asked);
        if same.is_empty() && !asked.is_empty() {
            Ok(numbers(&|row| search::is_same(&of(row, 1), &asked)))
        } else {
            Ok(same)
        }
    }

    /// Adds the letters of a list, and how many rows are below each, to the extras of a cursor.
    pub(super) fn add_sections(
        &self,
        env: &Env,
        address: &Address,
        condition: &Condition,
        query: &Query,
        cursor: Ref,
    ) -> Result<(), Thrown> {
        let by_family =
            query.order.as_deref().is_some_and(|o| o.contains("sort_key_alt") || o.contains("name_alt"));
        let (label, key) =
            if by_family { ("phonebook_label_alt", "sort_key_alt") } else { ("phonebook_label", "sort_key") };
        let (condition, values) = condition.with(query);
        let sql = format!(
            "SELECT {label}, count(*) FROM {}{condition} GROUP BY {label} ORDER BY min({key} COLLATE LOCALIZED) COLLATE \
             LOCALIZED",
            address.view
        );
        let rows = self.store.sql(env, &sql, &values)?;
        let titles: Vec<String> = rows.iter().map(|row| row[0].to_text().text().into_owned()).collect();
        let counts: Vec<i32> = rows.iter().map(|row| row[1].to_int() as i32).collect();
        add_extras(env, cursor, |extras| {
            let key =
                |more: &str| env.new_string(&format!("android.provider.extra.ADDRESS_BOOK_INDEX_{more}"));
            let titles = env.new_string_array(&titles)?;
            let types = "(Ljava/lang/String;[Ljava/lang/String;)V";
            env.call::<()>(extras, "putStringArray", types, (key("TITLES")?, titles))?;
            let counts = env.new_array_from::<i32>(&counts)?;
            env.call(extras, "putIntArray", "(Ljava/lang/String;[I)V", (key("COUNTS")?, counts))
        })
    }

    /// Notes the lists of people that the apps of the device offer now.
    pub(super) fn look_for_directories(&self, env: &Env) -> Result<(), Thrown> {
        const COLUMNS: [&str; 7] = [
            "accountName",
            "accountType",
            "displayName",
            "typeResourceId",
            "exportSupport",
            "shortcutSupport",
            "photoSupport",
        ];
        let mut now = Vec::new();
        for app in self.session.packages() {
            for provider in &app.manifest.providers {
                let is_true = |m: &MetaData| m.value.data != 0 || m.text.as_deref() == Some("true");
                let offers = provider.meta_data.iter().any(|m| m.name == META && is_true(m));
                let Some(authority) = provider.authorities.first().filter(|_| offers) else { continue };
                let names = env.new_string_array(&COLUMNS)?;
                let cursor =
                    ask(env, &format!("content://{authority}/directories"), names, &Query::default())?;
                if cursor.is_null() {
                    continue;
                }
                while env.call::<bool>(cursor, "moveToNext", "()Z", ())? {
                    let mut row = vec![app.package().to_owned(), authority.clone()];
                    for at in 0..COLUMNS.len() as i32 {
                        let text: Ref = env.call(cursor, "getString", "(I)Ljava/lang/String;", (at,))?;
                        row.push(java::string(env, text)?.unwrap_or_default());
                    }
                    now.push(row);
                }
                env.call::<()>(cursor, "close", "()V", ())?;
            }
        }
        let old =
            "SELECT _id, packageName, authority, accountName, accountType FROM directories WHERE _id >= ?";
        let old = self.store.sql(env, old, &[Value::Int(FIRST_OF_APPS)])?;
        let is = |old: &[Value], new: &[String]| {
            old[1..].iter().zip(new).all(|(old, new)| *old.to_text().text() == **new)
        };
        for gone in old.iter().filter(|old| !now.iter().any(|new| is(old, new))) {
            self.store.sql(env, "DELETE FROM directories WHERE _id = ?", &gone[..1])?;
        }
        for new in now.iter().filter(|new| !old.iter().any(|old| is(old, new))) {
            let values: Vec<Value> = new.iter().map(|text| Value::from(text.as_str())).collect();
            let sql = "INSERT INTO directories (packageName, authority, accountName, accountType, displayName, \
                       typeResourceId, exportSupport, shortcutSupport, photoSupport) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)";
            self.store.sql(env, sql, &values)?;
        }
        Ok(())
    }

    /// Asks the app that offers a list of people. Other numbers stand for lists that nobody has here.
    pub(super) fn ask_directory(
        &self,
        env: &Env,
        uri: &Uri,
        address: &Address,
        directory: i64,
        query: &Query,
    ) -> Result<Ref, Thrown> {
        let sql = "SELECT authority, accountName, accountType FROM directories WHERE _id = ? AND _id >= ?";
        let known = self.store.first(env, sql, &[Value::Int(directory), Value::Int(FIRST_OF_APPS)])?;
        let Some(known) = known else {
            let nobody = Condition::new("0", Vec::new());
            return self.store.select(env, address.view, &nobody, query, "", None);
        };
        let of = |at: usize| known[at].to_text().text().into_owned();
        let path: Vec<String> = uri.path.iter().map(|part| encode(part)).collect();
        let (name, kind) = (of(1), of(2));
        let own = [
            ("account_name", name.as_str()),
            ("account_type", kind.as_str()),
            ("callerPackage", self.session.app.package()),
        ];
        let is_own = |name: &str| name == "directory" || own.iter().any(|(own, _)| *own == name);
        let given = uri.parameters.iter().map(|(k, v)| (k.as_str(), v.as_str())).filter(|(k, _)| !is_own(k));
        let parameters: Vec<String> =
            given.chain(own).map(|(key, value)| format!("{}={}", encode(key), encode(value))).collect();
        let text = format!("content://{}/{}?{}", of(0), path.join("/"), parameters.join("&"));
        let names = match &query.columns {
            Some(columns) => env.new_string_array(columns)?,
            None => Ref::NULL,
        };
        ask(env, &text, names, query)
    }
}

/// Asks another provider with the `ContentResolver` of the app.
fn ask(env: &Env, address: &str, columns: Ref, query: &Query) -> Result<Ref, Thrown> {
    let resolver = batch::resolver(env)?;
    if resolver.is_null() {
        return Ok(Ref::NULL);
    }
    let selection = java::text(env, query.selection.as_deref())?;
    let arguments = match &query.arguments[..] {
        [] => Ref::NULL,
        some => env.new_string_array(some)?,
    };
    let order = java::text(env, query.order.as_deref())?;
    let types = "(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)\
                 Landroid/database/Cursor;";
    env.call(resolver, "query", types, (Uri::object(env, address)?, columns, selection, arguments, order))
}
