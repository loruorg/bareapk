//! Names of people: their parts, their order, and the name under which a list shows somebody.

use bareapk_sql::{Value, words};

use super::super::rows::{Row, set, text_of};
use super::schema::{EMAIL, NAME, NICKNAME, ORGANIZATION, PHONE};

/// `ContactsContract.FullNameStyle`.
mod style {
    pub const UNKNOWN: i64 = 0;
    pub const WESTERN: i64 = 1;
    pub const IDEOGRAPHS: i64 = 2;
    pub const CHINESE: i64 = 3;
    pub const JAPANESE: i64 = 4;
    pub const KOREAN: i64 = 5;
}

/// `ContactsContract.DisplayNameSources`.
mod source {
    pub const NOTHING: i64 = 0;
    pub const EMAIL: i64 = 10;
    pub const PHONE: i64 = 20;
    pub const ORGANIZATION: i64 = 30;
    pub const NICKNAME: i64 = 35;
    pub const PHONETIC: i64 = 37;
    pub const NAME: i64 = 40;
}

const PREFIXES: [&str; 18] = [
    "ADM", "CAPT", "COL", "CPT", "DR", "FR", "GEN", "HON", "LT", "MAJ", "MISS", "MR", "MRS", "MS", "PROF",
    "REV", "SGT", "SIR",
];
const SUFFIXES: [&str; 12] = ["CPA", "DDS", "ESQ", "I", "II", "III", "IV", "JR", "MD", "PHD", "SR", "V"];
/// Words before a family name that belong to it.
const FAMILY_PREFIXES: [&str; 20] = [
    "AL", "BIN", "DA", "DE", "DEL", "DELLA", "DER", "DI", "DOS", "DU", "EL", "LA", "LE", "LI", "MC", "SAN",
    "ST", "TER", "VAN", "VON",
];

/// The columns of a name in the order of [`Name::parts`].
const COLUMNS: [&str; 5] = ["data4", "data2", "data5", "data3", "data6"];
const STYLE: &str = "data10";

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Name {
    pub prefix: String,
    pub given: String,
    pub middle: String,
    pub family: String,
    pub suffix: String,
}

/// How names in the script of a text are written.
fn style_of(text: &str) -> i64 {
    let mut found = style::UNKNOWN;
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        match c {
            '\u{3040}'..='\u{30ff}' => return style::JAPANESE,
            '\u{1100}'..='\u{11ff}' | '\u{3130}'..='\u{318f}' | '\u{ac00}'..='\u{d7af}' => {
                return style::KOREAN;
            }
            '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}' => {
                found = style::IDEOGRAPHS;
            }
            _ if found == style::UNKNOWN => found = style::WESTERN,
            _ => {}
        }
    }
    found
}

fn plain(word: &str) -> String {
    word.chars().filter(|c| *c != '.').flat_map(char::to_uppercase).collect()
}

/// Texts that are not empty, with something between them.
fn joined<'a>(parts: impl IntoIterator<Item = &'a str>, between: &str) -> String {
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(between)
}

impl Name {
    pub fn split(whole: &str) -> Name {
        let kind = style_of(whole);
        if matches!(kind, style::IDEOGRAPHS | style::CHINESE | style::KOREAN | style::JAPANESE) {
            return Name::split_eastern(whole.trim(), kind);
        }
        let mut words: Vec<&str> = whole.split_whitespace().collect();
        let mut out = Name::default();
        if words.len() > 1 && PREFIXES.contains(&plain(words[0].trim_end_matches(',')).as_str()) {
            out.prefix = words.remove(0).trim_end_matches(',').to_owned();
        }
        if words.len() > 2
            && let Some(last) = words.last()
            && SUFFIXES.contains(&plain(last).as_str())
        {
            out.suffix = (*last).to_owned();
            words.pop();
        }
        let text = |words: &[&str]| words.join(" ").trim_matches(',').to_owned();
        if words.len() < 2 {
            // Somebody with a title is called by the family name.
            let only = text(&words);
            if out.prefix.is_empty() {
                out.given = only
            } else {
                out.family = only
            }
            return out;
        }
        // `Smith, John`: the family name is before the comma.
        let comma = words.iter().position(|w| w.ends_with(','));
        let mut rest = match comma {
            Some(at) if at + 1 < words.len() => {
                out.family = text(&words[..=at]);
                words.split_off(at + 1)
            }
            _ => {
                let mut from = words.len() - 1;
                while from > 1 && FAMILY_PREFIXES.contains(&plain(words[from - 1]).as_str()) {
                    from -= 1;
                }
                out.family = text(&words[from..]);
                words.truncate(from);
                words
            }
        };
        if rest.len() > 1 {
            out.middle = text(&[rest.pop().unwrap_or_default()]);
        }
        out.given = text(&rest);
        out
    }

