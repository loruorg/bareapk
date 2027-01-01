//! What tests report in the binary form of `am instrument -m`, the messages of Android's `instrumentation_data.proto`. Each report
//! is a part of one message `Session`, so a reader can take them as they come.

use crate::device::{Kind, Report, Said};

/// Wire types of a field.
const NUMBER: u64 = 0;
const EIGHT_BYTES: u64 = 1;
const PART: u64 = 2;
const FOUR_BYTES: u64 = 5;

/// Fields of `Session`.
const TEST_STATUS: u64 = 1;
const SESSION_STATUS: u64 = 2;
/// Fields that `TestStatus` and `SessionStatus` share.
const RESULT_CODE: u64 = 3;
const RESULTS: u64 = 4;
/// Fields of `SessionStatus`, and the values of the first.
const STATUS_CODE: u64 = 1;
const FINISHED: u64 = 0;
const ABORTED: u64 = 1;
const ERROR_TEXT: u64 = 2;

/// One message while it is written.
#[derive(Default)]
struct Message(Vec<u8>);

impl Message {
    fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn head(&mut self, field: u64, wire: u64) {
        self.varint((field << 3) | wire);
    }

    /// A number whose sign is in the lowest bit.
    fn signed(&mut self, field: u64, value: i64) {
        self.head(field, NUMBER);
        self.varint(((value << 1) ^ (value >> 63)) as u64);
    }

    fn part(&mut self, field: u64, data: &[u8]) {
        self.head(field, PART);
        self.varint(data.len() as u64);
        self.0.extend_from_slice(data);
    }

    /// The value of a `ResultsBundleEntry`, if it is a number.
    fn number(&mut self, said: &Said) -> Option<()> {
        match said.kind {
            Kind::Text => return None,
            Kind::Int => self.signed(3, said.text.parse::<i32>().ok()?.into()),
            Kind::Long => self.signed(6, said.text.parse().ok()?),
            Kind::Float => {
                let value: f32 = said.text.parse().ok()?;
                self.head(4, FOUR_BYTES);
                self.0.extend(value.to_le_bytes());
            }
            Kind::Double => {
                let value: f64 = said.text.parse().ok()?;
                self.head(5, EIGHT_BYTES);
                self.0.extend(value.to_le_bytes());
            }
        }
        Some(())
    }
}

/// `ResultsBundle`
fn bundle(values: &[Said]) -> Vec<u8> {
    let mut out = Message::default();
    for said in values {
        let mut entry = Message::default();
        entry.part(1, said.name.as_bytes());
        if entry.number(said).is_none() {
            entry.part(2, said.text.as_bytes());
        }
        out.part(1, &entry.0);
    }
    out.0
}

pub(super) fn report(report: &Report) -> Vec<u8> {
    let (mut own, mut out) = (Message::default(), Message::default());
    let (field, code, values) = match report {
        Report::Status { code, values } => (TEST_STATUS, code, values),
        Report::Finished { code, values } => {
            own.head(STATUS_CODE, NUMBER);
            own.varint(FINISHED);
            (SESSION_STATUS, code, values)
        }
    };
    own.signed(RESULT_CODE, (*code).into());
    own.part(RESULTS, &bundle(values));
    out.part(field, &own.0);
    out.0
}

/// The tests did not begin, or nobody hears their end.
pub(super) fn failure(reason: &str) -> Vec<u8> {
    let (mut own, mut out) = (Message::default(), Message::default());
    own.head(STATUS_CODE, NUMBER);
    own.varint(ABORTED);
    own.part(ERROR_TEXT, reason.as_bytes());
    out.part(SESSION_STATUS, &own.0);
    out.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_keep_their_kind() {
        let said = |kind, text: &str| Said { name: "n".into(), kind, text: text.into() };
        let bytes = |kind, text| bundle(&[said(kind, text)]);
        assert_eq!(bytes(Kind::Text, "7"), b"\x0a\x06\x0a\x01n\x12\x017");
        assert_eq!(bytes(Kind::Int, "-2"), b"\x0a\x05\x0a\x01n\x18\x03");
        assert_eq!(bytes(Kind::Long, "300"), b"\x0a\x06\x0a\x01n\x30\xd8\x04");
        assert_eq!(bytes(Kind::Float, "1.0"), b"\x0a\x08\x0a\x01n\x25\x00\x00\x80\x3f");
        assert_eq!(bytes(Kind::Double, "Infinity"), b"\x0a\x0c\x0a\x01n\x29\x00\x00\x00\x00\x00\x00\xf0\x7f");
    }

    #[test]
    fn a_failure_ends_the_session() {
        assert_eq!(failure("no"), b"\x12\x06\x08\x01\x12\x02no");
    }
}
