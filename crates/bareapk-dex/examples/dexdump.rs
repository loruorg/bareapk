//! Prints parts of DEX files: `dexdump FILE... [--class NAME] [--natives] [--check]`.

use std::process::ExitCode;

use bareapk_dex::{Dex, access, disassemble};

fn main() -> ExitCode {
    let mut files = Vec::new();
    let (mut class, mut natives, mut check) = (None, false, false);
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--class" => class = args.next(),
            "--natives" => natives = true,
            "--check" => check = true,
            _ => files.push(a),
        }
    }
    let mut good = true;
    for file in files {
        if let Err(e) = dump(&file, class.as_deref(), natives, check) {
            eprintln!("{file}: {e}");
            good = false;
        }
    }
    if good { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn dump(
    file: &str,
    only: Option<&str>,
    natives: bool,
    check: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read(file)?;
    for dex in Dex::parse_all(&bytes)? {
        let mut methods = 0;
        for class in dex.class_defs() {
            let name = dex.type_name(class.class)?.to_string();
            let wanted = only.is_none_or(|o| name[1..].trim_end_matches(';') == o.replace('.', "/"));
            if !wanted {
                continue;
            }
            let data = dex.class_data(&class)?;
            if only.is_some() {
                let parent = class.superclass.map(|t| dex.type_name(t)).transpose()?;
                println!("class {name} extends {parent:?} access {:#x}", class.access);
                for f in data.fields() {
                    let f = f?;
                    println!("  field {:#x} {}", f.access, dex.field_name(f.index)?);
                }
            }
            for m in data.methods()? {
                let m = m?;
                methods += 1;
                if natives && m.access & access::NATIVE != 0 {
                    let kind = if m.access & access::STATIC != 0 { "static " } else { "" };
                    println!("{kind}{}", dex.method_name(m.index)?);
                }
                if check && m.code_off != 0 {
                    dex.code(m.code_off)?
                        .check(&dex)
                        .map_err(|e| format!("{}: {e}", dex.method_name(m.index).unwrap_or_default()))?;
                }
                if only.is_some() && !natives {
                    println!("method {:#x} {}", m.access, dex.method_name(m.index)?);
                    if m.code_off != 0 {
                        print!("{}", disassemble(&dex, &dex.code(m.code_off)?));
                    }
                }
            }
        }
        if check {
            println!("{file}: version {}, {} classes, {methods} methods", dex.version(), dex.class_count());
        }
    }
    Ok(())
}
