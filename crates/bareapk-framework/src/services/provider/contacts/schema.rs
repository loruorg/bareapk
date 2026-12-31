//! Tables and views of `ContactsContract`.
//!
//! Each account has its own entry for a person, a raw contact, with rows of `data`. `people` joins the entries of one person,
//! and has what a list needs, so that nobody has to look at all rows for it.

pub(super) const NAME: &str = "vnd.android.cursor.item/name";
pub(super) const PHONE: &str = "vnd.android.cursor.item/phone_v2";
pub(super) const EMAIL: &str = "vnd.android.cursor.item/email_v2";
pub(super) const POSTAL: &str = "vnd.android.cursor.item/postal-address_v2";
pub(super) const NICKNAME: &str = "vnd.android.cursor.item/nickname";
pub(super) const ORGANIZATION: &str = "vnd.android.cursor.item/organization";
pub(super) const NOTE: &str = "vnd.android.cursor.item/note";
pub(super) const IM: &str = "vnd.android.cursor.item/im";
pub(super) const SIP: &str = "vnd.android.cursor.item/sip_address";
pub(super) const PHOTO: &str = "vnd.android.cursor.item/photo";
pub(super) const MEMBER: &str = "vnd.android.cursor.item/group_membership";
pub(super) const WEBSITE: &str = "vnd.android.cursor.item/website";
pub(super) const EVENT: &str = "vnd.android.cursor.item/contact_event";

/// Changes that lead an older file to each layout. The views are made again.
pub(super) const UPGRADES: [(i64, &str); 1] = [(
    1,
    "
DROP VIEW IF EXISTS phone_lookup; DROP VIEW IF EXISTS directories; DROP VIEW IF EXISTS entities;
DROP VIEW IF EXISTS all_data; DROP VIEW IF EXISTS contacts; DROP VIEW IF EXISTS named;
CREATE TABLE IF NOT EXISTS raw_contacts (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, contact_id INTEGER, account_name TEXT, account_type TEXT, data_set TEXT,
  sourceid TEXT, version INTEGER NOT NULL DEFAULT 1, dirty INTEGER NOT NULL DEFAULT 1, deleted INTEGER NOT NULL DEFAULT 0,
  raw_contact_is_read_only INTEGER NOT NULL DEFAULT 0, aggregation_mode INTEGER NOT NULL DEFAULT 0,
  starred INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0, custom_ringtone TEXT,
  send_to_voicemail INTEGER NOT NULL DEFAULT 0, times_contacted INTEGER NOT NULL DEFAULT 0,
  last_time_contacted INTEGER NOT NULL DEFAULT 0, sync1 TEXT, sync2 TEXT, sync3 TEXT, sync4 TEXT,
  changed INTEGER NOT NULL DEFAULT (CAST(strftime('%s', 'now') AS INTEGER) * 1000));
CREATE TABLE IF NOT EXISTS data (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, raw_contact_id INTEGER NOT NULL, mimetype TEXT NOT NULL, res_package TEXT,
  is_primary INTEGER NOT NULL DEFAULT 0, is_super_primary INTEGER NOT NULL DEFAULT 0, data_version INTEGER NOT NULL DEFAULT 0,
  is_read_only INTEGER NOT NULL DEFAULT 0,
  data1 TEXT, data2 TEXT, data3 TEXT, data4 TEXT, data5 TEXT, data6 TEXT, data7 TEXT, data8 TEXT, data9 TEXT, data10 TEXT,
  data11 TEXT, data12 TEXT, data13 TEXT, data14 TEXT, data15 BLOB, data_sync1 TEXT, data_sync2 TEXT, data_sync3 TEXT,
  data_sync4 TEXT);
CREATE TABLE IF NOT EXISTS settings (
  _id INTEGER PRIMARY KEY, account_name TEXT, account_type TEXT, data_set TEXT, ungrouped_visible INTEGER, should_sync INTEGER);
ALTER TABLE raw_contacts ADD COLUMN backup_id TEXT;
ALTER TABLE raw_contacts ADD COLUMN is_profile INTEGER NOT NULL DEFAULT 0;
ALTER TABLE raw_contacts ADD COLUMN display_name TEXT;
ALTER TABLE raw_contacts ADD COLUMN display_name_alt TEXT;
ALTER TABLE raw_contacts ADD COLUMN display_name_source INTEGER;
ALTER TABLE raw_contacts ADD COLUMN phonetic_name TEXT;
ALTER TABLE raw_contacts ADD COLUMN phonetic_name_style INTEGER NOT NULL DEFAULT 0;
ALTER TABLE raw_contacts ADD COLUMN sort_key TEXT;
ALTER TABLE raw_contacts ADD COLUMN sort_key_alt TEXT;
ALTER TABLE raw_contacts ADD COLUMN phonebook_label TEXT;
ALTER TABLE raw_contacts ADD COLUMN phonebook_label_alt TEXT;
ALTER TABLE raw_contacts ADD COLUMN name_key TEXT;
ALTER TABLE data ADD COLUMN carrier_presence INTEGER NOT NULL DEFAULT 0;
ALTER TABLE data ADD COLUMN preferred_phone_account_component_name TEXT;
ALTER TABLE data ADD COLUMN preferred_phone_account_id TEXT;
ALTER TABLE data ADD COLUMN hash_id TEXT;
ALTER TABLE data ADD COLUMN digits TEXT;
ALTER TABLE data ADD COLUMN tail TEXT;
CREATE TABLE people (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, name_raw_contact_id INTEGER, lookup TEXT, photo_id INTEGER, photo_file_id INTEGER,
  has_phone_number INTEGER NOT NULL DEFAULT 0, starred INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0,
  custom_ringtone TEXT, send_to_voicemail INTEGER NOT NULL DEFAULT 0, in_visible_group INTEGER NOT NULL DEFAULT 1,
  is_profile INTEGER NOT NULL DEFAULT 0, presence INTEGER, chat_capability INTEGER, status_data_id INTEGER,
  changed INTEGER NOT NULL DEFAULT 0, words TEXT NOT NULL DEFAULT ' ', called TEXT NOT NULL DEFAULT ' ',
  content TEXT NOT NULL DEFAULT '');
UPDATE raw_contacts SET contact_id = NULL WHERE deleted = 1;
INSERT INTO people (_id) SELECT DISTINCT contact_id FROM raw_contacts WHERE contact_id IS NOT NULL;
",
)];

