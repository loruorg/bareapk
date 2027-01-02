//! What a person has saved on the phone: contacts, messages, calls and the calendar.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A contact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Contact {
    pub name: String,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub numbers: Option<Vec<String>>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emails: Option<Vec<String>>,
}

/// A text message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Message {
    /// Of the other person.
    pub number: String,
    pub text: String,

    /// Milliseconds since 1970.
    pub at: u64,

    /// Sent by the phone. Without it: received.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_sent: Option<bool>,

    /// Without it: read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_read: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[allow(missing_docs)]
pub enum CallKind {
    Incoming,
    Outgoing,
    Missed,
}

/// A call of the list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Call {
    pub number: String,

    /// Milliseconds since 1970.
    pub at: u64,

    /// How long they talked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
    pub kind: CallKind,
}

/// An event of the calendar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[allow(missing_docs)]
pub struct Event {
    pub title: String,

    /// Milliseconds since 1970.
    pub starts_at: u64,

    /// Milliseconds since 1970.
    pub ends_at: u64,

    /// From one midnight to another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_all_day: Option<bool>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
}
