//! Pixmov transfer core.

pub mod config;
pub mod metadata;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}