//! Playlists. Each is a file `NAME.m3u` in the storage, and its lines are the songs. The table of the members follows the file,
//! so a playlist outlives its app, and other programs can read it.

use bareapk_sql::Value;
use bareapk_vm::{Env, Ref, Thrown};

use super::super::rows::{Row, text_of};
use super::super::{Query, Uri};
use super::{Media, schema};
use crate::files;

/// The table of the members.
pub(super) const MEMBERS: &str = "playlist_members";

/// The number of the playlist in `audio/playlists/12/members`.
pub(super) fn list_of(uri: &Uri) -> Option<i64> {
    match uri.parts().get(1..)? {
        ["audio", "playlists", id, "members", ..] => id.parse().ok(),
        _ => None,
    }
}

/// Values for a playlist. Its name is that of its file.
pub(super) fn with_file_name(table: &str, values: &Row) -> Row {
    let mut out = values.clone();
    if let Some(name) = text_of(values, "name").filter(|_| table == "playlists") {
        for column in ["_display_name", "title"] {
            out.retain(|(known, _)| known != column);
            out.push((column.to_owned(), Value::from(name.as_str())));
        }
    }
    out
}

/// The files that a playlist names. A name without a slash at its start counts from the folder of the list.
fn songs_in(text: &str, folder: &str) -> Vec<String> {
    let lines = text.trim_start_matches('\u{feff}').lines().map(str::trim);
    let names = lines.filter(|line| !line.is_empty() && !line.starts_with('#')).map(|l| l.replace('\\', "/"));
    let whole = names.map(|name| if name.starts_with('/') { name } else { format!("{folder}/{name}") });
    whole
        .map(|path| {
            let mut parts: Vec<&str> = Vec::new();
            for part in path.split('/') {
                match part {
                    "" | "." => {}
                    ".." => _ = parts.pop(),
                    part => parts.push(part),
                }
            }
            format!("/{}", parts.join("/"))
        })
        .collect()
}

/// The way from a folder to a file.
fn way(folder: &str, path: &str) -> String {
    let (from, to): (Vec<&str>, Vec<&str>) = (folder.split('/').collect(), path.split('/').collect());
    let same = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts = vec![".."; from.len() - same];
    parts.extend(&to[same..]);
    parts.join("/")
}

/// The place in a list for a number that counts from 1.
fn place(number: Option<i64>, len: usize) -> usize {
    number.map_or(len, |n| usize::try_from(n - 1).unwrap_or(0).min(len))
}

impl Media {
    /// The songs of a playlist in their order.
    fn songs(&self, env: &Env, list: i64) -> Result<Vec<i64>, Thrown> {
        let sql = "SELECT audio_id FROM members WHERE playlist_id = ? ORDER BY play_order";
        Ok(self.sql(env, sql, &[Value::Int(list)])?.iter().map(|row| row[0].to_int()).collect())
    }

    fn put_songs(&self, env: &Env, list: i64, songs: &[i64]) -> Result<(), Thrown> {
        self.sql(env, "DELETE FROM members WHERE playlist_id = ?", &[Value::Int(list)])?;
        for (n, song) in songs.iter().enumerate() {
            let sql = "INSERT INTO members (playlist_id, audio_id, play_order) VALUES (?, ?, ?)";
            self.sql(env, sql, &[Value::Int(list), Value::Int(*song), Value::Int(n as i64 + 1)])?;
        }
        Ok(())
    }

    /// Fills the table from the file of a playlist. Songs that are not there are left out.
    pub(super) fn read_list(&self, env: &Env, path: &str) -> Result<(), Thrown> {
        let rows = self.sql(env, "SELECT _id FROM files WHERE _data = ?", &[Value::from(path)])?;
        let Some(list) = rows.first().map(|row| row[0].to_int()) else { return Ok(()) };
        // A list that cannot be read has no songs.
        let text = env.disk(|os| files::read(os, path)).unwrap_or_default();
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let mut songs = Vec::new();
        for song in songs_in(&String::from_utf8_lossy(&text), folder) {
            let rows =
                self.sql(env, "SELECT _id FROM audio WHERE _data = ?", &[Value::from(song.as_str())])?;
            songs.extend(rows.first().map(|row| row[0].to_int()));
        }
        self.put_songs(env, list, &songs)
    }

    /// Gives a playlist its songs, in the file and in the table. False if there is no such playlist.
    fn save_list(&self, env: &Env, list: i64, songs: &[i64]) -> Result<bool, Thrown> {
        let path_of = |id: i64| -> Result<Option<String>, Thrown> {
            let rows = self.sql(env, "SELECT _data FROM files WHERE _id = ?", &[Value::Int(id)])?;
            Ok(rows.first().map(|row| row[0].to_text().text().into_owned()))
        };
        let Some(path) = path_of(list)? else { return Ok(false) };
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let (mut text, mut there) = (String::from("#EXTM3U\n"), Vec::new());
        for id in songs {
            if let Some(song) = path_of(*id)? {
                text += &way(folder, &song);
                text.push('\n');
                there.push(*id);
            }
        }
        let failed = |e: bareapk_os::Errno| env.throw_state(&format!("cannot write {path}: {}", e.message()));
        env.disk(|os| files::write(os, &path, text.as_bytes())).map_err(failed)?;
        self.put_songs(env, list, &there)?;
        // The row is in line with the file, so that nobody reads it again.
        let stat = env.disk(|os| os.stat(&path)).map_err(failed)?;
        let values = [Value::Int(stat.size), Value::Int(stat.mtime.sec), Value::Int(list)];
        let sql = format!(
            "UPDATE files SET _size = ?, date_modified = ?, generation_modified = {} WHERE _id = ?",
            schema::NEXT
        );
        self.sql(env, &sql, &values)?;
        for address in ["", "/members"] {
            let uri = format!("content://media/external/audio/playlists/{list}{address}");
            crate::services::content::changed(env, Uri::object(env, &uri)?)?;
        }
        Ok(true)
    }

