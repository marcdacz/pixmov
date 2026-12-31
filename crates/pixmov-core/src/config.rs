//! Configuration loading, parsing, and effective-settings resolution.
//!
//! Configuration files are TOML with a small, fixed set of keys:
//! `template`, `missing_date`, `log_level`, `mode`, `best_shot`, and
//! `best_shot_profile` (strings), `skip_bursts`, `clean_source_duplicates`,
//! `reclassify`, and `inplace` (booleans), and `burst_window_seconds` /
//! `burst_threshold` (numbers).
//! Comment lines starting with `#` are ignored by the TOML parser. CLI-style
//! overrides are merged on top of the file configuration by
//! [`resolve_settings`], where CLI values win over file values, and file
//! values win over defaults.

use std::fs;
use std::path::Path;

use crate::bestshot::{BestShotMode, BestShotProfile};
use crate::burst::{DEFAULT_BURST_THRESHOLD, DEFAULT_BURST_WINDOW_SECONDS};

/// Default destination template used when no other template is configured.
pub const DEFAULT_TEMPLATE: &str =
    "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}/{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}";

/// Verbosity of reporting during a transfer run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    /// Report everything relevant to the transfer.
    Info,
    /// Report items that were skipped.
    Skipped,
    /// Report errors only.
    Error,
    /// Report issues (skipped items and errors).
    Issues,
}

impl LogLevel {
    /// Parse a log level from its lowercase name, ignoring surrounding whitespace.
    pub fn parse(s: &str) -> Result<Self, ConfigError> {
        match s.trim() {
            "info" => Ok(LogLevel::Info),
            "skipped" => Ok(LogLevel::Skipped),
            "error" => Ok(LogLevel::Error),
            "issues" => Ok(LogLevel::Issues),
            other => Err(ConfigError::InvalidLogLevel(other.to_string())),
        }
    }

    /// The canonical lowercase name of this log level.
    pub fn as_str(&self) -> &'static str {
        match self {
            LogLevel::Info => "info",
            LogLevel::Skipped => "skipped",
            LogLevel::Error => "error",
            LogLevel::Issues => "issues",
        }
    }

    /// Whether transfers may be performed at this log level.
    pub fn allows_transfer(&self) -> bool {
        matches!(self, LogLevel::Info)
    }

    /// Whether skipped items may be reported at this log level.
    pub fn allows_skip(&self) -> bool {
        matches!(self, LogLevel::Info | LogLevel::Skipped | LogLevel::Issues)
    }

    /// Whether errors may be reported at this log level.
    pub fn allows_error(&self) -> bool {
        matches!(self, LogLevel::Info | LogLevel::Error | LogLevel::Issues)
    }
}

impl std::fmt::Display for LogLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What to do when a file's creation date cannot be determined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissingDatePolicy {
    /// Skip files without a discoverable date.
    Skip,
    /// Fall back to the file modification time in local wall time, matching
    /// how macOS Finder and ExifTool `FileModifyDate` display it.
    Mtime,
    /// Fall back to the file modification time in UTC.
    MtimeUtc,
}

impl MissingDatePolicy {
    /// Parse a policy from its lowercase name, ignoring surrounding whitespace.
    pub fn parse(s: &str) -> Result<Self, ConfigError> {
        match s.trim() {
            "skip" => Ok(MissingDatePolicy::Skip),
            "mtime" => Ok(MissingDatePolicy::Mtime),
            "mtime-utc" => Ok(MissingDatePolicy::MtimeUtc),
            other => Err(ConfigError::InvalidMissingDate(other.to_string())),
        }
    }

    /// The canonical lowercase name of this policy.
    pub fn as_str(&self) -> &'static str {
        match self {
            MissingDatePolicy::Skip => "skip",
            MissingDatePolicy::Mtime => "mtime",
            MissingDatePolicy::MtimeUtc => "mtime-utc",
        }
    }
}

impl std::fmt::Display for MissingDatePolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What to do with source files after a verified copy: keep them (`copy`,
/// the default) or remove them (`move`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OperationMode {
    /// Copy files and keep the sources in place.
    #[default]
    Copy,
    /// Copy files, then remove the sources after the copy is verified.
    Move,
}

impl OperationMode {
    /// Parse a mode from its name, ignoring surrounding whitespace and case.
    pub fn parse(s: &str) -> Result<Self, ConfigError> {
        let trimmed = s.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "copy" => Ok(OperationMode::Copy),
            "move" => Ok(OperationMode::Move),
            _ => Err(ConfigError::InvalidMode(trimmed.to_string())),
        }
    }

    /// The canonical lowercase name of this mode.
    pub fn as_str(&self) -> &'static str {
        match self {
            OperationMode::Copy => "copy",
            OperationMode::Move => "move",
        }
    }
}

impl std::fmt::Display for OperationMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Settings loaded from a configuration file.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigFile {
    /// Destination template; see [`DEFAULT_TEMPLATE`].
    pub template: String,
    /// Policy for files without a discoverable date.
    pub missing_date: MissingDatePolicy,
    /// Reporting verbosity.
    pub log_level: LogLevel,
    /// Operation mode: keep sources after verified copies (`copy`, default)
    /// or remove them (`move`).
    pub mode: OperationMode,
    /// Whether burst captures are skipped.
    pub skip_bursts: bool,
    /// Whether duplicate source files are removed after their content is
    /// verified to match an existing destination file. Opt-in; the default
    /// `false` keeps skipped duplicates in the source.
    pub clean_source_duplicates: bool,
    /// Whether destination extensions and metadata kinds should be resolved
    /// from the detected media format (default `true`); `false` requires the
    /// source extension to agree with ExifTool's `FileType`.
    pub reclassify: bool,
    /// Whether files are published by writing directly into an exclusively
    /// created final target (`true`) instead of staged, verified publication
    /// with an atomic rename (`false`, the default). In-place publication is
    /// faster on filesystems without hard links, but the target is visible
    /// while the copy runs and a crash can leave a partial target behind.
    /// Existing targets are never overwritten.
    pub inplace: bool,
    /// Time window (seconds) within which frames may form a burst; see
    /// [`crate::burst::DEFAULT_BURST_WINDOW_SECONDS`].
    pub burst_window_seconds: f64,
    /// Minimum Hamming-distance threshold for near-duplicate frames; see
    /// [`crate::burst::DEFAULT_BURST_THRESHOLD`].
    pub burst_threshold: u32,
    /// How aggressively best-shot analysis runs; see
    /// [`crate::bestshot::BestShotMode`].
    pub best_shot: BestShotMode,
    /// Shooting-profile hint for best-shot scoring; see
    /// [`crate::bestshot::BestShotProfile`].
    pub best_shot_profile: BestShotProfile,
}

impl Default for ConfigFile {
    fn default() -> Self {
        ConfigFile {
            template: DEFAULT_TEMPLATE.to_string(),
            missing_date: MissingDatePolicy::Mtime,
            log_level: LogLevel::Info,
            mode: OperationMode::Copy,
            skip_bursts: true,
            clean_source_duplicates: false,
            reclassify: true,
            inplace: false,
            burst_window_seconds: DEFAULT_BURST_WINDOW_SECONDS,
            burst_threshold: DEFAULT_BURST_THRESHOLD,
            best_shot: BestShotMode::Basic,
            best_shot_profile: BestShotProfile::Auto,
        }
    }
}

