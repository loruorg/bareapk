//! The list in which the system looks for the program that opens a kind of link. A session is in it from its first page to its
//! end. What a dead session has left there starts a program that finds nobody, and the next session removes it.

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod host;
#[cfg(windows)]
#[path = "windows.rs"]
mod host;
#[cfg(not(any(target_os = "macos", windows)))]
#[path = "linux.rs"]
mod host;

#[cfg(not(target_os = "macos"))]
use std::path::Path;

#[cfg(target_os = "macos")]
pub use host::run_bundle;
pub use host::{Handler, before_delivery};

/// The program that gets a link, and what stands between its name and the link. The system has both as text.
#[cfg(not(target_os = "macos"))]
fn command(ticket: &Path) -> Result<(String, [String; 4]), String> {
    let text = |path: &Path| path.to_str().map(str::to_owned).ok_or("the path of BareAPK is no Unicode text");
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    // The folder of the tickets is in the data folder.
    let data = ticket.ancestors().nth(2).unwrap_or(ticket);
    // What follows two dashes is never an option, whatever a page writes into its link.
    Ok((text(&program)?, ["--data".into(), text(data)?, "open".into(), "--".into()]))
}
