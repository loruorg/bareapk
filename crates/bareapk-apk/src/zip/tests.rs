use super::*;

/// Writes archives, also wrong ones.
#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    central: Vec<u8>,
    count: u16,
}

struct Item<'a> {
    name: &'a str,
    data: &'a [u8],
    method: u16,
    flags: u16,
    descriptor: bool,
    zip64: bool,
    extra: usize,
}

impl<'a> Item<'a> {
    fn new(name: &'a str, data: &'a [u8]) -> Self {
        Self { name, data, method: 0, flags: 0, descriptor: false, zip64: false, extra: 0 }
    }
}

impl Writer {
    fn add(&mut self, item: Item) -> &mut Self {
        let header_at = self.out.len() as u32;
        let packed = if item.method == 8 {
            miniz_oxide::deflate::compress_to_vec(item.data, 6)
        } else {
            item.data.to_vec()
        };
        let crc = crc::crc32(item.data);
        let flags = item.flags | if item.descriptor { FLAG_DESCRIPTOR } else { 0 };
        let sizes = |hidden: bool| {
            let (c, u) = if hidden { (0, 0) } else { (packed.len() as u32, item.data.len() as u32) };
            [if hidden { 0 } else { crc }, c, u].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>()
        };
        let head = |out: &mut Vec<u8>| {
            out.extend(20u16.to_le_bytes());
            out.extend(flags.to_le_bytes());
            out.extend(item.method.to_le_bytes());
            out.extend(0u32.to_le_bytes());
        };
        self.out.extend(LOCAL.to_le_bytes());
        head(&mut self.out);
        self.out.extend(sizes(item.descriptor));
        self.out.extend((item.name.len() as u16).to_le_bytes());
        self.out.extend((item.extra as u16).to_le_bytes());
        self.out.extend(item.name.as_bytes());
        self.out.extend(std::iter::repeat_n(0, item.extra));
        self.out.extend(&packed);
        if item.descriptor {
            self.out.extend(0x0807_4b50u32.to_le_bytes());
            self.out.extend(sizes(false));
        }
        self.central.extend(CENTRAL.to_le_bytes());
        self.central.extend(20u16.to_le_bytes());
        head(&mut self.central);
        if item.zip64 {
            self.central.extend(crc.to_le_bytes());
            self.central.extend([0xff; 8]);
        } else {
            self.central.extend(sizes(false));
        }
        self.central.extend((item.name.len() as u16).to_le_bytes());
        self.central.extend(if item.zip64 { 28u16 } else { 0 }.to_le_bytes());
        self.central.extend([0; 10]);
        self.central.extend(if item.zip64 { u32::MAX } else { header_at }.to_le_bytes());
        self.central.extend(item.name.as_bytes());
        if item.zip64 {
            self.central.extend(1u16.to_le_bytes());
            self.central.extend(24u16.to_le_bytes());
            for v in [item.data.len() as u64, packed.len() as u64, header_at.into()] {
                self.central.extend(v.to_le_bytes());
            }
        }
        self.count += 1;
        self
    }

