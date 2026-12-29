//! The little of DER that certificates and signature files need. Values are given back as slices of the input.

#[derive(Clone, Copy, Debug)]
pub(super) struct Item<'a> {
    pub tag: u8,
    pub body: &'a [u8],
    /// Tag, length and body.
    pub whole: &'a [u8],
}

pub(super) const INTEGER: u8 = 0x02;
pub(super) const OCTETS: u8 = 0x04;
pub(super) const OID: u8 = 0x06;
pub(super) const SEQUENCE: u8 = 0x30;
pub(super) const SET: u8 = 0x31;
/// `[0]` around other items.
pub(super) const CONTEXT_0: u8 = 0xa0;

/// Reads one item after the other.
#[derive(Clone, Copy, Debug)]
pub(super) struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn next(&mut self) -> Option<Item<'a>> {
        let data = self.0;
        let (tag, first) = (*data.first()?, usize::from(*data.get(1)?));
        let (len, start) = if first < 0x80 {
            (first, 2)
        } else {
            let count = first & 0x7f;
            if !(1..=4).contains(&count) {
                return None;
            }
            let bytes = data.get(2..2 + count)?;
            (bytes.iter().fold(0, |n, b| n << 8 | usize::from(*b)), 2 + count)
        };
        let end = start.checked_add(len)?;
        let item = Item { tag, body: data.get(start..end)?, whole: &data[..end] };
        self.0 = &data[end..];
        Some(item)
    }

    /// The next item, if it has this tag.
    pub fn expect(&mut self, tag: u8) -> Option<Item<'a>> {
        let mut ahead = *self;
        let item = ahead.next().filter(|item| item.tag == tag)?;
        *self = ahead;
        Some(item)
    }
}

impl<'a> Item<'a> {
    pub fn read(self) -> Reader<'a> {
        Reader(self.body)
    }
}

/// The parts of a certificate that signatures need.
#[derive(Clone, Copy, Debug)]
pub(super) struct Certificate<'a> {
    pub serial: &'a [u8],
    pub issuer: &'a [u8],
    /// `SubjectPublicKeyInfo` in DER.
    pub public_key: &'a [u8],
}

pub(super) fn certificate(der: &[u8]) -> Option<Certificate<'_>> {
    let mut tbs = Reader(der).expect(SEQUENCE)?.read().expect(SEQUENCE)?.read();
    // The version is optional.
    tbs.expect(CONTEXT_0);
    let serial = tbs.expect(INTEGER)?.whole;
    tbs.expect(SEQUENCE)?;
    let issuer = tbs.expect(SEQUENCE)?.whole;
    tbs.expect(SEQUENCE)?;
    tbs.expect(SEQUENCE)?;
    Some(Certificate { serial, issuer, public_key: tbs.expect(SEQUENCE)?.whole })
}
