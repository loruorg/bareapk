//! Prints what an APK is, or its resources, or one of its XML files.

use std::error::Error;
use std::process::ExitCode;
use std::sync::Arc;

use bareapk_apk::manifest::{Component, Manifest};
use bareapk_apk::res::xml::{Document, Event};
use bareapk_apk::res::{ApkAssets, AssetManager, Config, ListedValue, Usage, Value, kind};
use bareapk_apk::sign;
use bareapk_apk::zip::Archive;
use sha2::{Digest, Sha256};

const USAGE: &str = "usage: info APK
       info --resources APK
       info --xml FILE APK
       info --signature API APK";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args[..] {
        ["--resources", apk] => resources(apk),
        ["--xml", file, apk] => xml(apk, file),
        ["--signature", api, apk] => signature(apk, api),
        [apk] if !apk.starts_with('-') => summary(apk),
        _ => Err(USAGE.into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn open(apk: &str) -> Result<AssetManager, Box<dyn Error>> {
    let mut assets = AssetManager::new();
    assets.set_apks(vec![Arc::new(ApkAssets::open(apk, None, Usage::default())?)]);
    let mut config = Config::default();
    (config.density, config.sdk) = (420, 34);
    config.set_locale("en-US");
    assets.set_config(config);
    Ok(assets)
}

fn summary(apk: &str) -> Result<(), Box<dyn Error>> {
    let mut assets = open(apk)?;
    let m = Manifest::read(&mut assets, 0)?;
    let label = m.application.attributes.text(bareapk_apk::manifest::attr::LABEL);
    println!("package {} version {} ({})", m.package, m.version_code, m.version_name.unwrap_or_default());
    println!("label {}", label.unwrap_or_default());
    println!("sdk {} to {}, {}", m.min_sdk, m.max_sdk.map_or("any".into(), |v| v.to_string()), m.target_sdk);
    for p in &m.permissions {
        println!("permission {}{}", p.name, p.max_sdk.map_or(String::new(), |v| format!(" up to {v}")));
    }
    for l in &m.application.libraries {
        println!("library {}{}", l.name, if l.required { "" } else { " (optional)" });
    }
    let list = |name: &str, components: &[Component]| {
        for c in components {
            let flags = [(c.is_launcher(), "launcher"), (c.exported, "exported"), (!c.enabled, "disabled")];
            let flags: Vec<_> = flags.iter().filter(|(on, _)| *on).map(|(_, text)| *text).collect();
            println!("{name} {} {}", c.name, flags.join(" "));
        }
    };
    list("activity", &m.activities);
    list("service", &m.services);
    list("receiver", &m.receivers);
    list("provider", &m.providers);
    Ok(())
}

fn text(value: Value, string: impl Fn(u32) -> Option<String>) -> String {
    match value.kind {
        kind::STRING => format!("{:?}", string(value.data).unwrap_or_default()),
        kind::NULL if value.data == 1 => "@empty".into(),
        kind::NULL => "@null".into(),
        kind::REFERENCE | kind::DYNAMIC_REFERENCE => format!("@{:#010x}", value.data),
        kind::ATTRIBUTE | kind::DYNAMIC_ATTRIBUTE => format!("?{:#010x}", value.data),
        _ => value.to_text().unwrap_or_else(|| format!("({:#04x}) {:#010x}", value.kind, value.data)),
    }
}

fn signature(apk: &str, api: &str) -> Result<(), Box<dyn Error>> {
    let found = sign::verify(&Archive::open(apk)?, api.parse()?)?;
    let digest = |c: &[u8]| Sha256::digest(c).iter().map(|b| format!("{b:02x}")).collect::<String>();
    println!("scheme {:?}", found.scheme);
    for signer in &found.signers {
        println!("signer {}", signer.first().map(|c| digest(c)).unwrap_or_default());
    }
    for older in &found.lineage {
        println!("lineage {}", digest(older));
    }
    Ok(())
}

fn resources(apk: &str) -> Result<(), Box<dyn Error>> {
    let assets = ApkAssets::open(apk, None, Usage::default())?;
    let table = assets.table();
    for package in &table.packages {
        println!("package {} {:#04x}", package.name, package.id);
        for r in package.resources() {
            let value = match r.value {
                ListedValue::One(value) => text(value, |n| table.pool.get(n)),
                ListedValue::Bag(parent, items) => format!("bag {parent:#010x} {}", items.len()),
            };
            println!("{:#010x} {}/{} ({}) {value}", r.id, r.kind, r.name, r.config);
        }
    }
    Ok(())
}

fn xml(apk: &str, file: &str) -> Result<(), Box<dyn Error>> {
    let assets = open(apk)?;
    let document = Arc::new(Document::new(assets.open(file)?.1.data)?);
    let mut parser = document.parse();
    loop {
        match parser.next_event()? {
            Event::EndDocument => return Ok(()),
            Event::StartTag => {
                println!("E {} {}", parser.name().unwrap_or_default(), parser.line().unwrap_or_default());
                for n in 0..parser.attribute_count() {
                    let Some(a) = parser.attribute(n) else { continue };
                    let name = a.name.and_then(|n| document.pool().get(n)).unwrap_or_default();
                    let value = text(a.value, |n| document.pool().get(n));
                    println!("A {name} {:#010x} {value}", parser.attribute_id(n));
                }
            }
            Event::Text => println!("T {:?}", parser.text().unwrap_or_default()),
            _ => {}
        }
    }
}
