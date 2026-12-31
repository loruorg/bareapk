//! Intents as `am` reads them from its arguments.

use bareapk_control::{Intent, IntentKind, IntentValue};

const NEW_TASK: u32 = 0x1000_0000;

/// Options of `am` with their flags.
const FLAGS: [(&str, u32); 24] = [
    ("--grant-read-uri-permission", 0x1),
    ("--grant-write-uri-permission", 0x2),
    ("--grant-persistable-uri-permission", 0x40),
    ("--grant-prefix-uri-permission", 0x80),
    ("--exclude-stopped-packages", 0x10),
    ("--include-stopped-packages", 0x20),
    ("--debug-log-resolution", 0x8),
    ("--activity-brought-to-front", 0x40_0000),
    ("--activity-clear-top", 0x400_0000),
    ("--activity-clear-when-task-reset", 0x8_0000),
    ("--activity-exclude-from-recents", 0x80_0000),
    ("--activity-launched-from-history", 0x10_0000),
    ("--activity-multiple-task", 0x800_0000),
    ("--activity-no-animation", 0x1_0000),
    ("--activity-no-history", 0x4000_0000),
    ("--activity-no-user-action", 0x4_0000),
    ("--activity-previous-is-top", 0x100_0000),
    ("--activity-reorder-to-front", 0x2_0000),
    ("--activity-reset-task-if-needed", 0x20_0000),
    ("--activity-single-top", 0x2000_0000),
    ("--activity-clear-task", 0x8000),
    ("--activity-task-on-home", 0x4000),
    ("--receiver-registered-only", 0x4000_0000),
    ("--receiver-foreground", 0x1000_0000),
];

/// An intent with the arguments of `am` itself: name and value.
#[derive(Debug, Default)]
pub(super) struct Call {
    pub intent: Intent,
    /// The package that the intent names.
    pub package: Option<String>,
    options: Vec<(String, String)>,
}

impl Call {
    pub fn has(&self, name: &str) -> bool {
        self.options.iter().any(|(n, _)| n == name)
    }
}

fn number(text: &str) -> Result<i64, String> {
    let (sign, digits) = text.strip_prefix('-').map_or((1, text), |rest| (-1, rest));
    let value = match digits.strip_prefix("0x").or_else(|| digits.strip_prefix("0X")) {
        Some(digits) => i64::from_str_radix(digits, 16),
        None => digits.parse(),
    };
    value.map(|n| n * sign).map_err(|_| format!("bad number '{text}'"))
}

fn parsed<T: std::str::FromStr>(text: &str) -> Result<T, String> {
    text.parse().map_err(|_| format!("bad number '{text}'"))
}

/// The value of an option for several values: an array (`--eia`) or a list (`--eial`). None if there is no such option.
fn many(option: &str, text: &str) -> Option<Result<IntentValue, String>> {
    fn numbers<T: std::str::FromStr>(text: &str) -> Result<Vec<T>, String> {
        text.split(',').map(parsed).collect()
    }
    use IntentValue as V;
    let as_list = |one: fn(&str) -> Result<IntentValue, String>| {
        text.split(',').map(one).collect::<Result<Vec<_>, _>>().map(V::List)
    };
    Some(match option {
        "--esa" => Ok(V::Strings(list(text))),
        "--esal" => Ok(V::List(list(text).into_iter().map(V::String).collect())),
        "--eia" => numbers(text).map(V::Ints),
        "--eial" => as_list(|t| parsed(t).map(V::Int)),
        "--ela" => numbers(text).map(V::Longs),
        "--elal" => as_list(|t| parsed(t).map(V::Long)),
        "--efa" => numbers(text).map(V::Floats),
        "--efal" => as_list(|t| parsed(t).map(V::Float)),
        "--eda" => numbers(text).map(V::Doubles),
        "--edal" => as_list(|t| parsed(t).map(V::Double)),
        _ => return None,
    })
}

/// Parts of a list with commas. `\,` is a comma in a part.
fn list(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        match letter {
            '\\' => {
                let next = letters.next().unwrap_or('\\');
                if let Some(last) = out.last_mut() {
                    last.push(next);
                }
            }
            ',' => out.push(String::new()),
            _ => {
                if let Some(last) = out.last_mut() {
                    last.push(letter);
                }
            }
        }
    }
    out
}

