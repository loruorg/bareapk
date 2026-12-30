//! The lists of HLS: which short files make a film, or which lists have the same film in other sizes.

/// How a file is encrypted: the address of the key, and the start value.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub address: String,
    pub start: Option<u128>,
}

/// A part of a file: its length, and where it starts.
type Range = (u64, u64);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Segment {
    pub address: String,
    pub range: Option<Range>,
    /// In microseconds.
    pub length: i64,
    /// What stands in front of the content, for files that do not repeat it.
    pub head: Option<(String, Option<Range>)>,
    pub key: Option<Key>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct List {
    /// Number of the first file. A list that changes counts on.
    pub first: u64,
    pub segments: Vec<Segment>,
    /// The longest file, in microseconds.
    pub longest: i64,
    /// Nothing more comes.
    pub is_whole: bool,
}

/// One size of a film.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Variant {
    pub address: String,
    /// Bits of a second.
    pub bits: u64,
    pub height: Option<u64>,
    /// The name of the group with its sound, when that has lists of its own.
    pub sound: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Playlist {
    List(List),
    /// Sizes of a film, and lists with sound by the names of their groups.
    Choice(Vec<Variant>, Vec<(String, String)>),
}

pub fn is_here(head: &[u8]) -> bool {
    head.strip_prefix(b"\xef\xbb\xbf").unwrap_or(head).starts_with(b"#EXTM3U")
}

/// Splits `NAME=value,NAME="value"`.
fn attributes(text: &str) -> Vec<(&str, &str)> {
    let (mut out, mut rest) = (Vec::new(), text);
    while let Some((name, after)) = rest.split_once('=') {
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => {
                let (value, next) = quoted.split_once('"').unwrap_or((quoted, ""));
                (value, next.strip_prefix(',').unwrap_or(next))
            }
            None => after.split_once(',').unwrap_or((after, "")),
        };
        out.push((name.trim(), value.trim()));
        rest = next;
    }
    out
}

/// `length@start`. Without a start it goes on where the last one has ended.
fn range(text: &str, last: Option<Range>) -> Option<Range> {
    let (length, start) = text.split_once('@').map_or((text, None), |(l, s)| (l, Some(s)));
    let start = match start {
        Some(s) => s.trim().parse().ok()?,
        None => last.map_or(0, |(length, start)| start + length),
    };
    Some((length.trim().parse().ok()?, start))
}

fn micros(seconds: &str) -> i64 {
    (seconds.trim().parse::<f64>().unwrap_or(0.0).clamp(0.0, 1e9) * 1e6) as i64
}

fn height(size: &str) -> Option<u64> {
    size.split_once('x')?.1.parse().ok()
}