    /// Names with the family name first, often without a blank.
    fn split_eastern(whole: &str, kind: i64) -> Name {
        let name = |family: &str, given: &str| Name {
            family: family.trim().to_owned(),
            given: given.trim().to_owned(),
            ..Name::default()
        };
        if let Some((family, given)) = whole.split_once(char::is_whitespace) {
            return name(family, given);
        }
        let count = whole.chars().count();
        if count < 2 || kind == style::JAPANESE {
            return name("", whole);
        }
        // Family names of two characters are rare, and people with one have mostly four characters.
        let end = whole.char_indices().nth(if count > 3 { 2 } else { 1 }).map_or(whole.len(), |(at, _)| at);
        name(&whole[..end], &whole[end..])
    }

    pub fn of(row: &Row) -> Name {
        let [prefix, given, middle, family, suffix] =
            COLUMNS.map(|c| text_of(row, c).unwrap_or_default().trim().to_owned());
        Name { prefix, given, middle, family, suffix }
    }

    fn parts(&self) -> [&str; 5] {
        [&self.prefix, &self.given, &self.middle, &self.family, &self.suffix]
    }

    pub fn is_empty(&self) -> bool {
        self.parts().iter().all(|p| p.is_empty())
    }

    pub fn join(&self, given_first: bool, with_prefix: bool) -> String {
        let prefix = if with_prefix { &self.prefix } else { "" };
        let kind = style_of(&self.parts().concat());
        if matches!(kind, style::IDEOGRAPHS | style::CHINESE | style::KOREAN | style::JAPANESE) {
            let between = if kind == style::JAPANESE { " " } else { "" };
            let name = joined([self.family.as_str(), &self.middle, &self.given], between);
            return joined([prefix, &name, &self.suffix], " ");
        }
        // `Jr` is written as `Jr.`.
        let has_dot = matches!(plain(&self.suffix).as_str(), "JR" | "SR" | "ESQ");
        let dot = if has_dot && !self.suffix.ends_with('.') { "." } else { "" };
        let suffix = format!("{}{dot}", self.suffix);
        let name = if given_first {
            joined([self.given.as_str(), &self.middle, &self.family], " ")
        } else {
            let others = joined([self.given.as_str(), &self.middle], " ");
            joined([self.family.as_str(), &others], ", ")
        };
        joined([prefix, &joined([name.as_str(), &suffix], ", ")], " ")
    }
}

fn filled(row: &Row, column: &str) -> Option<String> {
    text_of(row, column).filter(|text| !text.trim().is_empty())
}

/// Fills in the whole name from its parts, or the parts from the whole name. `old` is the row before the change.
pub(super) fn complete(change: &mut Row, old: &Row) {
    let whole = filled(change, "data1");
    let has_part = COLUMNS.iter().any(|c| filled(change, c).is_some());
    let names_part = COLUMNS.iter().any(|c| change.iter().any(|(name, _)| name == c));
    let whole = match whole {
        Some(whole) => {
            if !has_part {
                let name = Name::split(&whole);
                for (column, part) in COLUMNS.iter().zip(name.parts()) {
                    set(change, column, if part.is_empty() { Value::Null } else { Value::from(part) });
                }
            }
            whole
        }
        None if names_part => {
            let mut all = old.clone();
            change.iter().for_each(|(column, value)| set(&mut all, column, value.clone()));
            let whole = Name::of(&all).join(true, true);
            set(change, "data1", if whole.is_empty() { Value::Null } else { Value::from(whole.as_str()) });
            whole
        }
        None => return,
    };
    if text_of(change, STYLE).is_none() {
        set(change, STYLE, Value::Int(style_of(&whole)));
    }
}