    fn finish(&self, comment: &[u8], zip64: bool) -> Vec<u8> {
        let mut out = self.out.clone();
        let (at, len) = (out.len(), self.central.len());
        out.extend(&self.central);
        if zip64 {
            let at64 = out.len() as u64;
            out.extend(EOCD64.to_le_bytes());
            out.extend(44u64.to_le_bytes());
            out.extend([0; 12]);
            for v in [self.count.into(), self.count.into(), len as u64, at as u64] {
                out.extend(v.to_le_bytes());
            }
            out.extend(EOCD64_LOCATOR.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend(at64.to_le_bytes());
            out.extend(1u32.to_le_bytes());
        }
        out.extend(EOCD.to_le_bytes());
        out.extend([0; 4]);
        let count = if zip64 { u16::MAX } else { self.count };
        out.extend(count.to_le_bytes());
        out.extend(count.to_le_bytes());
        out.extend(if zip64 { u32::MAX } else { len as u32 }.to_le_bytes());
        out.extend(if zip64 { u32::MAX } else { at as u32 }.to_le_bytes());
        out.extend((comment.len() as u16).to_le_bytes());
        out.extend(comment);
        out
    }
}

fn sample() -> Writer {
    let mut w = Writer::default();
    w.add(Item::new("a.txt", b"stored"));
    w.add(Item { method: 8, ..Item::new("dir/b.txt", &[7; 5000]) });
    w.add(Item { method: 8, descriptor: true, ..Item::new("c", b"with a descriptor") });
    w.add(Item { zip64: true, method: 8, ..Item::new("d", b"with 64-bit sizes") });
    w
}

fn check_sample(zip: &Archive) {
    assert_eq!(zip.entries().len(), 4);
    assert_eq!(zip.read_name("a.txt").unwrap(), &b"stored"[..]);
    assert_eq!(zip.read_name("dir/b.txt").unwrap(), vec![7; 5000]);
    assert_eq!(zip.read_name("c").unwrap(), &b"with a descriptor"[..]);
    assert_eq!(zip.read_name("d").unwrap(), &b"with 64-bit sizes"[..]);
    assert!(zip.read_name("dir").unwrap_err().is_not_found());
    for entry in zip.entries() {
        zip.read_checked(&entry).unwrap();
    }
}

#[test]
fn reads_each_form() {
    check_sample(&Archive::new(sample().finish(b"", false).into()).unwrap());
    check_sample(&Archive::new(sample().finish(b"a comment", false).into()).unwrap());
    check_sample(&Archive::new(sample().finish(b"", true).into()).unwrap());
}

#[test]
fn ignores_what_android_ignores() {
    let mut w = Writer::default();
    w.add(Item { flags: 1, ..Item::new("encrypted flag", b"plain") });
    w.add(Item { method: 0x1234, ..Item::new("odd method", b"is stored") });
    let zip = Archive::new(w.finish(b"", false).into()).unwrap();
    assert_eq!(zip.read_name("encrypted flag").unwrap(), &b"plain"[..]);
    assert_eq!(zip.read_name("odd method").unwrap(), &b"is stored"[..]);
}

#[test]
fn refuses_what_android_refuses() {
    let mut twice = Writer::default();
    twice.add(Item::new("same", b"1")).add(Item::new("same", b"2"));
    assert!(Archive::new(twice.finish(b"", false).into()).unwrap_err().to_string().contains("two entries"));

    let mut data = sample().finish(b"", false);
    data[LOCAL_LEN] = b'x';
    let zip = Archive::new(data.into()).unwrap();
    assert!(zip.read_name("a.txt").unwrap_err().to_string().contains("another name"));

    let mut data = sample().finish(b"", false);
    data[14] ^= 1;
    let zip = Archive::new(data.into()).unwrap();
    assert!(zip.read_name("a.txt").unwrap_err().to_string().contains("other sizes"));
}

#[test]
fn finds_wrong_alignment() {
    let mut w = Writer::default();
    w.add(Item { extra: 1, ..Item::new("aa", b"12345678") });
    w.add(Item { extra: 3, ..Item::new("lib/x.so", b"1234") });
    let zip = Archive::new(w.finish(b"", false).into()).unwrap();
    let names = zip.misaligned(4096).unwrap().iter().map(|e| zip.name(e).into_owned()).collect::<Vec<_>>();
    assert_eq!(names, ["aa", "lib/x.so"]);
}

#[test]
fn damaged_data_gives_errors_only() {
    let good = sample().finish(b"", true);
    for at in 0..good.len() {
        for value in [0, 1, 0x7f, 0xff] {
            let mut data = good.clone();
            data[at] = value;
            read_all(data);
        }
        read_all(good[..at].to_vec());
        read_all(good[at..].to_vec());
    }
}

fn read_all(data: Vec<u8>) {
    if let Ok(zip) = Archive::new(data.into()) {
        for entry in zip.entries() {
            let _ = zip.read_checked(&entry);
        }
    }
}
