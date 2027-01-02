//! Tables and views of `CalendarContract`.

/// Changes that lead an older file to each layout. The views are made again.
pub(super) const UPGRADES: [(i64, &str); 1] = [(
    1,
    "DROP VIEW IF EXISTS all_events; DROP VIEW IF EXISTS all_attendees; DROP VIEW IF EXISTS all_reminders;
     DROP VIEW IF EXISTS all_alerts;",
)];

macro_rules! own_calendar {
    () => {
        "INSERT INTO calendars (account_name, account_type, name, calendar_displayName, calendar_color, calendar_access_level,
  sync_events, ownerAccount, isPrimary)
  SELECT 'Phone', 'LOCAL', 'My calendar', 'My calendar', -12627531, 700, 1, 'Phone', 1"
    };
}

/// Adds the calendar of the device, which belongs to no account.
pub(super) const OWN_CALENDAR: &str = own_calendar!();

/// The device has its own calendar from the start, so that apps can add events without an account.
pub(super) const TABLES: &str = concat!(
    "
CREATE TABLE IF NOT EXISTS calendars (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, account_name TEXT, account_type TEXT, _sync_id TEXT,
  dirty INTEGER NOT NULL DEFAULT 0, mutators TEXT, name TEXT, calendar_displayName TEXT, calendar_color INTEGER,
  calendar_color_index TEXT, calendar_access_level INTEGER, visible INTEGER NOT NULL DEFAULT 1,
  sync_events INTEGER NOT NULL DEFAULT 0, calendar_location TEXT, calendar_timezone TEXT, ownerAccount TEXT,
  isPrimary INTEGER, canOrganizerRespond INTEGER NOT NULL DEFAULT 1, canModifyTimeZone INTEGER DEFAULT 1,
  canPartiallyUpdate INTEGER DEFAULT 0, maxReminders INTEGER DEFAULT 5, allowedReminders TEXT DEFAULT '0,1',
  allowedAvailability TEXT DEFAULT '0,1', allowedAttendeeTypes TEXT DEFAULT '0,1,2', deleted INTEGER NOT NULL DEFAULT 0,
  cal_sync1 TEXT, cal_sync2 TEXT, cal_sync3 TEXT, cal_sync4 TEXT, cal_sync5 TEXT, cal_sync6 TEXT, cal_sync7 TEXT,
  cal_sync8 TEXT, cal_sync9 TEXT, cal_sync10 TEXT);
CREATE TABLE IF NOT EXISTS events (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, _sync_id TEXT, dirty INTEGER NOT NULL DEFAULT 0, mutators TEXT,
  lastSynced INTEGER DEFAULT 0, calendar_id INTEGER NOT NULL, title TEXT, eventLocation TEXT, description TEXT,
  eventColor INTEGER, eventColor_index TEXT, eventStatus INTEGER, selfAttendeeStatus INTEGER NOT NULL DEFAULT 0,
  dtstart INTEGER, dtend INTEGER, eventTimezone TEXT, duration TEXT, allDay INTEGER NOT NULL DEFAULT 0,
  accessLevel INTEGER NOT NULL DEFAULT 0, availability INTEGER NOT NULL DEFAULT 0, hasAlarm INTEGER NOT NULL DEFAULT 0,
  hasExtendedProperties INTEGER NOT NULL DEFAULT 0, rrule TEXT, rdate TEXT, exrule TEXT, exdate TEXT,
  original_id INTEGER, original_sync_id TEXT, originalInstanceTime INTEGER, originalAllDay INTEGER, lastDate INTEGER,
  hasAttendeeData INTEGER NOT NULL DEFAULT 0, guestsCanModify INTEGER NOT NULL DEFAULT 0,
  guestsCanInviteOthers INTEGER NOT NULL DEFAULT 1, guestsCanSeeGuests INTEGER NOT NULL DEFAULT 1, organizer TEXT,
  isOrganizer INTEGER, deleted INTEGER NOT NULL DEFAULT 0, eventEndTimezone TEXT, customAppPackage TEXT, customAppUri TEXT,
  uid2445 TEXT, sync_data1 TEXT, sync_data2 TEXT, sync_data3 TEXT, sync_data4 TEXT, sync_data5 TEXT, sync_data6 TEXT,
  sync_data7 TEXT, sync_data8 TEXT, sync_data9 TEXT, sync_data10 TEXT);
CREATE INDEX IF NOT EXISTS events_of_calendar ON events (calendar_id);
CREATE TABLE IF NOT EXISTS attendees (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, event_id INTEGER, attendeeName TEXT, attendeeEmail TEXT, attendeeStatus INTEGER,
  attendeeRelationship INTEGER, attendeeType INTEGER, attendeeIdentity TEXT, attendeeIdNamespace TEXT);
CREATE TABLE IF NOT EXISTS reminders (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, event_id INTEGER, minutes INTEGER, method INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS extendedproperties (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, event_id INTEGER, name TEXT, value TEXT);
CREATE TABLE IF NOT EXISTS calendar_alerts (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, event_id INTEGER, begin INTEGER NOT NULL, end INTEGER NOT NULL,
  alarmTime INTEGER NOT NULL, creationTime INTEGER NOT NULL DEFAULT 0, receivedTime INTEGER NOT NULL DEFAULT 0,
  notifyTime INTEGER NOT NULL DEFAULT 0, state INTEGER NOT NULL, minutes INTEGER,
  UNIQUE (alarmTime, begin, event_id));
CREATE TABLE IF NOT EXISTS colors (
  _id INTEGER PRIMARY KEY AUTOINCREMENT, account_name TEXT NOT NULL, account_type TEXT NOT NULL, data TEXT,
  color_type INTEGER NOT NULL, color_index TEXT NOT NULL, color INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sync_state (
  _id INTEGER PRIMARY KEY, account_name TEXT NOT NULL, account_type TEXT NOT NULL, data BLOB,
  UNIQUE (account_name, account_type));
CREATE TABLE IF NOT EXISTS properties (_id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, value TEXT);
INSERT INTO properties (key, value) SELECT 'timezoneType', 'auto' WHERE NOT EXISTS (SELECT 1 FROM properties);
INSERT INTO properties (key, value) SELECT 'timezoneInstances', '' WHERE NOT EXISTS (SELECT 1 FROM properties WHERE
  key = 'timezoneInstances');
CREATE TEMP TABLE IF NOT EXISTS instances (
  _id INTEGER PRIMARY KEY, event_id INTEGER, begin INTEGER, end INTEGER, startDay INTEGER, endDay INTEGER,
  startMinute INTEGER, endMinute INTEGER);
",
    own_calendar!(),
    "
  WHERE NOT EXISTS (SELECT 1 FROM sqlite_sequence WHERE name = 'calendars');
CREATE VIEW IF NOT EXISTS all_calendars AS SELECT
  _id, account_name, account_type, _sync_id, dirty, mutators, name, calendar_displayName, calendar_color,
  calendar_color_index, calendar_access_level, visible, sync_events, calendar_location, calendar_timezone, ownerAccount,
  coalesce(isPrimary, ownerAccount = account_name) AS isPrimary, canOrganizerRespond, canModifyTimeZone,
  canPartiallyUpdate, maxReminders, allowedReminders, allowedAvailability, allowedAttendeeTypes, deleted, cal_sync1,
  cal_sync2, cal_sync3, cal_sync4, cal_sync5, cal_sync6, cal_sync7, cal_sync8, cal_sync9, cal_sync10 FROM calendars;
CREATE VIEW IF NOT EXISTS all_events AS SELECT
  e._id, e._sync_id, e.dirty, e.mutators, e.lastSynced, e.calendar_id, e.title, e.eventLocation, e.description,
  e.eventColor, e.eventColor_index, e.eventStatus, e.selfAttendeeStatus, e.dtstart, e.dtend, e.eventTimezone, e.duration,
  e.allDay, e.accessLevel, e.availability, e.hasAlarm, e.hasExtendedProperties, e.rrule, e.rdate, e.exrule, e.exdate,
  e.original_id, e.original_sync_id, e.originalInstanceTime, e.originalAllDay, e.lastDate, e.hasAttendeeData,
  e.guestsCanModify, e.guestsCanInviteOthers, e.guestsCanSeeGuests, e.organizer, e.deleted, e.eventEndTimezone,
  e.customAppPackage, e.customAppUri, e.uid2445, e.sync_data1, e.sync_data2, e.sync_data3, e.sync_data4, e.sync_data5,
  e.sync_data6, e.sync_data7, e.sync_data8, e.sync_data9, e.sync_data10,
  coalesce(e.isOrganizer, e.organizer = c.ownerAccount) AS isOrganizer,
  coalesce(e.eventColor, c.calendar_color) AS displayColor, c.account_name, c.account_type, c.calendar_displayName,
  c.calendar_color, c.calendar_color_index, c.calendar_access_level, c.visible, c.sync_events, c.calendar_timezone,
  c.ownerAccount, c.isPrimary, c.canOrganizerRespond, c.canModifyTimeZone, c.canPartiallyUpdate, c.maxReminders,
  c.allowedReminders, c.allowedAvailability, c.allowedAttendeeTypes, c.cal_sync1, c.cal_sync2, c.cal_sync3, c.cal_sync4,
  c.cal_sync5, c.cal_sync6, c.cal_sync7, c.cal_sync8, c.cal_sync9, c.cal_sync10
  FROM events e JOIN all_calendars c ON c._id = e.calendar_id;
CREATE TEMP VIEW IF NOT EXISTS all_instances AS SELECT
  i._id AS _id, i.event_id, i.begin, i.end, i.startDay, i.endDay, i.startMinute, i.endMinute, e._sync_id, e.dirty,
  e.calendar_id, e.title, e.eventLocation, e.description, e.eventColor, e.eventColor_index, e.eventStatus,
  e.selfAttendeeStatus, e.dtstart, e.dtend, e.eventTimezone, e.duration, e.allDay, e.accessLevel, e.availability,
  e.hasAlarm, e.hasExtendedProperties, e.rrule, e.rdate, e.exrule, e.exdate, e.original_id, e.original_sync_id,
  e.originalInstanceTime, e.originalAllDay, e.lastDate, e.hasAttendeeData, e.guestsCanModify, e.guestsCanInviteOthers,
  e.guestsCanSeeGuests, e.organizer, e.isOrganizer, e.deleted, e.eventEndTimezone, e.customAppPackage, e.customAppUri,
  e.uid2445, e.displayColor, e.account_name, e.account_type, e.calendar_displayName, e.calendar_color,
  e.calendar_color_index, e.calendar_access_level, e.visible, e.calendar_timezone, e.ownerAccount, e.isPrimary,
  e.canOrganizerRespond, e.canModifyTimeZone, e.canPartiallyUpdate, e.maxReminders, e.allowedReminders,
  e.allowedAvailability, e.allowedAttendeeTypes
  FROM instances i JOIN all_events e ON e._id = i.event_id;
CREATE VIEW IF NOT EXISTS all_attendees AS SELECT
  a._id AS _id, a.event_id, a.attendeeName, a.attendeeEmail, a.attendeeStatus, a.attendeeRelationship, a.attendeeType,
  a.attendeeIdentity, a.attendeeIdNamespace, e.title, e.description, e.eventLocation, e.eventStatus, e.selfAttendeeStatus,
  e.dtstart, e.dtend, e.duration, e.eventTimezone, e.allDay, e.accessLevel, e.availability, e.hasAlarm, e.rrule, e.rdate,
  e.exrule, e.exdate, e.original_id, e.lastDate, e.organizer, e.deleted, e.calendar_id, e.calendar_displayName,
  e.calendar_color, e.calendar_access_level, e.visible, e.ownerAccount, e.account_name, e.account_type
  FROM attendees a JOIN all_events e ON e._id = a.event_id;
CREATE VIEW IF NOT EXISTS all_reminders AS SELECT
  r._id AS _id, r.event_id, r.minutes, r.method, e.title, e.description, e.eventLocation, e.eventStatus,
  e.selfAttendeeStatus, e.dtstart, e.dtend, e.duration, e.eventTimezone, e.allDay, e.accessLevel, e.availability,
  e.hasAlarm, e.rrule, e.rdate, e.exrule, e.exdate, e.original_id, e.lastDate, e.organizer, e.deleted, e.calendar_id,
  e.calendar_displayName, e.calendar_color, e.calendar_access_level, e.visible, e.ownerAccount, e.account_name,
  e.account_type FROM reminders r JOIN all_events e ON e._id = r.event_id;
CREATE VIEW IF NOT EXISTS all_alerts AS SELECT
  a._id AS _id, a.event_id, a.begin, a.end, a.alarmTime, a.creationTime, a.receivedTime, a.notifyTime, a.state,
  a.minutes, e.title, e.description, e.eventLocation, e.eventStatus, e.selfAttendeeStatus, e.dtstart, e.dtend, e.duration,
  e.eventTimezone, e.allDay, e.accessLevel, e.availability, e.hasAlarm, e.rrule, e.rdate, e.original_id, e.lastDate,
  e.organizer, e.calendar_id, e.calendar_displayName, e.calendar_color, e.displayColor, e.calendar_access_level,
  e.visible, e.ownerAccount FROM calendar_alerts a JOIN all_events e ON e._id = a.event_id;
CREATE TRIGGER IF NOT EXISTS event_gone AFTER DELETE ON events BEGIN
  DELETE FROM attendees WHERE event_id = old._id;
  DELETE FROM reminders WHERE event_id = old._id;
  DELETE FROM extendedproperties WHERE event_id = old._id;
  DELETE FROM calendar_alerts WHERE event_id = old._id;
END;
CREATE TRIGGER IF NOT EXISTS calendar_gone AFTER DELETE ON calendars BEGIN
  DELETE FROM events WHERE calendar_id = old._id;
END;
CREATE TRIGGER IF NOT EXISTS reminder_new AFTER INSERT ON reminders BEGIN
  UPDATE events SET hasAlarm = 1 WHERE _id = new.event_id;
END;
CREATE TRIGGER IF NOT EXISTS reminder_gone AFTER DELETE ON reminders BEGIN
  UPDATE events SET hasAlarm = EXISTS (SELECT 1 FROM reminders WHERE event_id = old.event_id) WHERE _id = old.event_id;
END;
CREATE TRIGGER IF NOT EXISTS event_named AFTER UPDATE OF _sync_id ON events BEGIN
  UPDATE events SET original_sync_id = new._sync_id WHERE original_id = old._id;
END;
CREATE TRIGGER IF NOT EXISTS property_new AFTER INSERT ON extendedproperties BEGIN
  UPDATE events SET hasExtendedProperties = 1 WHERE _id = new.event_id;
END;
"
);