pub(super) const TABLES: &str = "
CREATE INDEX IF NOT EXISTS data_of_contact ON data (raw_contact_id, mimetype);
CREATE INDEX IF NOT EXISTS data_by_number ON data (tail);
CREATE INDEX IF NOT EXISTS raws_of_person ON raw_contacts (contact_id);
CREATE INDEX IF NOT EXISTS raws_by_name ON raw_contacts (name_key);
CREATE TABLE IF NOT EXISTS groups (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT, notes TEXT, system_id TEXT, account_name TEXT, account_type TEXT,
  data_set TEXT, sourceid TEXT, version INTEGER NOT NULL DEFAULT 1, dirty INTEGER NOT NULL DEFAULT 1,
  deleted INTEGER NOT NULL DEFAULT 0, group_visible INTEGER NOT NULL DEFAULT 1, should_sync INTEGER NOT NULL DEFAULT 1,
  auto_add INTEGER NOT NULL DEFAULT 0, favorites INTEGER NOT NULL DEFAULT 0, group_is_read_only INTEGER NOT NULL DEFAULT 0,
  title_res INTEGER, res_package TEXT, sync1 TEXT, sync2 TEXT, sync3 TEXT, sync4 TEXT);
CREATE TABLE IF NOT EXISTS syncstate (
  _id INTEGER PRIMARY KEY, account_name TEXT NOT NULL, account_type TEXT NOT NULL, data BLOB);
CREATE TABLE IF NOT EXISTS joins (
  _id INTEGER PRIMARY KEY, type INTEGER NOT NULL, raw_contact_id1 INTEGER NOT NULL, raw_contact_id2 INTEGER NOT NULL,
  UNIQUE (raw_contact_id1, raw_contact_id2));
