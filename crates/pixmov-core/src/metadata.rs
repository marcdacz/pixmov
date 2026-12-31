//! Media classification and raw metadata capture primitives.
//!
//! This module provides extension-based media classification, the raw
//! metadata strings captured from a file before interpretation, capture-date
//! provenance, and the [`MetadataProvider`] abstraction used by the CLI to
//! query external metadata tools.

use std::fmt;
use std::path::Path;

use chrono::{Datelike, Timelike};

/// The kind of media file discovered while walking the source tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// A still image.
    Photo,
    /// A moving-image file.
    Video,
}

/// Classify a file extension (without the dot) as a [`MediaKind`], matching
/// ASCII case-insensitively. Returns `None` for unknown extensions.
///
/// Supported photos: jpg, jpeg, png, heic, heif, tif, tiff, dng, gif, bmp,
/// plus camera RAW formats (Nikon, Canon, Sony, Fujifilm, Olympus, Panasonic,
/// Pentax, Samsung, Sigma, Hasselblad, Phase One, Minolta).
/// Supported videos: mov, mp4, m4v, avi, 3gp, 3g2, mpg, mpeg, wmv, flv, mkv.
pub const RAW_EXTENSIONS: &[&str] = &[
    "nef", "nrw", "cr2", "cr3", "crw", "arw", "sr2", "srf", "raf", "orf", "rw2", "rwl", "pef",
    "srw", "x3f", "3fr", "iiq", "mrw",
];

/// Whether `ext` (without a dot) is a supported camera RAW extension.
pub fn is_raw_extension(ext: &str) -> bool {
    RAW_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
}

pub fn classify_extension(ext: &str) -> Option<MediaKind> {
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "png" | "heic" | "heif" | "tif" | "tiff" | "dng" | "gif" | "bmp" => {
            Some(MediaKind::Photo)
        }
        "mov" | "mp4" | "m4v" | "avi" | "3gp" | "3g2" | "mpg" | "mpeg" | "wmv" | "flv" | "mkv" => {
            Some(MediaKind::Video)
        }
        "nef" | "nrw" | "cr2" | "cr3" | "crw" | "arw" | "sr2" | "srf" | "raf" | "orf" | "rw2"
        | "rwl" | "pef" | "srw" | "x3f" | "3fr" | "iiq" | "mrw" => Some(MediaKind::Photo),
        _ => None,
    }
}

/// Return the final extension of `path` lowercased, or `None` if the file
/// name has no extension or is not valid UTF-8.
pub fn lowercase_extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_ascii_lowercase())
}

/// Classify a file path by its final extension via [`lowercase_extension`]
/// and [`classify_extension`].
pub fn classify_path(path: &Path) -> Option<MediaKind> {
    classify_extension(&lowercase_extension(path)?)
}

/// Where a capture date was obtained from, in rough order of reliability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DateProvenance {
    /// EXIF `DateTimeOriginal`.
    ExifOriginal,
    /// XMP `DateTimeOriginal`.
    XmpOriginal,
    /// EXIF `CreateDate` fallback.
    ExifCreateDate,
    /// QuickTime/MP4 keys `CreationDate`.
    QuicktimeKeys,
    /// QuickTime/MP4 userdata `DateTimeOriginal`.
    QuicktimeUserdata,
    /// QuickTime/MP4 creation date without timezone information.
    QuicktimeUnzoned,
    /// AVI/RIFF `RIFF:DateCreated`.
    RiffDateCreated,
    /// ASF/WMV `ASF:CreationDate`.
    AsfCreationDate,
    /// Matroska/MKV `Info:DateTimeOriginal`.
    MatroskaDateTimeOriginal,
    /// File modification time, interpreted as local wall time.
    MtimeLocal,
    /// File modification time, interpreted as UTC.
    MtimeUtc,
}

impl DateProvenance {
    /// Stable machine-readable name for this provenance.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ExifOriginal => "exif-original",
            Self::XmpOriginal => "xmp-original",
            Self::ExifCreateDate => "exif-createdate",
            Self::QuicktimeKeys => "quicktime-keys",
            Self::QuicktimeUserdata => "quicktime-userdata",
            Self::QuicktimeUnzoned => "quicktime-unzoned",
            Self::RiffDateCreated => "riff-datecreated",
            Self::AsfCreationDate => "asf-creationdate",
            Self::MatroskaDateTimeOriginal => "matroska-datetimeoriginal",
            Self::MtimeLocal => "mtime-local",
            Self::MtimeUtc => "mtime-utc",
        }
    }
}

impl fmt::Display for DateProvenance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A capture date paired with its known UTC offset and provenance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureDate {
    /// Date and time as recorded by the source, without zone.
    pub datetime: chrono::NaiveDateTime,
    /// Known UTC offset, if the source supplied one.
    pub offset: Option<chrono::FixedOffset>,
    /// Where the date was read from.
    pub provenance: DateProvenance,
}

impl CaptureDate {
    /// Calendar year, e.g. `2024`.
    pub fn year(&self) -> i32 {
        self.datetime.year()
    }
    /// Month of year, 1--12.
    pub fn month(&self) -> u32 {
        self.datetime.month()
    }
    /// Day of month, 1--31.
    pub fn day(&self) -> u32 {
        self.datetime.day()
    }
    /// Hour of day, 0--23.
    pub fn hour(&self) -> u32 {
        self.datetime.hour()
    }
    /// Minute of hour, 0--59.
    pub fn minute(&self) -> u32 {
        self.datetime.minute()
    }
    /// Second of minute, 0--59.
    pub fn second(&self) -> u32 {
        self.datetime.second()
    }
}

/// Raw metadata strings captured from one file before interpretation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RawMetadata {
    /// Provider-reported file type label.
    pub file_type: Option<String>,
    /// EXIF `DateTimeOriginal`.
    pub exif_datetime_original: Option<String>,
    /// EXIF `OffsetTimeOriginal`.
    pub exif_offset_time_original: Option<String>,
    /// EXIF `CreateDate`.
    pub exif_create_date: Option<String>,
    /// XMP `DateTimeOriginal`.
    pub xmp_datetime_original: Option<String>,
    /// QuickTime keys `CreationDate`.
    pub quicktime_keys_creation_date: Option<String>,
    /// QuickTime userdata `DateTimeOriginal`.
    pub quicktime_userdata_datetime_original: Option<String>,
    /// QuickTime `CreateDate` atom value.
    pub quicktime_create_date: Option<String>,
    /// AVI/Riff `RIFF:DateCreated`.
    pub riff_date_created: Option<String>,
    /// ASF/WMV `ASF:CreationDate`.
    pub asf_creation_date: Option<String>,
    /// Matroska/MKV `Info:DateTimeOriginal`.
    pub matroska_datetime_original: Option<String>,
    /// Camera manufacturer (`IFD0:Make`), used for burst grouping.
    pub camera_make: Option<String>,
    /// Camera model (`IFD0:Model`), used for burst grouping.
    pub camera_model: Option<String>,
    /// Camera serial number (`ExifIFD:SerialNumber`).
    pub camera_serial: Option<String>,
    /// EXIF `SubSecTimeOriginal`.
    pub subsec_time_original: Option<String>,
    /// EXIF `Orientation`.
    pub orientation: Option<String>,
    /// Apple burst identifier (`Apple:BurstUUID`).
    pub burst_id_apple: Option<String>,
    /// Google burst identifier (`XMP-GCamera:BurstID`).
    pub burst_id_google: Option<String>,
    /// GCam burst identifier (`XMP-GCreations:CameraBurstID`).
    pub burst_id_gcreations: Option<String>,
}

impl RawMetadata {
    /// Return the first non-empty burst identifier (trimmed) among the
    /// Apple, Google, and GCam sources, in that priority order.
    pub fn explicit_burst_id(&self) -> Option<&str> {
        [
            self.burst_id_apple.as_deref(),
            self.burst_id_google.as_deref(),
            self.burst_id_gcreations.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
    }
}

/// Errors raised while probing external metadata tools or interpreting results.
#[derive(Debug, thiserror::Error)]
pub enum MetadataError {
    /// An external tool could not be spawned.
    #[error("failed to spawn metadata tool: {0}")]
    Spawn(String),
    /// A required external tool is unavailable.
    #[error("metadata tool unavailable: {0}")]
    Unavailable(String),
    /// An external tool ran but reported failure for a file.
    #[error("metadata provider failed for {path}: {message}")]
    ProviderFailed { path: String, message: String },
    /// Provider output could not be parsed.
    #[error("malformed metadata output: {0}")]
    MalformedOutput(String),
    /// The file is not recognized as valid media of the expected kind.
    #[error("{path} is not valid media (detected: {detected})")]
    InvalidMedia { path: String, detected: String },
}

/// A source of raw media metadata, typically backed by an external tool.
pub trait MetadataProvider {
    /// Verify that the provider's backing tool is usable.
    fn check_available(&self) -> Result<(), MetadataError>;
    /// Read all raw metadata known for `path`.
    fn read_raw(&self, path: &Path) -> Result<RawMetadata, MetadataError>;

    /// Extract visual features for burst grouping from `path`. The default
    /// implementation reports no features.
    fn visual_features(
        &self,
        path: &Path,
        raw: &RawMetadata,
    ) -> Result<Option<crate::burst::VisualFeatures>, MetadataError> {
        let _ = (path, raw);
        Ok(None)
    }

