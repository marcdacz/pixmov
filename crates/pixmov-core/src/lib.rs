//! Pixmov transfer core.

pub mod config;
pub mod duplicate;
pub mod engine;
pub mod index;
pub mod metadata;
pub mod report;
pub mod scan;
pub mod template;
pub mod transfer;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}