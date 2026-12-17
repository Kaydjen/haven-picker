//! Bundled calculator engine: omnivorous normalizer, exact integer + float math,
//! human percentages, bitwise ops, base conversions, and specialized offline calculators.

pub mod base;
pub mod datetime;
pub mod eval;
pub mod extras;
pub mod format;
pub mod math;
pub mod normalize;
pub mod subnet;
pub mod units;

pub use eval::{CalcRow, evaluate};
