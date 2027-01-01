//! Folder and filename templates for generated output paths.

use std::path::{Component, Path, PathBuf};

use crate::metadata::CaptureDate;

/// Errors from template validation and rendering.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TemplateError {
    #[error("Template path must not be absolute.")]
    AbsolutePath,
    #[error("Template contains an empty path segment.")]
    EmptySegment,
    #[error("Template contains a dot or traversal path segment.")]
    DotSegment,
    #[error("Unknown template token `{{{0}}}`.")]
    UnknownToken(String),
    #[error("Unbalanced braces in template.")]
    UnbalancedBraces,
    #[error("Template filename must be a single filename without separators.")]
    FilenameSeparator,
    #[error("Template filename must end in `.{{ext}}`.")]
    MissingExtSuffix,
    #[error("Template contains an invalid character.")]
    InvalidCharacter,
    #[error("Generated target path is too long for the filesystem.")]
    TargetPathTooLong,
    #[error("Rendered path uses the reserved .pixmov directory.")]
    ReservedPath,
}

const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Literal(String),
    Token(Token),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Year,
    Month,
    MonthAbbr,
    Day,
    Hour,
    Minute,
    Second,
    Ext,
}

impl Token {
    fn render(self, date: &CaptureDate, ext_lower: &str) -> String {
        match self {
            Self::Year => format!("{:04}", date.year()),
            Self::Month => format!("{:02}", date.month()),
            Self::MonthAbbr => MONTH_NAMES[(date.month().clamp(1, 12) - 1) as usize].to_string(),
            Self::Day => format!("{:02}", date.day()),
            Self::Hour => format!("{:02}", date.hour()),
            Self::Minute => format!("{:02}", date.minute()),
            Self::Second => format!("{:02}", date.second()),
            Self::Ext => ext_lower.to_string(),
        }
    }
}

fn parse_token(name: &str) -> Result<Token, TemplateError> {
    Ok(match name {
        "YYYY" => Token::Year,
        "MM" => Token::Month,
        "MMM" => Token::MonthAbbr,
        "DD" => Token::Day,
        "HH" => Token::Hour,
        "mm" => Token::Minute,
        "ss" => Token::Second,
        "ext" => Token::Ext,
        _ => return Err(TemplateError::UnknownToken(name.to_string())),
    })
}

/// Split one template segment into literal text and known tokens.
fn parse_pattern(pattern: &str) -> Result<Vec<Part>, TemplateError> {
    let mut parts = Vec::new();
    let mut literal = String::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '{' => {
                let mut name = String::new();
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == '}' {
                        closed = true;
                        break;
                    }
                    name.push(c);
                }
                if !closed {
                    return Err(TemplateError::UnbalancedBraces);
                }
                if !literal.is_empty() {
                    parts.push(Part::Literal(std::mem::take(&mut literal)));
                }
                parts.push(Part::Token(parse_token(&name)?));
            }
            '}' => return Err(TemplateError::UnbalancedBraces),
            c if c < '\u{20}' || c == '\u{7f}' => return Err(TemplateError::InvalidCharacter),
            c => literal.push(c),
        }
    }
    if !literal.is_empty() {
        parts.push(Part::Literal(literal));
    }
    Ok(parts)
}

fn render_parts(parts: &[Part], date: &CaptureDate, ext_lower: &str) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            Part::Literal(text) => out.push_str(text),
            Part::Token(token) => out.push_str(&token.render(date, ext_lower)),
        }
    }
    out
}

/// Validate one rendered path component; `is_file` selects filename rules.
fn validate_rendered(text: &str, is_file: bool) -> Result<(), TemplateError> {
    if text.is_empty() || text == "." || text == ".." {
        return Err(match (is_file, text.is_empty()) {
            (true, _) => TemplateError::InvalidCharacter,
            (false, true) => TemplateError::EmptySegment,
            (false, false) => TemplateError::DotSegment,
        });
    }
    if text.contains('/') {
        return Err(TemplateError::FilenameSeparator);
    }
    if text.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(TemplateError::InvalidCharacter);
    }
    if text.len() > 255 {
        return Err(TemplateError::TargetPathTooLong);
    }
    Ok(())
}

