//! Resources: configurations, tables, binary XML, themes, and the asset manager over them.

mod apk_assets;
mod chunk;
pub mod config;
mod dynamic;
mod hash;
mod manager;
mod pool;
mod table;
mod theme;
pub mod value;
mod walk;
pub mod xml;

pub use apk_assets::{ApkAssets, Asset, AssetKind};
pub use config::Config;
pub use dynamic::DynamicRefs;
pub use manager::{AssetManager, Bag, BagEntry, Cookie, ResourceName, Selected};
pub use pool::{Span, StringPool};
pub use table::{Listed, ListedValue, Package, Table, Usage};
pub use theme::{Styled, Theme, xml_attributes};
pub use value::{Value, kind};

#[cfg(test)]
mod tests;