/// How a list shows and sorts somebody.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Shown {
    pub name: Option<String>,
    /// With the family name first.
    pub other: Option<String>,
    pub source: i64,
    pub phonetic: Option<String>,
    pub phonetic_style: i64,
    pub key: Option<String>,
    pub other_key: Option<String>,
    /// The words of a real name, by which entries of the same person are found.
    pub words: Option<String>,
}

impl Shown {
    /// `rows` are those of one raw contact. Preferred ones come first.
    pub fn of(rows: &[Row]) -> Shown {
        let mut best = Shown::default();
        for row in rows {
            let found = Shown::of_row(row);
            if found.name.is_some() && found.source > best.source {
                best = found;
            }
        }
        best
    }

    fn of_row(row: &Row) -> Shown {
        let of = |source, name: Option<String>| Shown {
            other: name.clone(),
            key: name.clone(),
            other_key: name.clone(),
            name,
            source,
            ..Shown::default()
        };
        match text_of(row, "mimetype").as_deref() {
            Some(NAME) => Shown::of_name(row),
            Some(NICKNAME) => of(source::NICKNAME, filled(row, "data1")),
            // The company, or else what somebody does there.
            Some(ORGANIZATION) => {
                of(source::ORGANIZATION, filled(row, "data1").or_else(|| filled(row, "data4")))
            }
            Some(PHONE) => of(source::PHONE, filled(row, "data1")),
            Some(EMAIL) => of(source::EMAIL, filled(row, "data1")),
            _ => of(source::NOTHING, None),
        }
    }

    fn of_name(row: &Row) -> Shown {
        let some = |text: String| Some(text).filter(|t| !t.is_empty());
        let [family, middle, given] =
            ["data9", "data8", "data7"].map(|c| text_of(row, c).unwrap_or_default().trim().to_owned());
        let phonetic = some(joined([family.as_str(), &middle, &given], " "));
        let phonetic_style = text_of(row, "data11").and_then(|t| t.parse().ok()).unwrap_or(0);
        let name = Name::of(row);
        if name.is_empty() {
            return Shown {
                name: phonetic.clone(),
                other: phonetic.clone(),
                source: source::PHONETIC,
                key: phonetic.clone(),
                other_key: phonetic.clone(),
                phonetic,
                phonetic_style,
                words: None,
            };
        }
        Shown {
            name: some(name.join(true, true)),
            other: some(name.join(false, true)),
            source: source::NAME,
            // A title says nothing about the place in a list, and how a name sounds says more than its signs.
            key: phonetic.clone().or_else(|| some(name.join(true, false))),
            other_key: phonetic.clone().or_else(|| some(name.join(false, false))),
            phonetic,
            phonetic_style,
            // Not every account has the title of somebody.
            words: some(name_key(&joined([name.given.as_str(), &name.middle, &name.family], " "))),
        }
    }
}

/// The letter above the part of a list where a name stands.
pub(super) fn section(key: &str) -> String {
    let first = key.chars().find(|c| !c.is_whitespace());
    let Some(first) = first.filter(|c| c.is_alphabetic()) else { return "#".into() };
    // Without its accent.
    let base = words(first.encode_utf8(&mut [0; 4])).into_iter().next().map_or(first.to_string(), |w| w.text);
    base.to_uppercase()
}

