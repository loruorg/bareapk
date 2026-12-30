//! Removes the ends of English words, by the rules that M. F. Porter published in 1980.

fn is_vowel(word: &[u8], i: usize) -> bool {
    match word[i] {
        b'a' | b'e' | b'i' | b'o' | b'u' => true,
        // A `y` after a consonant sounds as a vowel.
        b'y' => i > 0 && !is_vowel(word, i - 1),
        _ => false,
    }
}

/// How often vowels are followed by consonants.
fn measure(word: &[u8]) -> usize {
    (1..word.len()).filter(|i| is_vowel(word, i - 1) && !is_vowel(word, *i)).count()
}

fn has_vowel(word: &[u8]) -> bool {
    (0..word.len()).any(|i| is_vowel(word, i))
}

fn ends_double(word: &[u8]) -> bool {
    let n = word.len();
    n > 1 && word[n - 1] == word[n - 2] && !is_vowel(word, n - 1)
}

/// Consonant, vowel, consonant at the end, and the last is no `w`, `x` or `y`.
fn ends_short(word: &[u8]) -> bool {
    let n = word.len();
    n > 2
        && !is_vowel(word, n - 1)
        && is_vowel(word, n - 2)
        && !is_vowel(word, n - 3)
        && !matches!(word[n - 1], b'w'..=b'y')
}

/// Replaces the first end that fits, if the part before it has at least this measure. Gives true if an end was found.
fn replace(word: &mut Vec<u8>, ends: &[(&str, &str)], least: usize) -> bool {
    for (old, new) in ends {
        if let Some(stem) = word.strip_suffix(old.as_bytes()) {
            if measure(stem) >= least {
                let len = stem.len();
                word.truncate(len);
                word.extend_from_slice(new.as_bytes());
            }
            return true;
        }
    }
    false
}

/// A word that is no plain English one: long ones lose their middle.
fn copy(word: &[u8]) -> Vec<u8> {
    let lower = word.to_ascii_lowercase();
    let most = if word.iter().any(u8::is_ascii_digit) { 3 } else { 10 };
    if lower.len() > most * 2 { [&lower[..most], &lower[lower.len() - most..]].concat() } else { lower }
}

pub(super) fn stem(word: &[u8]) -> Vec<u8> {
    if word.len() < 3 || word.len() >= 21 || !word.iter().all(u8::is_ascii_alphabetic) {
        return copy(word);
    }
    let mut w = word.to_ascii_lowercase();
    // Plurals.
    if w.ends_with(b"sses") || w.ends_with(b"ies") {
        w.truncate(w.len() - 2);
    } else if w.ends_with(b"s") && !w.ends_with(b"ss") {
        w.pop();
    }
    // Past and present.
    if w.ends_with(b"eed") {
        if measure(&w[..w.len() - 3]) > 0 {
            w.pop();
        }
    } else {
        let stem = w
            .strip_suffix(b"ing")
            .or_else(|| w.strip_suffix(b"ed"))
            .filter(|s| has_vowel(s))
            .map(<[u8]>::len);
        if let Some(len) = stem {
            w.truncate(len);
            if w.ends_with(b"at") || w.ends_with(b"bl") || w.ends_with(b"iz") {
                w.push(b'e');
            } else if ends_double(&w) && !matches!(w.last(), Some(b'l' | b's' | b'z')) {
                w.pop();
            } else if measure(&w) == 1 && ends_short(&w) {
                w.push(b'e');
            }
        }
    }
    if w.ends_with(b"y") && has_vowel(&w[..w.len() - 1]) {
        w.pop();
        w.push(b'i');
    }
    replace(
        &mut w,
        &[
            ("ational", "ate"),
            ("tional", "tion"),
            ("enci", "ence"),
            ("anci", "ance"),
            ("izer", "ize"),
            ("logi", "log"),
            ("bli", "ble"),
            ("alli", "al"),
            ("entli", "ent"),
            ("eli", "e"),
            ("ousli", "ous"),
            ("ization", "ize"),
            ("ation", "ate"),
            ("ator", "ate"),
            ("alism", "al"),
            ("iveness", "ive"),
            ("fulness", "ful"),
            ("ousness", "ous"),
            ("aliti", "al"),
            ("iviti", "ive"),
            ("biliti", "ble"),
        ],
        1,
    );
    replace(
        &mut w,
        &[
            ("icate", "ic"),
            ("ative", ""),
            ("alize", "al"),
            ("iciti", "ic"),
            ("ical", "ic"),
            ("ful", ""),
            ("ness", ""),
        ],
        1,
    );
    if w.ends_with(b"ion") {
        let stem = &w[..w.len() - 3];
        if measure(stem) > 1 && matches!(stem.last(), Some(b's' | b't')) {
            w.truncate(w.len() - 3);
        }
    } else {
        let ends = [
            "al", "ance", "ence", "er", "ic", "able", "ible", "ant", "ement", "ment", "ent", "ou", "ism",
            "ate", "iti", "ous", "ive", "ize",
        ];
        replace(&mut w, &ends.map(|e| (e, "")), 2);
    }
    if let Some(stem) = w.strip_suffix(b"e") {
        let m = measure(stem);
        if m > 1 || m == 1 && !ends_short(stem) {
            w.pop();
        }
    }
    if w.ends_with(b"ll") && measure(&w[..w.len() - 1]) > 1 {
        w.pop();
    }
    w
}

#[cfg(test)]
mod tests {
    use super::stem;

    #[test]
    fn words_lose_their_ends() {
        for (word, expected) in [
            ("caresses", "caress"),
            ("ponies", "poni"),
            ("agreed", "agre"),
            ("hopping", "hop"),
            ("filing", "file"),
            ("relational", "relat"),
            ("conditional", "condit"),
            ("adjustment", "adjust"),
            ("controlling", "control"),
            ("sky", "sky"),
            ("Abc123def456", "abc456"),
        ] {
            assert_eq!(String::from_utf8(stem(word.as_bytes())).unwrap(), expected, "{word}");
        }
    }
}
