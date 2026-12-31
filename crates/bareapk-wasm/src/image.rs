//! The start image for sessions of this program. The build of the page makes it with this program in Node, because an image fits
//! only the kind of program that made it.

use std::path::Path;

use bareapk_framework::{Addresses, make_start_image};

use crate::host;

/// Makes the image and gives it to the host, under the name that it has in the platform folder.
pub fn run(platform: &Path) -> Result<(), String> {
    let made = make_start_image(platform, None, Addresses::Bits64).map_err(|error| error.to_string())?;
    let made = made.ok_or("the platform folder has this image already")?;
    let name = made.file.to_str().ok_or("the name of the image is not text")?;
    let bytes = std::fs::read(&made.file).map_err(|error| format!("cannot read {name}: {error}"))?;
    host::write(name, &bytes)?;
    println!(
        "{name}: {} classes, {} with their first values, {} bytes",
        made.classes,
        made.started,
        bytes.len()
    );
    for (class, why) in &made.refused {
        println!("without {class}: {why}");
    }
    Ok(())
}