    /// Load a decoded image for best-shot analysis from `path`. The default
    /// implementation decodes the file directly, honoring EXIF orientation.
    fn best_shot_image(
        &self,
        path: &Path,
        raw: &RawMetadata,
    ) -> Result<Option<image::DynamicImage>, MetadataError> {
        Ok(crate::burst::analysis_image_from_path(
            path,
            raw.orientation.as_deref(),
        ))
    }
}

/// Parse a UTC offset such as `Z`, `+08:00`, `-0500`, or `+08`. Whitespace
/// is ignored; numeric offsets require a sign; hours above 23 or minutes
/// above 59 are rejected.
pub fn parse_offset(input: &str) -> Option<chrono::FixedOffset> {
    let s = input.trim();
    if s == "Z" || s == "z" {
        return chrono::FixedOffset::east_opt(0);
    }
    let mut chars = s.chars();
    let east = match chars.next() {
        Some('+') => true,
        Some('-') => false,
        _ => return None,
    };
    let rest: String = chars.collect();
    let (hh, mm) = match rest.len() {
        2 => (rest.parse::<u32>().ok()?, 0),
        4 => (
            rest[..2].parse::<u32>().ok()?,
            rest[2..].parse::<u32>().ok()?,
        ),
        5 if rest.as_bytes()[2] == b':' => (
            rest[..2].parse::<u32>().ok()?,
            rest[3..].parse::<u32>().ok()?,
        ),
        _ => return None,
    };
    if hh > 23 || mm > 59 {
        return None;
    }
    let secs = (hh * 3600 + mm * 60) as i32;
    if east {
        chrono::FixedOffset::east_opt(secs)
    } else {
        chrono::FixedOffset::west_opt(secs)
    }
}

/// Parse `YYYY:MM:DD HH:MM:SS` with `:` or `-` date separators and a space
/// or `T` between date and time. Fractional seconds (`.digits`) are accepted
/// and truncated. An optional timezone (`Z`/`z` or `±HH:MM`, `±HHMM`, `±HH`)
/// may be attached directly to the time. Dates and times are validated
/// strictly; any invalid or extra characters yield `None`.
pub fn parse_date_time(
    input: &str,
) -> Option<(chrono::NaiveDateTime, Option<chrono::FixedOffset>)> {
    let s = input.trim();
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let digits = |r: std::ops::Range<usize>| b[r].iter().all(|c| c.is_ascii_digit());
    if !digits(0..4)
        || (b[4] != b':' && b[4] != b'-')
        || !digits(5..7)
        || (b[7] != b':' && b[7] != b'-')
        || !digits(8..10)
        || (b[10] != b' ' && b[10] != b'T')
        || !digits(11..13)
        || b[13] != b':'
        || !digits(14..16)
        || b[16] != b':'
        || !digits(17..19)
    {
        return None;
    }
    let mut pos = 19;
    if b.get(pos) == Some(&b'.') {
        pos += 1;
        let start = pos;
        while b.get(pos).is_some_and(|c| c.is_ascii_digit()) {
            pos += 1;
        }
        if pos == start {
            return None; // fraction marker with no digits
        }
    }
    let rest = &s[pos..];
    let offset = if rest.is_empty() {
        None
    } else if rest.starts_with(char::is_whitespace) {
        return None; // the timezone must be attached directly to the time
    } else {
        Some(parse_offset(rest)?)
    };
    let year: i32 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u32 = s[11..13].parse().ok()?;
    let minute: u32 = s[14..16].parse().ok()?;
    let second: u32 = s[17..19].parse().ok()?;
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    let time = chrono::NaiveTime::from_hms_opt(hour, minute, second)?;
    Some((chrono::NaiveDateTime::new(date, time), offset))
}

/// Return `true` for dates that are almost certainly not real capture times:
/// year 0, or exactly 1970-01-01 00:00:00 or 1904-01-01 00:00:00.
pub fn is_placeholder_date(dt: chrono::NaiveDateTime) -> bool {
    if dt.year() == 0 {
        return true;
    }
    matches!(
        (
            dt.year(),
            dt.month(),
            dt.day(),
            dt.hour(),
            dt.minute(),
            dt.second(),
            dt.nanosecond()
        ),
        (1970, 1, 1, 0, 0, 0, 0) | (1904, 1, 1, 0, 0, 0, 0)
    )
}

/// Parse with [`parse_date_time`], then apply `offset_hint` via
/// [`parse_offset`] only when the input carries no embedded offset; invalid
/// hints are ignored. Placeholder dates are rejected with `None`.
pub fn parse_valid_date(
    input: &str,
    offset_hint: Option<&str>,
) -> Option<(chrono::NaiveDateTime, Option<chrono::FixedOffset>)> {
    let (dt, offset) = parse_date_time(input)?;
    let offset = offset.or_else(|| offset_hint.and_then(parse_offset));
    if is_placeholder_date(dt) {
        return None;
    }
    Some((dt, offset))
}

/// Select the best capture date for a file based on its [`MediaKind`] and
/// the configured [`crate::config::MissingDatePolicy`].
///
/// Photo precedence: EXIF `DateTimeOriginal` (with `OffsetTimeOriginal` as
/// hint), then XMP `DateTimeOriginal`, then EXIF `CreateDate`. Video
/// precedence: QuickTime keys `CreationDate`, then userdata
/// `DateTimeOriginal`, then `CreateDate`; a QuickTime date with no parsed
/// offset is recorded as [`DateProvenance::QuicktimeUnzoned`], then
/// AVI/RIFF `DateCreated` as [`DateProvenance::RiffDateCreated`], then
/// ASF/WMV `CreationDate` as [`DateProvenance::AsfCreationDate`], then
/// Matroska/MKV `DateTimeOriginal` as
/// [`DateProvenance::MatroskaDateTimeOriginal`]. The ASF and Matroska
/// provenance stays fixed even when the value carries an embedded offset,
/// which is preserved when parsed; they never report
/// [`DateProvenance::QuicktimeUnzoned`]. Formats without an embedded date
/// (for example MPG/MPEG or FLV) fall through to the mtime policy, and GIF
/// photos follow the photo precedence (EXIF/XMP when present, else mtime).
/// Invalid or placeholder fields fall through to the next candidate. When no
/// date is usable, `Skip` yields `None`, `Mtime` falls back to the file
/// modification time as local wall time
/// ([`DateProvenance::MtimeLocal`]), and `MtimeUtc` falls back to the
/// modification time as UTC ([`DateProvenance::MtimeUtc`]).
pub fn select_capture_date(
    kind: MediaKind,
    raw: &RawMetadata,
    policy: crate::config::MissingDatePolicy,
    mtime: Option<std::time::SystemTime>,
) -> Option<CaptureDate> {
    let parsed: Option<(
        chrono::NaiveDateTime,
        Option<chrono::FixedOffset>,
        DateProvenance,
    )> = match kind {
        MediaKind::Photo => [
            (
                raw.exif_datetime_original.as_deref(),
                raw.exif_offset_time_original.as_deref(),
                DateProvenance::ExifOriginal,
            ),
            (
                raw.xmp_datetime_original.as_deref(),
                None,
                DateProvenance::XmpOriginal,
            ),
            (
                raw.exif_create_date.as_deref(),
                None,
                DateProvenance::ExifCreateDate,
            ),
        ]
        .into_iter()
        .filter_map(|(value, hint, provenance)| {
            let (datetime, offset) = parse_valid_date(value?, hint)?;
            Some((datetime, offset, provenance))
        })
        .next(),
        MediaKind::Video => {
            let quicktime = [
                (
                    raw.quicktime_keys_creation_date.as_deref(),
                    Some(DateProvenance::QuicktimeKeys),
                ),
                (
                    raw.quicktime_userdata_datetime_original.as_deref(),
                    Some(DateProvenance::QuicktimeUserdata),
                ),
                (raw.quicktime_create_date.as_deref(), None),
            ]
            .into_iter()
            .filter_map(|(value, offset_prov)| {
                let (datetime, offset) = parse_valid_date(value?, None)?;
                let provenance = match offset_prov {
                    Some(prov) if offset.is_some() => prov,
                    _ => DateProvenance::QuicktimeUnzoned,
                };
                Some((datetime, offset, provenance))
            })
            .next();
            quicktime
                .or_else(|| {
                    let (datetime, offset) =
                        parse_valid_date(raw.riff_date_created.as_deref()?, None)?;
                    Some((datetime, offset, DateProvenance::RiffDateCreated))
                })
                .or_else(|| {
                    let (datetime, offset) =
                        parse_valid_date(raw.asf_creation_date.as_deref()?, None)?;
                    Some((datetime, offset, DateProvenance::AsfCreationDate))
                })
                .or_else(|| {
                    let (datetime, offset) =
                        parse_valid_date(raw.matroska_datetime_original.as_deref()?, None)?;
                    Some((datetime, offset, DateProvenance::MatroskaDateTimeOriginal))
                })
        }
    };

    if let Some((datetime, offset, provenance)) = parsed {
        return Some(CaptureDate {
            datetime,
            offset,
            provenance,
        });
    }

    match policy {
        crate::config::MissingDatePolicy::Skip => None,
        crate::config::MissingDatePolicy::Mtime => mtime.map(|t| {
            let local: chrono::DateTime<chrono::Local> = chrono::DateTime::<chrono::Local>::from(t);
            CaptureDate {
                datetime: local.naive_local(),
                offset: Some(<chrono::FixedOffset as chrono::Offset>::fix(local.offset())),
                provenance: DateProvenance::MtimeLocal,
            }
        }),
        crate::config::MissingDatePolicy::MtimeUtc => mtime.map(|t| CaptureDate {
            datetime: chrono::DateTime::<chrono::Utc>::from(t).naive_utc(),
            offset: chrono::FixedOffset::east_opt(0),
            provenance: DateProvenance::MtimeUtc,
        }),
    }
}

/// Parse ExifTool `-json` stdout into [`RawMetadata`].
///
/// The output must be a JSON array holding exactly one object; anything
/// else is [`MetadataError::MalformedOutput`]. Known keys are mapped to raw
/// fields; unknown keys and non-string values are ignored.
pub fn parse_exiftool_json(stdout: &str) -> Result<RawMetadata, MetadataError> {
    let value: serde_json::Value = serde_json::from_str(stdout)
        .map_err(|e| MetadataError::MalformedOutput(format!("invalid JSON: {e}")))?;
    let items = value.as_array().ok_or_else(|| {
        MetadataError::MalformedOutput("expected a JSON array with one object".to_string())
    })?;
    if items.len() != 1 {
        return Err(MetadataError::MalformedOutput(format!(
            "expected exactly one JSON object, found {}",
            items.len()
        )));
    }
    let entry = items[0].as_object().ok_or_else(|| {
        MetadataError::MalformedOutput("expected the array element to be a JSON object".to_string())
    })?;

    let field = |key: &str| entry.get(key).and_then(|v| v.as_str()).map(str::to_string);
    Ok(RawMetadata {
        file_type: field("File:FileType"),
        exif_datetime_original: field("ExifIFD:DateTimeOriginal"),
        exif_offset_time_original: field("ExifIFD:OffsetTimeOriginal"),
        exif_create_date: field("ExifIFD:CreateDate"),
        xmp_datetime_original: field("XMP-exif:DateTimeOriginal"),
        quicktime_keys_creation_date: field("Keys:CreationDate"),
        quicktime_userdata_datetime_original: field("UserData:DateTimeOriginal"),
        quicktime_create_date: field("QuickTime:CreateDate"),
        riff_date_created: field("RIFF:DateCreated"),
        asf_creation_date: field("ASF:CreationDate"),
        matroska_datetime_original: field("Info:DateTimeOriginal"),
        camera_make: field("IFD0:Make"),
        camera_model: field("IFD0:Model"),
        subsec_time_original: field("ExifIFD:SubSecTimeOriginal"),
        orientation: field("IFD0:Orientation"),
        camera_serial: field("ExifIFD:SerialNumber"),
        burst_id_apple: field("Apple:BurstUUID"),
        burst_id_google: field("XMP-GCamera:BurstID"),
        burst_id_gcreations: field("XMP-GCreations:CameraBurstID"),
    })
}

/// Whether an ExifTool `FileType` label is one of the supported camera RAW
/// formats.
pub fn is_raw_file_type(file_type: &str) -> bool {
    matches!(
        file_type.trim().to_ascii_uppercase().as_str(),
        "NEF"
            | "NRW"
            | "CR2"
            | "CR3"
            | "CRW"
            | "ARW"
            | "SR2"
            | "SRF"
            | "RAF"
            | "ORF"
            | "RW2"
            | "RWL"
            | "PEF"
            | "SRW"
            | "X3F"
            | "3FR"
            | "IIQ"
            | "MRW"
    )
}

/// A media format detected from file content by ExifTool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaFormat {
    /// Whether the detected format is a photo or video.
    pub kind: MediaKind,
    /// Canonical destination extension (without a dot).
    pub extension: &'static str,
}