/// A validated template pair describing destination folders and filenames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameTemplate {
    folder_pattern: String,
    file_pattern: String,
    folder: Vec<Vec<Part>>,
    file: Vec<Part>,
}

impl NameTemplate {
    /// Validate and parse a folder and file pattern pair.
    pub fn new(folder_pattern: &str, file_pattern: &str) -> Result<Self, TemplateError> {
        if folder_pattern.starts_with('/') {
            return Err(TemplateError::AbsolutePath);
        }
        let folder = if folder_pattern.is_empty() {
            Vec::new()
        } else {
            let mut segments = Vec::new();
            for segment in folder_pattern.split('/') {
                if segment.is_empty() {
                    return Err(TemplateError::EmptySegment);
                }
                if segment == "." || segment == ".." {
                    return Err(TemplateError::DotSegment);
                }
                if segment.eq_ignore_ascii_case(".pixmov") {
                    return Err(TemplateError::ReservedPath);
                }
                segments.push(parse_pattern(segment)?);
            }
            segments
        };
        if file_pattern.contains('/') || file_pattern.contains('\\') {
            return Err(TemplateError::FilenameSeparator);
        }
        let file = parse_pattern(file_pattern)?;
        if !file_pattern.ends_with(".{ext}") {
            return Err(TemplateError::MissingExtSuffix);
        }
        Ok(Self {
            folder_pattern: folder_pattern.to_string(),
            file_pattern: file_pattern.to_string(),
            folder,
            file,
        })
    }

    /// Raw folder pattern; an empty string means the destination root.
    pub fn folder_pattern(&self) -> &str {
        &self.folder_pattern
    }

    /// Raw file pattern; it always ends in `.{ext}`.
    pub fn file_pattern(&self) -> &str {
        &self.file_pattern
    }

    /// Render a relative path (folder segments then filename) for `date`.
    pub fn render(&self, date: &CaptureDate, ext: &str) -> Result<PathBuf, TemplateError> {
        let ext_lower = ext.to_ascii_lowercase();
        let segments: Vec<String> = self
            .folder
            .iter()
            .map(|p| render_parts(p, date, &ext_lower))
            .collect();
        let filename = render_parts(&self.file, date, &ext_lower);
        validate_rendered(&filename, true)?;
        segments
            .iter()
            .try_for_each(|s| validate_rendered(s, false))?;
        if segments
            .first()
            .is_some_and(|s| s.eq_ignore_ascii_case(".pixmov"))
        {
            return Err(TemplateError::ReservedPath);
        }
        // Joined bytes: component bytes plus one separator per folder segment.
        let total =
            segments.iter().map(String::len).sum::<usize>() + segments.len() + filename.len();
        if total > 1024 {
            return Err(TemplateError::TargetPathTooLong);
        }
        let mut path: PathBuf = segments.iter().collect();
        path.push(&filename);
        // PathBuf joining uses backslash separators on Windows; normalize
        // the rendered relative path to portable forward slashes. On Unix
        // this is a no-op (raw bytes are unchanged).
        Ok(crate::platform_path::portable_relative_path(path))
    }
}

/// True when the first normal component of `relative` is `.pixmov`.
pub fn is_reserved_state_path(relative: &Path) -> bool {
    let first = relative.components().find_map(|c| match c {
        Component::Normal(name) => Some(name.to_string_lossy()),
        _ => None,
    });
    first.is_some_and(|n| n.eq_ignore_ascii_case(".pixmov"))
}

#[cfg(test)]
mod tests_validate {
    use super::*;

    fn folder_err(folder: &str) -> Result<NameTemplate, TemplateError> {
        NameTemplate::new(folder, "{YYYY}.{ext}")
    }

    #[test]
    fn new_accepts_valid_patterns() {
        let t = NameTemplate::new("{YYYY}/{MM}_{MMM}", "{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}")
            .unwrap();
        assert_eq!(t.folder_pattern(), "{YYYY}/{MM}_{MMM}");
        assert_eq!(t.file_pattern(), "{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}");
    }

    #[test]
    fn new_accepts_empty_folder_and_minimal_filename() {
        let t = NameTemplate::new("", "{YYYY}.{ext}").unwrap();
        assert_eq!(t.folder_pattern(), "");
        assert_eq!(t.file_pattern(), "{YYYY}.{ext}");
    }

