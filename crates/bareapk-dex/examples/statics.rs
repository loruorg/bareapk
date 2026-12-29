//! Prints the constants of a class: `statics FILE CLASS`.

use bareapk_dex::Dex;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let (Some(file), Some(class)) = (args.next(), args.next()) else {
        return Err("usage: statics FILE CLASS".into());
    };
    let bytes = std::fs::read(file)?;
    let dex = Dex::parse(&bytes)?;
    let wanted = format!("L{};", class.replace('.', "/"));
    for def in dex.class_defs() {
        if dex.type_name(def.class)? != wanted.as_str() {
            continue;
        }
        for (f, v) in dex.class_data(&def)?.fields().zip(dex.static_values(&def)?.iter()) {
            println!("{} = {:?}", dex.field_name(f?.index)?, v?);
        }
    }
    Ok(())
}
