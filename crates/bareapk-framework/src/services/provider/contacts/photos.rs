//! Pictures of people: a small one in the row, and a large one in a file of the profile.

use bareapk_gfx::bitmap::Bitmap;
use bareapk_gfx::picture::{EncodeFormat, decode, encode, resize};
use bareapk_os::Fd;
use bareapk_os::abi::O_CLOEXEC;
use bareapk_sql::Value;
use bareapk_vm::{Env, Thrown};

use super::super::rows::{Row, set};
use super::super::{Query, Uri};
use super::address::{Address, File, Need};
use super::schema::PHOTO;
use super::{Contacts, Shared, vcard};
use crate::files;
use crate::natives::os::binder;

/// Pixels of the longer side.
const LARGE: u32 = 720;
const SMALL: u32 = 96;
const QUALITY: u8 = 95;

struct Picture {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
}

struct Made {
    small: Picture,
    /// None when the picture is not larger than the small one.
    large: Option<Picture>,
}

fn sized(whole: &Bitmap, limit: u32) -> Option<Picture> {
    let (width, height) = (whole.width(), whole.height());
    let longest = width.max(height);
    let fit = |side: u32| (u64::from(side) * u64::from(limit) / u64::from(longest.max(1))).max(1) as u32;
    let mut bytes = Vec::new();
    let (width, height) = if longest > limit { (fit(width), fit(height)) } else { (width, height) };
    let is_made = if longest > limit {
        encode(&resize(whole, width, height)?, EncodeFormat::Jpeg(QUALITY), &mut bytes)
    } else {
        encode(whole, EncodeFormat::Jpeg(QUALITY), &mut bytes)
    };
    is_made.then_some(Picture { bytes, width, height })
}

fn make(bytes: &[u8]) -> Option<Made> {
    let whole = decode(bytes)?;
    let large = if whole.width().max(whole.height()) > SMALL { Some(sized(&whole, LARGE)?) } else { None };
    Some(Made { small: sized(&whole, SMALL)?, large })
}

fn blob(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::Blob(bytes) if !bytes.is_empty() => Some(bytes.bytes().to_vec()),
        _ => None,
    }
}

impl Contacts {
    /// Makes the two pictures from the one in a row. False when it is none.
    pub(super) fn prepare_photo(&self, env: &Env, row: &mut Row) -> Result<bool, Thrown> {
        let Some(given) = row.iter().find(|(name, _)| name == "data15").map(|(_, value)| blob(value)) else {
            return Ok(true);
        };
        self.pending.lock().has_old_photos = true;
        let Some(bytes) = given else {
            set(row, "data14", Value::Null);
            set(row, "data15", Value::Null);
            return Ok(true);
        };
        let Some(made) = env.blocking(|| make(&bytes)) else { return Ok(false) };
        let large = match made.large {
            Some(large) => {
                let sides = [Value::Int(large.width.into()), Value::Int(large.height.into())];
                self.store.sql(env, "INSERT INTO photo_files (width, height) VALUES (?, ?)", &sides)?;
                let id = self.store.first(env, "SELECT max(_id) FROM photo_files", &[])?;
                let id = id.map_or(0, |row| row[0].to_int());
                let write = || {
                    std::fs::create_dir_all(&self.photos)?;
                    std::fs::write(self.photos.join(id.to_string()), &large.bytes)
                };
                if let Err(error) = env.blocking(write) {
                    let text = format!("cannot write a picture to {}: {error}", self.photos.display());
                    return Err(env.throw("java/lang/IllegalStateException", &text));
                }
                Value::Int(id)
            }
            None => Value::Null,
        };
        set(row, "data14", large);
        set(row, "data15", Value::Blob(made.small.bytes.into()));
        Ok(true)
    }

    /// Deletes the large pictures that no row has any more.
    pub(super) fn sweep_photos(&self, env: &Env) -> Result<(), Thrown> {
        let unused = format!(
            "SELECT _id FROM photo_files WHERE _id NOT IN (SELECT CAST(data14 AS INTEGER) FROM data WHERE mimetype = \
             '{PHOTO}' AND data14 IS NOT NULL)"
        );
        for row in self.store.sql(env, &unused, &[])? {
            // The file can be gone already.
            let file = self.photos.join(row[0].to_int().to_string());
            let _ = env.blocking(|| std::fs::remove_file(file));
            self.store.sql(env, "DELETE FROM photo_files WHERE _id = ?", &row)?;
        }
        Ok(())
    }

    /// The value of a column in the first row of an address.
    fn value(&self, env: &Env, address: &Address, column: &str, more: &str) -> Result<Option<Value>, Thrown> {
        let (condition, values) = address.condition.with(&Query::default());
        let sql = format!(
            "SELECT {column} FROM {}{condition} AND {column} IS NOT NULL{more} LIMIT 1",
            address.view
        );
        Ok(self.store.first(env, &sql, &values)?.map(|row| row[0].clone()))
    }