CREATE TABLE IF NOT EXISTS gone (contact_id INTEGER PRIMARY KEY, contact_deleted_timestamp INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS statuses (
  data_id INTEGER PRIMARY KEY, im_account TEXT, im_handle TEXT, protocol INTEGER, custom_protocol TEXT, mode INTEGER,
  chat_capability INTEGER, status TEXT, status_ts INTEGER, status_res_package TEXT, status_label INTEGER,
  status_icon INTEGER);
CREATE TABLE IF NOT EXISTS photo_files (_id INTEGER PRIMARY KEY AUTOINCREMENT, width INTEGER, height INTEGER);
CREATE TABLE IF NOT EXISTS sim_accounts (
  slot INTEGER NOT NULL, kind INTEGER NOT NULL, name TEXT NOT NULL, type TEXT NOT NULL, UNIQUE (slot, kind));
CREATE TABLE IF NOT EXISTS default_account (name TEXT NOT NULL, type TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS directories (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, packageName TEXT, typeResourceId INTEGER, displayName TEXT, authority TEXT,
  accountType TEXT, accountName TEXT, exportSupport INTEGER NOT NULL DEFAULT 0, shortcutSupport INTEGER NOT NULL DEFAULT 0,
  photoSupport INTEGER NOT NULL DEFAULT 0);
INSERT OR IGNORE INTO directories (_id, packageName, authority) VALUES
  (0, 'com.android.providers.contacts', 'com.android.contacts'),
  (1, 'com.android.providers.contacts', 'com.android.contacts');
CREATE TEMP TABLE IF NOT EXISTS found (contact_id INTEGER PRIMARY KEY, snippet TEXT);

CREATE VIEW IF NOT EXISTS contacts AS SELECT
  p._id AS _id, p.lookup AS lookup, p.name_raw_contact_id AS name_raw_contact_id, n.display_name AS display_name,
  n.display_name_alt AS display_name_alt, n.display_name_source AS display_name_source, n.phonetic_name AS phonetic_name,
  n.phonetic_name_style AS phonetic_name_style, n.sort_key AS sort_key, n.sort_key_alt AS sort_key_alt,
  n.phonebook_label AS phonebook_label, n.phonebook_label_alt AS phonebook_label_alt,
  p.has_phone_number AS has_phone_number, p.in_visible_group AS in_visible_group, 1 AS in_default_directory,
  p.is_profile AS is_user_profile, p.photo_id AS photo_id, p.photo_file_id AS photo_file_id,
  CASE WHEN p.photo_file_id IS NOT NULL THEN 'content://com.android.contacts/display_photo/' || p.photo_file_id
    WHEN p.photo_id IS NOT NULL THEN 'content://com.android.contacts/contacts/' || p._id || '/photo' END AS photo_uri,
  CASE WHEN p.photo_id IS NOT NULL THEN 'content://com.android.contacts/contacts/' || p._id || '/photo' END
    AS photo_thumb_uri,
  p.starred AS starred, p.pinned AS pinned, p.custom_ringtone AS custom_ringtone, p.send_to_voicemail AS send_to_voicemail,
  0 AS times_contacted, 0 AS last_time_contacted, p.presence AS contact_presence,
  p.chat_capability AS contact_chat_capability, s.status AS contact_status, s.status_ts AS contact_status_ts,
  s.status_res_package AS contact_status_res_package, s.status_label AS contact_status_label,
  s.status_icon AS contact_status_icon, p.changed AS contact_last_updated_timestamp
  FROM people p JOIN raw_contacts n ON n._id = p.name_raw_contact_id LEFT JOIN statuses s ON s.data_id = p.status_data_id;
CREATE VIEW IF NOT EXISTS strequents AS SELECT c.*, 0 AS times_used, 0 AS last_time_used FROM contacts c WHERE c.starred = 1;
CREATE TEMP VIEW IF NOT EXISTS found_people AS SELECT c.*, f.snippet AS snippet
  FROM temp.found f JOIN contacts c ON c._id = f.contact_id;
CREATE VIEW IF NOT EXISTS all_raws AS SELECT
  _id, contact_id, account_name, account_type, data_set,
  CASE WHEN data_set IS NULL THEN account_type ELSE account_type || '/' || data_set END AS account_type_and_data_set,
  sourceid, backup_id, version, dirty, deleted, 0 AS metadata_dirty, raw_contact_is_read_only,
  is_profile AS raw_contact_is_user_profile, aggregation_mode, display_name, display_name_alt, display_name_source,
  phonetic_name, phonetic_name_style, sort_key, sort_key_alt, phonebook_label, phonebook_label_alt, starred, pinned,
  custom_ringtone, send_to_voicemail, 0 AS times_contacted, 0 AS last_time_contacted, sync1, sync2, sync3, sync4
  FROM raw_contacts;
CREATE VIEW IF NOT EXISTS all_data AS SELECT
  d._id AS _id, d.raw_contact_id AS raw_contact_id, r.contact_id AS contact_id, d.mimetype AS mimetype,
  d.res_package AS res_package, d.is_primary AS is_primary, d.is_super_primary AS is_super_primary,
  d.data_version AS data_version, d.is_read_only AS is_read_only, d.data1 AS data1, d.data2 AS data2, d.data3 AS data3,
  d.data4 AS data4, d.data5 AS data5, d.data6 AS data6, d.data7 AS data7, d.data8 AS data8, d.data9 AS data9,
  d.data10 AS data10, d.data11 AS data11, d.data12 AS data12, d.data13 AS data13, d.data14 AS data14, d.data15 AS data15,
  d.data_sync1 AS data_sync1, d.data_sync2 AS data_sync2, d.data_sync3 AS data_sync3, d.data_sync4 AS data_sync4,
  d.hash_id AS hash_id, d.carrier_presence AS carrier_presence,
  d.preferred_phone_account_component_name AS preferred_phone_account_component_name,
  d.preferred_phone_account_id AS preferred_phone_account_id,
  CASE WHEN d.mimetype = 'vnd.android.cursor.item/group_membership'
    THEN (SELECT g.sourceid FROM groups g WHERE g._id = d.data1) END AS group_sourceid,
  r.account_name AS account_name, r.account_type AS account_type, r.data_set AS data_set,
  CASE WHEN r.data_set IS NULL THEN r.account_type ELSE r.account_type || '/' || r.data_set END AS account_type_and_data_set,
  r.sourceid AS sourceid, r.backup_id AS backup_id, r.version AS version, r.dirty AS dirty,
  r.is_profile AS raw_contact_is_user_profile, c.lookup AS lookup, c.name_raw_contact_id AS name_raw_contact_id,
  c.display_name AS display_name, c.display_name_alt AS display_name_alt, c.display_name_source AS display_name_source,
  c.phonetic_name AS phonetic_name, c.phonetic_name_style AS phonetic_name_style, c.sort_key AS sort_key,
  c.sort_key_alt AS sort_key_alt, c.phonebook_label AS phonebook_label, c.phonebook_label_alt AS phonebook_label_alt,
  c.has_phone_number AS has_phone_number, c.in_visible_group AS in_visible_group,
  c.in_default_directory AS in_default_directory, c.is_user_profile AS is_user_profile, c.photo_id AS photo_id,
  c.photo_file_id AS photo_file_id, c.photo_uri AS photo_uri, c.photo_thumb_uri AS photo_thumb_uri, c.starred AS starred,
  c.pinned AS pinned, c.custom_ringtone AS custom_ringtone, c.send_to_voicemail AS send_to_voicemail,
  0 AS times_contacted, 0 AS last_time_contacted, c.contact_last_updated_timestamp AS contact_last_updated_timestamp,
  c.contact_presence AS contact_presence, c.contact_chat_capability AS contact_chat_capability,
  c.contact_status AS contact_status, c.contact_status_ts AS contact_status_ts,
  c.contact_status_res_package AS contact_status_res_package, c.contact_status_label AS contact_status_label,
  c.contact_status_icon AS contact_status_icon, t.mode AS mode, t.chat_capability AS chat_capability, t.status AS status,
  t.status_ts AS status_ts, t.status_res_package AS status_res_package, t.status_label AS status_label,
  t.status_icon AS status_icon, 0 AS times_used, 0 AS last_time_used
  FROM data d JOIN raw_contacts r ON r._id = d.raw_contact_id JOIN contacts c ON c._id = r.contact_id
  LEFT JOIN statuses t ON t.data_id = d._id;
CREATE VIEW IF NOT EXISTS entities AS SELECT
  r._id AS _id, r.contact_id AS contact_id, d._id AS data_id, r.deleted AS deleted, r.starred AS starred,
  r.is_profile AS raw_contact_is_user_profile, r.account_name AS account_name, r.account_type AS account_type,
  r.data_set AS data_set,
  CASE WHEN r.data_set IS NULL THEN r.account_type ELSE r.account_type || '/' || r.data_set END AS account_type_and_data_set,
  r.sourceid AS sourceid, r.backup_id AS backup_id, r.version AS version, r.dirty AS dirty, r.sync1 AS sync1,
  r.sync2 AS sync2, r.sync3 AS sync3, r.sync4 AS sync4, d.mimetype AS mimetype, d.res_package AS res_package,
  d.is_primary AS is_primary, d.is_super_primary AS is_super_primary, d.data_version AS data_version, d.data1 AS data1,
  d.data2 AS data2, d.data3 AS data3, d.data4 AS data4, d.data5 AS data5, d.data6 AS data6, d.data7 AS data7,
  d.data8 AS data8, d.data9 AS data9, d.data10 AS data10, d.data11 AS data11, d.data12 AS data12, d.data13 AS data13,
  d.data14 AS data14, d.data15 AS data15, d.data_sync1 AS data_sync1, d.data_sync2 AS data_sync2,
  d.data_sync3 AS data_sync3, d.data_sync4 AS data_sync4, d.carrier_presence AS carrier_presence,
  d.preferred_phone_account_component_name AS preferred_phone_account_component_name,
  d.preferred_phone_account_id AS preferred_phone_account_id,
  CASE WHEN d.mimetype = 'vnd.android.cursor.item/group_membership'
    THEN (SELECT g.sourceid FROM groups g WHERE g._id = d.data1) END AS group_sourceid
  FROM raw_contacts r LEFT JOIN data d ON d.raw_contact_id = r._id;
CREATE VIEW IF NOT EXISTS person_entities AS SELECT
  c._id AS _id, c._id AS contact_id, e._id AS raw_contact_id, e.data_id AS data_id, e.deleted AS deleted,
  e.raw_contact_is_user_profile AS raw_contact_is_user_profile, e.account_name AS account_name,
  e.account_type AS account_type, e.data_set AS data_set, e.account_type_and_data_set AS account_type_and_data_set,
  e.sourceid AS sourceid, e.backup_id AS backup_id, e.version AS version, e.dirty AS dirty, e.sync1 AS sync1,
  e.sync2 AS sync2, e.sync3 AS sync3, e.sync4 AS sync4, e.mimetype AS mimetype, e.res_package AS res_package,
  e.is_primary AS is_primary, e.is_super_primary AS is_super_primary, e.data_version AS data_version, e.data1 AS data1,
  e.data2 AS data2, e.data3 AS data3, e.data4 AS data4, e.data5 AS data5, e.data6 AS data6, e.data7 AS data7,
  e.data8 AS data8, e.data9 AS data9, e.data10 AS data10, e.data11 AS data11, e.data12 AS data12, e.data13 AS data13,
  e.data14 AS data14, e.data15 AS data15, e.data_sync1 AS data_sync1, e.data_sync2 AS data_sync2,
  e.data_sync3 AS data_sync3, e.data_sync4 AS data_sync4, e.carrier_presence AS carrier_presence,
  e.preferred_phone_account_component_name AS preferred_phone_account_component_name,
  e.preferred_phone_account_id AS preferred_phone_account_id, e.group_sourceid AS group_sourceid, c.lookup AS lookup,
  c.name_raw_contact_id AS name_raw_contact_id, c.display_name AS display_name, c.display_name_alt AS display_name_alt,
  c.display_name_source AS display_name_source, c.phonetic_name AS phonetic_name,
  c.phonetic_name_style AS phonetic_name_style, c.sort_key AS sort_key, c.sort_key_alt AS sort_key_alt,
  c.phonebook_label AS phonebook_label, c.phonebook_label_alt AS phonebook_label_alt,
  c.has_phone_number AS has_phone_number, c.in_visible_group AS in_visible_group,
  c.in_default_directory AS in_default_directory, c.is_user_profile AS is_user_profile, c.photo_id AS photo_id,
  c.photo_file_id AS photo_file_id, c.photo_uri AS photo_uri, c.photo_thumb_uri AS photo_thumb_uri, c.starred AS starred,
  c.pinned AS pinned, c.custom_ringtone AS custom_ringtone, c.send_to_voicemail AS send_to_voicemail,
  0 AS times_contacted, 0 AS last_time_contacted, c.contact_last_updated_timestamp AS contact_last_updated_timestamp,
  c.contact_presence AS contact_presence, c.contact_chat_capability AS contact_chat_capability,
  c.contact_status AS contact_status, c.contact_status_ts AS contact_status_ts,
  c.contact_status_res_package AS contact_status_res_package, c.contact_status_label AS contact_status_label,
  c.contact_status_icon AS contact_status_icon, t.mode AS mode, t.chat_capability AS chat_capability, t.status AS status,
  t.status_ts AS status_ts, t.status_res_package AS status_res_package, t.status_label AS status_label,
  t.status_icon AS status_icon, 0 AS times_used, 0 AS last_time_used
  FROM contacts c JOIN entities e ON e.contact_id = c._id LEFT JOIN statuses t ON t.data_id = e.data_id;
CREATE VIEW IF NOT EXISTS phone_lookup AS SELECT
  contact_id AS _id, contact_id, _id AS data_id, lookup, display_name, display_name_alt, data1 AS number, data2 AS type,
  data3 AS label, data4 AS normalized_number, photo_id, photo_file_id, photo_uri, photo_thumb_uri, starred,
  has_phone_number, in_visible_group, custom_ringtone, send_to_voicemail, times_contacted, last_time_contacted,
  preferred_phone_account_component_name, preferred_phone_account_id
  FROM all_data WHERE mimetype = 'vnd.android.cursor.item/phone_v2';
CREATE VIEW IF NOT EXISTS sip_lookup AS SELECT
  contact_id AS _id, contact_id, _id AS data_id, lookup, display_name, display_name_alt, data1, data1 AS number, 0 AS type,
  NULL AS label, NULL AS normalized_number, photo_id, photo_file_id, photo_uri, photo_thumb_uri, starred,
  has_phone_number, in_visible_group, custom_ringtone, send_to_voicemail, times_contacted, last_time_contacted,
  preferred_phone_account_component_name, preferred_phone_account_id
  FROM all_data WHERE mimetype = 'vnd.android.cursor.item/sip_address';
CREATE VIEW IF NOT EXISTS all_groups AS SELECT
  _id, account_name, account_type, data_set,
  CASE WHEN data_set IS NULL THEN account_type ELSE account_type || '/' || data_set END AS account_type_and_data_set,
  sourceid, title, title_res, res_package, notes, system_id, version, dirty, deleted, group_visible, should_sync, auto_add,
  favorites, group_is_read_only, sync1, sync2, sync3, sync4 FROM groups;
CREATE VIEW IF NOT EXISTS members AS SELECT
  d.data1 AS group_id, r.contact_id AS contact_id, p.has_phone_number AS has_phone_number
  FROM data d JOIN raw_contacts r ON r._id = d.raw_contact_id JOIN people p ON p._id = r.contact_id
  WHERE d.mimetype = 'vnd.android.cursor.item/group_membership';
CREATE VIEW IF NOT EXISTS counted_groups AS SELECT g.*,
  (SELECT count(DISTINCT m.contact_id) FROM members m WHERE m.group_id = g._id) AS summ_count,
  (SELECT count(DISTINCT m.contact_id) FROM members m WHERE m.group_id = g._id AND m.has_phone_number = 1) AS summ_phones,
  (SELECT count(*) FROM groups o WHERE o.account_name IS g.account_name AND o.account_type IS g.account_type
    AND o.data_set IS g.data_set AND o.deleted = 0 AND o.favorites = 0) AS group_count_per_account FROM all_groups g;
CREATE VIEW IF NOT EXISTS all_settings AS SELECT
  account_name, account_type, data_set, ungrouped_visible, should_sync,
  EXISTS (SELECT 1 FROM raw_contacts r WHERE r.account_name = s.account_name AND r.account_type = s.account_type
    AND r.dirty = 1) AS any_unsynced, _id FROM settings s;
CREATE VIEW IF NOT EXISTS all_joins AS SELECT _id, type, raw_contact_id1, raw_contact_id2 FROM joins;
CREATE VIEW IF NOT EXISTS status_updates AS SELECT
  d.raw_contact_id AS presence_raw_contact_id, t.data_id AS presence_data_id, t.im_account AS im_account,
  t.im_handle AS im_handle, t.protocol AS protocol, t.custom_protocol AS custom_protocol, t.mode AS mode,
  t.chat_capability AS chat_capability, t.status AS status, t.status_ts AS status_ts,
  t.status_res_package AS status_res_package, t.status_label AS status_label, t.status_icon AS status_icon,
  r.contact_id AS contact_id, r.is_profile AS raw_contact_is_user_profile
  FROM statuses t JOIN data d ON d._id = t.data_id JOIN raw_contacts r ON r._id = d.raw_contact_id;
CREATE VIEW IF NOT EXISTS deleted_contacts AS SELECT contact_id, contact_deleted_timestamp FROM gone;
CREATE VIEW IF NOT EXISTS provider_status AS SELECT
  CASE WHEN EXISTS (SELECT 1 FROM people WHERE is_profile = 0) THEN 0 ELSE 2 END AS status, 0 AS data1,
  0 AS database_creation_timestamp;
CREATE VIEW IF NOT EXISTS photo_dimensions AS SELECT 720 AS display_max_dim, 96 AS thumbnail_max_dim;
CREATE VIEW IF NOT EXISTS suggestions AS SELECT
  _id, display_name AS suggest_text_1, NULL AS suggest_text_2, photo_thumb_uri AS suggest_icon_1, NULL AS suggest_icon_2,
  'content://com.android.contacts/contacts/lookup/' || lookup || '/' || _id AS suggest_intent_data,
  NULL AS suggest_intent_action, lookup AS suggest_shortcut_id, is_user_profile, sort_key FROM contacts;
CREATE TRIGGER IF NOT EXISTS data_gone AFTER DELETE ON data BEGIN
  DELETE FROM statuses WHERE data_id = old._id;
END;
CREATE TRIGGER IF NOT EXISTS raw_gone AFTER DELETE ON raw_contacts BEGIN
  DELETE FROM data WHERE raw_contact_id = old._id;
  DELETE FROM joins WHERE raw_contact_id1 = old._id OR raw_contact_id2 = old._id;
END;
CREATE TRIGGER IF NOT EXISTS group_gone AFTER DELETE ON groups BEGIN
  DELETE FROM data WHERE mimetype = 'vnd.android.cursor.item/group_membership' AND data1 = old._id;
END;
";

#[cfg(test)]
mod tests {
    use super::*;

    fn base(before: &str) -> bareapk_sql::Connection {
        let mut base = bareapk_sql::Connection::open(":memory:").unwrap();
        base.execute(before).unwrap();
        UPGRADES.iter().for_each(|(_, change)| base.execute(change).unwrap());
        base.execute(TABLES).unwrap();
        base
    }

    fn ask(base: &mut bareapk_sql::Connection, sql: &str) -> Vec<Vec<String>> {
        let rows = base.query(sql, &[]).unwrap_or_else(|e| panic!("{}: {sql}", e.message));
        rows.iter().map(|r| r.iter().map(|v| v.to_text().text().into_owned()).collect()).collect()
    }

    #[test]
    fn views_have_their_columns() {
        let mut base = base("");
        const PERSON: &str = "display_name, display_name_alt, sort_key, phonetic_name_style, starred, pinned, photo_uri, \
                              in_visible_group, in_default_directory, is_user_profile, name_raw_contact_id, lookup, \
                              contact_status_res_package, contact_chat_capability, contact_last_updated_timestamp";
        const ROW: &str = "data_id, group_sourceid, carrier_presence, preferred_phone_account_id, data_version, \
                           account_type_and_data_set, backup_id, data_sync4";
        for (view, columns) in [
            ("contacts", PERSON.to_owned()),
            ("strequents", format!("{PERSON}, times_used")),
            ("found_people", format!("{PERSON}, snippet")),
            (
                "all_data",
                format!("{PERSON}, group_sourceid, mode, chat_capability, status_icon, last_time_used"),
            ),
            ("entities", format!("{ROW}, raw_contact_is_user_profile, deleted")),
            ("person_entities", format!("{PERSON}, {ROW}, sync4, status_label, times_used")),
            ("all_raws", "display_name_source, aggregation_mode, sync4, times_contacted, contact_id".into()),
            ("phone_lookup", "_id, contact_id, data_id, number, normalized_number, label".into()),
            ("sip_lookup", "_id, data1, number, type".into()),
            ("all_groups", "account_type_and_data_set, favorites".into()),
            ("counted_groups", "title, summ_count, summ_phones, group_count_per_account".into()),
            ("all_settings", "ungrouped_visible, any_unsynced".into()),
            ("all_joins", "type, raw_contact_id1".into()),
            ("status_updates", "presence_data_id, mode, status_ts".into()),
            ("suggestions", "suggest_text_1, suggest_intent_data".into()),
        ] {
            assert!(ask(&mut base, &format!("SELECT {columns} FROM {view}")).is_empty());
        }
        assert_eq!(ask(&mut base, "SELECT status FROM provider_status"), [["2"]]);
        assert_eq!(ask(&mut base, "SELECT count(*) FROM directories"), [["2"]]);
    }

    #[test]
    fn rows_go_with_their_owner() {
        let mut base = base("");
        base.execute(
            "INSERT INTO people (_id, name_raw_contact_id, photo_id, lookup) VALUES (7, 3, 9, '0r3');
             INSERT INTO raw_contacts (_id, contact_id, display_name, account_type, data_set) VALUES (3, 7, 'Ada', 'a', 'b');
             INSERT INTO groups (_id, sourceid, title) VALUES (4, 's', 'Club');
             INSERT INTO data (_id, raw_contact_id, mimetype, data1) VALUES
               (1, 3, 'vnd.android.cursor.item/group_membership', '4'), (2, 3, 'vnd.android.cursor.item/phone_v2', '030 1');
             INSERT INTO statuses (data_id, status) VALUES (2, 'away');",
        )
        .unwrap();
        let sql = "SELECT display_name, group_sourceid, account_type_and_data_set, status FROM all_data ORDER BY _id";
        assert_eq!(ask(&mut base, sql), [["Ada", "s", "a/b", ""], ["Ada", "", "a/b", "away"]]);
        assert_eq!(
            ask(&mut base, "SELECT photo_uri FROM contacts"),
            [["content://com.android.contacts/contacts/7/photo"]]
        );
        assert_eq!(ask(&mut base, "SELECT title, summ_count FROM counted_groups"), [["Club", "1"]]);
        base.execute("DELETE FROM groups").unwrap();
        assert_eq!(ask(&mut base, "SELECT _id FROM data"), [["2"]]);
        base.execute("DELETE FROM raw_contacts").unwrap();
        assert_eq!(
            ask(&mut base, "SELECT count(*) FROM data UNION ALL SELECT count(*) FROM statuses"),
            [["0"], ["0"]]
        );
    }

    #[test]
    fn an_older_file_keeps_its_people() {
        let mut base = base(
            "CREATE TABLE raw_contacts (_id INTEGER PRIMARY KEY AUTOINCREMENT, contact_id INTEGER, account_name TEXT,
               account_type TEXT, data_set TEXT, sourceid TEXT, version INTEGER NOT NULL DEFAULT 1, dirty INTEGER DEFAULT 1,
               deleted INTEGER NOT NULL DEFAULT 0, raw_contact_is_read_only INTEGER DEFAULT 0, aggregation_mode INTEGER
               DEFAULT 0, starred INTEGER DEFAULT 0, pinned INTEGER DEFAULT 0, custom_ringtone TEXT, send_to_voicemail
               INTEGER DEFAULT 0, sync1 TEXT, sync2 TEXT, sync3 TEXT, sync4 TEXT, changed INTEGER DEFAULT 0);
             INSERT INTO raw_contacts (_id, contact_id, deleted) VALUES (1, 1, 0), (2, 2, 1);
             CREATE VIEW contacts AS SELECT _id FROM raw_contacts;",
        );
        assert_eq!(ask(&mut base, "SELECT _id FROM people"), [["1"]]);
        assert_eq!(
            ask(&mut base, "SELECT _id FROM raw_contacts WHERE display_name_source IS NULL"),
            [["1"], ["2"]]
        );
        assert_eq!(ask(&mut base, "SELECT count(*) FROM contacts"), [["0"]]);
    }
}
