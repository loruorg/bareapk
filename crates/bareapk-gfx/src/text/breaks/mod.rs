//! Where lines may end, by the rules that the platform has in its ICU data.

pub(super) mod dictionary;
mod icu;
mod rules;
mod words;

pub use icu::IcuData;
pub use words::{BreakRules, LineBreakStyle, WordBreaker};
