//! Makes the platform files that BareAPK needs from an official Android system image package.
//!
//! ```no_run
//! # fn main() -> Result<(), bareapk_image::Error> {
//! use bareapk_image::{Abi, Catalog, Http, Options, build, download};
//!
//! let http = Http::new()?;
//! let catalog = Catalog::fetch(&http)?;
//! let package = catalog.find("34", Abi::Arm64V8a).expect("Google lists it");
//! println!("{}", package.license().text);
//! let accepted = package.license().accept();
//!
//! let zip = download(&http, package, &accepted, "downloads".as_ref(), &mut |_| true)?;
//! build(&[zip], "image".as_ref(), &Options::default(), &mut |_| true)?;
//! # Ok(())
//! # }
//! ```
//!
//! Nothing is unpacked to a temporary file: the disk in the package is read through its compression.
#![forbid(unsafe_code)]

mod apex;
mod build;
mod catalog;
mod classpath;
pub mod disk;
#[cfg(not(target_arch = "wasm32"))]
mod download;
mod error;
pub mod fs;
mod layout;
mod le;
mod package;
mod progress;
mod proto;
mod resources;
mod tree;
mod write;

pub use build::{Options, add_abi, build};
pub use catalog::{Accepted, Catalog, License, Package};
#[cfg(not(target_arch = "wasm32"))]
pub use download::{Http, Part, Remote, Sum, download, download_file};
pub use error::{Error, Result};
pub use package::{Abi, PackageFile};
pub use progress::{Event, Progress};
pub use tree::Tree;
pub use write::{BootDex, Info, Library, Source};

/// Version of the folder format. A program must refuse a folder with a larger number.
pub const FORMAT: u32 = 1;

/// Number of the rules that choose the files of the folder. A program must refuse a folder with a smaller number. Add one when
/// the runtime needs files that older folders do not have.
pub const RULES: u32 = 1;
