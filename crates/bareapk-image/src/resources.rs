//! The files of the boot JARs that are no code, such as `java/security/security.properties`, in one ZIP.

use std::collections::BTreeSet;

use bareapk_apk::zip::Archive;

use crate::Result;

/// Collects files and writes them without compression. The first JAR that has a name wins, as on a device.
#[derive(Default)]
pub(crate) struct Resources {
    names: BTreeSet<String>,
    body: Vec<u8>,
    directory: Vec<u8>,
}

/// 1 January 1980, the first day that the format can tell.
const DATE: u16 = 0x21;

impl Resources {
    pub fn add(&mut self, jar: &Archive) -> Result<()> {
        for entry in jar.entries() {
            let name = jar.name(&entry).into_owned();
            let is_code = name.ends_with(".dex") || name.ends_with('/') || name.starts_with("META-INF/");
            if is_code || self.names.contains(&name) {
                continue;
            }
            let data = jar.read_checked(&entry)?;
            self.put(&name, &data);
            self.names.insert(name);
        }
        Ok(())
    }

    fn put(&mut self, name: &str, data: &[u8]) {
        let at = self.body.len() as u32;
        let size = (data.len() as u32).to_le_bytes();
        // What both headers have: version, flags, method, time, date, checksum, sizes and the length of the name.
        let mut common = vec![10, 0, 0, 8, 0, 0, 0, 0];
        common.extend(DATE.to_le_bytes());
        common.extend(crc32(data).to_le_bytes());
        common.extend(size);
        common.extend(size);
        common.extend((name.len() as u16).to_le_bytes());
        common.extend([0, 0]);
        self.body.extend(b"PK\x03\x04");
        self.body.extend(&common);
        self.body.extend(name.as_bytes());
        self.body.extend(data);
        self.directory.extend(b"PK\x01\x02\x0a\x00");
        self.directory.extend(&common);
        self.directory.extend([0; 10]);
        self.directory.extend(at.to_le_bytes());
        self.directory.extend(name.as_bytes());
    }

    /// The finished archive, or None if there is nothing in it.
    pub fn finish(self) -> Option<Vec<u8>> {
        if self.names.is_empty() {
            return None;
        }
        let mut out = self.body;
        let at = (out.len() as u32).to_le_bytes();
        let count = (self.names.len() as u16).to_le_bytes();
        out.extend(&self.directory);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend(count);
        out.extend(count);
        out.extend((self.directory.len() as u32).to_le_bytes());
        out.extend(at);
        out.extend([0, 0]);
        Some(out)
    }
}

fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |crc, b| {
        (0..8).fold(crc ^ u32::from(*b), |c, _| if c & 1 != 0 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reader_finds_the_files() {
        let mut first = Resources::default();
        for (name, data) in [("a/b.properties", &b"x=1"[..]), ("classes.dex", b"code"), ("META-INF/M", b"no")]
        {
            first.put(name, data);
            first.names.insert(name.into());
        }
        let jar = Archive::new(first.finish().unwrap().into()).unwrap();
        let mut all = Resources::default();
        all.add(&jar).unwrap();
        all.add(&jar).unwrap();
        let made = Archive::new(all.finish().unwrap().into()).unwrap();
        assert_eq!(made.entries().len(), 1);
        assert_eq!(&*made.read_checked(&made.find("a/b.properties").unwrap()).unwrap(), b"x=1");
        assert!(Resources::default().finish().is_none());
    }
}
