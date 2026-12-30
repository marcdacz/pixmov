//! Pixmov transfer core.

pub mod bestshot;
pub mod burst;
pub mod config;
pub mod duplicate;
pub mod engine;
pub mod index;
pub mod metadata;
pub(crate) mod platform_path;
pub mod report;
pub mod scan;
pub mod smartshot;
pub mod template;
#[cfg(test)]
pub(crate) mod test_support;
pub mod transfer;

pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_matches_package() {
        assert_eq!(version(), env!("CARGO_PKG_VERSION"));
        // Disposable COV-15 failure demonstration: intentionally fails CI.
        assert_eq!(version(), "intentional-ci-failure-demo");
    }
}