/// Map an ExifTool `File:FileType` label to a supported media format.
///
/// Unknown labels (for example `MACOS`, `THM`, `TXT`) return `None`.
pub fn detected_media_format(raw: &RawMetadata) -> Option<MediaFormat> {
    let file_type = raw.file_type.as_deref()?.trim();
    let (kind, extension) = match file_type {
        "JPEG" => (MediaKind::Photo, "jpg"),
        "PNG" => (MediaKind::Photo, "png"),
        "TIFF" => (MediaKind::Photo, "tif"),
        "GIF" => (MediaKind::Photo, "gif"),
        "BMP" => (MediaKind::Photo, "bmp"),
        "HEIC" => (MediaKind::Photo, "heic"),
        "HEIF" => (MediaKind::Photo, "heif"),
        "DNG" => (MediaKind::Photo, "dng"),
        "NEF" => (MediaKind::Photo, "nef"),
        "NRW" => (MediaKind::Photo, "nrw"),
        "CR2" => (MediaKind::Photo, "cr2"),
        "CR3" => (MediaKind::Photo, "cr3"),
        "CRW" => (MediaKind::Photo, "crw"),
        "ARW" => (MediaKind::Photo, "arw"),
        "SR2" => (MediaKind::Photo, "sr2"),
        "SRF" => (MediaKind::Photo, "srf"),
        "RAF" => (MediaKind::Photo, "raf"),
        "ORF" => (MediaKind::Photo, "orf"),
        "RW2" => (MediaKind::Photo, "rw2"),
        "RWL" => (MediaKind::Photo, "rwl"),
        "PEF" => (MediaKind::Photo, "pef"),
        "SRW" => (MediaKind::Photo, "srw"),
        "X3F" => (MediaKind::Photo, "x3f"),
        "3FR" => (MediaKind::Photo, "3fr"),
        "IIQ" => (MediaKind::Photo, "iiq"),
        "MRW" => (MediaKind::Photo, "mrw"),
        "MOV" => (MediaKind::Video, "mov"),
        "MP4" => (MediaKind::Video, "mp4"),
        "M4V" => (MediaKind::Video, "m4v"),
        "AVI" => (MediaKind::Video, "avi"),
        "3GP" => (MediaKind::Video, "3gp"),
        "3G2" => (MediaKind::Video, "3g2"),
        "MPEG" => (MediaKind::Video, "mpg"),
        "WMV" => (MediaKind::Video, "wmv"),
        "FLV" => (MediaKind::Video, "flv"),
        "MKV" => (MediaKind::Video, "mkv"),
        _ => return None,
    };
    Some(MediaFormat { kind, extension })
}

/// Result of resolving a source file's media kind and destination extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatResolution {
    /// The file is supported media; use `kind` for metadata/date selection
    /// and `extension` for the destination template.
    Media {
        /// Detected (or extension-derived) media kind.
        kind: MediaKind,
        /// Extension to use for the destination filename.
        extension: String,
    },
    /// The file is not a supported media format.
    Unsupported,
}

/// Resolve a source file's media kind and destination extension.
///
/// With `reclassify` disabled this is the original strict check: supported
/// extensions must agree with ExifTool's `File:FileType`, and unsupported or
/// missing extensions yield [`FormatResolution::Unsupported`].
///
/// With `reclassify` enabled:
/// - mismatched or unknown/missing extensions are corrected from detected
///   media `FileType` labels;
/// - matching aliases (`.jpeg`, `.tiff`, `.mpeg`) keep their source spelling;
/// - AppleDouble/MacOS sidecars (`FileType: MACOS`) are reported unsupported;
/// - other unmapped detections on a supported extension remain invalid media;
/// - unmapped detections on an unsupported extension are unsupported.
///
/// Files with obviously ignored sidecar/junk names are skipped during
/// scanning and never reach this function. The `MACOS` rule above still
/// applies to files probed during reclassification (for example a renamed
/// sidecar carrying a supported extension).
pub fn resolve_media_format(
    path: &Path,
    raw: &RawMetadata,
    reclassify: bool,
) -> Result<FormatResolution, MetadataError> {
    let source_ext = lowercase_extension(path);
    let extension_kind = source_ext.as_deref().and_then(classify_extension);

    if !reclassify {
        let (Some(extension), Some(kind)) = (source_ext, extension_kind) else {
            return Ok(FormatResolution::Unsupported);
        };
        validate_media_format(path, raw)?;
        return Ok(FormatResolution::Media { kind, extension });
    }

    if let (Some(extension), Some(kind)) = (source_ext, extension_kind) {
        if validate_media_format(path, raw).is_ok() {
            return Ok(FormatResolution::Media { kind, extension });
        }
        if raw
            .file_type
            .as_deref()
            .is_some_and(|file_type| file_type.trim().eq_ignore_ascii_case("MACOS"))
        {
            return Ok(FormatResolution::Unsupported);
        }
        if let Some(format) = detected_media_format(raw) {
            return Ok(FormatResolution::Media {
                kind: format.kind,
                extension: format.extension.to_string(),
            });
        }
        // Preserve the original strict error for missing or mismatched
        // detections that are not reclassifiable media (for example TXT).
        validate_media_format(path, raw)?;
        unreachable!("validate_media_format failed above");
    }

    if let Some(format) = detected_media_format(raw) {
        return Ok(FormatResolution::Media {
            kind: format.kind,
            extension: format.extension.to_string(),
        });
    }
    Ok(FormatResolution::Unsupported)
}

/// Whether a path is an obvious non-media sidecar/junk name (AppleDouble
/// `._*`, `.DS_Store`, `Thumbs.db`, `desktop.ini`, `.localized`). Such files
/// are skipped during source and destination scanning and are never probed
/// with ExifTool during unknown-extension format detection.
pub fn is_ignored_sidecar_name(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    name.eq_ignore_ascii_case(".DS_Store")
        || name.eq_ignore_ascii_case("Thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
        || name.eq_ignore_ascii_case(".localized")
        || name.starts_with("._")
}

/// Validate that ExifTool's reported `File:FileType` agrees with the file
/// extension. A missing file type is [`MetadataError::MalformedOutput`]; a
/// mismatch or an unrecognized/absent extension is
/// [`MetadataError::InvalidMedia`].
pub fn validate_media_format(
    path: &std::path::Path,
    raw: &RawMetadata,
) -> Result<(), MetadataError> {
    let expected = match lowercase_extension(path).as_deref() {
        Some("jpg") | Some("jpeg") => "JPEG",
        Some("png") => "PNG",
        Some("heic") => "HEIC",
        Some("heif") => "HEIF",
        Some("tif") | Some("tiff") => "TIFF",
        Some("dng") => "DNG",
        Some("nef") => "NEF",
        Some("nrw") => "NRW",
        Some("cr2") => "CR2",
        Some("cr3") => "CR3",
        Some("crw") => "CRW",
        Some("arw") => "ARW",
        Some("sr2") => "SR2",
        Some("srf") => "SRF",
        Some("raf") => "RAF",
        Some("orf") => "ORF",
        Some("rw2") => "RW2",
        Some("rwl") => "RWL",
        Some("pef") => "PEF",
        Some("srw") => "SRW",
        Some("x3f") => "X3F",
        Some("3fr") => "3FR",
        Some("iiq") => "IIQ",
        Some("mrw") => "MRW",
        Some("gif") => "GIF",
        Some("bmp") => "BMP",
        Some("mov") => "MOV",
        Some("mp4") => "MP4",
        Some("m4v") => "M4V",
        Some("avi") => "AVI",
        Some("3gp") => "3GP",
        Some("3g2") => "3G2",
        Some("mpg") | Some("mpeg") => "MPEG",
        Some("wmv") => "WMV",
        Some("flv") => "FLV",
        Some("mkv") => "MKV",
        _ => {
            return Err(MetadataError::InvalidMedia {
                path: path.display().to_string(),
                detected: raw.file_type.clone().unwrap_or_default(),
            })
        }
    };
    let detected = raw.file_type.as_deref().ok_or_else(|| {
        MetadataError::MalformedOutput("metadata output missing File:FileType".to_string())
    })?;
    if detected != expected {
        return Err(MetadataError::InvalidMedia {
            path: path.display().to_string(),
            detected: detected.to_string(),
        });
    }
    Ok(())
}

/// A [`MetadataProvider`] that shells out to the external `exiftool` binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExifToolProvider {
    binary: std::path::PathBuf,
}