    #[test]
    fn new_accepts_spaces_and_unicode() {
        let t = NameTemplate::new("cafétéria/2024 été", "photo d'été {YYYY}.{ext}").unwrap();
        assert_eq!(t.folder_pattern(), "cafétéria/2024 été");
        assert_eq!(t.file_pattern(), "photo d'été {YYYY}.{ext}");
    }

    #[test]
    fn folder_errors() {
        assert_eq!(folder_err("/abs").unwrap_err(), TemplateError::AbsolutePath);
        assert_eq!(folder_err("a//b").unwrap_err(), TemplateError::EmptySegment);
        assert_eq!(folder_err("a/").unwrap_err(), TemplateError::EmptySegment);
        assert_eq!(folder_err("a/./b").unwrap_err(), TemplateError::DotSegment);
        assert_eq!(folder_err("..").unwrap_err(), TemplateError::DotSegment);
        assert_eq!(
            folder_err(".pixmov").unwrap_err(),
            TemplateError::ReservedPath
        );
        assert_eq!(
            folder_err(".PIXMOV").unwrap_err(),
            TemplateError::ReservedPath
        );
        assert_eq!(
            folder_err("{FOO}").unwrap_err(),
            TemplateError::UnknownToken("FOO".into())
        );
        assert_eq!(
            folder_err("{}").unwrap_err(),
            TemplateError::UnknownToken("".into())
        );
        assert_eq!(
            folder_err("{YYYY").unwrap_err(),
            TemplateError::UnbalancedBraces
        );
        assert_eq!(
            folder_err("a}Y").unwrap_err(),
            TemplateError::UnbalancedBraces
        );
        assert_eq!(
            folder_err("a\u{1}b").unwrap_err(),
            TemplateError::InvalidCharacter
        );
    }

    #[test]
    fn filename_errors() {
        let bad = |f: &str| NameTemplate::new("", f).unwrap_err();
        assert_eq!(bad("a/b.{ext}"), TemplateError::FilenameSeparator);
        assert_eq!(bad("a\\b.{ext}"), TemplateError::FilenameSeparator);
        assert_eq!(bad("name.jpg"), TemplateError::MissingExtSuffix);
        assert_eq!(bad("{YYYY}.{ext"), TemplateError::UnbalancedBraces);
        assert_eq!(
            bad("{BAD}.{ext}"),
            TemplateError::UnknownToken("BAD".into())
        );
        assert_eq!(bad("x\u{7f}.{ext}"), TemplateError::InvalidCharacter);
    }

    #[test]
    fn reserved_state_path() {
        assert!(is_reserved_state_path(Path::new(".pixmov")));
        assert!(is_reserved_state_path(Path::new(".PIXMOV/index.sqlite3")));
        assert!(!is_reserved_state_path(Path::new("a/.pixmov")));
        assert!(!is_reserved_state_path(Path::new(".pixmovx")));
        assert!(!is_reserved_state_path(Path::new("x")));
    }
}

#[cfg(test)]
mod tests_render {
    use super::*;

    fn date(y: i32, m: u32, d: u32, h: u32, mi: u32, s: u32) -> CaptureDate {
        CaptureDate {
            datetime: chrono::NaiveDate::from_ymd_opt(y, m, d)
                .unwrap()
                .and_hms_opt(h, mi, s)
                .unwrap(),
            offset: None,
            provenance: crate::metadata::DateProvenance::ExifOriginal,
        }
    }

    const DEFAULT_FOLDER: &str = "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}";
    const DEFAULT_FILE: &str = "{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}";

    #[test]
    fn default_patterns_render_with_lowercased_ext() {
        let t = NameTemplate::new(DEFAULT_FOLDER, DEFAULT_FILE).unwrap();
        let got = t.render(&date(2012, 9, 9, 7, 36, 11), "JPG").unwrap();
        assert_eq!(
            got,
            PathBuf::from("2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg")
        );
    }

