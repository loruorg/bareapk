//! Tables and views of `ContactsContract`.

/// A contact here has always one raw contact: nothing joins contacts of several accounts.
pub(super) const TABLES: &str = "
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
CREATE INDEX IF NOT EXISTS data_of_contact ON data (raw_contact_id, mimetype);
CREATE TABLE IF NOT EXISTS groups (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT, notes TEXT, system_id TEXT, account_name TEXT, account_type TEXT,
  data_set TEXT, sourceid TEXT, version INTEGER NOT NULL DEFAULT 1, dirty INTEGER NOT NULL DEFAULT 1,
  deleted INTEGER NOT NULL DEFAULT 0, group_visible INTEGER NOT NULL DEFAULT 1, should_sync INTEGER NOT NULL DEFAULT 1,
  auto_add INTEGER NOT NULL DEFAULT 0, favorites INTEGER NOT NULL DEFAULT 0, group_is_read_only INTEGER NOT NULL DEFAULT 0,
  title_res INTEGER, res_package TEXT, sync1 TEXT, sync2 TEXT, sync3 TEXT, sync4 TEXT);
CREATE TABLE IF NOT EXISTS settings (
  _id INTEGER PRIMARY KEY, account_name TEXT, account_type TEXT, data_set TEXT, ungrouped_visible INTEGER, should_sync INTEGER);
CREATE TABLE IF NOT EXISTS syncstate (
  _id INTEGER PRIMARY KEY, account_name TEXT NOT NULL, account_type TEXT NOT NULL, data BLOB);
CREATE VIEW IF NOT EXISTS named AS SELECT r.*,
  coalesce(
    (SELECT data1 FROM data WHERE raw_contact_id = r._id AND mimetype = 'vnd.android.cursor.item/name' AND data1 <> ''),
    (SELECT data1 FROM data WHERE raw_contact_id = r._id AND mimetype = 'vnd.android.cursor.item/nickname' AND data1 <> ''),
    (SELECT data1 FROM data WHERE raw_contact_id = r._id AND mimetype = 'vnd.android.cursor.item/organization' AND data1 <> ''),
    (SELECT data1 FROM data WHERE raw_contact_id = r._id AND mimetype = 'vnd.android.cursor.item/phone_v2' AND data1 <> ''),
    (SELECT data1 FROM data WHERE raw_contact_id = r._id AND mimetype = 'vnd.android.cursor.item/email_v2' AND data1 <> '')
  ) AS display_name,
  (SELECT _id FROM data WHERE raw_contact_id = r._id AND mimetype = 'vnd.android.cursor.item/photo' AND data15 IS NOT NULL) AS photo_id,
  EXISTS (SELECT 1 FROM data WHERE raw_contact_id = r._id AND mimetype = 'vnd.android.cursor.item/phone_v2') AS has_phone_number
  FROM raw_contacts r WHERE r.deleted = 0;
CREATE VIEW IF NOT EXISTS contacts AS SELECT
  contact_id AS _id, contact_id, '0r' || _id AS lookup, _id AS name_raw_contact_id, display_name,
  display_name AS display_name_alt, display_name AS sort_key, display_name AS sort_key_alt, 40 AS display_name_source,
  NULL AS phonetic_name, 0 AS phonetic_name_style, upper(substr(display_name, 1, 1)) AS phonebook_label,
  upper(substr(display_name, 1, 1)) AS phonebook_label_alt, has_phone_number, 1 AS in_visible_group,
  1 AS in_default_directory, 0 AS is_user_profile, photo_id, NULL AS photo_file_id,
  CASE WHEN photo_id IS NULL THEN NULL ELSE 'content://com.android.contacts/contacts/' || contact_id || '/photo' END AS photo_uri,
  CASE WHEN photo_id IS NULL THEN NULL ELSE 'content://com.android.contacts/contacts/' || contact_id || '/photo' END AS photo_thumb_uri,
  starred, pinned, custom_ringtone, send_to_voicemail, times_contacted, last_time_contacted, NULL AS contact_presence,
  NULL AS contact_status, NULL AS contact_status_ts, 0 AS contact_chat_capability,
  changed AS contact_last_updated_timestamp FROM named;
CREATE VIEW IF NOT EXISTS all_data AS SELECT
  d.*, d.raw_contact_id AS name_of, c.contact_id AS contact_id, c.lookup AS lookup, c.name_raw_contact_id, c.display_name,
  c.display_name_alt, c.sort_key, c.sort_key_alt, c.display_name_source, c.phonebook_label, c.has_phone_number,
  c.in_visible_group, c.in_default_directory, c.photo_id, c.photo_uri, c.photo_thumb_uri, c.starred, c.pinned,
  c.custom_ringtone, c.send_to_voicemail, c.times_contacted, c.last_time_contacted, c.contact_last_updated_timestamp,
  NULL AS photo_file_id, NULL AS contact_presence, NULL AS contact_status, NULL AS mode,
  r.account_name, r.account_type, r.data_set, r.sourceid, r.version, r.dirty, r.deleted, 0 AS times_used, 0 AS last_time_used
  FROM data d JOIN raw_contacts r ON r._id = d.raw_contact_id JOIN contacts c ON c.contact_id = r.contact_id;
CREATE VIEW IF NOT EXISTS entities AS SELECT
  r._id AS _id, r.contact_id, r.account_name, r.account_type, r.data_set, r.sourceid, r.version, r.dirty, r.deleted,
  r.starred, d._id AS data_id, d.mimetype, d.is_primary, d.is_super_primary, d.data_version, d.data1, d.data2, d.data3,
  d.data4, d.data5, d.data6, d.data7, d.data8, d.data9, d.data10, d.data11, d.data12, d.data13, d.data14, d.data15,
  d.data_sync1, d.data_sync2, d.data_sync3, d.data_sync4
  FROM raw_contacts r LEFT JOIN data d ON d.raw_contact_id = r._id WHERE r.deleted = 0;
CREATE VIEW IF NOT EXISTS phone_lookup AS SELECT
  contact_id AS _id, contact_id, _id AS data_id, lookup, display_name, data1 AS number, data2 AS type, data3 AS label,
  data4 AS normalized_number, photo_id, photo_uri, photo_thumb_uri, starred, has_phone_number, in_visible_group,
  custom_ringtone, send_to_voicemail, times_contacted, last_time_contacted, NULL AS photo_file_id
  FROM all_data WHERE mimetype = 'vnd.android.cursor.item/phone_v2';
CREATE VIEW IF NOT EXISTS directories AS SELECT
  0 AS _id, 'com.android.providers.contacts' AS packageName, NULL AS typeResourceId, NULL AS displayName,
  'com.android.contacts' AS authority, NULL AS accountType, NULL AS accountName, 0 AS exportSupport, 0 AS shortcutSupport,
  0 AS photoSupport;
";

pub(super) const NAME: &str = "vnd.android.cursor.item/name";
pub(super) const PHONE: &str = "vnd.android.cursor.item/phone_v2";
pub(super) const EMAIL: &str = "vnd.android.cursor.item/email_v2";
pub(super) const POSTAL: &str = "vnd.android.cursor.item/postal-address_v2";