impl ExifToolProvider {
    /// Create a provider that invokes the `exiftool` binary found on `PATH`.
    pub fn new() -> Self {
        Self {
            binary: std::path::PathBuf::from("exiftool"),
        }
    }

    /// Create a provider that invokes a custom ExifTool binary.
    pub fn with_binary(binary: impl Into<std::path::PathBuf>) -> Self {
        Self {
            binary: binary.into(),
        }
    }
}

impl Default for ExifToolProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl MetadataProvider for ExifToolProvider {
    /// Verify that ExifTool can be started and reports a version.
    fn check_available(&self) -> Result<(), MetadataError> {
        let output = std::process::Command::new(&self.binary)
            .arg("-ver")
            .output()
            .map_err(|e| {
                MetadataError::Unavailable(format!(
                    "ExifTool is required but could not be started: {e}. Install it (for example: brew install exiftool)."
                ))
            })?;
        if !output.status.success() {
            return Err(MetadataError::Unavailable(
                "ExifTool failed to run, so its installation appears broken; reinstall it (for example: brew install exiftool).".to_string(),
            ));
        }
        if String::from_utf8_lossy(&output.stdout).trim().is_empty() {
            return Err(MetadataError::Unavailable(
                "ExifTool returned no version output; ensure it is installed correctly (for example: brew install exiftool).".to_string(),
            ));
        }
        Ok(())
    }

    /// Run ExifTool over `path` and parse its JSON output into [`RawMetadata`].
    fn read_raw(&self, path: &Path) -> Result<RawMetadata, MetadataError> {
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map_err(|e| MetadataError::Spawn(e.to_string()))?
                .join(path)
        };

        let output = std::process::Command::new(&self.binary)
            .arg("-j")
            .arg("-G1")
            .arg("-a")
            .arg("-s")
            .arg("-FileType")
            .arg("-EXIF:DateTimeOriginal")
            .arg("-EXIF:OffsetTimeOriginal")
            .arg("-EXIF:CreateDate")
            .arg("-XMP:DateTimeOriginal")
            .arg("-Keys:CreationDate")
            .arg("-UserData:DateTimeOriginal")
            .arg("-QuickTime:CreateDate")
            .arg("-RIFF:DateCreated")
            .arg("-ASF:CreationDate")
            .arg("-Info:DateTimeOriginal")
            .arg("-Make")
            .arg("-Model")
            .arg("-SubSecTimeOriginal")
            .arg("-Orientation")
            .arg("-SerialNumber")
            .arg("-Apple:BurstUUID")
            .arg("-XMP-GCamera:BurstID")
            .arg("-XMP-GCreations:CameraBurstID")
            .arg(std::ffi::OsString::from(absolute))
            .output()
            .map_err(|e| MetadataError::Spawn(e.to_string()))?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let message = if !stderr.trim().is_empty() {
                stderr.trim().to_string()
            } else if !stdout.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                format!("exiftool exited with status {}", output.status)
            };
            return Err(MetadataError::ProviderFailed {
                path: path.display().to_string(),
                message,
            });
        }

        let stdout = String::from_utf8(output.stdout).map_err(|e| {
            MetadataError::MalformedOutput(format!("ExifTool output was not valid UTF-8: {e}"))
        })?;
        parse_exiftool_json(&stdout)
    }

    /// Extract visual features by delegating to [`crate::burst::extract_visual_features`].
    fn visual_features(
        &self,
        path: &Path,
        raw: &RawMetadata,
    ) -> Result<Option<crate::burst::VisualFeatures>, MetadataError> {
        crate::burst::extract_visual_features_with_type(
            &self.binary,
            path,
            raw.orientation.as_deref(),
            raw.file_type.as_deref(),
        )
        .map_err(MetadataError::Unavailable)
    }

    /// Load a decoded image for best-shot analysis by delegating to
    /// [`crate::burst::extract_analysis_image`].
    fn best_shot_image(
        &self,
        path: &Path,
        raw: &RawMetadata,
    ) -> Result<Option<image::DynamicImage>, MetadataError> {
        Ok(crate::burst::extract_analysis_image_with_type(
            &self.binary,
            path,
            raw.orientation.as_deref(),
            raw.file_type.as_deref(),
        ))
    }
}

#[cfg(test)]
mod tests_classify {
    use super::*;

    #[test]
    fn classify_extension_allowlisted_and_unknown() {
        for ext in [
            "jpg", "jpeg", "png", "heic", "heif", "tif", "tiff", "dng", "gif", "bmp", "nef", "nrw",
            "cr2", "cr3", "crw", "arw", "sr2", "srf", "raf", "orf", "rw2", "rwl", "pef", "srw",
            "x3f", "3fr", "iiq", "mrw",
        ] {
            assert_eq!(classify_extension(ext), Some(MediaKind::Photo), "ext {ext}");
        }
        for ext in [
            "mov", "mp4", "m4v", "avi", "3gp", "3g2", "mpg", "mpeg", "wmv", "flv", "mkv",
        ] {
            assert_eq!(classify_extension(ext), Some(MediaKind::Video), "ext {ext}");
        }
        assert_eq!(classify_extension("JPG"), Some(MediaKind::Photo));
        assert_eq!(classify_extension("NEF"), Some(MediaKind::Photo));
        for ext in RAW_EXTENSIONS {
            assert!(is_raw_extension(ext));
        }
        assert!(is_raw_extension("NEF"));
        assert!(!is_raw_extension("jpg"));
        for ft in [
            "NEF", "NRW", "CR2", "CR3", "CRW", "ARW", "SR2", "SRF", "RAF", "ORF", "RW2", "RWL",
            "PEF", "SRW", "X3F", "3FR", "IIQ", "MRW",
        ] {
            assert!(is_raw_file_type(ft), "filetype {ft}");
        }
        assert!(!is_raw_file_type("JPEG"));
        assert!(!is_raw_file_type("DNG"));
        assert_eq!(classify_extension("MKV"), Some(MediaKind::Video));
        for ext in ["", "txt", "webp"] {
            assert_eq!(classify_extension(ext), None, "ext {ext:?}");
        }
    }

    #[test]
    fn classify_path_cases() {
        assert_eq!(classify_path(Path::new("a/B.JPG")), Some(MediaKind::Photo));
        assert_eq!(classify_path(Path::new("x.MP4")), Some(MediaKind::Video));
        assert_eq!(classify_path(Path::new("y.AVI")), Some(MediaKind::Video));
        assert_eq!(classify_path(Path::new("z.GIF")), Some(MediaKind::Photo));
        assert_eq!(classify_path(Path::new("z.BMP")), Some(MediaKind::Photo));
        assert_eq!(classify_path(Path::new("v.WMV")), Some(MediaKind::Video));
        assert_eq!(classify_path(Path::new("w.MKV")), Some(MediaKind::Video));
        assert_eq!(classify_path(Path::new("r.NEF")), Some(MediaKind::Photo));
        assert_eq!(classify_path(Path::new("r.cr3")), Some(MediaKind::Photo));
        assert_eq!(classify_path(Path::new("r.arw")), Some(MediaKind::Photo));
        assert_eq!(classify_path(Path::new("noext")), None);
        assert_eq!(classify_path(Path::new("a.b.c")), None);
    }

    #[test]
    fn lowercase_extension_cases() {
        assert_eq!(
            lowercase_extension(Path::new("A/B.JPG")).as_deref(),
            Some("jpg")
        );
        assert_eq!(lowercase_extension(Path::new("noext")), None);
    }

    #[test]
    fn provenance_str_and_display() {
        let cases: &[(DateProvenance, &str)] = &[
            (DateProvenance::ExifOriginal, "exif-original"),
            (DateProvenance::XmpOriginal, "xmp-original"),
            (DateProvenance::ExifCreateDate, "exif-createdate"),
            (DateProvenance::QuicktimeKeys, "quicktime-keys"),
            (DateProvenance::QuicktimeUserdata, "quicktime-userdata"),
            (DateProvenance::QuicktimeUnzoned, "quicktime-unzoned"),
            (DateProvenance::RiffDateCreated, "riff-datecreated"),
            (DateProvenance::AsfCreationDate, "asf-creationdate"),
            (
                DateProvenance::MatroskaDateTimeOriginal,
                "matroska-datetimeoriginal",
            ),
            (DateProvenance::MtimeLocal, "mtime-local"),
            (DateProvenance::MtimeUtc, "mtime-utc"),
        ];
        for (variant, name) in cases {
            assert_eq!(variant.as_str(), *name);
            assert_eq!(variant.to_string(), *name);
        }
    }
}

#[cfg(test)]
mod tests_dates {
    use super::*;

    fn off_secs(s: &str) -> Option<i32> {
        parse_offset(s).map(|o| o.local_minus_utc())
    }

    #[test]
    fn parse_offset_cases() {
        assert_eq!(off_secs("+08:00"), Some(28800));
        assert_eq!(off_secs("-05:00"), Some(-18000));
        assert_eq!(off_secs("+0800"), Some(28800));
        assert_eq!(off_secs("+08"), Some(28800));
        assert_eq!(off_secs("Z"), Some(0));
        assert_eq!(off_secs("z"), Some(0));
        for bad in ["", "08:00", "+24:00", "+08:60", "+ab:cd"] {
            assert_eq!(off_secs(bad), None, "offset {bad:?}");
        }
    }

    #[test]
    fn parse_date_time_valid_cases() {
        let (_, off) = parse_date_time("2012:09:09 07:36:11").expect("plain");
        assert_eq!(off, None);
        let (dt, off) = parse_date_time("2012-09-09T07:36:11.123456").expect("fraction");
        assert_eq!(
            (dt.hour(), dt.minute(), dt.second(), dt.nanosecond()),
            (7, 36, 11, 0)
        );
        assert_eq!(off, None);
        let (_, o) = parse_date_time("2013:04:05 06:07:08+09:00").expect("embedded offset");
        assert_eq!(o.unwrap().local_minus_utc(), 32400);
        let (_, o) = parse_date_time("2014:12:31 23:59:59Z").expect("zulu");
        assert_eq!(o.unwrap().local_minus_utc(), 0);
        assert!(parse_date_time("2016:02:29 23:59:59").is_some());
    }

