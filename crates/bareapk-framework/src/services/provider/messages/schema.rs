//! Tables and views of `Telephony`: short messages, multimedia messages and conversations.

pub(super) const TABLES: &str = "
CREATE TABLE IF NOT EXISTS sms (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, thread_id INTEGER, address TEXT, person INTEGER, date INTEGER, date_sent INTEGER DEFAULT 0,
  protocol INTEGER, read INTEGER DEFAULT 0, status INTEGER DEFAULT -1, type INTEGER, reply_path_present INTEGER, subject TEXT,
  body TEXT, service_center TEXT, locked INTEGER DEFAULT 0, sub_id INTEGER DEFAULT -1, error_code INTEGER DEFAULT 0,
  creator TEXT, seen INTEGER DEFAULT 0);
CREATE INDEX IF NOT EXISTS sms_of_thread ON sms (thread_id, date);
CREATE TABLE IF NOT EXISTS pdu (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, thread_id INTEGER, date INTEGER, date_sent INTEGER DEFAULT 0, msg_box INTEGER,
  read INTEGER DEFAULT 0, m_id TEXT, sub TEXT, sub_cs INTEGER, ct_t TEXT, ct_l TEXT, exp INTEGER, m_cls TEXT, m_type INTEGER,
  v INTEGER, m_size INTEGER, pri INTEGER, rr INTEGER, rpt_a INTEGER, resp_st INTEGER, st INTEGER, tr_id TEXT, retr_st INTEGER,
  retr_txt TEXT, retr_txt_cs INTEGER, read_status INTEGER, ct_cls INTEGER, resp_txt TEXT, d_tm INTEGER, d_rpt INTEGER,
  locked INTEGER DEFAULT 0, sub_id INTEGER DEFAULT -1, seen INTEGER DEFAULT 0, creator TEXT, text_only INTEGER DEFAULT 0);
CREATE TABLE IF NOT EXISTS part (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, mid INTEGER, seq INTEGER DEFAULT 0, ct TEXT, name TEXT, chset INTEGER, cd TEXT, fn TEXT,
  cid TEXT, cl TEXT, ctt_s INTEGER, ctt_t TEXT, _data TEXT, text TEXT);
CREATE TABLE IF NOT EXISTS addr (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id INTEGER, contact_id INTEGER, address TEXT, type INTEGER, charset INTEGER);
CREATE TABLE IF NOT EXISTS canonical_addresses (_id INTEGER PRIMARY KEY AUTOINCREMENT, address TEXT UNIQUE);
CREATE TABLE IF NOT EXISTS thread (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, recipient_ids TEXT UNIQUE, archived INTEGER DEFAULT 0, type INTEGER DEFAULT 0);
CREATE VIEW IF NOT EXISTS messages AS
  SELECT _id, thread_id, date, date_sent, read, seen, locked, sub_id, type, address, body, person, status, subject, protocol,
    service_center, error_code, NULL AS msg_box, NULL AS m_type, NULL AS sub, NULL AS sub_cs, NULL AS m_id, 'sms' AS transport_type,
    date AS normalized_date FROM sms
  UNION ALL SELECT _id, thread_id, date, date_sent, read, seen, locked, sub_id, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, 0,
    msg_box, m_type, sub, sub_cs, m_id, 'mms', date * 1000 FROM pdu;
CREATE VIEW IF NOT EXISTS threads AS SELECT
  t._id, t.recipient_ids, t.archived, t.type,
  coalesce((SELECT max(normalized_date) FROM messages WHERE thread_id = t._id), 0) AS date,
  (SELECT count(*) FROM messages WHERE thread_id = t._id) AS message_count,
  (SELECT coalesce(body, sub) FROM messages WHERE thread_id = t._id ORDER BY normalized_date DESC LIMIT 1) AS snippet,
  0 AS snippet_cs, NOT EXISTS (SELECT 1 FROM messages WHERE thread_id = t._id AND read = 0) AS read, 0 AS error,
  EXISTS (SELECT 1 FROM part JOIN pdu ON part.mid = pdu._id WHERE pdu.thread_id = t._id
    AND ct NOT IN ('text/plain', 'application/smil')) AS has_attachment FROM thread t;
CREATE VIEW IF NOT EXISTS last_messages AS SELECT m.* FROM messages m WHERE m.normalized_date =
  (SELECT max(normalized_date) FROM messages WHERE thread_id = m.thread_id) GROUP BY m.thread_id;
CREATE VIEW IF NOT EXISTS sms_threads AS SELECT thread_id, count(*) AS msg_count, body AS snippet, max(date) AS date
  FROM sms GROUP BY thread_id;
CREATE TRIGGER IF NOT EXISTS sms_gone AFTER DELETE ON sms BEGIN
  DELETE FROM thread WHERE _id = old.thread_id AND NOT EXISTS (SELECT 1 FROM messages WHERE thread_id = old.thread_id);
END;
CREATE TRIGGER IF NOT EXISTS pdu_gone AFTER DELETE ON pdu BEGIN
  DELETE FROM thread WHERE _id = old.thread_id AND NOT EXISTS (SELECT 1 FROM messages WHERE thread_id = old.thread_id);
END;
";
