use super::*;
use crate::res::{Value, kind};

fn element(name: &str, attributes: Vec<Attribute>, children: Vec<Element>) -> Element {
    Element { name: name.into(), attributes: attributes.into(), children, line: 0 }
}

fn text(id: u32, text: &str) -> Attribute {
    Attribute {
        id,
        text: Some(text.into()),
        value: Value { kind: kind::STRING, data: 0 },
        ..Attribute::default()
    }
}

fn number(id: u32, data: i32) -> Attribute {
    Attribute { id, value: Value { kind: kind::INT_DEC, data: data as u32 }, ..Attribute::default() }
}

fn package(name: &str) -> Attribute {
    Attribute { name: "package".into(), ..text(0, name) }
}

fn main_filter() -> Element {
    element(
        "intent-filter",
        vec![],
        vec![
            element("action", vec![text(attr::NAME, "android.intent.action.MAIN")], vec![]),
            element("category", vec![text(attr::NAME, "android.intent.category.LAUNCHER")], vec![]),
        ],
    )
}

#[test]
fn components_take_names_and_defaults() {
    let root = element(
        "manifest",
        vec![package("com.example"), number(attr::VERSION_CODE, 7), number(attr::VERSION_CODE_MAJOR, 1)],
        vec![
            element("uses-sdk", vec![number(attr::MIN_SDK_VERSION, 21)], vec![]),
            element("uses-permission", vec![text(attr::NAME, "android.permission.INTERNET")], vec![]),
            element("uses-permission", vec![text(attr::NAME, "android.permission.INTERNET")], vec![]),
            element(
                "application",
                vec![text(attr::NAME, "App"), text(attr::PERMISSION, "p.app")],
                vec![
                    element(
                        "activity",
                        vec![text(attr::NAME, ".Main"), number(attr::LAUNCH_MODE, 2)],
                        vec![main_filter()],
                    ),
                    element(
                        "activity-alias",
                        vec![
                            text(attr::NAME, ".Alias"),
                            text(attr::TARGET_ACTIVITY, ".Main"),
                            number(attr::ENABLED, 0),
                        ],
                        vec![main_filter()],
                    ),
                    element(
                        "activity-alias",
                        vec![text(attr::NAME, ".Lost"), text(attr::TARGET_ACTIVITY, ".No")],
                        vec![],
                    ),
                    element(
                        "service",
                        vec![
                            text(attr::NAME, "org.other.S"),
                            text(attr::PROCESS, ":remote"),
                            text(attr::PERMISSION, ""),
                        ],
                        vec![],
                    ),
                    element(
                        "provider",
                        vec![
                            text(attr::NAME, ".P"),
                            text(attr::AUTHORITIES, "a;b"),
                            text(attr::READ_PERMISSION, "p.read"),
                        ],
                        vec![],
                    ),
                ],
            ),
        ],
    );
    let m = Manifest::from_element(&root).unwrap();
    assert_eq!((m.version_code, m.min_sdk, m.target_sdk), (1 << 32 | 7, 21, 21));
    assert_eq!(m.permissions.len(), 1);
    assert!(m.permissions[0].is_for(34, |_| false));
    assert_eq!(m.application.name.as_deref(), Some("com.example.App"));
    let names: Vec<_> = m.components().map(|c| (c.name.as_str(), c.process.as_str(), c.exported)).collect();
    assert_eq!(
        names,
        [
            ("com.example.Main", "com.example", true),
            ("com.example.Alias", "com.example", true),
            ("org.other.S", "com.example:remote", false),
            ("com.example.P", "com.example", false),
        ]
    );
    let alias = &m.activities[1];
    assert_eq!(alias.attributes.int(attr::LAUNCH_MODE), Some(2));
    assert!(!alias.enabled);
    assert_eq!(m.main_activity().unwrap().name, "com.example.Main");
    assert_eq!(m.services[0].permission, None);
    assert_eq!(m.activities[0].permission.as_deref(), Some("p.app"));
    let provider = &m.providers[0];
    assert_eq!(provider.authorities, ["a", "b"]);
    assert_eq!(provider.read_permission.as_deref(), Some("p.read"));
    assert_eq!(provider.write_permission.as_deref(), Some("p.app"));
}

#[test]
fn refuses_wrong_packages() {
    let read = |name: &str| Manifest::from_element(&element("manifest", vec![package(name)], vec![]));
    assert!(read("com.example").is_ok());
    for name in ["", "../x", "a b", "a..b", "a/b"] {
        assert!(read(name).is_err(), "{name}");
    }
}

#[test]
fn permissions_are_for_some_devices() {
    let feature = |tag| element(tag, vec![text(attr::NAME, "camera")], vec![]);
    let root = element(
        "manifest",
        vec![package("com.example")],
        vec![
            element(
                "uses-permission",
                vec![text(attr::NAME, "old"), number(attr::MAX_SDK_VERSION, 28)],
                vec![],
            ),
            element("uses-permission", vec![text(attr::NAME, "with")], vec![feature("required-feature")]),
            element(
                "uses-permission",
                vec![text(attr::NAME, "without")],
                vec![feature("required-not-feature")],
            ),
        ],
    );
    let m = Manifest::from_element(&root).unwrap();
    let names = |sdk, has| -> Vec<&str> {
        m.permissions.iter().filter(|p| p.is_for(sdk, |_| has)).map(|p| p.name.as_str()).collect()
    };
    assert_eq!(names(28, true), ["old", "with"]);
    assert_eq!(names(29, false), ["without"]);
}
