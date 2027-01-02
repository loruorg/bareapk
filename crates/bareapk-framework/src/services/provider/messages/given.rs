//! The text messages that the phone has from the start.

use bareapk_control::phone::Message;
use bareapk_sql::Value;
use bareapk_vm::{Env, Thrown};

use super::super::given::{List, dialed, follow, time};
use super::super::rows::{Row, Store};
use super::{INBOX, Messages};
use crate::services::telephony;

/// `Telephony.Sms.MESSAGE_TYPE_SENT`.
const SENT: i64 = 2;

/// A message without a word about it has been read.
fn row_of(message: &Message, card: Option<i32>) -> Row {
    let is_sent = message.is_sent.unwrap_or_default();
    let is_read = Value::from(message.is_read.unwrap_or(true));
    let at = Value::Int(time(message.at));
    let mut row = vec![
        ("address", Value::from(dialed(&message.number).as_str())),
        ("body", Value::from(message.text.as_str())),
        ("date", at.clone()),
        ("type", Value::Int(if is_sent { SENT } else { INBOX })),
        ("read", is_read.clone()),
        ("seen", is_read),
    ];
    if !is_sent {
        // What the network has said about it.
        row.extend([("date_sent", at), ("protocol", Value::Int(0)), ("reply_path_present", Value::Int(0))]);
    }
    row.extend(card.map(|card| ("sub_id", Value::Int(card.into()))));
    row.into_iter().map(|(name, value)| (name.to_owned(), value)).collect()
}

impl List for Messages {
    type Entry = Message;

    /// A conversation without a message is gone.
    const ADDS_FIRST: bool = true;

    fn store(&self) -> &Store {
        &self.store
    }

    fn entries(&self) -> Vec<Message> {
        let mut all = self.session.device.phone().messages.clone().unwrap_or_default();
        all.sort_by_key(|message| message.at);
        all
    }

    fn add(&self, env: &Env, message: &Message) -> Result<i64, Thrown> {
        Self::add(self, env, row_of(message, telephony::card_of(&self.session.device)))
    }

    fn remove(&self, env: &Env, row: i64) -> Result<(), Thrown> {
        self.store.sql(env, "DELETE FROM sms WHERE _id = ?", &[Value::Int(row)]).map(drop)
    }
}

impl Messages {
    /// Brings the messages to those that the phone has now, and tells who watches them.
    pub(in super::super) fn phone_changed(&self, env: &Env) -> Result<(), Thrown> {
        follow(env, self)?;
        self.changed(env, "sms")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::provider::rows::text_of;

    #[test]
    fn a_message_has_its_box() {
        let message = Message {
            number: "+1 555 555 0101".into(),
            text: "See you at 8".into(),
            at: 1_704_000_000_000,
            is_sent: None,
            is_read: Some(false),
        };
        let row = row_of(&message, Some(1));
        let of = |name: &str| text_of(&row, name).unwrap_or_default();
        assert_eq!(
            ["address", "type", "read", "seen", "sub_id"].map(of),
            ["+15555550101", "1", "0", "0", "1"]
        );
        assert_eq!(of("date"), of("date_sent"));

        let row = row_of(&Message { is_sent: Some(true), is_read: None, ..message }, None);
        let of = |name: &str| text_of(&row, name).unwrap_or_default();
        assert_eq!(["type", "read", "date_sent", "protocol", "sub_id"].map(of), ["2", "1", "", "", ""]);
    }
}