pub fn read(text: &str) -> Playlist {
    let mut list = List::default();
    let (mut variants, mut sounds) = (Vec::new(), Vec::new());
    let (mut next, mut variant) = (Segment::default(), None);
    let mut last = None;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (name, value) = line.split_once(':').unwrap_or((line, ""));
        let find =
            |all: &[(&str, &str)], name: &str| all.iter().find(|a| a.0 == name).map(|a| a.1.to_owned());
        match name {
            "#EXTINF" => next.length = micros(value.split(',').next().unwrap_or_default()),
            "#EXT-X-TARGETDURATION" => list.longest = micros(value),
            "#EXT-X-MEDIA-SEQUENCE" => list.first = value.trim().parse().unwrap_or(0),
            "#EXT-X-ENDLIST" => list.is_whole = true,
            "#EXT-X-BYTERANGE" => next.range = range(value, last),
            "#EXT-X-KEY" => {
                let all = attributes(value);
                next.key = match find(&all, "METHOD").as_deref() {
                    None | Some("NONE") => None,
                    // The name of another method stands in place of the address, and the file is not found.
                    Some("AES-128") => Some(Key {
                        address: find(&all, "URI").unwrap_or_default(),
                        start: find(&all, "IV").and_then(|v| {
                            let digits = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X"))?;
                            u128::from_str_radix(digits, 16).ok()
                        }),
                    }),
                    Some(other) => Some(Key { address: format!("unknown:{other}"), start: None }),
                };
            }
            "#EXT-X-MAP" => {
                let all = attributes(value);
                let part = find(&all, "BYTERANGE").and_then(|r| range(&r, None));
                next.head = find(&all, "URI").map(|address| (address, part));
            }
            "#EXT-X-MEDIA" => {
                let all = attributes(value);
                if let (Some("AUDIO"), Some(group), Some(address)) =
                    (find(&all, "TYPE").as_deref(), find(&all, "GROUP-ID"), find(&all, "URI"))
                {
                    let entry = (group, address);
                    // The first one of a group plays, or the one that is marked.
                    if find(&all, "DEFAULT").as_deref() == Some("YES") {
                        sounds.insert(0, entry);
                    } else {
                        sounds.push(entry);
                    }
                }
            }
            "#EXT-X-STREAM-INF" => {
                let all = attributes(value);
                variant = Some(Variant {
                    address: String::new(),
                    bits: find(&all, "BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0),
                    height: find(&all, "RESOLUTION").and_then(|s| height(&s)),
                    sound: find(&all, "AUDIO"),
                });
            }
            _ if line.starts_with('#') => {}
            _ => {
                if let Some(v) = variant.take() {
                    variants.push(Variant { address: line.to_owned(), ..v });
                    continue;
                }
                last = next.range;
                // The key and the head hold for the files behind it too.
                let after = Segment { key: next.key.clone(), head: next.head.clone(), ..Segment::default() };
                list.segments
                    .push(Segment { address: line.to_owned(), ..std::mem::replace(&mut next, after) });
            }
        }
    }
    if variants.is_empty() { Playlist::List(list) } else { Playlist::Choice(variants, sounds) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_has_its_files() {
        let text = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:41\n#EXTINF:5.5,Title, more\na.ts\n\
                    #EXT-X-KEY:METHOD=AES-128,URI=\"k?a=1,2\",IV=0x0A\n#EXTINF:6\n#EXT-X-BYTERANGE:100@50\nb.ts\r\n\
                    #EXT-X-BYTERANGE:30\n#EXTINF:1\nb.ts\n#EXT-X-KEY:METHOD=NONE\n#EXT-X-MAP:URI=\"i.mp4\"\nc.m4s\n\
                    #EXT-X-ENDLIST\n";
        let Playlist::List(l) = read(text) else { panic!("no list") };
        assert_eq!((l.first, l.longest, l.is_whole, l.segments.len()), (41, 6_000_000, true, 4));
        let s = &l.segments;
        assert_eq!((s[0].address.as_str(), s[0].length, &s[0].key), ("a.ts", 5_500_000, &None));
        let key = Key { address: "k?a=1,2".into(), start: Some(10) };
        assert_eq!(
            (&s[1].key, s[1].range, s[2].range),
            (&Some(key.clone()), Some((100, 50)), Some((30, 150)))
        );
        assert_eq!((&s[2].key, &s[3].key), (&Some(key), &None));
        assert_eq!((s[3].head.clone(), s[3].range), (Some(("i.mp4".into(), None)), None));
        assert!(is_here(text.as_bytes()) && is_here(b"\xef\xbb\xbf#EXTM3U") && !is_here(b"#EXT"));
    }

    #[test]
    fn a_choice_has_sizes_and_sounds() {
        let text = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"en.m3u8\"\n\
                    #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",DEFAULT=YES,URI=\"de.m3u8\"\n\
                    #EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360,CODECS=\"avc1.4d,mp4a.40.2\",AUDIO=\"a\"\n\
                    low.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=64000\nsound.m3u8\n";
        let Playlist::Choice(v, s) = read(text) else { panic!("no choice") };
        assert_eq!((v[0].bits, v[0].height, v[0].sound.as_deref()), (800_000, Some(360), Some("a")));
        assert_eq!((v[1].address.as_str(), v[1].height), ("sound.m3u8", None));
        assert_eq!(s[0], ("a".to_owned(), "de.m3u8".to_owned()));
    }
}
