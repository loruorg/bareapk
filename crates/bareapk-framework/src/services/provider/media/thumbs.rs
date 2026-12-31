//! The tables of small pictures. The system makes such pictures when an app asks for them, so only the rows are here that apps
//! add themselves.

use bareapk_os::abi::AT_FDCWD;
use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::super::rows::{Row, text_of};
use super::super::{Query, Uri};
use super::Media;

/// The table for pictures and films.
pub(super) const TABLE: &str = "thumbnails";

const COLUMNS: [&str; 6] = ["_data", "image_id", "video_id", "kind", "width", "height"];

fn known(values: &Row) -> impl Iterator<Item = &(String, Value)> {
    values.iter().filter(|(name, _)| COLUMNS.contains(&name.as_str()))
}

impl Media {
    /// The values with the path as the table has it. None when the file is not in the storage.
    fn with_path(&self, env: &Env, values: &Row) -> Result<Option<Row>, Thrown> {
        let mut out: Row = known(values).cloned().collect();
        if let Some(path) = text_of(&out, "_data") {
            let Some(path) = self.path_in(env, &path)? else { return Ok(None) };
            super::super::rows::set(&mut out, "_data", Value::from(path.as_str()));
        }
        Ok(Some(out))
    }

    pub(super) fn add_thumbnail(&self, env: &Env, uri: &Uri, values: &Row) -> Result<Ref, Thrown> {
        let Some(mut row) = self.with_path(env, values)? else { return Ok(Ref::NULL) };
        let owner = if uri.parts().get(1) == Some(&"video") { "video_id" } else { "image_id" };
        if !row.iter().any(|(name, _)| name == owner) {
            row.push((owner.to_owned(), Value::Int(0)));
        }
        let names: Vec<&str> = row.iter().map(|(name, _)| name.as_str()).collect();
        let marks = vec!["?"; names.len()].join(", ");
        let sql = format!("INSERT INTO {TABLE} ({}) VALUES ({marks})", names.join(", "));
        let values: Vec<Value> = row.iter().map(|(_, value)| value.clone()).collect();
        self.sql(env, &sql, &values)?;
        let id = self.sql(env, &format!("SELECT max(_id) FROM {TABLE}"), &[])?[0][0].to_int();
        let base = uri.text.split('?').next().unwrap_or_default();
        Uri::object(env, &format!("{base}/{id}"))
    }

    /// The numbers of the rows that an address and a selection name, with their files.
    fn thumbnails(
        &self,
        env: &Env,
        uri: &Uri,
        id: Option<i64>,
        query: &Query,
    ) -> Result<Vec<(i64, String)>, Thrown> {
        let (condition, arguments) = self.condition(uri, TABLE, id, query);
        let rows = self.sql(env, &format!("SELECT _id, _data FROM {TABLE}{condition}"), &arguments)?;
        Ok(rows.iter().map(|row| (row[0].to_int(), row[1].to_text().text().into_owned())).collect())
    }

    pub(super) fn change_thumbnails(
        &self,
        env: &Env,
        uri: &Uri,
        id: Option<i64>,
        values: &Row,
        query: &Query,
    ) -> Result<i32, Thrown> {
        let Some(row) = self.with_path(env, values)?.filter(|row| !row.is_empty()) else { return Ok(0) };
        let chosen = self.thumbnails(env, uri, id, query)?;
        let names: Vec<String> = row.iter().map(|(name, _)| format!("{name} = ?")).collect();
        let sql = format!("UPDATE {TABLE} SET {} WHERE _id = ?", names.join(", "));
        for (id, _) in &chosen {
            let values: Vec<Value> =
                row.iter().map(|(_, value)| value.clone()).chain([Value::Int(*id)]).collect();
            self.sql(env, &sql, &values)?;
        }
        Ok(chosen.len() as i32)
    }

    fn erase_thumbnail(&self, env: &Env, id: i64, path: &str) -> Result<(), Thrown> {
        // The file can be gone already.
        let _ = env.disk(|os| os.unlinkat(AT_FDCWD, path.as_bytes(), 0));
        self.sql(env, &format!("DELETE FROM {TABLE} WHERE _id = ?"), &[Value::Int(id)]).map(drop)
    }

    pub(super) fn erase_thumbnails(
        &self,
        env: &Env,
        uri: &Uri,
        id: Option<i64>,
        query: &Query,
    ) -> Result<i32, Thrown> {
        let chosen = self.thumbnails(env, uri, id, query)?;
        chosen.iter().try_for_each(|(id, path)| self.erase_thumbnail(env, *id, path))?;
        Ok(chosen.len() as i32)
    }

    /// Removes those of a picture or film that is no longer there as one.
    pub(super) fn erase_thumbnails_of(&self, env: &Env, file: i64) -> Result<(), Thrown> {
        let sql = format!("SELECT _id, _data FROM {TABLE} WHERE image_id = ?1 OR video_id = ?1");
        for row in self.sql(env, &sql, &[Value::Int(file)])? {
            self.erase_thumbnail(env, row[0].to_int(), &row[1].to_text().text())?;
        }
        Ok(())
    }
}
