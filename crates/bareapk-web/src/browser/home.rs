//! The folders that the browser takes from its environment. Without its own, it writes into those of the browser that the user
//! has, and each start waits until their disk has time.

use std::path::Path;
use std::process::Command;

/// Gives the browser places below its folder.
pub(super) fn prepare(command: &mut Command, folder: &Path) -> std::io::Result<()> {
    // This one does not follow `--user-data-dir`.
    let reports = folder.join("Crash Reports");
    std::fs::create_dir_all(&reports)?;
    command.env("BREAKPAD_DUMP_LOCATION", reports);
    if cfg!(target_os = "linux") {
        let home = folder.join("home");
        for (name, part) in
            [("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data")]
        {
            let place = home.join(part);
            std::fs::create_dir_all(&place)?;
            command.env(name, place);
        }
        if let Some(old) = std::env::var_os("HOME") {
            link_certificates(Path::new(&old), &home)?;
        }
        command.env("HOME", home);
    }
    Ok(())
}

/// Pages trust the authorities that the user has added for browsers, as before.
#[cfg(unix)]
fn link_certificates(old: &Path, home: &Path) -> std::io::Result<()> {
    for (from, to) in [(".pki", ".pki"), (".local/share/pki", "data/pki")] {
        let (from, to) = (old.join(from), home.join(to));
        if from.is_dir() && to.symlink_metadata().is_err() {
            std::os::unix::fs::symlink(from, to)?;
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn link_certificates(_: &Path, _: &Path) -> std::io::Result<()> {
    Ok(())
}
