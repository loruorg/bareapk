//! Web pages for the `WebView` of Android apps. This crate knows nothing about the runtime.
//!
//! An embedder implements [`Client`](page::Client) and gets a [`Page`](page::Page). [`browser`] shows pages in a browser
//! that the computer has.

pub mod browser;
pub mod cookies;
pub mod page;
pub mod small;
pub mod url;
