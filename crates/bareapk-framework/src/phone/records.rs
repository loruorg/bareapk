//! What a person has saved on the phone: contacts, messages, calls and the calendar. The providers have them as rows, beside those
//! that apps make.

use super::Part;
use crate::services::provider::{List, phone_changed};

pub(super) const CONTACTS: Part = Part {
    works: &["contacts"],
    announce: |env, _| phone_changed(env, List::Contacts),
    ..Part::new("contacts")
};

pub(super) const MESSAGES: Part = Part {
    works: &["messages"],
    announce: |env, _| phone_changed(env, List::Messages),
    ..Part::new("messages")
};

pub(super) const CALLS: Part =
    Part { works: &["calls"], announce: |env, _| phone_changed(env, List::Calls), ..Part::new("calls") };

pub(super) const CALENDAR: Part = Part {
    works: &["calendar"],
    announce: |env, _| phone_changed(env, List::Calendar),
    ..Part::new("calendar")
};
