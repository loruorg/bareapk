//! A page with a few files, for tests.

/// `lost` is one that the page cannot load.
const FILES: [(&str, &[u8]); 3] = [
    ("/image/a.dex", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]),
    ("/image/etc/hosts", b"127.0.0.1 localhost\n"),
    ("/image/lost", b"never"),
];

pub fn names() -> Vec<String> {
    FILES.iter().map(|(name, _)| (*name).to_owned()).collect()
}

pub fn size(name: &str) -> Option<u64> {
    FILES.iter().find(|(known, _)| *known == name).map(|(_, bytes)| bytes.len() as u64)
}

/// A few bytes at a time, as a page may do it.
pub fn read(name: &str, to: &mut [u8], at: u64) -> Option<usize> {
    let (_, bytes) = FILES.iter().find(|(known, _)| *known == name && !name.ends_with("lost"))?;
    let from = bytes.get(at as usize..)?;
    let count = from.len().min(to.len()).min(3);
    to[..count].copy_from_slice(&from[..count]);
    Some(count)
}