    /// The people behind keys as a file that other programs can read.
    pub(super) fn cards(&self, env: &Env, uri: &Uri, address: &Address) -> Result<String, Thrown> {
        const COLUMNS: [&str; 18] = [
            "contact_id",
            "display_name",
            "mimetype",
            "data1",
            "data2",
            "data3",
            "data4",
            "data5",
            "data6",
            "data7",
            "data8",
            "data9",
            "data10",
            "data14",
            "data15",
            "is_primary",
            "starred",
            "phonetic_name",
        ];
        let Need::Card(keys) = &address.need else { return Ok(String::new()) };
        let with_photo = !uri.parameters.iter().any(|(name, value)| name == "no_photo" && value != "false");
        let mut out = String::new();
        let mut add = |condition: &str| -> Result<(), Thrown> {
            let from = format!("all_data WHERE {condition} ORDER BY contact_id, raw_contact_id, _id");
            let rows = self.store.rows(env, &COLUMNS, &from, &[])?;
            for person in rows.chunk_by(|a, b| a[0] == b[0]) {
                out += &vcard::card(person, with_photo);
            }
            Ok(())
        };
        if address.is_profile {
            add("is_user_profile = 1")?;
            return Ok(out);
        }
        for key in keys.split(':') {
            let Some(raws) = super::address::of_key(key) else {
                return Err(env.throw_argument(&format!("Invalid lookup id: {key}")));
            };
            let raws = raws.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
            add(&format!("contact_id IN (SELECT contact_id FROM raw_contacts WHERE _id IN ({raws}))"))?;
        }
        Ok(out)
    }

    /// Opens what is behind an address to read it.
    pub(super) fn open_file(&self, env: &Env, uri: &Uri, address: &Address) -> Result<Fd, Thrown> {
        let missing = |text: String| env.throw("java/io/FileNotFoundException", &text);
        let bytes = match address.file {
            File::None => return Err(missing("Stream I/O not supported on this URI.".into())),
            File::Card => self.cards(env, uri, address)?.into_bytes(),
            File::Photo => {
                let photo = self.value(env, address, "data15", &format!(" AND mimetype = '{PHOTO}'"))?;
                photo.as_ref().and_then(blob).ok_or_else(|| missing(format!("No photo at {uri}")))?
            }
            File::Display | File::Own(_) | File::Stored(_) => {
                let id = match address.file {
                    File::Stored(id) => Some(id),
                    File::Own(raw) => {
                        let sql = format!(
                            "SELECT data14 FROM data WHERE raw_contact_id = ? AND mimetype = '{PHOTO}' AND data14 IS NOT \
                             NULL ORDER BY is_primary DESC, _id LIMIT 1"
                        );
                        self.store.first(env, &sql, &[Value::Int(raw)])?.map(|row| row[0].to_int())
                    }
                    _ => self.value(env, address, "photo_file_id", "")?.map(|id| id.to_int()),
                };
                let id = id.ok_or_else(|| missing(format!("No display photo at {uri}")))?;
                let file = self.photos.join(id.to_string());
                env.blocking(|| std::fs::read(file))
                    .map_err(|_| missing(format!("No display photo at {uri}")))?
            }
        };
        env.disk(|os| files::unnamed(os, &bytes)).map_err(|_| missing(format!("No room for {uri}")))
    }

    /// Makes a picture that somebody has written the one of a raw contact.
    fn put_photo(&self, env: &Env, raw: i64, bytes: Vec<u8>) -> Result<(), Thrown> {
        self.change(env, || {
            let sql = format!(
                "SELECT _id FROM data WHERE raw_contact_id = ? AND mimetype = '{PHOTO}' ORDER BY is_primary DESC, _id"
            );
            let old = self.store.first(env, &sql, &[Value::Int(raw)])?;
            let mut row: Row = vec![("data15".into(), Value::Blob(bytes.into()))];
            if !self.prepare_photo(env, &mut row)? {
                return Ok(());
            }
            match old {
                Some(old) => self.store.update(env, "data", old[0].to_int(), &row)?,
                None => {
                    row.push(("raw_contact_id".into(), Value::Int(raw)));
                    row.push(("mimetype".into(), Value::from(PHOTO)));
                    self.store.insert(env, "data", &row)?;
                }
            }
            self.touch(raw, false);
            Ok(())
        })
    }
}

impl Shared {
    /// Opens the large picture of a raw contact to write it. The provider takes it over when the writer has closed it.
    pub(super) fn write_photo(&self, env: &Env, raw: i64) -> Result<Fd, Thrown> {
        let failed = |text: String| env.throw("java/io/FileNotFoundException", &text);
        let os = env.vm().os().clone();
        let (from, to) = os.pipe2(O_CLOEXEC).map_err(|e| failed(format!("no pipe for a picture: {e:?}")))?;
        let (own, vm) = (self.0.clone(), env.vm().clone());
        let work = move || {
            let mut bytes = Vec::new();
            let mut part = vec![0; 64 << 10];
            let is_whole = loop {
                match os.read(from, &mut part) {
                    Ok(0) => break true,
                    Ok(count) => bytes.extend_from_slice(&part[..count]),
                    Err(_) => break false,
                }
            };
            // The number belongs to this thread alone.
            let _ = os.close(from);
            if is_whole
                && !bytes.is_empty()
                && let Ok(env) = binder::attach(&vm)
                && let Err(thrown) = own.put_photo(&env, raw, bytes)
            {
                let text = env.describe(env.catch(thrown));
                own.session.log_error("ContactsProvider", &text);
            }
        };
        if let Err(error) = std::thread::Builder::new().name("contact photo".into()).spawn(work) {
            return Err(failed(format!("no thread for a picture: {error}")));
        }
        Ok(to)
    }
}

#[cfg(test)]
mod tests {
    use bareapk_gfx::bitmap::ImageInfo;

    use super::*;

    #[test]
    fn makes_two_pictures() {
        let whole = Bitmap::new(ImageInfo::rgba(1000, 500)).unwrap();
        let mut file = Vec::new();
        assert!(encode(&whole, EncodeFormat::Png, &mut file));
        let made = make(&file).unwrap();
        let large = made.large.unwrap();
        assert_eq!((large.width, large.height, made.small.width, made.small.height), (720, 360, 96, 48));
        let small = make(&made.small.bytes).unwrap();
        assert!(small.large.is_none() && small.small.width == 96);
        assert!(make(b"no picture").is_none());
    }
}