    /// Adds a song to a playlist, at its end or at the place that `play_order` says.
    pub(super) fn add_member(&self, env: &Env, uri: &Uri, list: i64, values: &Row) -> Result<Ref, Thrown> {
        let number = |name: &str| values.iter().find(|(n, _)| n == name).map(|(_, value)| value.to_int());
        let Some(song) = number("audio_id") else {
            return Err(env.throw_argument("a member of a playlist needs an audio_id"));
        };
        let mut songs = self.songs(env, list)?;
        let at = place(number("play_order"), songs.len());
        songs.insert(at, song);
        if !self.save_list(env, list, &songs)? {
            return Ok(Ref::NULL);
        }
        let sql = "SELECT _id FROM members WHERE playlist_id = ? AND play_order = ?";
        let rows = self.sql(env, sql, &[Value::Int(list), Value::Int(at as i64 + 1)])?;
        let id = rows.first().map_or(0, |row| row[0].to_int());
        let volume = uri.path.first().map_or("external", String::as_str);
        Uri::object(env, &format!("content://media/{volume}/audio/playlists/{list}/members/{id}"))
    }

    /// The places in the list of the members that an address and a selection name, from 0.
    fn chosen_members(
        &self,
        env: &Env,
        uri: &Uri,
        member: Option<i64>,
        query: &Query,
    ) -> Result<Vec<usize>, Thrown> {
        let (condition, arguments) = self.condition(uri, MEMBERS, member, query);
        let rows = self.sql(env, &format!("SELECT play_order FROM {MEMBERS}{condition}"), &arguments)?;
        Ok(rows.iter().map(|row| place(Some(row[0].to_int()), usize::MAX)).collect())
    }

    /// Moves a member to another place.
    pub(super) fn move_member(
        &self,
        env: &Env,
        uri: &Uri,
        list: i64,
        member: Option<i64>,
        values: &Row,
        query: &Query,
    ) -> Result<i32, Thrown> {
        let order = values.iter().find(|(name, _)| name == "play_order").map(|(_, value)| value.to_int());
        let mut songs = self.songs(env, list)?;
        // `Members.moveItem` counts from 0, and names the place where another address has the number of the row.
        let is_move = uri.parameters.iter().any(|(name, value)| name == "move" && value == "true");
        let (from, to) = if is_move {
            (member.and_then(|n| usize::try_from(n).ok()), order.map(|n| n + 1))
        } else {
            (self.chosen_members(env, uri, member, query)?.first().copied(), order)
        };
        let (Some(from), Some(to)) = (from.filter(|from| *from < songs.len()), to) else { return Ok(0) };
        let song = songs.remove(from);
        songs.insert(place(Some(to), songs.len()), song);
        Ok(self.save_list(env, list, &songs)?.into())
    }

    pub(super) fn remove_members(
        &self,
        env: &Env,
        uri: &Uri,
        list: i64,
        member: Option<i64>,
        query: &Query,
    ) -> Result<i32, Thrown> {
        let gone = self.chosen_members(env, uri, member, query)?;
        let songs = self.songs(env, list)?;
        let left: Vec<i64> =
            songs.iter().enumerate().filter(|(n, _)| !gone.contains(n)).map(|(_, song)| *song).collect();
        if left.len() == songs.len() || !self.save_list(env, list, &left)? {
            return Ok(0);
        }
        Ok((songs.len() - left.len()) as i32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_names_files_from_its_folder() {
        let text = "\u{feff}#EXTM3U\r\n#EXTINF:3,Someone\r\na.mp3\r\n..\\Other\\b.mp3\n\n/sdcard/c.mp3\n";
        assert_eq!(songs_in(text, "/s/Music"), ["/s/Music/a.mp3", "/s/Other/b.mp3", "/sdcard/c.mp3"]);
        for song in ["/s/Music/a.mp3", "/s/Music/x/b.mp3", "/s/Other/b.mp3", "/c.mp3"] {
            assert_eq!(songs_in(&way("/s/Music", song), "/s/Music"), [song]);
        }
        assert_eq!(way("/s/Music", "/s/Other/b.mp3"), "../Other/b.mp3");
    }

    #[test]
    fn places_count_from_one() {
        let all = [None, Some(1), Some(3), Some(9), Some(0), Some(-4)];
        assert_eq!(all.map(|n| place(n, 3)), [3, 0, 2, 3, 0, 0]);
    }

    #[test]
    fn lists_have_their_number_in_the_address() {
        let of = |text: &str| list_of(&Uri::parse(text));
        assert_eq!(of("content://media/external/audio/playlists/7/members/3?move=true"), Some(7));
        assert_eq!(of("content://media/external/audio/playlists/7"), None);
    }
}