/// Reads the arguments of `am start` and its relatives. `own` has the options of the command, with a `:` behind those that have a
/// value.
pub(super) fn read(kind: IntentKind, arguments: &[String], own: &[&str]) -> Result<Call, String> {
    let mut call = Call { intent: Intent { kind, ..Intent::default() }, ..Call::default() };
    let mut words = arguments.iter();
    while let Some(word) = words.next() {
        let mut next = || words.next().cloned().ok_or_else(|| format!("Argument expected after \"{word}\""));
        if own.contains(&word.as_str()) {
            call.options.push((word.clone(), String::new()));
            continue;
        }
        if own.iter().any(|o| o.strip_suffix(':') == Some(word)) {
            let value = next()?;
            call.options.push((word.clone(), value));
            continue;
        }
        if let Some((_, flag)) = FLAGS.iter().find(|(name, _)| name == word) {
            call.intent.flags |= flag;
            continue;
        }
        let intent = &mut call.intent;
        match word.as_str() {
            "-a" => intent.action = Some(next()?),
            "-d" => intent.data = Some(next()?),
            "-t" => intent.mime_type = Some(next()?),
            "-i" => drop(next()?),
            "-c" => intent.categories.push(next()?),
            "-n" => component(&mut call, &next()?),
            "-p" => call.package = Some(next()?),
            "-f" => intent.flags |= number(&next()?)? as u32,
            "--selector" => {}
            "-e" | "--es" => drop(intent.extras.insert(next()?, IntentValue::String(next()?))),
            "--esn" => drop(next()?),
            "--ez" => {
                let (key, value) = (next()?, next()?.to_lowercase());
                let is = match value.as_str() {
                    "true" | "t" | "1" => true,
                    "false" | "f" | "0" => false,
                    _ => return Err(format!("Invalid boolean value: {value}")),
                };
                intent.extras.insert(key, IntentValue::Bool(is));
            }
            "--ei" => drop(intent.extras.insert(next()?, IntentValue::Int(number(&next()?)? as i32))),
            "--el" => drop(intent.extras.insert(next()?, IntentValue::Long(number(&next()?)?))),
            "--ef" => drop(intent.extras.insert(next()?, IntentValue::Float(parsed(&next()?)?))),
            "--ed" => drop(intent.extras.insert(next()?, IntentValue::Double(parsed(&next()?)?))),
            "--eu" => drop(intent.extras.insert(next()?, IntentValue::Uri(next()?))),
            "--ecn" => drop(intent.extras.insert(next()?, IntentValue::Component(next()?))),
            option if option.starts_with("--e") && option.ends_with(['a', 'l']) => {
                let (key, text) = (next()?, next()?);
                let value = many(option, &text).ok_or_else(|| format!("Unknown option: {option}"))??;
                intent.extras.insert(key, value);
            }
            option if option.starts_with('-') => return Err(format!("Unknown option: {option}")),
            // One argument without an option: an address, a component or a package.
            other if other.contains(':') => {
                intent.action.get_or_insert_with(|| "android.intent.action.VIEW".into());
                intent.data = Some(other.to_owned());
            }
            other if other.contains('/') => component(&mut call, other),
            other => {
                intent.action.get_or_insert_with(|| "android.intent.action.MAIN".into());
                intent.categories.push("android.intent.category.LAUNCHER".into());
                call.package = Some(other.to_owned());
            }
        }
    }
    Ok(call)
}

fn component(call: &mut Call, text: &str) {
    let (package, class) = text.split_once('/').unwrap_or(("", text));
    if !package.is_empty() {
        call.package = Some(package.to_owned());
    }
    let class = if class.starts_with('.') { format!("{package}{class}") } else { class.to_owned() };
    call.intent.component = Some(class);
}

/// An intent as Android writes it: `Intent { act=... cmp=... }`.
pub(super) fn text(call: &Call, package: &str) -> String {
    let i = &call.intent;
    let mut parts = Vec::new();
    parts.extend(i.action.as_ref().map(|a| format!("act={a}")));
    if !i.categories.is_empty() {
        parts.push(format!("cat=[{}]", i.categories.join(",")));
    }
    parts.extend(i.data.as_ref().map(|d| format!("dat={d}")));
    parts.extend(i.mime_type.as_ref().map(|t| format!("typ={t}")));
    if i.flags & !NEW_TASK != 0 {
        parts.push(format!("flg={:#x}", i.flags));
    }
    match &i.component {
        Some(class) => {
            let package = call.package.as_deref().unwrap_or(package);
            let class = class.strip_prefix(package).and_then(|c| c.strip_prefix('/')).unwrap_or(class);
            let short = class.strip_prefix(package).filter(|c| c.starts_with('.')).unwrap_or(class);
            parts.push(format!("cmp={package}/{short}"));
        }
        None => parts.extend(call.package.as_ref().map(|p| format!("pkg={p}"))),
    }
    if !i.extras.is_empty() {
        parts.push("(has extras)".into());
    }
    format!("Intent {{ {} }}", parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(text: &str) -> Result<Call, String> {
        let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        read(IntentKind::Activity, &words, &["-W", "--user:"])
    }

    #[test]
    fn reads_arguments() {
        let c =
            call("-W --user 0 -a a.VIEW -d x:y -n com.a/.Main -f 0x10 --ei n -3 --ez b true --esa s 1,2\\,3")
                .unwrap();
        assert!(c.has("-W") && !c.has("-D"));
        assert_eq!(c.intent.component.as_deref(), Some("com.a.Main"));
        assert_eq!(c.intent.flags, 0x10);
        assert_eq!(c.intent.extras["n"], IntentValue::Int(-3));
        assert_eq!(c.intent.extras["s"], IntentValue::Strings(vec!["1".into(), "2,3".into()]));
        let many = call("--eia i 67,-1 --eial j 1,2 --eu u x:y --efa f 1.5").unwrap();
        assert_eq!(many.intent.extras["i"], IntentValue::Ints(vec![67, -1]));
        assert_eq!(
            many.intent.extras["j"],
            IntentValue::List(vec![IntentValue::Int(1), IntentValue::Int(2)])
        );
        assert_eq!(many.intent.extras["u"], IntentValue::Uri("x:y".into()));
        assert_eq!(many.intent.extras["f"], IntentValue::Floats(vec![1.5]));
        assert!(call("--eia i 1,x").is_err() && call("--eza b true").is_err());
        let shown = "Intent { act=a.VIEW dat=x:y flg=0x10 cmp=com.a/.Main (has extras) }";
        assert_eq!(text(&c, "com.a"), shown);
        assert_eq!(call("https://a.b").unwrap().intent.action.as_deref(), Some("android.intent.action.VIEW"));
        assert!(call("-a").is_err() && call("--zz").is_err() && call("--ei a b").is_err());
    }
}