/// Command-line overrides applied on top of a [`ConfigFile`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConfigOverrides {
    /// Full destination template override; conflicts with the format overrides.
    pub template: Option<String>,
    /// Folder-part override (everything before the final `/` in the template).
    pub folder_format: Option<String>,
    /// File-part override (everything after the final `/` in the template).
    pub file_format: Option<String>,
    /// Missing-date policy override.
    pub missing_date: Option<MissingDatePolicy>,
    /// Log-level override.
    pub log_level: Option<LogLevel>,
    /// Operation-mode override.
    pub mode: Option<OperationMode>,
    /// Burst-skipping override.
    pub skip_bursts: Option<bool>,
    /// Clean-source-duplicates override.
    pub clean_source_duplicates: Option<bool>,
    /// Format-reclassification override (`Some(false)` for `--no-reclassify`).
    pub reclassify: Option<bool>,
    /// In-place publication override.
    pub inplace: Option<bool>,
    /// Burst window (seconds) override.
    pub burst_window_seconds: Option<f64>,
    /// Burst threshold override.
    pub burst_threshold: Option<u32>,
    /// Best-shot mode override.
    pub best_shot: Option<BestShotMode>,
    /// Best-shot profile override.
    pub best_shot_profile: Option<BestShotProfile>,
}

/// Configuration after merging file settings with CLI overrides.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveSettings {
    /// Folder part of the destination template; `""` means the destination root.
    pub folder_format: String,
    /// File part of the destination template.
    pub file_format: String,
    /// Policy for files without a discoverable date.
    pub missing_date: MissingDatePolicy,
    /// Reporting verbosity.
    pub log_level: LogLevel,
    /// Operation mode: keep sources after verified copies (`copy`) or remove
    /// them (`move`).
    pub mode: OperationMode,
    /// Whether burst captures are skipped.
    pub skip_bursts: bool,
    /// Whether duplicate source files are removed after their content is
    /// verified to match an existing destination file.
    pub clean_source_duplicates: bool,
    /// Whether destination extensions and metadata kinds are resolved from
    /// the detected media format.
    pub reclassify: bool,
    /// Whether files are published by writing directly into an exclusively
    /// created final target (`true`) instead of staged, verified publication
    /// (`false`). Existing targets are never overwritten.
    pub inplace: bool,
    /// Time window (seconds) within which frames may form a burst.
    pub burst_window_seconds: f64,
    /// Minimum Hamming-distance threshold for near-duplicate frames.
    pub burst_threshold: u32,
    /// Best-shot analysis mode.
    pub best_shot: BestShotMode,
    /// Shooting-profile hint for best-shot scoring.
    pub best_shot_profile: BestShotProfile,
}

/// Errors produced while loading or resolving configuration.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ConfigError {
    /// The configuration file could not be read.
    #[error("Could not read configuration file: {0}")]
    Read(String),
    /// The configuration file is not valid TOML.
    #[error("Invalid configuration syntax: {0}")]
    Syntax(String),
    /// The configuration file contains an unrecognized key.
    #[error("Unknown configuration key `{0}`.")]
    UnknownKey(String),
    /// A configuration key was given a non-string value.
    #[error("Configuration key `{key}` must be a string value.")]
    NonStringValue { key: String },
    /// A configuration key was given a non-boolean value.
    #[error("Configuration key `{key}` must be a boolean value.")]
    NonBooleanValue { key: String },
    /// A configuration key was given a non-number value.
    #[error("Configuration key `{key}` must be a number.")]
    NonNumberValue { key: String },
    /// The log level value is not one of the known levels.
    #[error("Invalid log level `{0}`. Expected one of: info, skipped, error, issues.")]
    InvalidLogLevel(String),
    /// The missing-date policy value is not `skip`, `mtime`, or `mtime-utc`.
    #[error("Invalid missing-date policy `{0}`. Expected `skip`, `mtime`, or `mtime-utc`.")]
    InvalidMissingDate(String),
    /// The operation mode value is not `copy` or `move`.
    #[error("Invalid mode `{0}`. Expected `copy` or `move`.")]
    InvalidMode(String),
    /// The burst window value is not a finite non-negative number.
    #[error("Invalid burst_window_seconds value `{0}`: expected a finite non-negative number.")]
    InvalidBurstWindow(f64),
    /// The burst threshold value is outside the allowed range.
    #[error("Invalid burst_threshold value `{0}`: expected an integer between 0 and 64.")]
    InvalidBurstThreshold(i64),
    /// The best-shot mode value is not `off`, `basic`, or `smart`.
    #[error("Invalid best-shot mode `{0}`. Expected one of: off, basic, smart.")]
    InvalidBestShotMode(String),
    /// The best-shot profile value is not `auto`, `portrait`, or `group`.
    #[error("Invalid best-shot profile `{0}`. Expected one of: auto, portrait, group.")]
    InvalidBestShotProfile(String),
    /// `--template` was combined with `--folder-format` or `--file-format`.
    #[error("--template cannot be combined with --folder-format or --file-format.")]
    ConflictingTemplateOptions,
}

/// Parse configuration from a TOML string.
///
/// Only the keys `template`, `missing_date`, `log_level`, `mode`, `best_shot`,
/// `best_shot_profile`, `skip_bursts`, `clean_source_duplicates`, `reclassify`,
/// `inplace`, `burst_window_seconds`, and `burst_threshold` are allowed.
/// `template`, `missing_date`, `log_level`, `mode`, `best_shot`, and
/// `best_shot_profile` must be strings; `skip_bursts`,
/// `clean_source_duplicates`, `reclassify`, and `inplace` must be booleans;
/// `burst_window_seconds` must be a finite non-negative number and
/// `burst_threshold` an integer in `[0, 64]`. An empty (or comment-only)
/// document yields the default configuration.
pub fn parse_config_str(text: &str) -> Result<ConfigFile, ConfigError> {
    let table = match text.parse::<toml::Table>() {
        Ok(table) => table,
        Err(err) => return Err(ConfigError::Syntax(err.to_string())),
    };

    // Reject unknown keys before inspecting values so that the error does not
    // depend on map iteration order.
    for key in table.keys() {
        if !matches!(
            key.as_str(),
            "template"
                | "missing_date"
                | "log_level"
                | "mode"
                | "best_shot"
                | "best_shot_profile"
                | "skip_bursts"
                | "clean_source_duplicates"
                | "reclassify"
                | "inplace"
                | "burst_window_seconds"
                | "burst_threshold"
        ) {
            return Err(ConfigError::UnknownKey(key.clone()));
        }
    }

    let mut config = ConfigFile::default();
    for (key, value) in table {
        match key.as_str() {
            "skip_bursts" => {
                config.skip_bursts = value
                    .as_bool()
                    .ok_or_else(|| ConfigError::NonBooleanValue { key: key.clone() })?;
            }
            "clean_source_duplicates" => {
                config.clean_source_duplicates = value
                    .as_bool()
                    .ok_or_else(|| ConfigError::NonBooleanValue { key: key.clone() })?;
            }
            "reclassify" => {
                config.reclassify = value
                    .as_bool()
                    .ok_or_else(|| ConfigError::NonBooleanValue { key: key.clone() })?;
            }
            "inplace" => {
                config.inplace = value
                    .as_bool()
                    .ok_or_else(|| ConfigError::NonBooleanValue { key: key.clone() })?;
            }
            "burst_window_seconds" => {
                let seconds = match value {
                    toml::Value::Integer(int) => int as f64,
                    toml::Value::Float(float) => float,
                    _ => {
                        return Err(ConfigError::NonNumberValue { key: key.clone() });
                    }
                };
                if !seconds.is_finite() || seconds < 0.0 {
                    return Err(ConfigError::InvalidBurstWindow(seconds));
                }
                config.burst_window_seconds = seconds;
            }
            "burst_threshold" => {
                let threshold = match value {
                    toml::Value::Integer(int) => int,
                    _ => {
                        return Err(ConfigError::NonNumberValue { key: key.clone() });
                    }
                };
                if !(0..=64).contains(&threshold) {
                    return Err(ConfigError::InvalidBurstThreshold(threshold));
                }
                config.burst_threshold = threshold as u32;
            }
            _ => {
                let value = value
                    .as_str()
                    .ok_or_else(|| ConfigError::NonStringValue { key: key.clone() })?;
                match key.as_str() {
                    "template" => config.template = value.to_string(),
                    "missing_date" => config.missing_date = MissingDatePolicy::parse(value)?,
                    "log_level" => config.log_level = LogLevel::parse(value)?,
                    "mode" => config.mode = OperationMode::parse(value)?,
                    "best_shot" => {
                        config.best_shot = BestShotMode::parse(value).map_err(|_| {
                            ConfigError::InvalidBestShotMode(value.trim().to_string())
                        })?;
                    }
                    "best_shot_profile" => {
                        config.best_shot_profile = BestShotProfile::parse(value).map_err(|_| {
                            ConfigError::InvalidBestShotProfile(value.trim().to_string())
                        })?;
                    }
                    _ => unreachable!("keys are validated above"),
                }
            }
        }
    }
    Ok(config)
}