    #[test]
    fn rendered_nested_path_uses_forward_slash_bytes() {
        // The rendered target path must be exactly forward-slash separated
        // in its platform bytes on every platform: on Windows the PathBuf
        // join produces backslashes, which portable_relative_path rewrites
        // to `/`; on Unix the join already uses `/` and the rewrite is a
        // no-op. No backslash may survive the template join.
        let t = NameTemplate::new(DEFAULT_FOLDER, DEFAULT_FILE).unwrap();
        let got = t.render(&date(2012, 9, 9, 7, 36, 11), "JPG").unwrap();
        let bytes = crate::platform_path::path_to_bytes(&got);
        assert_eq!(
            bytes,
            b"2012/09_Sep/2012-09-09/2012-09-09 07.36.11.jpg".as_slice()
        );
        assert!(!bytes.contains(&b'\\'));
    }

    #[test]
    fn custom_combined_patterns_render() {
        let t = NameTemplate::new("{YYYY}/{MM}_{MMM}", DEFAULT_FILE).unwrap();
        let got = t.render(&date(2012, 9, 9, 7, 36, 11), "JPG").unwrap();
        assert_eq!(got, PathBuf::from("2012/09_Sep/2012-09-09 07.36.11.jpg"));
    }

    #[test]
    fn empty_folder_root_yields_filename() {
        let t = NameTemplate::new("", DEFAULT_FILE).unwrap();
        let got = t.render(&date(2012, 9, 9, 7, 36, 11), "JPG").unwrap();
        assert_eq!(got, PathBuf::from("2012-09-09 07.36.11.jpg"));
    }

    #[test]
    fn month_abbreviations() {
        let names = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let t = NameTemplate::new("", "{MMM}.{ext}").unwrap();
        for (i, name) in names.iter().enumerate() {
            let got = t
                .render(&date(2012, i as u32 + 1, 9, 0, 0, 0), "txt")
                .unwrap();
            assert_eq!(got, PathBuf::from(format!("{}.txt", name)));
        }
    }

    #[test]
    fn leap_day_renders() {
        let t = NameTemplate::new(DEFAULT_FOLDER, DEFAULT_FILE).unwrap();
        let got = t.render(&date(2016, 2, 29, 23, 59, 59), "dng").unwrap();
        assert!(got
            .to_string_lossy()
            .contains("2016/02_Feb/2016-02-29/2016-02-29 23.59.59.dng"));
    }

    #[test]
    fn reserved_paths() {
        assert_eq!(
            NameTemplate::new(".pixmov", "{YYYY}.{ext}").unwrap_err(),
            TemplateError::ReservedPath
        );
        let t = NameTemplate::new(".{ext}", "{YYYY}.{ext}").unwrap();
        assert_eq!(
            t.render(&date(2012, 9, 9, 7, 36, 11), "pixmov")
                .unwrap_err(),
            TemplateError::ReservedPath
        );
        let t = NameTemplate::new("", "{YYYY}.{ext}").unwrap();
        assert_eq!(
            t.render(&date(2012, 9, 9, 7, 36, 11), "pixmov").unwrap(),
            PathBuf::from("2012.pixmov")
        );
    }

    #[test]
    fn too_long_paths_rejected() {
        // 256-char folder segment: new() accepts it, render() rejects the component.
        let t = NameTemplate::new(&"a".repeat(256), "{YYYY}.{ext}").unwrap();
        assert_eq!(
            t.render(&date(2012, 9, 9, 7, 36, 11), "jpg").unwrap_err(),
            TemplateError::TargetPathTooLong
        );
        // 200 'x' literal plus a 60-char extension pushes the filename past 255 bytes.
        let t = NameTemplate::new("", &format!("{}.{{ext}}", "x".repeat(200))).unwrap();
        assert_eq!(
            t.render(&date(2012, 9, 9, 7, 36, 11), &"t".repeat(60))
                .unwrap_err(),
            TemplateError::TargetPathTooLong
        );
        // Eleven 100-char segments total more than 1024 bytes joined.
        let folder = (0..11)
            .map(|_| "b".repeat(100))
            .collect::<Vec<_>>()
            .join("/");
        let t = NameTemplate::new(&folder, "{YYYY}.{ext}").unwrap();
        assert_eq!(
            t.render(&date(2012, 9, 9, 7, 36, 11), "txt").unwrap_err(),
            TemplateError::TargetPathTooLong
        );
    }
}
