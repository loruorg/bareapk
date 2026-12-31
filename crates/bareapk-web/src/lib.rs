//! Web pages for the `WebView` of Android apps. This crate knows nothing about the runtime.
//!
//! An embedder implements [`Client`](page::Client) and gets a [`Page`](page::Page) from [`Engines`](switch::Engines).
//! [`small`] is an engine of our own for pages without scripts. [`browser`] shows all others in a browser that the computer
//! has. [`switch`] chooses for each page.

#[cfg(not(feature = "browser"))]
#[path = "absent.rs"]
pub mod browser;
#[cfg(feature = "browser")]
pub mod browser;
mod common;
pub mod cookies;
mod fling;
pub mod page;
pub mod small;
pub mod switch;
pub mod url;
mod worker;