/// Load and parse the configuration file at `path`.
pub fn load_config_file(path: &Path) -> Result<ConfigFile, ConfigError> {
    let text = fs::read_to_string(path).map_err(|err| ConfigError::Read(err.to_string()))?;
    parse_config_str(&text)
}

/// Merge CLI overrides onto file configuration.
///
/// `overrides.template` may not be combined with `folder_format` or
/// `file_format`. The base template comes from the override when present,
/// otherwise from the config file; the folder and file parts are then replaced
/// independently by their overrides. A folder of `"."` normalizes to `""`
/// (the destination root). Template syntax is not validated here.
pub fn resolve_settings(
    config: &ConfigFile,
    overrides: &ConfigOverrides,
) -> Result<EffectiveSettings, ConfigError> {
    if overrides.template.is_some()
        && (overrides.folder_format.is_some() || overrides.file_format.is_some())
    {
        return Err(ConfigError::ConflictingTemplateOptions);
    }

    let base = overrides
        .template
        .as_deref()
        .unwrap_or(config.template.as_str());
    let (mut folder, mut file) = split_template(base);

    if let Some(folder_format) = overrides.folder_format.as_deref() {
        folder = folder_format.to_string();
    }
    if let Some(file_format) = overrides.file_format.as_deref() {
        file = file_format.to_string();
    }
    if folder == "." {
        folder = String::new();
    }

    Ok(EffectiveSettings {
        folder_format: folder,
        file_format: file,
        missing_date: overrides.missing_date.unwrap_or(config.missing_date),
        log_level: overrides.log_level.unwrap_or(config.log_level),
        mode: overrides.mode.unwrap_or(config.mode),
        skip_bursts: overrides.skip_bursts.unwrap_or(config.skip_bursts),
        clean_source_duplicates: overrides
            .clean_source_duplicates
            .unwrap_or(config.clean_source_duplicates),
        reclassify: overrides.reclassify.unwrap_or(config.reclassify),
        inplace: overrides.inplace.unwrap_or(config.inplace),
        burst_window_seconds: overrides
            .burst_window_seconds
            .unwrap_or(config.burst_window_seconds),
        burst_threshold: overrides.burst_threshold.unwrap_or(config.burst_threshold),
        best_shot: overrides.best_shot.unwrap_or(config.best_shot),
        best_shot_profile: overrides
            .best_shot_profile
            .unwrap_or(config.best_shot_profile),
    })
}

