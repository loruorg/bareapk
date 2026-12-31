//! The name in the title bar and in the task bar.

use bareapk_control::SessionOptions;

/// More letters than any title bar has room for.
const MOST: usize = 256;

/// A name in one line. Labels of apps can have several, and a host refuses a title with a zero in it.
pub fn line(name: &str) -> String {
    let words = name.split(|c: char| c.is_control() || c.is_whitespace()).filter(|word| !word.is_empty());
    words.collect::<Vec<_>>().join(" ").chars().take(MOST).collect()
}

/// The title that the caller has given.
pub fn given(options: &SessionOptions) -> Option<String> {
    options.title.as_deref().map(line).filter(|title| !title.is_empty())
}

/// The title until the name of the app is known, which its file has to give.
pub fn first(options: &SessionOptions) -> String {
    let file = || options.apks.first()?.file_stem().map(|name| line(&name.to_string_lossy()));
    given(options).or_else(file).unwrap_or_else(|| "BareAPK".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_one_line() {
        assert_eq!(line(" Notes\nof\0 Ada\u{a0}\t2 "), "Notes of Ada 2");
        assert_eq!(line(&"é".repeat(1000)).chars().count(), MOST);
    }

    #[test]
    fn a_given_title_comes_first() {
        let mut options = SessionOptions::new("", "/apps/com.example.notes_12.apk", "");
        assert_eq!((given(&options), first(&options)), (None, "com.example.notes_12".to_owned()));
        options.title = Some(" \n".to_owned());
        assert_eq!(first(&options), "com.example.notes_12");
        options.title = Some("Work".to_owned());
        assert_eq!((given(&options), first(&options)), (Some("Work".to_owned()), "Work".to_owned()));
    }
}