    #[test]
    fn parse_date_time_invalid_cases() {
        for bad in [
            "2015:02:29 00:00:00",
            "2012:13:01 00:00:00",
            "2012:09:32 00:00:00",
            "2012:09:09 24:00:00",
            "2012:09:09 07:36:11junk",
            "",
        ] {
            assert_eq!(parse_date_time(bad), None, "input {bad:?}");
        }
    }

    #[test]
    fn is_placeholder_date_cases() {
        let d = |y: i32, mo: u32, day: u32, h: u32, mi: u32, s: u32| {
            chrono::NaiveDateTime::new(
                chrono::NaiveDate::from_ymd_opt(y, mo, day).unwrap(),
                chrono::NaiveTime::from_hms_opt(h, mi, s).unwrap(),
            )
        };
        assert!(is_placeholder_date(d(1970, 1, 1, 0, 0, 0)));
        assert!(is_placeholder_date(d(1904, 1, 1, 0, 0, 0)));
        assert!(!is_placeholder_date(d(2012, 9, 9, 7, 36, 11)));
    }

    #[test]
    fn parse_valid_date_cases() {
        let r = parse_valid_date("2012:09:09 07:36:11", Some("+08:00")).expect("hint applies");
        assert_eq!(r.1.unwrap().local_minus_utc(), 28800);
        let r = parse_valid_date("2013:04:05 06:07:08+09:00", Some("+08:00")).expect("embedded");
        assert_eq!(r.1.unwrap().local_minus_utc(), 32400); // embedded wins over hint
        let r = parse_valid_date("2012:09:09 07:36:11", Some("bad")).expect("invalid hint ignored");
        assert_eq!(r.1, None);
        assert_eq!(parse_valid_date("0000:00:00 00:00:00", None), None);
        assert_eq!(parse_valid_date("2012:99:99 99:99:99", None), None);
    }
}

#[cfg(test)]
mod tests_select {
    use super::*;
    use crate::config::MissingDatePolicy;
    use std::time::{Duration, SystemTime};