/// Split a template at its final `/` into `(folder, file)`.
///
/// A template without `/` yields `("", template)`.
pub fn split_template(template: &str) -> (String, String) {
    match template.rfind('/') {
        Some(idx) => (template[..idx].to_string(), template[idx + 1..].to_string()),
        None => (String::new(), template.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn default_template_constant() {
        assert_eq!(
            DEFAULT_TEMPLATE,
            "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}/{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}"
        );
    }

    #[test]
    fn default_config_file() {
        let config = ConfigFile::default();
        assert_eq!(config.template, DEFAULT_TEMPLATE);
        assert_eq!(config.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(config.log_level, LogLevel::Info);
        assert_eq!(config.mode, OperationMode::Copy);
        assert!(config.skip_bursts);
        // Duplicate-source cleanup is opt-in: the default keeps sources.
        assert!(!config.clean_source_duplicates);
        // Reclassification is on by default.
        assert!(config.reclassify);
        // In-place publication is opt-in: the default stages and verifies.
        assert!(!config.inplace);
        // Burst defaults come from the burst module.
        assert_eq!(config.burst_window_seconds, DEFAULT_BURST_WINDOW_SECONDS);
        assert_eq!(config.burst_window_seconds, 2.0);
        assert_eq!(config.burst_threshold, DEFAULT_BURST_THRESHOLD);
        assert_eq!(config.burst_threshold, 12);
        assert_eq!(config.best_shot, BestShotMode::Basic);
        assert_eq!(config.best_shot_profile, BestShotProfile::Auto);
    }

    #[test]
    fn default_missing_date_is_mtime() {
        // The default falls back to the file modification time in local wall
        // time (as shown by macOS Finder / ExifTool FileModifyDate).
        assert_eq!(ConfigFile::default().missing_date, MissingDatePolicy::Mtime);

        // Resolution without overrides keeps the default.
        let settings =
            resolve_settings(&ConfigFile::default(), &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.missing_date, MissingDatePolicy::Mtime);

        // Explicit skip in the config file still disables the fallback.
        let config = parse_config_str("missing_date = \"skip\"").unwrap();
        assert_eq!(config.missing_date, MissingDatePolicy::Skip);
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.missing_date, MissingDatePolicy::Skip);

        // A CLI skip override still disables the fallback.
        let overrides = ConfigOverrides {
            missing_date: Some(MissingDatePolicy::Skip),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&ConfigFile::default(), &overrides).unwrap();
        assert_eq!(settings.missing_date, MissingDatePolicy::Skip);
    }

    #[test]
    fn missing_date_mtime_utc_explicit_config() {
        // Explicit config value parses to MtimeUtc.
        let config = parse_config_str("missing_date = \"mtime-utc\"").unwrap();
        assert_eq!(config.missing_date, MissingDatePolicy::MtimeUtc);

        // Resolution without overrides keeps MtimeUtc.
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.missing_date, MissingDatePolicy::MtimeUtc);

        // A CLI override still wins over the config value.
        let overrides = ConfigOverrides {
            missing_date: Some(MissingDatePolicy::Skip),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.missing_date, MissingDatePolicy::Skip);
    }

    #[test]
    fn overrides_default_is_empty() {
        let overrides = ConfigOverrides::default();
        assert_eq!(overrides.template, None);
        assert_eq!(overrides.folder_format, None);
        assert_eq!(overrides.file_format, None);
        assert_eq!(overrides.missing_date, None);
        assert_eq!(overrides.log_level, None);
        assert_eq!(overrides.mode, None);
        assert_eq!(overrides.skip_bursts, None);
        assert_eq!(overrides.clean_source_duplicates, None);
        assert_eq!(overrides.reclassify, None);
        assert_eq!(overrides.inplace, None);
        assert_eq!(overrides.burst_window_seconds, None);
        assert_eq!(overrides.burst_threshold, None);
        assert_eq!(overrides.best_shot, None);
        assert_eq!(overrides.best_shot_profile, None);
    }

    #[test]
    fn log_level_parse() {
        assert_eq!(LogLevel::parse("info").unwrap(), LogLevel::Info);
        assert_eq!(LogLevel::parse("skipped").unwrap(), LogLevel::Skipped);
        assert_eq!(LogLevel::parse("error").unwrap(), LogLevel::Error);
        assert_eq!(LogLevel::parse("issues").unwrap(), LogLevel::Issues);
        // Surrounding whitespace is ignored.
        assert_eq!(LogLevel::parse("  info\n").unwrap(), LogLevel::Info);
        assert_eq!(LogLevel::parse("\tskipped ").unwrap(), LogLevel::Skipped);
    }

    #[test]
    fn log_level_parse_rejects_invalid() {
        for bad in ["", "INFO", "Info", "warn", "debug", "info issues"] {
            let err = LogLevel::parse(bad).unwrap_err();
            assert_eq!(
                err,
                ConfigError::InvalidLogLevel(bad.trim().to_string()),
                "input: {bad:?}"
            );
        }
    }

    #[test]
    fn log_level_as_str_and_display() {
        let cases = [
            (LogLevel::Info, "info"),
            (LogLevel::Skipped, "skipped"),
            (LogLevel::Error, "error"),
            (LogLevel::Issues, "issues"),
        ];
        for (level, expected) in cases {
            assert_eq!(level.as_str(), expected);
            assert_eq!(level.to_string(), expected);
            // Round-trip through parse.
            assert_eq!(LogLevel::parse(level.as_str()).unwrap(), level);
        }
    }

    #[test]
    fn log_level_allows_matrix() {
        // (level, allows_transfer, allows_skip, allows_error)
        let cases = [
            (LogLevel::Info, true, true, true),
            (LogLevel::Skipped, false, true, false),
            (LogLevel::Error, false, false, true),
            (LogLevel::Issues, false, true, true),
        ];
        for (level, transfer, skip, error) in cases {
            assert_eq!(
                level.allows_transfer(),
                transfer,
                "allows_transfer({level})"
            );
            assert_eq!(level.allows_skip(), skip, "allows_skip({level})");
            assert_eq!(level.allows_error(), error, "allows_error({level})");
        }
    }

    #[test]
    fn missing_date_parse() {
        assert_eq!(
            MissingDatePolicy::parse("skip").unwrap(),
            MissingDatePolicy::Skip
        );
        assert_eq!(
            MissingDatePolicy::parse("mtime").unwrap(),
            MissingDatePolicy::Mtime
        );
        assert_eq!(
            MissingDatePolicy::parse("mtime-utc").unwrap(),
            MissingDatePolicy::MtimeUtc
        );
        // Surrounding whitespace is ignored.
        assert_eq!(
            MissingDatePolicy::parse("  skip  ").unwrap(),
            MissingDatePolicy::Skip
        );
        assert_eq!(
            MissingDatePolicy::parse(" mtime-utc ").unwrap(),
            MissingDatePolicy::MtimeUtc
        );
    }

    #[test]
    fn missing_date_parse_rejects_invalid() {
        // Parsing is case-sensitive and only accepts the exact spellings.
        for bad in [
            "",
            "SKIP",
            "Skip",
            "none",
            "skip mtime",
            "MtimeUtc",
            "MTIME-UTC",
            "mtime_utc",
        ] {
            let err = MissingDatePolicy::parse(bad).unwrap_err();
            assert_eq!(
                err,
                ConfigError::InvalidMissingDate(bad.trim().to_string()),
                "input: {bad:?}"
            );
        }
    }

    #[test]
    fn missing_date_as_str_and_display() {
        assert_eq!(MissingDatePolicy::Skip.as_str(), "skip");
        assert_eq!(MissingDatePolicy::Mtime.as_str(), "mtime");
        assert_eq!(MissingDatePolicy::MtimeUtc.as_str(), "mtime-utc");
        assert_eq!(MissingDatePolicy::Skip.to_string(), "skip");
        assert_eq!(MissingDatePolicy::Mtime.to_string(), "mtime");
        assert_eq!(MissingDatePolicy::MtimeUtc.to_string(), "mtime-utc");
        // Round-trip through parse.
        assert_eq!(
            MissingDatePolicy::parse(MissingDatePolicy::Skip.as_str()).unwrap(),
            MissingDatePolicy::Skip
        );
        assert_eq!(
            MissingDatePolicy::parse(MissingDatePolicy::Mtime.as_str()).unwrap(),
            MissingDatePolicy::Mtime
        );
        assert_eq!(
            MissingDatePolicy::parse(MissingDatePolicy::MtimeUtc.as_str()).unwrap(),
            MissingDatePolicy::MtimeUtc
        );
    }

    #[test]
    fn operation_mode_parse() {
        assert_eq!(OperationMode::parse("copy").unwrap(), OperationMode::Copy);
        assert_eq!(OperationMode::parse("move").unwrap(), OperationMode::Move);
        // The default mode is Copy.
        assert_eq!(OperationMode::default(), OperationMode::Copy);
        // Parsing is case-insensitive and ignores surrounding whitespace.
        assert_eq!(OperationMode::parse("COPY").unwrap(), OperationMode::Copy);
        assert_eq!(OperationMode::parse("Move").unwrap(), OperationMode::Move);
        assert_eq!(
            OperationMode::parse("  copy\n").unwrap(),
            OperationMode::Copy
        );
        assert_eq!(
            OperationMode::parse("\tMOVE ").unwrap(),
            OperationMode::Move
        );
    }

    #[test]
    fn operation_mode_parse_rejects_invalid() {
        for bad in ["", "nope", "mv", "copy move", "MOVE COPY"] {
            let err = OperationMode::parse(bad).unwrap_err();
            assert_eq!(
                err,
                ConfigError::InvalidMode(bad.trim().to_string()),
                "input: {bad:?}"
            );
        }
        // Whitespace is trimmed from the reported value.
        let err = OperationMode::parse("  turbo  ").unwrap_err();
        assert_eq!(err, ConfigError::InvalidMode("turbo".to_string()));
    }

    #[test]
    fn operation_mode_as_str_and_display() {
        assert_eq!(OperationMode::Copy.as_str(), "copy");
        assert_eq!(OperationMode::Move.as_str(), "move");
        assert_eq!(OperationMode::Copy.to_string(), "copy");
        assert_eq!(OperationMode::Move.to_string(), "move");
        // Round-trip through parse.
        assert_eq!(
            OperationMode::parse(OperationMode::Copy.as_str()).unwrap(),
            OperationMode::Copy
        );
        assert_eq!(
            OperationMode::parse(OperationMode::Move.as_str()).unwrap(),
            OperationMode::Move
        );
    }

    #[test]
    fn parse_config_mode() {
        // Omitted: the default is Copy.
        assert_eq!(parse_config_str("").unwrap().mode, OperationMode::Copy);

        // Explicit values parse (case-insensitively) and flow to settings.
        let config = parse_config_str("mode = \"move\"").unwrap();
        assert_eq!(config.mode, OperationMode::Move);
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.mode, OperationMode::Move);

        let config = parse_config_str("mode = \"MOVE\"").unwrap();
        assert_eq!(config.mode, OperationMode::Move);
        let config = parse_config_str("mode = \" Copy \"").unwrap();
        assert_eq!(config.mode, OperationMode::Copy);

        // Mixed with other keys; other values are kept.
        let config = parse_config_str("template = \"x.ext\"\nmode = \"move\"").unwrap();
        assert_eq!(config.template, "x.ext");
        assert_eq!(config.mode, OperationMode::Move);
        assert_eq!(config.log_level, LogLevel::Info);
    }

    #[test]
    fn parse_config_mode_override_beats_config() {
        let config = ConfigFile {
            mode: OperationMode::Move,
            ..ConfigFile::default()
        };

        // CLI override beats the config value.
        let overrides = ConfigOverrides {
            mode: Some(OperationMode::Copy),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.mode, OperationMode::Copy);

        // The other direction: CLI move beats config copy.
        let overrides = ConfigOverrides {
            mode: Some(OperationMode::Move),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&ConfigFile::default(), &overrides).unwrap();
        assert_eq!(settings.mode, OperationMode::Move);

        // No overrides: the config value is kept.
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.mode, OperationMode::Move);
    }

    #[test]
    fn parse_config_invalid_mode() {
        let err = parse_config_str("mode = \"nope\"").unwrap_err();
        assert_eq!(err, ConfigError::InvalidMode("nope".to_string()));
        assert_eq!(
            err.to_string(),
            "Invalid mode `nope`. Expected `copy` or `move`."
        );
    }

    #[test]
    fn parse_config_full() {
        let text = "\
# Pixmov configuration
template = \"{year}/{month}.ext\" # destination template
missing_date = \"mtime\"
log_level = \"issues\"
burst_window_seconds = 1.5
burst_threshold = 20
";
        let config = parse_config_str(text).unwrap();
        assert_eq!(config.template, "{year}/{month}.ext");
        assert_eq!(config.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(config.log_level, LogLevel::Issues);
        assert_eq!(config.burst_window_seconds, 1.5);
        assert_eq!(config.burst_threshold, 20);
    }

    #[test]
    fn parse_config_partial_keeps_defaults() {
        let config = parse_config_str("template = \"only.toml\"").unwrap();
        assert_eq!(config.template, "only.toml");
        assert_eq!(config.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(config.log_level, LogLevel::Info);
        assert_eq!(config.burst_window_seconds, DEFAULT_BURST_WINDOW_SECONDS);
        assert_eq!(config.burst_threshold, DEFAULT_BURST_THRESHOLD);

        let config = parse_config_str("log_level = \"error\"").unwrap();
        assert_eq!(config.template, DEFAULT_TEMPLATE);
        assert_eq!(config.log_level, LogLevel::Error);
        assert_eq!(config.burst_window_seconds, DEFAULT_BURST_WINDOW_SECONDS);
        assert_eq!(config.burst_threshold, DEFAULT_BURST_THRESHOLD);
    }

    #[test]
    fn parse_config_empty_is_defaults() {
        assert_eq!(parse_config_str("").unwrap(), ConfigFile::default());
        assert_eq!(
            parse_config_str("# nothing here\n").unwrap(),
            ConfigFile::default()
        );
        assert_eq!(
            parse_config_str("\n\n   \n").unwrap(),
            ConfigFile::default()
        );
    }

    #[test]
    fn parse_config_comments_only_with_values() {
        let text = "\
# leading comment
template = \"x.ext\" # trailing comment
# another comment
";
        let config = parse_config_str(text).unwrap();
        assert_eq!(config.template, "x.ext");
        assert_eq!(config.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(config.log_level, LogLevel::Info);
    }

    #[test]
    fn parse_config_unknown_key() {
        let err = parse_config_str("folder = \"x\"").unwrap_err();
        assert_eq!(err, ConfigError::UnknownKey("folder".to_string()));

        // Unknown keys are reported even when their value is not a string.
        let err = parse_config_str("log_level = \"info\"\nother = 42").unwrap_err();
        assert_eq!(err, ConfigError::UnknownKey("other".to_string()));
    }

    #[test]
    fn parse_config_non_string_values() {
        let cases = [
            ("template = 42", "template"),
            ("template = true", "template"),
            ("log_level = true", "log_level"),
            ("missing_date = [\"skip\"]", "missing_date"),
            ("mode = 42", "mode"),
            ("mode = true", "mode"),
            ("mode = [\"move\"]", "mode"),
            ("best_shot = 42", "best_shot"),
            ("best_shot = true", "best_shot"),
            ("best_shot_profile = [\"group\"]", "best_shot_profile"),
            ("[template]\nname = \"x\"", "template"),
        ];
        for (text, key) in cases {
            let err = parse_config_str(text).unwrap_err();
            assert_eq!(
                err,
                ConfigError::NonStringValue {
                    key: key.to_string()
                },
                "input: {text:?}"
            );
        }
    }

    #[test]
    fn parse_config_skip_bursts() {
        // Omitted: the default is true.
        assert!(parse_config_str("").unwrap().skip_bursts);
        assert!(
            parse_config_str("template = \"x.ext\"")
                .unwrap()
                .skip_bursts
        );

        // Explicit false and true.
        let config = parse_config_str("skip_bursts = false").unwrap();
        assert!(!config.skip_bursts);
        let config = parse_config_str("skip_bursts = true").unwrap();
        assert!(config.skip_bursts);

        // Mixed with other keys; other defaults are kept.
        let config = parse_config_str("template = \"x.ext\"\nskip_bursts = false").unwrap();
        assert_eq!(config.template, "x.ext");
        assert!(!config.skip_bursts);
        assert_eq!(config.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(config.log_level, LogLevel::Info);
    }

    #[test]
    fn parse_config_skip_bursts_non_boolean() {
        let cases = [
            "skip_bursts = \"true\"",
            "skip_bursts = \"false\"",
            "skip_bursts = 1",
            "skip_bursts = 0",
        ];
        for text in cases {
            let err = parse_config_str(text).unwrap_err();
            assert_eq!(
                err,
                ConfigError::NonBooleanValue {
                    key: "skip_bursts".to_string()
                },
                "input: {text:?}"
            );
        }
    }

    #[test]
    fn parse_config_clean_source_duplicates() {
        // Omitted: the default is false.
        assert!(!parse_config_str("").unwrap().clean_source_duplicates);
        assert!(
            !parse_config_str("template = \"x.ext\"")
                .unwrap()
                .clean_source_duplicates
        );

        // Explicit false and true.
        let config = parse_config_str("clean_source_duplicates = false").unwrap();
        assert!(!config.clean_source_duplicates);
        let config = parse_config_str("clean_source_duplicates = true").unwrap();
        assert!(config.clean_source_duplicates);

        // Mixed with other keys; other defaults are kept.
        let config =
            parse_config_str("template = \"x.ext\"\nclean_source_duplicates = true").unwrap();
        assert_eq!(config.template, "x.ext");
        assert!(config.clean_source_duplicates);
        assert_eq!(config.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(config.log_level, LogLevel::Info);

        // Parsed config flows through to effective settings.
        let config = parse_config_str("clean_source_duplicates = true").unwrap();
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(settings.clean_source_duplicates);
    }

    #[test]
    fn parse_config_clean_source_duplicates_non_boolean() {
        let cases = [
            "clean_source_duplicates = \"true\"",
            "clean_source_duplicates = \"false\"",
            "clean_source_duplicates = 1",
            "clean_source_duplicates = 0",
            "clean_source_duplicates = [true]",
        ];
        for text in cases {
            let err = parse_config_str(text).unwrap_err();
            assert_eq!(
                err,
                ConfigError::NonBooleanValue {
                    key: "clean_source_duplicates".to_string()
                },
                "input: {text:?}"
            );
        }
    }

    #[test]
    fn parse_config_burst_window_seconds() {
        // Float, integer, and zero values are all accepted.
        let config = parse_config_str("burst_window_seconds = 1.5").unwrap();
        assert_eq!(config.burst_window_seconds, 1.5);
        let config = parse_config_str("burst_window_seconds = 0").unwrap();
        assert_eq!(config.burst_window_seconds, 0.0);
        let config = parse_config_str("burst_window_seconds = 3").unwrap();
        assert_eq!(config.burst_window_seconds, 3.0);

        // Mixed with other keys; other defaults are kept.
        let config = parse_config_str("template = \"x.ext\"\nburst_window_seconds = 2.5").unwrap();
        assert_eq!(config.template, "x.ext");
        assert_eq!(config.burst_window_seconds, 2.5);
        assert_eq!(config.burst_threshold, DEFAULT_BURST_THRESHOLD);
    }

    #[test]
    fn parse_config_burst_window_seconds_invalid() {
        // Negative values are rejected.
        assert_eq!(
            parse_config_str("burst_window_seconds = -1").unwrap_err(),
            ConfigError::InvalidBurstWindow(-1.0)
        );
        assert_eq!(
            parse_config_str("burst_window_seconds = -0.5").unwrap_err(),
            ConfigError::InvalidBurstWindow(-0.5)
        );

        // Non-finite values (TOML supports inf and nan float literals).
        assert_eq!(
            parse_config_str("burst_window_seconds = inf").unwrap_err(),
            ConfigError::InvalidBurstWindow(f64::INFINITY)
        );
        assert_eq!(
            parse_config_str("burst_window_seconds = -inf").unwrap_err(),
            ConfigError::InvalidBurstWindow(f64::NEG_INFINITY)
        );

        // NaN never compares equal to itself, so match explicitly.
        assert!(matches!(
            parse_config_str("burst_window_seconds = nan").unwrap_err(),
            ConfigError::InvalidBurstWindow(v) if v.is_nan()
        ));
    }

    #[test]
    fn parse_config_burst_window_seconds_non_number() {
        for text in [
            "burst_window_seconds = \"1.5\"",
            "burst_window_seconds = true",
            "burst_window_seconds = false",
        ] {
            let err = parse_config_str(text).unwrap_err();
            assert_eq!(
                err,
                ConfigError::NonNumberValue {
                    key: "burst_window_seconds".to_string()
                },
                "input: {text:?}"
            );
        }
    }

    #[test]
    fn parse_config_burst_threshold() {
        // Boundary values and a typical value are accepted.
        for (text, expected) in [
            ("burst_threshold = 0", 0),
            ("burst_threshold = 12", 12),
            ("burst_threshold = 64", 64),
        ] {
            let config = parse_config_str(text).unwrap();
            assert_eq!(config.burst_threshold, expected, "input: {text:?}");
        }

        // Mixed with other keys; other defaults are kept.
        let config = parse_config_str("skip_bursts = false\nburst_threshold = 8").unwrap();
        assert!(!config.skip_bursts);
        assert_eq!(config.burst_threshold, 8);
        assert_eq!(config.burst_window_seconds, DEFAULT_BURST_WINDOW_SECONDS);
    }

    #[test]
    fn parse_config_burst_threshold_out_of_range() {
        assert_eq!(
            parse_config_str("burst_threshold = -1").unwrap_err(),
            ConfigError::InvalidBurstThreshold(-1)
        );
        assert_eq!(
            parse_config_str("burst_threshold = 65").unwrap_err(),
            ConfigError::InvalidBurstThreshold(65)
        );
    }

    #[test]
    fn parse_config_burst_threshold_non_integer() {
        // Strings, floats (even whole-valued ones), and booleans are rejected.
        for text in [
            "burst_threshold = \"12\"",
            "burst_threshold = 12.0",
            "burst_threshold = 12.5",
            "burst_threshold = true",
        ] {
            let err = parse_config_str(text).unwrap_err();
            assert_eq!(
                err,
                ConfigError::NonNumberValue {
                    key: "burst_threshold".to_string()
                },
                "input: {text:?}"
            );
        }
    }

    #[test]
    fn parse_config_invalid_syntax() {
        for bad in [
            "this is not toml",
            "template = ",
            "[unclosed",
            "template = \"unterminated",
        ] {
            assert!(
                matches!(parse_config_str(bad), Err(ConfigError::Syntax(_))),
                "input: {bad:?}"
            );
        }
    }

    #[test]
    fn parse_config_invalid_log_level() {
        let err = parse_config_str("log_level = \"verbose\"").unwrap_err();
        assert_eq!(err, ConfigError::InvalidLogLevel("verbose".to_string()));
    }

    #[test]
    fn parse_config_invalid_missing_date() {
        let err = parse_config_str("missing_date = \"nope\"").unwrap_err();
        assert_eq!(err, ConfigError::InvalidMissingDate("nope".to_string()));
    }

    #[test]
    fn parse_config_best_shot() {
        // Omitted: the defaults are Basic / Auto.
        let config = parse_config_str("").unwrap();
        assert_eq!(config.best_shot, BestShotMode::Basic);
        assert_eq!(config.best_shot_profile, BestShotProfile::Auto);

        // Each key parses independently; the other keeps its default.
        let config = parse_config_str("best_shot = \"smart\"").unwrap();
        assert_eq!(config.best_shot, BestShotMode::Smart);
        assert_eq!(config.best_shot_profile, BestShotProfile::Auto);
        let config = parse_config_str("best_shot_profile = \"group\"").unwrap();
        assert_eq!(config.best_shot, BestShotMode::Basic);
        assert_eq!(config.best_shot_profile, BestShotProfile::Group);

        // Both together, alongside other keys.
        let config = parse_config_str(
            "template = \"x.ext\"\nbest_shot = \"smart\"\nbest_shot_profile = \"group\"",
        )
        .unwrap();
        assert_eq!(config.template, "x.ext");
        assert_eq!(config.best_shot, BestShotMode::Smart);
        assert_eq!(config.best_shot_profile, BestShotProfile::Group);

        // Parsing is case-insensitive (BestShotMode::parse behavior).
        let config = parse_config_str("best_shot = \"OFF\"").unwrap();
        assert_eq!(config.best_shot, BestShotMode::Off);
        let config = parse_config_str("best_shot_profile = \"Portrait\"").unwrap();
        assert_eq!(config.best_shot_profile, BestShotProfile::Portrait);

        // Parsed config flows through to effective settings.
        let config =
            parse_config_str("best_shot = \"off\"\nbest_shot_profile = \"group\"").unwrap();
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.best_shot, BestShotMode::Off);
        assert_eq!(settings.best_shot_profile, BestShotProfile::Group);
    }

    #[test]
    fn parse_config_invalid_best_shot() {
        let err = parse_config_str("best_shot = \"turbo\"").unwrap_err();
        assert_eq!(err, ConfigError::InvalidBestShotMode("turbo".to_string()));
        assert_eq!(
            err.to_string(),
            "Invalid best-shot mode `turbo`. Expected one of: off, basic, smart."
        );

        let err = parse_config_str("best_shot_profile = \"landscape\"").unwrap_err();
        assert_eq!(
            err,
            ConfigError::InvalidBestShotProfile("landscape".to_string())
        );
        assert_eq!(
            err.to_string(),
            "Invalid best-shot profile `landscape`. Expected one of: auto, portrait, group."
        );
    }

    #[test]
    fn load_config_file_reads_and_parses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pixmov.toml");
        fs::write(
            &path,
            "template = \"loaded/{f}.ext\"\nlog_level = \"skipped\"\n",
        )
        .unwrap();

        let config = load_config_file(&path).unwrap();
        assert_eq!(config.template, "loaded/{f}.ext");
        assert_eq!(config.log_level, LogLevel::Skipped);
        assert_eq!(config.missing_date, MissingDatePolicy::Mtime);
    }

    #[test]
    fn load_config_file_missing_is_read_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("does-not-exist.toml");

        let err = load_config_file(&path).unwrap_err();
        assert!(matches!(err, ConfigError::Read(_)));
        assert!(err
            .to_string()
            .starts_with("Could not read configuration file:"));
    }

    #[test]
    fn load_config_file_invalid_syntax() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.toml");
        fs::write(&path, "not valid toml").unwrap();

        assert!(matches!(
            load_config_file(&path).unwrap_err(),
            ConfigError::Syntax(_)
        ));
    }

    #[test]
    fn resolve_defaults() {
        let settings =
            resolve_settings(&ConfigFile::default(), &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.folder_format, "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}");
        assert_eq!(
            settings.file_format,
            "{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}"
        );
        assert_eq!(settings.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(settings.log_level, LogLevel::Info);
        assert_eq!(settings.mode, OperationMode::Copy);
        assert!(settings.skip_bursts);
        assert!(!settings.clean_source_duplicates);
        assert!(!settings.inplace);
        assert_eq!(settings.burst_window_seconds, DEFAULT_BURST_WINDOW_SECONDS);
        assert_eq!(settings.burst_window_seconds, 2.0);
        assert_eq!(settings.burst_threshold, DEFAULT_BURST_THRESHOLD);
        assert_eq!(settings.burst_threshold, 12);
        assert_eq!(settings.best_shot, BestShotMode::Basic);
        assert_eq!(settings.best_shot_profile, BestShotProfile::Auto);
    }

    #[test]
    fn resolve_template_override_beats_config() {
        let config = ConfigFile {
            template: "config/{f}.ext".to_string(),
            ..ConfigFile::default()
        };
        let overrides = ConfigOverrides {
            template: Some("override/{f}.ext".to_string()),
            ..ConfigOverrides::default()
        };

        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.folder_format, "override");
        assert_eq!(settings.file_format, "{f}.ext");
    }

    #[test]
    fn resolve_folder_override_only() {
        let overrides = ConfigOverrides {
            folder_format: Some("folders".to_string()),
            ..ConfigOverrides::default()
        };

        let settings = resolve_settings(&ConfigFile::default(), &overrides).unwrap();
        assert_eq!(settings.folder_format, "folders");
        assert_eq!(
            settings.file_format,
            "{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}"
        );
    }

    #[test]
    fn resolve_file_override_only() {
        let overrides = ConfigOverrides {
            file_format: Some("out.ext".to_string()),
            ..ConfigOverrides::default()
        };

        let settings = resolve_settings(&ConfigFile::default(), &overrides).unwrap();
        assert_eq!(settings.folder_format, "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}");
        assert_eq!(settings.file_format, "out.ext");
    }

    #[test]
    fn resolve_folder_and_file_overrides() {
        let overrides = ConfigOverrides {
            folder_format: Some("a/b".to_string()),
            file_format: Some("c.ext".to_string()),
            ..ConfigOverrides::default()
        };

        let settings = resolve_settings(&ConfigFile::default(), &overrides).unwrap();
        assert_eq!(settings.folder_format, "a/b");
        assert_eq!(settings.file_format, "c.ext");
    }

    #[test]
    fn resolve_folder_and_file_without_template_is_allowed() {
        let overrides = ConfigOverrides {
            folder_format: Some("a".to_string()),
            file_format: Some("b".to_string()),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&ConfigFile::default(), &overrides).unwrap();
        assert_eq!(settings.folder_format, "a");
        assert_eq!(settings.file_format, "b");
    }

    #[test]
    fn resolve_dot_folder_normalizes_to_root() {
        // A template whose folder part is "." normalizes to "".
        let config = ConfigFile {
            template: "./photo.ext".to_string(),
            ..ConfigFile::default()
        };
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.folder_format, "");
        assert_eq!(settings.file_format, "photo.ext");

        // An explicit "." folder override also normalizes.
        let overrides = ConfigOverrides {
            folder_format: Some(".".to_string()),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&ConfigFile::default(), &overrides).unwrap();
        assert_eq!(settings.folder_format, "");
    }

    #[test]
    fn resolve_cli_overrides_config_settings() {
        let config = ConfigFile {
            missing_date: MissingDatePolicy::Mtime,
            log_level: LogLevel::Error,
            ..ConfigFile::default()
        };

        // Log level: CLI wins.
        let overrides = ConfigOverrides {
            log_level: Some(LogLevel::Issues),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.log_level, LogLevel::Issues);
        assert_eq!(settings.missing_date, MissingDatePolicy::Mtime);

        // Missing date: CLI wins.
        let overrides = ConfigOverrides {
            missing_date: Some(MissingDatePolicy::Skip),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.missing_date, MissingDatePolicy::Skip);
        assert_eq!(settings.log_level, LogLevel::Error);

        // No overrides: config values are kept.
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(settings.log_level, LogLevel::Error);
    }

    #[test]
    fn resolve_skip_bursts_follows_config_without_override() {
        // Default config: effective value is true.
        let settings =
            resolve_settings(&ConfigFile::default(), &ConfigOverrides::default()).unwrap();
        assert!(settings.skip_bursts);

        // Config false without override: effective false.
        let config = ConfigFile {
            skip_bursts: false,
            ..ConfigFile::default()
        };
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(!settings.skip_bursts);

        // Parsed config with skip_bursts = false flows through to effective.
        let config = parse_config_str("skip_bursts = false").unwrap();
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(!config.skip_bursts);
        assert!(!settings.skip_bursts);
    }

    #[test]
    fn resolve_skip_bursts_override_beats_config() {
        // Override false beats config true.
        let config = ConfigFile {
            skip_bursts: true,
            ..ConfigFile::default()
        };
        let overrides = ConfigOverrides {
            skip_bursts: Some(false),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert!(!settings.skip_bursts);

        // Override true beats config false.
        let config = ConfigFile {
            skip_bursts: false,
            ..ConfigFile::default()
        };
        let overrides = ConfigOverrides {
            skip_bursts: Some(true),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert!(settings.skip_bursts);
    }

    #[test]
    fn resolve_clean_source_duplicates_follows_config_without_override() {
        // Default config: effective value is false.
        let settings =
            resolve_settings(&ConfigFile::default(), &ConfigOverrides::default()).unwrap();
        assert!(!settings.clean_source_duplicates);

        // Parsed config with clean_source_duplicates = true flows through.
        let config = parse_config_str("clean_source_duplicates = true").unwrap();
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(settings.clean_source_duplicates);

        // Parsed config with clean_source_duplicates = false stays false.
        let config = parse_config_str("clean_source_duplicates = false").unwrap();
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(!settings.clean_source_duplicates);
    }

    #[test]
    fn resolve_clean_source_duplicates_override_beats_config() {
        // Override true beats config false.
        let config = ConfigFile {
            clean_source_duplicates: false,
            ..ConfigFile::default()
        };
        let overrides = ConfigOverrides {
            clean_source_duplicates: Some(true),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert!(settings.clean_source_duplicates);

        // Override false beats config true.
        let config = ConfigFile {
            clean_source_duplicates: true,
            ..ConfigFile::default()
        };
        let overrides = ConfigOverrides {
            clean_source_duplicates: Some(false),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert!(!settings.clean_source_duplicates);

        // No overrides: the config value is kept.
        let config = ConfigFile {
            clean_source_duplicates: true,
            ..ConfigFile::default()
        };
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(settings.clean_source_duplicates);
    }

    #[test]
    fn resolve_burst_overrides_beat_config() {
        let config = ConfigFile {
            burst_window_seconds: 5.0,
            burst_threshold: 30,
            ..ConfigFile::default()
        };

        // Both overrides present: CLI wins for both.
        let overrides = ConfigOverrides {
            burst_window_seconds: Some(1.25),
            burst_threshold: Some(8),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.burst_window_seconds, 1.25);
        assert_eq!(settings.burst_threshold, 8);

        // Only window override: threshold keeps the config value.
        let overrides = ConfigOverrides {
            burst_window_seconds: Some(0.0),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.burst_window_seconds, 0.0);
        assert_eq!(settings.burst_threshold, 30);

        // Only threshold override: window keeps the config value.
        let overrides = ConfigOverrides {
            burst_threshold: Some(64),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.burst_window_seconds, 5.0);
        assert_eq!(settings.burst_threshold, 64);

        // No overrides: config values are kept.
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.burst_window_seconds, 5.0);
        assert_eq!(settings.burst_threshold, 30);
    }

    #[test]
    fn resolve_best_shot_overrides_beat_config() {
        let config = ConfigFile {
            best_shot: BestShotMode::Off,
            best_shot_profile: BestShotProfile::Portrait,
            ..ConfigFile::default()
        };

        // Both overrides present: CLI wins for both.
        let overrides = ConfigOverrides {
            best_shot: Some(BestShotMode::Smart),
            best_shot_profile: Some(BestShotProfile::Group),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.best_shot, BestShotMode::Smart);
        assert_eq!(settings.best_shot_profile, BestShotProfile::Group);

        // Only mode override: profile keeps the config value.
        let overrides = ConfigOverrides {
            best_shot: Some(BestShotMode::Basic),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.best_shot, BestShotMode::Basic);
        assert_eq!(settings.best_shot_profile, BestShotProfile::Portrait);

        // Only profile override: mode keeps the config value.
        let overrides = ConfigOverrides {
            best_shot_profile: Some(BestShotProfile::Auto),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert_eq!(settings.best_shot, BestShotMode::Off);
        assert_eq!(settings.best_shot_profile, BestShotProfile::Auto);

        // No overrides: config values are kept.
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.best_shot, BestShotMode::Off);
        assert_eq!(settings.best_shot_profile, BestShotProfile::Portrait);

        // Defaults without config or overrides: Basic / Auto.
        let settings =
            resolve_settings(&ConfigFile::default(), &ConfigOverrides::default()).unwrap();
        assert_eq!(settings.best_shot, BestShotMode::Basic);
        assert_eq!(settings.best_shot_profile, BestShotProfile::Auto);
    }

    #[test]
    fn resolve_template_conflicts_with_folder_or_file_format() {
        // template + folder-format
        let overrides = ConfigOverrides {
            template: Some("t".to_string()),
            folder_format: Some("f".to_string()),
            ..ConfigOverrides::default()
        };
        let err = resolve_settings(&ConfigFile::default(), &overrides).unwrap_err();
        assert_eq!(err, ConfigError::ConflictingTemplateOptions);
        assert_eq!(
            err.to_string(),
            "--template cannot be combined with --folder-format or --file-format."
        );

        // template + file-format
        let overrides = ConfigOverrides {
            template: Some("t".to_string()),
            file_format: Some("f".to_string()),
            ..ConfigOverrides::default()
        };
        assert_eq!(
            resolve_settings(&ConfigFile::default(), &overrides).unwrap_err(),
            ConfigError::ConflictingTemplateOptions
        );

        // template + both
        let overrides = ConfigOverrides {
            template: Some("t".to_string()),
            folder_format: Some("d".to_string()),
            file_format: Some("f".to_string()),
            ..ConfigOverrides::default()
        };
        assert_eq!(
            resolve_settings(&ConfigFile::default(), &overrides).unwrap_err(),
            ConfigError::ConflictingTemplateOptions
        );

        // An empty-string override still counts as "present".
        let overrides = ConfigOverrides {
            template: Some("t".to_string()),
            folder_format: Some(String::new()),
            ..ConfigOverrides::default()
        };
        assert_eq!(
            resolve_settings(&ConfigFile::default(), &overrides).unwrap_err(),
            ConfigError::ConflictingTemplateOptions
        );
    }

    #[test]
    fn split_template_without_slash() {
        assert_eq!(
            split_template("photo.ext"),
            (String::new(), "photo.ext".to_string())
        );
        assert_eq!(split_template(""), (String::new(), String::new()));
    }

    #[test]
    fn split_template_with_slash() {
        assert_eq!(
            split_template("photos/photo.ext"),
            ("photos".to_string(), "photo.ext".to_string())
        );
    }

    #[test]
    fn split_template_trailing_slash() {
        assert_eq!(
            split_template("photos/"),
            ("photos".to_string(), String::new())
        );
    }

    #[test]
    fn split_template_multiple_slashes() {
        // Splits at the FINAL slash only.
        assert_eq!(
            split_template("a/b/c.ext"),
            ("a/b".to_string(), "c.ext".to_string())
        );
        assert_eq!(split_template("a//b"), ("a/".to_string(), "b".to_string()));
        assert_eq!(split_template("/x"), (String::new(), "x".to_string()));
        assert_eq!(split_template("//"), ("/".to_string(), String::new()));
    }

    #[test]
    fn parse_config_reclassify() {
        assert!(parse_config_str("").unwrap().reclassify);
        assert!(!parse_config_str("reclassify = false").unwrap().reclassify);
        assert!(parse_config_str("reclassify = true").unwrap().reclassify);
        let config = parse_config_str("reclassify = false").unwrap();
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(!settings.reclassify);
        let overrides = ConfigOverrides {
            reclassify: Some(true),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert!(settings.reclassify);
    }

    #[test]
    fn parse_config_reclassify_non_boolean() {
        for text in [
            "reclassify = \"true\"",
            "reclassify = \"false\"",
            "reclassify = 1",
            "reclassify = [true]",
        ] {
            let err = parse_config_str(text).unwrap_err();
            assert!(
                matches!(err, ConfigError::NonBooleanValue { ref key } if key == "reclassify"),
                "{text}: {err:?}"
            );
        }
    }

    #[test]
    fn parse_config_inplace() {
        // Omitted: the default is false (staged verified publication).
        assert!(!parse_config_str("").unwrap().inplace);
        assert!(!parse_config_str("template = \"x.ext\"").unwrap().inplace);

        // Explicit false and true.
        let config = parse_config_str("inplace = false").unwrap();
        assert!(!config.inplace);
        let config = parse_config_str("inplace = true").unwrap();
        assert!(config.inplace);

        // Mixed with other keys; other defaults are kept.
        let config = parse_config_str("template = \"x.ext\"\ninplace = true").unwrap();
        assert_eq!(config.template, "x.ext");
        assert!(config.inplace);
        assert_eq!(config.missing_date, MissingDatePolicy::Mtime);
        assert_eq!(config.log_level, LogLevel::Info);
        assert!(config.reclassify);

        // Parsed config flows through to effective settings.
        let config = parse_config_str("inplace = true").unwrap();
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(settings.inplace);
    }

    #[test]
    fn parse_config_inplace_non_boolean() {
        for text in [
            "inplace = \"true\"",
            "inplace = \"false\"",
            "inplace = 1",
            "inplace = 0",
            "inplace = [true]",
        ] {
            let err = parse_config_str(text).unwrap_err();
            assert!(
                matches!(err, ConfigError::NonBooleanValue { ref key } if key == "inplace"),
                "{text}: {err:?}"
            );
        }
    }

    #[test]
    fn resolve_inplace_follows_config_without_override() {
        // Default config: effective value is false.
        let settings =
            resolve_settings(&ConfigFile::default(), &ConfigOverrides::default()).unwrap();
        assert!(!settings.inplace);

        // Config true without override: effective true.
        let config = ConfigFile {
            inplace: true,
            ..ConfigFile::default()
        };
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(settings.inplace);

        // Parsed config with inplace = true flows through to effective.
        let config = parse_config_str("inplace = true").unwrap();
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(config.inplace);
        assert!(settings.inplace);
    }

    #[test]
    fn resolve_inplace_override_beats_config() {
        // Override true beats config false.
        let config = ConfigFile {
            inplace: false,
            ..ConfigFile::default()
        };
        let overrides = ConfigOverrides {
            inplace: Some(true),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert!(settings.inplace);

        // Override false beats config true.
        let config = ConfigFile {
            inplace: true,
            ..ConfigFile::default()
        };
        let overrides = ConfigOverrides {
            inplace: Some(false),
            ..ConfigOverrides::default()
        };
        let settings = resolve_settings(&config, &overrides).unwrap();
        assert!(!settings.inplace);

        // No overrides: the config value is kept.
        let config = ConfigFile {
            inplace: true,
            ..ConfigFile::default()
        };
        let settings = resolve_settings(&config, &ConfigOverrides::default()).unwrap();
        assert!(settings.inplace);
    }
}
