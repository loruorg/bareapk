//! Questions in the form of DNS. Apps send them when they want more than the addresses of a name, or an answer that they can
//! wait for together with other descriptors.

use std::net::IpAddr;

use crate::Os;
use crate::abi::{AF_INET, AF_INET6};
use crate::errno::Errno;
use crate::net::Lookup;

const HEAD: usize = 12;
const INTERNET: u16 = 1;
/// Kinds of records: an address of version 4, and one of version 6.
const A: u16 = 1;
const AAAA: u16 = 28;
/// How long an app may keep an address. The resolver of the host does not say it.
const SECONDS: u32 = 60;

/// Results of a question.
const DONE: u8 = 0;
const TRY_AGAIN: u8 = 2;
const NO_NAME: u8 = 3;
const NOT_KNOWN: u8 = 4;

struct Question<'a> {
    name: String,
    kind: u16,
    class: u16,
    /// Its bytes, which the answer has too.
    bytes: &'a [u8],
}

fn read(message: &[u8]) -> Option<Question<'_>> {
    let word = |at: usize| Some(u16::from_be_bytes(message.get(at..at + 2)?.try_into().ok()?));
    if word(4)? != 1 {
        return None;
    }
    let (mut at, mut labels) = (HEAD, Vec::new());
    loop {
        let len = usize::from(*message.get(at)?);
        at += 1;
        if len == 0 {
            break;
        }
        // A question has its name as a whole, so no part leads to another place.
        labels.push(std::str::from_utf8(message.get(at..at + len).filter(|_| len < 64)?).ok()?);
        at += len;
    }
    let bytes = message.get(HEAD..at + 4)?;
    Some(Question { name: labels.join("."), kind: word(at)?, class: word(at + 2)?, bytes })
}

impl Os {
    /// Answers a question, and gives the result as a number in front of the message. Only the resolver of the host knows its
    /// servers, and it has nothing but addresses. So all other questions get the answer of a server that does not know them.
    pub(crate) fn answer_query(&self, message: &[u8]) -> Result<(u8, Vec<u8>), Errno> {
        let question = read(message).ok_or(Errno::EINVAL)?;
        let family = match (question.class, question.kind) {
            (INTERNET, A) => Some(AF_INET),
            (INTERNET, AAAA) => Some(AF_INET6),
            _ => None,
        };
        let found = family.map(|family| self.resolve(&question.name, family));
        let (result, found) = match found {
            None => (NOT_KNOWN, vec![]),
            Some(Ok(all)) => (DONE, all),
            Some(Err(Lookup::NoData)) => (DONE, vec![]),
            Some(Err(Lookup::NoName)) => (NO_NAME, vec![]),
            Some(Err(Lookup::TryAgain)) => (TRY_AGAIN, vec![]),
        };
        let mut out = message[..2].to_vec();
        // An answer, with the wish of the question and the word that the server asks others.
        out.extend([0x80 | message[2] & 0x79, 0x80 | result]);
        for count in [1, found.len() as u16, 0, 0] {
            out.extend(count.to_be_bytes());
        }
        out.extend(question.bytes);
        for ip in found {
            let address = match ip {
                IpAddr::V4(a) => a.octets().to_vec(),
                IpAddr::V6(a) => a.octets().to_vec(),
            };
            // The name is that of the question, behind the head.
            out.extend([0xc0, HEAD as u8]);
            out.extend(question.kind.to_be_bytes());
            out.extend(INTERNET.to_be_bytes());
            out.extend(SECONDS.to_be_bytes());
            out.extend((address.len() as u16).to_be_bytes());
            out.extend(address);
        }
        Ok((result, out))
    }
}