    fn dt(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> chrono::NaiveDateTime {
        chrono::NaiveDateTime::new(
            chrono::NaiveDate::from_ymd_opt(y, mo, d).unwrap(),
            chrono::NaiveTime::from_hms_opt(h, mi, s).unwrap(),
        )
    }

    fn off(o: Option<chrono::FixedOffset>) -> Option<i32> {
        o.map(|o| o.local_minus_utc())
    }

    fn select(kind: MediaKind, raw: &RawMetadata) -> Option<CaptureDate> {
        select_capture_date(kind, raw, MissingDatePolicy::Skip, None)
    }

    fn photo(
        exif: Option<&str>,
        hint: Option<&str>,
        xmp: Option<&str>,
        create: Option<&str>,
    ) -> RawMetadata {
        RawMetadata {
            exif_datetime_original: exif.map(str::to_string),
            exif_offset_time_original: hint.map(str::to_string),
            xmp_datetime_original: xmp.map(str::to_string),
            exif_create_date: create.map(str::to_string),
            ..Default::default()
        }
    }

    fn video(keys: Option<&str>, userdata: Option<&str>, create: Option<&str>) -> RawMetadata {
        RawMetadata {
            quicktime_keys_creation_date: keys.map(str::to_string),
            quicktime_userdata_datetime_original: userdata.map(str::to_string),
            quicktime_create_date: create.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn photo_precedence_and_fallbacks() {
        let got = select(
            MediaKind::Photo,
            &photo(
                Some("2012:09:09 07:36:11"),
                Some("+08:00"),
                Some("2013:04:05 06:07:08+09:00"),
                None,
            ),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (
                DateProvenance::ExifOriginal,
                dt(2012, 9, 9, 7, 36, 11),
                Some(28800)
            )
        );
        let got = select(
            MediaKind::Photo,
            &photo(
                Some("2012:09:09 07:36:11+09:00"),
                Some("+08:00"),
                None,
                None,
            ),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, off(got.offset)),
            (DateProvenance::ExifOriginal, Some(32400))
        );
        let got = select(
            MediaKind::Photo,
            &photo(
                Some("2012:99:99 99:99:99"),
                None,
                Some("2013:04:05 06:07:08+09:00"),
                Some("2011:01:02 03:04:05"),
            ),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (
                DateProvenance::XmpOriginal,
                dt(2013, 4, 5, 6, 7, 8),
                Some(32400)
            )
        );
        let got = select(
            MediaKind::Photo,
            &photo(
                Some("2012:99:99 99:99:99"),
                None,
                Some("garbage"),
                Some("2011:01:02 03:04:05"),
            ),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, got.datetime, got.offset),
            (
                DateProvenance::ExifCreateDate,
                dt(2011, 1, 2, 3, 4, 5),
                None
            )
        );
        assert_eq!(
            select(
                MediaKind::Photo,
                &photo(
                    Some("2012:99:99 99:99:99"),
                    None,
                    Some("garbage"),
                    Some("0000:00:00 00:00:00")
                )
            ),
            None
        );
    }

    #[test]
    fn photo_missing_date_policy() {
        let empty = photo(None, None, None, None);
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        let got = select_capture_date(
            MediaKind::Photo,
            &empty,
            MissingDatePolicy::MtimeUtc,
            Some(t),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (DateProvenance::MtimeUtc, dt(1970, 1, 1, 0, 0, 1), Some(0))
        );
        assert_eq!(
            select_capture_date(MediaKind::Photo, &empty, MissingDatePolicy::MtimeUtc, None),
            None
        );
    }

    #[test]
    fn mtime_policy_uses_local_wall_time() {
        let empty = photo(None, None, None, None);
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        let local: chrono::DateTime<chrono::Local> = chrono::DateTime::<chrono::Local>::from(t);
        let got = select_capture_date(MediaKind::Photo, &empty, MissingDatePolicy::Mtime, Some(t))
            .unwrap();
        assert_eq!(got.provenance, DateProvenance::MtimeLocal);
        assert_eq!(got.datetime, local.naive_local());
        assert_eq!(
            got.offset,
            Some(<chrono::FixedOffset as chrono::Offset>::fix(local.offset()))
        );
    }

    #[test]
    fn video_precedence_and_fallbacks() {
        let got = select(
            MediaKind::Video,
            &video(Some("2012:09:09 07:36:11+08:00"), None, None),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (
                DateProvenance::QuicktimeKeys,
                dt(2012, 9, 9, 7, 36, 11),
                Some(28800)
            )
        );
        let got = select(
            MediaKind::Video,
            &video(Some("2012:09:09 07:36:11"), None, None),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, off(got.offset)),
            (DateProvenance::QuicktimeUnzoned, None)
        );
        let got = select(
            MediaKind::Video,
            &video(
                Some("0000:00:00 00:00:00"),
                Some("2012:09:09 07:36:11+08:00"),
                None,
            ),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (
                DateProvenance::QuicktimeUserdata,
                dt(2012, 9, 9, 7, 36, 11),
                Some(28800)
            )
        );
        let got = select(
            MediaKind::Video,
            &video(None, Some("2012:09:09 07:36:11"), None),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, off(got.offset)),
            (DateProvenance::QuicktimeUnzoned, None)
        );
        let got = select(
            MediaKind::Video,
            &video(None, None, Some("2012:09:09 07:36:11")),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (
                DateProvenance::QuicktimeUnzoned,
                dt(2012, 9, 9, 7, 36, 11),
                None
            )
        );
        assert_eq!(select(MediaKind::Video, &video(None, None, None)), None);
    }

    fn riff(value: Option<&str>) -> RawMetadata {
        RawMetadata {
            riff_date_created: value.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn video_riff_date_created_fallback() {
        // A RIFF-only date selects RiffDateCreated with no offset, even
        // though the value carries no zone information.
        let got = select(MediaKind::Video, &riff(Some("2012:09:09 07:36:11"))).unwrap();
        assert_eq!(
            (got.provenance, got.datetime, got.offset),
            (
                DateProvenance::RiffDateCreated,
                dt(2012, 9, 9, 7, 36, 11),
                None
            )
        );
        // An embedded offset is still parsed but the provenance stays
        // RiffDateCreated.
        let got = select(MediaKind::Video, &riff(Some("2012:09:09 07:36:11+08:00"))).unwrap();
        assert_eq!(
            (got.provenance, off(got.offset)),
            (DateProvenance::RiffDateCreated, Some(28800))
        );
        // QuickTime candidates win over RIFF.
        let raw = RawMetadata {
            quicktime_keys_creation_date: Some("2013:04:05 06:07:08+09:00".to_string()),
            riff_date_created: Some("2012:09:09 07:36:11".to_string()),
            ..Default::default()
        };
        let got = select(MediaKind::Video, &raw).unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (
                DateProvenance::QuicktimeKeys,
                dt(2013, 4, 5, 6, 7, 8),
                Some(32400)
            )
        );
        // A placeholder RIFF date is rejected like any other candidate.
        assert_eq!(
            select(MediaKind::Video, &riff(Some("0000:00:00 00:00:00"))),
            None
        );
        assert_eq!(select(MediaKind::Video, &riff(Some("garbage"))), None);
        // Missing or unusable RIFF dates fall through to the mtime policy.
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        let got = select_capture_date(
            MediaKind::Video,
            &riff(Some("1970:01:01 00:00:00")),
            MissingDatePolicy::MtimeUtc,
            Some(t),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (DateProvenance::MtimeUtc, dt(1970, 1, 1, 0, 0, 1), Some(0))
        );
        assert_eq!(
            select_capture_date(MediaKind::Video, &riff(None), MissingDatePolicy::Skip, None),
            None
        );
    }

    fn asf(value: Option<&str>) -> RawMetadata {
        RawMetadata {
            asf_creation_date: value.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn video_asf_creation_date_fallback() {
        // An ASF-only date selects AsfCreationDate with no offset.
        let got = select(MediaKind::Video, &asf(Some("2012:09:09 07:36:11"))).unwrap();
        assert_eq!(
            (got.provenance, got.datetime, got.offset),
            (
                DateProvenance::AsfCreationDate,
                dt(2012, 9, 9, 7, 36, 11),
                None
            )
        );
        // An embedded offset (including Zulu) is preserved while the
        // provenance stays AsfCreationDate, never QuicktimeUnzoned.
        let got = select(MediaKind::Video, &asf(Some("2012:09:09 07:36:11+08:00"))).unwrap();
        assert_eq!(
            (got.provenance, off(got.offset)),
            (DateProvenance::AsfCreationDate, Some(28800))
        );
        let got = select(MediaKind::Video, &asf(Some("2012:09:09 07:36:11Z"))).unwrap();
        assert_eq!(
            (got.provenance, off(got.offset)),
            (DateProvenance::AsfCreationDate, Some(0))
        );
        // QuickTime and RIFF candidates win over ASF.
        let raw = RawMetadata {
            riff_date_created: Some("2013:04:05 06:07:08+09:00".to_string()),
            asf_creation_date: Some("2012:09:09 07:36:11".to_string()),
            ..Default::default()
        };
        let got = select(MediaKind::Video, &raw).unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (
                DateProvenance::RiffDateCreated,
                dt(2013, 4, 5, 6, 7, 8),
                Some(32400)
            )
        );
        // Invalid and placeholder ASF dates are rejected like any other
        // candidate and fall through to the mtime policy or Skip.
        assert_eq!(
            select(MediaKind::Video, &asf(Some("0000:00:00 00:00:00"))),
            None
        );
        assert_eq!(select(MediaKind::Video, &asf(Some("garbage"))), None);
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        let got = select_capture_date(
            MediaKind::Video,
            &asf(Some("1970:01:01 00:00:00")),
            MissingDatePolicy::MtimeUtc,
            Some(t),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (DateProvenance::MtimeUtc, dt(1970, 1, 1, 0, 0, 1), Some(0))
        );
    }

    fn mkv(value: Option<&str>) -> RawMetadata {
        RawMetadata {
            matroska_datetime_original: value.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn video_matroska_datetime_original_fallback() {
        // A Matroska-only date selects MatroskaDateTimeOriginal with no
        // offset, even though the value carries no zone information.
        let got = select(MediaKind::Video, &mkv(Some("2012:09:09 07:36:11"))).unwrap();
        assert_eq!(
            (got.provenance, got.datetime, got.offset),
            (
                DateProvenance::MatroskaDateTimeOriginal,
                dt(2012, 9, 9, 7, 36, 11),
                None
            )
        );
        // An embedded offset (including Zulu) is preserved while the
        // provenance stays MatroskaDateTimeOriginal, never QuicktimeUnzoned.
        let got = select(MediaKind::Video, &mkv(Some("2012:09:09 07:36:11-05:00"))).unwrap();
        assert_eq!(
            (got.provenance, off(got.offset)),
            (DateProvenance::MatroskaDateTimeOriginal, Some(-18000))
        );
        let got = select(MediaKind::Video, &mkv(Some("2012:09:09 07:36:11Z"))).unwrap();
        assert_eq!(
            (got.provenance, off(got.offset)),
            (DateProvenance::MatroskaDateTimeOriginal, Some(0))
        );
        // ASF wins over Matroska, which wins over nothing else.
        let raw = RawMetadata {
            asf_creation_date: Some("2013:04:05 06:07:08+09:00".to_string()),
            matroska_datetime_original: Some("2012:09:09 07:36:11".to_string()),
            ..Default::default()
        };
        let got = select(MediaKind::Video, &raw).unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (
                DateProvenance::AsfCreationDate,
                dt(2013, 4, 5, 6, 7, 8),
                Some(32400)
            )
        );
        // Invalid and placeholder Matroska dates fall through to the mtime
        // policy or Skip.
        assert_eq!(
            select(MediaKind::Video, &mkv(Some("0000:00:00 00:00:00"))),
            None
        );
        assert_eq!(select(MediaKind::Video, &mkv(Some("garbage"))), None);
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        let got = select_capture_date(
            MediaKind::Video,
            &mkv(Some("1970:01:01 00:00:00")),
            MissingDatePolicy::Mtime,
            Some(t),
        )
        .unwrap();
        assert_eq!(got.provenance, DateProvenance::MtimeLocal);
    }

    #[test]
    fn dateless_video_formats_use_missing_date_policy() {
        // MPG/MPEG/FLV carry no embedded capture date fields, so selection
        // falls through to the configured policy.
        for empty in [
            RawMetadata::default(),
            RawMetadata {
                file_type: Some("MPEG".to_string()),
                ..Default::default()
            },
            RawMetadata {
                file_type: Some("FLV".to_string()),
                ..Default::default()
            },
        ] {
            assert_eq!(
                select_capture_date(MediaKind::Video, &empty, MissingDatePolicy::Skip, None),
                None
            );
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
            let got = select_capture_date(
                MediaKind::Video,
                &empty,
                MissingDatePolicy::MtimeUtc,
                Some(t),
            )
            .unwrap();
            assert_eq!(
                (got.provenance, got.datetime, off(got.offset)),
                (DateProvenance::MtimeUtc, dt(1970, 1, 1, 0, 0, 1), Some(0))
            );
        }
        // A GIF is a photo: EXIF/XMP when present, else the mtime policy.
        let gif = RawMetadata {
            file_type: Some("GIF".to_string()),
            xmp_datetime_original: Some("2013:04:05 06:07:08+09:00".to_string()),
            ..Default::default()
        };
        let got = select(MediaKind::Photo, &gif).unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (
                DateProvenance::XmpOriginal,
                dt(2013, 4, 5, 6, 7, 8),
                Some(32400)
            )
        );
        let bare = RawMetadata {
            file_type: Some("GIF".to_string()),
            ..Default::default()
        };
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        let got = select_capture_date(
            MediaKind::Photo,
            &bare,
            MissingDatePolicy::MtimeUtc,
            Some(t),
        )
        .unwrap();
        assert_eq!(
            (got.provenance, got.datetime, off(got.offset)),
            (DateProvenance::MtimeUtc, dt(1970, 1, 1, 0, 0, 1), Some(0))
        );
    }
}

#[cfg(test)]
mod tests_json {
    use super::*;

    const FULL: &str = r#"[{
        "File:FileType": "JPEG",
        "ExifIFD:DateTimeOriginal": "2012:09:09 07:36:11",
        "ExifIFD:OffsetTimeOriginal": "+08:00",
        "ExifIFD:CreateDate": "2011:01:02 03:04:05",
        "XMP-exif:DateTimeOriginal": "2013:04:05 06:07:08+09:00",
        "Keys:CreationDate": "2012:09:09 07:36:11+08:00",
        "UserData:DateTimeOriginal": "2012:09:09 07:36:11+08:00",
        "QuickTime:CreateDate": "2011:01:02 03:04:05",
        "RIFF:DateCreated": "2012:09:09T07:36:11",
        "ASF:CreationDate": "2012:09:09 07:36:11+08:00",
        "Info:DateTimeOriginal": "2013:04:05T06:07:08Z",
        "IFD0:Make": "Samsung",
        "IFD0:Model": "GT-N7105",
        "ExifIFD:SubSecTimeOriginal": "123456",
        "IFD0:Orientation": "Horizontal (normal)",
        "ExifIFD:SerialNumber": "SERIAL123",
        "Apple:BurstUUID": "apple-burst-uuid",
        "XMP-GCamera:BurstID": "google-burst-id",
        "XMP-GCreations:CameraBurstID": "gcreations-burst-id",
        "SourceFile": "/ignored/x.jpg",
        "Extra": 42
    }]"#;

    #[test]
    fn parses_all_known_keys_ignores_unknown_and_non_string() {
        let raw = parse_exiftool_json(FULL).expect("full sample");
        assert_eq!(raw.file_type.as_deref(), Some("JPEG"));
        assert_eq!(
            raw.exif_datetime_original.as_deref(),
            Some("2012:09:09 07:36:11")
        );
        assert_eq!(raw.exif_offset_time_original.as_deref(), Some("+08:00"));
        assert_eq!(raw.exif_create_date.as_deref(), Some("2011:01:02 03:04:05"));
        assert_eq!(
            raw.xmp_datetime_original.as_deref(),
            Some("2013:04:05 06:07:08+09:00")
        );
        assert_eq!(
            raw.quicktime_keys_creation_date.as_deref(),
            Some("2012:09:09 07:36:11+08:00")
        );
        assert_eq!(
            raw.quicktime_userdata_datetime_original.as_deref(),
            Some("2012:09:09 07:36:11+08:00")
        );
        assert_eq!(
            raw.quicktime_create_date.as_deref(),
            Some("2011:01:02 03:04:05")
        );
        assert_eq!(
            raw.riff_date_created.as_deref(),
            Some("2012:09:09T07:36:11")
        );
        assert_eq!(
            raw.asf_creation_date.as_deref(),
            Some("2012:09:09 07:36:11+08:00")
        );
        assert_eq!(
            raw.matroska_datetime_original.as_deref(),
            Some("2013:04:05T06:07:08Z")
        );
        assert_eq!(raw.camera_make.as_deref(), Some("Samsung"));
        assert_eq!(raw.camera_model.as_deref(), Some("GT-N7105"));
        assert_eq!(raw.subsec_time_original.as_deref(), Some("123456"));
        assert_eq!(raw.orientation.as_deref(), Some("Horizontal (normal)"));
        assert_eq!(raw.camera_serial.as_deref(), Some("SERIAL123"));
        assert_eq!(raw.burst_id_apple.as_deref(), Some("apple-burst-uuid"));
        assert_eq!(raw.burst_id_google.as_deref(), Some("google-burst-id"));
        assert_eq!(
            raw.burst_id_gcreations.as_deref(),
            Some("gcreations-burst-id")
        );
    }

    #[test]
    fn explicit_burst_id_priority_trim_and_empty() {
        let raw = RawMetadata {
            ..Default::default()
        };
        assert_eq!(raw.explicit_burst_id(), None);

        let raw = RawMetadata {
            burst_id_apple: Some("  apple-id  ".to_string()),
            burst_id_google: Some("google-id".to_string()),
            burst_id_gcreations: Some("gc-id".to_string()),
            ..Default::default()
        };
        assert_eq!(raw.explicit_burst_id(), Some("apple-id"));

        let raw = RawMetadata {
            burst_id_apple: Some("   ".to_string()),
            burst_id_google: Some("google-id".to_string()),
            burst_id_gcreations: Some("gc-id".to_string()),
            ..Default::default()
        };
        assert_eq!(raw.explicit_burst_id(), Some("google-id"));

        let raw = RawMetadata {
            burst_id_apple: Some(String::new()),
            burst_id_google: Some("  ".to_string()),
            burst_id_gcreations: Some(" gc-id ".to_string()),
            ..Default::default()
        };
        assert_eq!(raw.explicit_burst_id(), Some("gc-id"));

        let raw = RawMetadata {
            burst_id_apple: Some(String::new()),
            burst_id_google: Some("   ".to_string()),
            burst_id_gcreations: Some(String::new()),
            ..Default::default()
        };
        assert_eq!(raw.explicit_burst_id(), None);
    }

    #[test]
    fn parse_errors_are_malformed_output() {
        for bad in ["not json", "[]", "[{},{}]", "[42]", "{}"] {
            assert!(
                matches!(
                    parse_exiftool_json(bad),
                    Err(MetadataError::MalformedOutput(_))
                ),
                "input {bad:?}"
            );
        }
    }

    fn raw_with(file_type: Option<&str>) -> RawMetadata {
        RawMetadata {
            file_type: file_type.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn validate_media_format_accepts_correct_pairs() {
        for (name, ft) in [
            ("a.jpg", "JPEG"),
            ("a.jpeg", "JPEG"),
            ("a.png", "PNG"),
            ("a.heic", "HEIC"),
            ("a.heif", "HEIF"),
            ("a.tif", "TIFF"),
            ("a.tiff", "TIFF"),
            ("a.dng", "DNG"),
            ("a.gif", "GIF"),
            ("a.bmp", "BMP"),
            ("a.nef", "NEF"),
            ("a.nrw", "NRW"),
            ("a.cr2", "CR2"),
            ("a.cr3", "CR3"),
            ("a.crw", "CRW"),
            ("a.arw", "ARW"),
            ("a.sr2", "SR2"),
            ("a.srf", "SRF"),
            ("a.raf", "RAF"),
            ("a.orf", "ORF"),
            ("a.rw2", "RW2"),
            ("a.rwl", "RWL"),
            ("a.pef", "PEF"),
            ("a.srw", "SRW"),
            ("a.x3f", "X3F"),
            ("a.3fr", "3FR"),
            ("a.iiq", "IIQ"),
            ("a.mrw", "MRW"),
            ("a.mov", "MOV"),
            ("a.mp4", "MP4"),
            ("a.m4v", "M4V"),
            ("a.avi", "AVI"),
            ("a.3gp", "3GP"),
            ("a.3g2", "3G2"),
            ("a.mpg", "MPEG"),
            ("a.mpeg", "MPEG"),
            ("a.wmv", "WMV"),
            ("a.flv", "FLV"),
            ("a.mkv", "MKV"),
        ] {
            assert!(
                validate_media_format(Path::new(name), &raw_with(Some(ft))).is_ok(),
                "{name}"
            );
        }
    }

    #[test]
    fn validate_media_format_failures() {
        match validate_media_format(Path::new("a.JPG"), &raw_with(Some("TXT"))) {
            Err(MetadataError::InvalidMedia { detected, .. }) => assert_eq!(detected, "TXT"),
            other => panic!("expected InvalidMedia with TXT, got {other:?}"),
        }
        match validate_media_format(Path::new("a.avi"), &raw_with(Some("MP4"))) {
            Err(MetadataError::InvalidMedia { detected, .. }) => assert_eq!(detected, "MP4"),
            other => panic!("expected InvalidMedia with MP4, got {other:?}"),
        }
        match validate_media_format(Path::new("a.mkv"), &raw_with(Some("MATROSKA"))) {
            Err(MetadataError::InvalidMedia { detected, .. }) => {
                assert_eq!(detected, "MATROSKA")
            }
            other => panic!("expected InvalidMedia with MATROSKA, got {other:?}"),
        }
        match validate_media_format(Path::new("a.wmv"), &raw_with(Some("ASF"))) {
            Err(MetadataError::InvalidMedia { detected, .. }) => assert_eq!(detected, "ASF"),
            other => panic!("expected InvalidMedia with ASF, got {other:?}"),
        }
        assert!(matches!(
            validate_media_format(Path::new("a.jpg"), &raw_with(None)),
            Err(MetadataError::MalformedOutput(_))
        ));
        for p in ["noext", "a.txt", "a.webp"] {
            assert!(
                matches!(
                    validate_media_format(Path::new(p), &raw_with(Some("JPEG"))),
                    Err(MetadataError::InvalidMedia { .. })
                ),
                "path {p}"
            );
        }
    }
}

#[cfg(test)]
mod tests_provider {
    use super::*;
    use crate::test_support::{script, windows_stdout_file_body};

    #[test]
    fn check_available_variants() {
        let dir = tempfile::tempdir().unwrap();
        let ok = script(dir.path(), "ok.sh", "echo 13.68", "echo 13.68");
        assert!(ExifToolProvider::with_binary(&ok).check_available().is_ok());
        let bad = script(dir.path(), "bad.sh", "exit 1", "exit /b 1");
        assert!(matches!(
            ExifToolProvider::with_binary(&bad).check_available(),
            Err(MetadataError::Unavailable(_))
        ));
        let empty = script(dir.path(), "empty.sh", "true", "exit /b 0");
        assert!(matches!(
            ExifToolProvider::with_binary(&empty).check_available(),
            Err(MetadataError::Unavailable(_))
        ));
        let missing = dir.path().join("no-such-binary");
        assert!(matches!(
            ExifToolProvider::with_binary(&missing).check_available(),
            Err(MetadataError::Unavailable(_))
        ));
    }

    #[test]
    fn read_raw_success_and_args() {
        let dir = tempfile::tempdir().unwrap();
        let capture = dir.path().join("capture.txt");
        let json = r#"[{"File:FileType":"JPEG","ExifIFD:DateTimeOriginal":"2012:09:09 07:36:11","ExifIFD:OffsetTimeOriginal":"+08:00"}]"#;
        let unix_body = format!(
            "printf '%s ' \"$@\" > '{}'\necho '{}'",
            capture.display(),
            json
        );
        let windows_body = format!("echo %* > \"{}\"\r\necho {}", capture.display(), json);
        let bin = script(dir.path(), "meta.sh", &unix_body, &windows_body);
        let file = dir.path().join("a.jpg");
        std::fs::write(&file, b"jpeg-bytes").unwrap();
        let raw = ExifToolProvider::with_binary(&bin)
            .read_raw(&file)
            .expect("read_raw ok");
        assert_eq!(raw.file_type.as_deref(), Some("JPEG"));
        assert_eq!(
            raw.exif_datetime_original.as_deref(),
            Some("2012:09:09 07:36:11")
        );
        assert_eq!(raw.exif_offset_time_original.as_deref(), Some("+08:00"));
        let cap = std::fs::read_to_string(&capture).unwrap();
        assert!(cap.contains("-j -G1 -a -s"), "capture: {cap}");
        assert!(cap.contains(file.to_str().unwrap()), "capture: {cap}");
        assert!(cap.contains("-QuickTime:CreateDate"), "capture: {cap}");
        assert!(cap.contains("-RIFF:DateCreated"), "capture: {cap}");
        assert!(cap.contains("-ASF:CreationDate"), "capture: {cap}");
        assert!(cap.contains("-Info:DateTimeOriginal"), "capture: {cap}");
        assert!(cap.contains("-Make"), "capture: {cap}");
        assert!(cap.contains("-Model"), "capture: {cap}");
        assert!(cap.contains("-SubSecTimeOriginal"), "capture: {cap}");
        assert!(cap.contains("-Orientation"), "capture: {cap}");
        assert!(cap.contains("-SerialNumber"), "capture: {cap}");
        assert!(cap.contains("-Apple:BurstUUID"), "capture: {cap}");
        assert!(cap.contains("-XMP-GCamera:BurstID"), "capture: {cap}");
        assert!(
            cap.contains("-XMP-GCreations:CameraBurstID"),
            "capture: {cap}"
        );
    }

    #[test]
    fn read_raw_failure_messages() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        std::fs::write(&file, b"x").unwrap();
        let noisy = script(
            dir.path(),
            "noisy.sh",
            "echo boom >&2\nexit 2",
            "echo boom 1>&2\r\nexit /b 2",
        );
        match ExifToolProvider::with_binary(&noisy).read_raw(&file) {
            Err(MetadataError::ProviderFailed { message, .. }) => {
                assert!(message.contains("boom"), "{message}")
            }
            other => panic!("expected ProviderFailed, got {other:?}"),
        }
        let quiet = script(dir.path(), "quiet.sh", "exit 3", "exit /b 3");
        match ExifToolProvider::with_binary(&quiet).read_raw(&file) {
            Err(MetadataError::ProviderFailed { message, .. }) => {
                assert!(message.contains("status"), "{message}")
            }
            other => panic!("expected ProviderFailed, got {other:?}"),
        }
    }

    #[test]
    fn read_raw_malformed_json() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        std::fs::write(&file, b"x").unwrap();
        let junk = script(dir.path(), "junk.sh", "echo not-json", "echo not-json");
        assert!(matches!(
            ExifToolProvider::with_binary(&junk).read_raw(&file),
            Err(MetadataError::MalformedOutput(_))
        ));
    }

    #[test]
    fn read_raw_missing_binary_is_spawn_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.jpg");
        std::fs::write(&file, b"x").unwrap();
        let missing = dir.path().join("no-exiftool");
        assert!(matches!(
            ExifToolProvider::with_binary(&missing).read_raw(&file),
            Err(MetadataError::Spawn(_))
        ));
    }

    #[test]
    fn best_shot_image_default_and_exiftool() {
        struct NullProvider;
        impl MetadataProvider for NullProvider {
            fn check_available(&self) -> Result<(), MetadataError> {
                Ok(())
            }
            fn read_raw(&self, _path: &Path) -> Result<RawMetadata, MetadataError> {
                Ok(RawMetadata::default())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let real_path = dir.path().join("real.png");
        let rgb = image::RgbImage::from_fn(32, 16, |x, y| {
            image::Rgb([(x * 3) as u8, 200, (y * 15) as u8])
        });
        image::DynamicImage::ImageRgb8(rgb)
            .save(&real_path)
            .unwrap();
        let raw = RawMetadata::default();

        // Default implementation decodes the file directly, honoring
        // orientation, and returns Ok(None) for undecodable paths.
        let default_img = NullProvider
            .best_shot_image(&real_path, &raw)
            .unwrap()
            .unwrap();
        assert_eq!((default_img.width(), default_img.height()), (32, 16));
        let rotated_raw = RawMetadata {
            orientation: Some("Rotate 90 CW".to_string()),
            ..Default::default()
        };
        let rotated = NullProvider
            .best_shot_image(&real_path, &rotated_raw)
            .unwrap()
            .unwrap();
        assert_eq!((rotated.width(), rotated.height()), (16, 32));
        assert_eq!(
            NullProvider
                .best_shot_image(&dir.path().join("missing.png"), &raw)
                .unwrap(),
            None
        );

        // ExifToolProvider delegates to extract_analysis_image: a real file
        // is decoded directly without invoking the binary at all.
        let bin = script(dir.path(), "never-called.sh", "exit 1", "exit /b 1");
        let got = ExifToolProvider::with_binary(&bin)
            .best_shot_image(&real_path, &raw)
            .unwrap();
        assert_eq!(
            got.as_ref().map(|i| (i.width(), i.height())),
            Some((32, 16))
        );

        // With a preview-serving binary, the preview wins for junk originals.
        let preview_path = dir.path().join("preview.png");
        let preview = image::RgbImage::from_fn(10, 4, |x, y| {
            image::Rgb([(x * 20) as u8, (y * 40) as u8, 7])
        });
        image::DynamicImage::ImageRgb8(preview)
            .save(&preview_path)
            .unwrap();
        let serving = script(
            dir.path(),
            "serve-preview.sh",
            &format!("cat \"{}\"", preview_path.display()),
            &windows_stdout_file_body(&preview_path),
        );
        let junk = dir.path().join("junk.jpg");
        std::fs::write(&junk, b"not an image").unwrap();
        let previewed = ExifToolProvider::with_binary(&serving)
            .best_shot_image(&junk, &raw)
            .unwrap()
            .unwrap();
        assert_eq!((previewed.width(), previewed.height()), (10, 4));
    }
}

#[cfg(test)]
mod tests_format_resolution {
    use super::*;

    fn raw(file_type: &str) -> RawMetadata {
        RawMetadata {
            file_type: Some(file_type.to_string()),
            ..RawMetadata::default()
        }
    }

    fn assert_media(
        result: Result<FormatResolution, MetadataError>,
        kind: MediaKind,
        extension: &str,
        context: &str,
    ) {
        match result {
            Ok(FormatResolution::Media {
                kind: got_kind,
                extension: got_ext,
            }) => {
                assert_eq!(got_kind, kind, "{context}: kind");
                assert_eq!(got_ext, extension, "{context}: extension");
            }
            other => panic!("{context}: expected media, got {other:?}"),
        }
    }

    fn assert_unsupported(result: Result<FormatResolution, MetadataError>, context: &str) {
        assert!(
            matches!(result, Ok(FormatResolution::Unsupported)),
            "{context}: expected unsupported, got {result:?}"
        );
    }

    #[test]
    fn detected_media_format_maps_supported_types() {
        let cases = [
            ("JPEG", MediaKind::Photo, "jpg"),
            ("PNG", MediaKind::Photo, "png"),
            ("TIFF", MediaKind::Photo, "tif"),
            ("GIF", MediaKind::Photo, "gif"),
            ("BMP", MediaKind::Photo, "bmp"),
            ("HEIC", MediaKind::Photo, "heic"),
            ("HEIF", MediaKind::Photo, "heif"),
            ("DNG", MediaKind::Photo, "dng"),
            ("NEF", MediaKind::Photo, "nef"),
            ("NRW", MediaKind::Photo, "nrw"),
            ("CR2", MediaKind::Photo, "cr2"),
            ("CR3", MediaKind::Photo, "cr3"),
            ("CRW", MediaKind::Photo, "crw"),
            ("ARW", MediaKind::Photo, "arw"),
            ("SR2", MediaKind::Photo, "sr2"),
            ("SRF", MediaKind::Photo, "srf"),
            ("RAF", MediaKind::Photo, "raf"),
            ("ORF", MediaKind::Photo, "orf"),
            ("RW2", MediaKind::Photo, "rw2"),
            ("RWL", MediaKind::Photo, "rwl"),
            ("PEF", MediaKind::Photo, "pef"),
            ("SRW", MediaKind::Photo, "srw"),
            ("X3F", MediaKind::Photo, "x3f"),
            ("3FR", MediaKind::Photo, "3fr"),
            ("IIQ", MediaKind::Photo, "iiq"),
            ("MRW", MediaKind::Photo, "mrw"),
            ("MOV", MediaKind::Video, "mov"),
            ("MP4", MediaKind::Video, "mp4"),
            ("M4V", MediaKind::Video, "m4v"),
            ("AVI", MediaKind::Video, "avi"),
            ("3GP", MediaKind::Video, "3gp"),
            ("3G2", MediaKind::Video, "3g2"),
            ("MPEG", MediaKind::Video, "mpg"),
            ("WMV", MediaKind::Video, "wmv"),
            ("FLV", MediaKind::Video, "flv"),
            ("MKV", MediaKind::Video, "mkv"),
        ];
        for (file_type, kind, ext) in cases {
            assert_eq!(
                detected_media_format(&raw(file_type)),
                Some(MediaFormat {
                    kind,
                    extension: ext
                }),
                "{file_type}"
            );
        }
        for file_type in ["MacOS", "THM", "TXT", "MACOS", ""] {
            assert_eq!(detected_media_format(&raw(file_type)), None, "{file_type}");
        }
        assert_eq!(detected_media_format(&RawMetadata::default()), None);
    }

    #[test]
    fn resolve_strict_and_reclassify_matrix() {
        // Correct extensions (including aliases) keep their source spelling.
        for (path, file_type, kind, ext) in [
            ("a.jpg", "JPEG", MediaKind::Photo, "jpg"),
            ("a.jpeg", "JPEG", MediaKind::Photo, "jpeg"),
            ("a.tiff", "TIFF", MediaKind::Photo, "tiff"),
            ("a.mpeg", "MPEG", MediaKind::Video, "mpeg"),
            ("a.bmp", "BMP", MediaKind::Photo, "bmp"),
        ] {
            let r = raw(file_type);
            assert_media(
                resolve_media_format(Path::new(path), &r, false),
                kind,
                ext,
                &format!("strict {path}/{file_type}"),
            );
            assert_media(
                resolve_media_format(Path::new(path), &r, true),
                kind,
                ext,
                &format!("reclassify {path}/{file_type}"),
            );
        }
        // Mismatched supported extensions: strict errors, reclassify fixes.
        for (path, file_type, kind, ext) in [
            ("a.jpg", "TIFF", MediaKind::Photo, "tif"),
            ("a.jpg", "PNG", MediaKind::Photo, "png"),
            ("a.jpg", "BMP", MediaKind::Photo, "bmp"),
            ("a.mov", "3GP", MediaKind::Video, "3gp"),
            ("a.png", "JPEG", MediaKind::Photo, "jpg"),
        ] {
            let r = raw(file_type);
            assert!(
                matches!(
                    resolve_media_format(Path::new(path), &r, false),
                    Err(MetadataError::InvalidMedia { .. })
                ),
                "strict {path}/{file_type}"
            );
            assert_media(
                resolve_media_format(Path::new(path), &r, true),
                kind,
                ext,
                &format!("reclassify {path}/{file_type}"),
            );
        }
        // Unknown/missing extensions: strict unsupported, reclassify maps.
        for (path, file_type, kind, ext) in [
            ("a.bin", "JPEG", MediaKind::Photo, "jpg"),
            ("a.dat", "TIFF", MediaKind::Photo, "tif"),
            ("noext", "PNG", MediaKind::Photo, "png"),
            ("clip.tmp", "3GP", MediaKind::Video, "3gp"),
            ("raw.bin", "NEF", MediaKind::Photo, "nef"),
        ] {
            let r = raw(file_type);
            assert_unsupported(
                resolve_media_format(Path::new(path), &r, false),
                &format!("strict {path}/{file_type}"),
            );
            assert_media(
                resolve_media_format(Path::new(path), &r, true),
                kind,
                ext,
                &format!("reclassify {path}/{file_type}"),
            );
        }
        // AppleDouble/MacOS sidecars are strict errors (supported ext) or
        // unsupported (unknown ext), and unsupported skips when reclassifying.
        for path in ["a.jpg", "a.bin"] {
            let r = raw("MacOS");
            assert_unsupported(
                resolve_media_format(Path::new(path), &r, true),
                &format!("reclassify macOS {path}"),
            );
        }
        assert!(matches!(
            resolve_media_format(Path::new("a.jpg"), &raw("MacOS"), false),
            Err(MetadataError::InvalidMedia { .. })
        ));
        assert_unsupported(
            resolve_media_format(Path::new("a.bin"), &raw("MacOS"), false),
            "strict unknown macOS",
        );
        // THM and TXT never map to media.
        for (path, file_type) in [("a.thm", "THM"), ("a.bin", "TXT")] {
            let r = raw(file_type);
            assert_unsupported(
                resolve_media_format(Path::new(path), &r, true),
                &format!("reclassify {path}/{file_type}"),
            );
        }
        // Unmapped detection on a supported extension stays an error; missing
        // FileType stays malformed.
        assert!(matches!(
            resolve_media_format(Path::new("a.jpg"), &raw("TXT"), true),
            Err(MetadataError::InvalidMedia { .. })
        ));
        for reclassify in [false, true] {
            assert!(matches!(
                resolve_media_format(Path::new("a.jpg"), &RawMetadata::default(), reclassify),
                Err(MetadataError::MalformedOutput(_))
            ));
        }
    }

    #[test]
    fn ignored_sidecar_names() {
        for name in [
            ".DS_Store",
            "sub/.DS_Store",
            "._photo.jpg",
            "Thumbs.db",
            "desktop.ini",
            ".localized",
        ] {
            assert!(is_ignored_sidecar_name(Path::new(name)), "{name}");
        }
        for name in ["photo.jpg", "notes.txt", "photo.thm", "a.bin"] {
            assert!(!is_ignored_sidecar_name(Path::new(name)), "{name}");
        }
    }
}
