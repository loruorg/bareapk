//! Changes of behaviour that depend on the target platform of the app, from the lists of the platform.

use quick_xml::events::Event;

use crate::session::Session;

struct Change {
    id: i64,
    /// The app must target a newer platform than this one.
    after: Option<i32>,
    since: Option<i32>,
    disabled: bool,
}

fn parse(text: &str) -> Vec<Change> {
    let mut reader = quick_xml::Reader::from_str(text);
    let mut out = Vec::new();
    // A list that is damaged ends early. The platform then takes every change as switched on.
    while let Ok(event) = reader.read_event() {
        let tag = match event {
            Event::Start(tag) | Event::Empty(tag) => tag,
            Event::Eof => break,
            _ => continue,
        };
        if tag.name().as_ref() != "compat-change" {
            continue;
        }
        let value = |name: &str| tag.try_get_attribute(name).ok().flatten().map(|a| a.value.into_owned());
        let Some(id) = value("id").and_then(|v| v.parse().ok()) else { continue };
        out.push(Change {
            id,
            after: value("enableAfterTargetSdk").and_then(|v| v.parse().ok()),
            since: value("enableSinceTargetSdk").and_then(|v| v.parse().ok()),
            disabled: value("disabled").as_deref() == Some("true"),
        });
    }
    out
}

/// Numbers of the changes that are off for an app with this target. Sorted, as the runtime of a device wants them.
pub(crate) fn read_disabled(session: &Session) -> Vec<i64> {
    let target = session.first_package().manifest.target_sdk;
    let folder = session.options.image.join("etc/compatconfig");
    let mut out: Vec<i64> = Vec::new();
    for file in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let text = std::fs::read_to_string(file.path()).unwrap_or_default();
        let off = |c: &Change| {
            c.disabled || c.after.is_some_and(|sdk| target <= sdk) || c.since.is_some_and(|sdk| target < sdk)
        };
        out.extend(parse(&text).iter().filter(|c| off(c)).map(|c| c.id));
    }
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_lists_of_the_platform() {
        let list = parse(
            r#"<?xml version="1.0"?><config>
            <compat-change description="A" enableAfterTargetSdk="29" id="123" name="A"><meta-data x="y"/></compat-change>
            <compat-change disabled="true" id="5" name="B"/><compat-change enableSinceTargetSdk="31" id="7"/></config>"#,
        );
        let list: Vec<_> = list.iter().map(|c| (c.id, c.after, c.since, c.disabled)).collect();
        assert_eq!(list, [(123, Some(29), None, false), (5, None, None, true), (7, None, Some(31), false)]);
    }
}