/// The words of a name in the order of the alphabet, so that `Lee, Ana` and `Ana Lee` are the same.
pub(super) fn name_key(name: &str) -> String {
    let mut all: Vec<String> = words(name).into_iter().map(|w| w.text).collect();
    all.sort_unstable();
    all.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(parts: [&str; 5]) -> Name {
        let [prefix, given, middle, family, suffix] = parts.map(str::to_owned);
        Name { prefix, given, middle, family, suffix }
    }

    fn row(values: &[(&str, &str)]) -> Row {
        values.iter().map(|(n, v)| ((*n).to_owned(), Value::from(*v))).collect()
    }

    #[test]
    fn takes_names_apart() {
        assert_eq!(Name::split("Zoë"), name(["", "Zoë", "", "", ""]));
        assert_eq!(Name::split("Anna Maria Lee"), name(["", "Anna", "Maria", "Lee", ""]));
        assert_eq!(Name::split("Dr. Ada M. King Jr."), name(["Dr.", "Ada", "M.", "King", "Jr."]));
        assert_eq!(Name::split("Smith, John"), name(["", "John", "", "Smith", ""]));
        assert_eq!(Name::split("Ludwig van Beethoven"), name(["", "Ludwig", "", "van Beethoven", ""]));
        assert_eq!(Name::split("Mrs. Lee"), name(["Mrs.", "", "", "Lee", ""]));
        assert_eq!(Name::split("王小明"), name(["", "小明", "", "王", ""]));
        assert_eq!(Name::split("김 민준"), name(["", "민준", "", "김", ""]));
        assert_eq!(Name::split("  "), Name::default());
    }

    #[test]
    fn puts_names_together() {
        let ada = name(["Dr.", "Ada", "M.", "King", "Jr"]);
        assert_eq!(ada.join(true, true), "Dr. Ada M. King, Jr.");
        assert_eq!(ada.join(false, false), "King, Ada M., Jr.");
        assert_eq!(name(["", "小明", "", "王", ""]).join(true, true), "王小明");
        assert_eq!(name(["", "", "", "Lee", ""]).join(false, true), "Lee");
    }

    #[test]
    fn completes_rows() {
        let mut made = row(&[("data2", "Zoë"), ("data3", "Kay")]);
        complete(&mut made, &Row::new());
        assert_eq!(text_of(&made, "data1").as_deref(), Some("Zoë Kay"));
        assert_eq!(text_of(&made, "data10").as_deref(), Some("1"));
        // One part changes, and the others stay.
        let mut change = row(&[("data3", "Lee")]);
        complete(&mut change, &made);
        assert_eq!(text_of(&change, "data1").as_deref(), Some("Zoë Lee"));
        // A new whole name takes all old parts away.
        let mut change = row(&[("data1", "Ada")]);
        complete(&mut change, &made);
        assert!(text_of(&change, "data2").as_deref() == Some("Ada") && text_of(&change, "data3").is_none());
        let mut other = row(&[("data7", "a")]);
        complete(&mut other, &made);
        assert_eq!(other.len(), 1);
    }

    #[test]
    fn a_name_is_better_than_a_number() {
        let phone = row(&[("mimetype", PHONE), ("data1", "030 1")]);
        let firm = row(&[("mimetype", ORGANIZATION), ("data4", "Baker")]);
        let sound = row(&[("mimetype", NAME), ("data9", "Lee")]);
        let name = row(&[("mimetype", NAME), ("data4", "Dr."), ("data2", "Ada"), ("data3", "King")]);
        let of = |rows: &[&Row]| {
            let shown = Shown::of(&rows.iter().map(|r| (*r).clone()).collect::<Vec<_>>());
            (shown.name.unwrap_or_default(), shown.source)
        };
        assert_eq!(of(&[]), (String::new(), 0));
        assert_eq!(of(&[&phone, &firm]), ("Baker".into(), 30));
        assert_eq!(of(&[&firm, &sound]), ("Lee".into(), 37));
        assert_eq!(of(&[&sound, &name, &phone]), ("Dr. Ada King".into(), 40));
        let shown = Shown::of(&[name]);
        assert_eq!((shown.other.as_deref(), shown.key.as_deref()), (Some("Dr. King, Ada"), Some("Ada King")));
    }

    #[test]
    fn lists_have_sections() {
        assert_eq!(["Ähre", "zoo", "3com", "", "Яна"].map(section), ["A", "Z", "#", "#", "Я"]);
        assert_eq!(name_key("Lee, Zoë"), name_key("zoe LEE"));
    }
}
