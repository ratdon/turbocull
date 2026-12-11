//! Shared filename template used by rename, copy/move, and JPEG conversion.
//! Only the stem is templated; callers add the extension.

use std::sync::OnceLock;

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Offset as _, TimeZone as _};
use chrono_tz::{GapInfo, Tz};

use crate::discovery::Exposure;

mod format;
mod timezone;

use format::{Stamp, StampFormat};
pub use timezone::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NamingError {
    Empty,
    UnknownPlaceholder(String),
    UnclosedPlaceholder,
    /// A `{date:...}`, `{time:...}` or `{datetime:...}` format with no token or an unknown
    /// letter; tokens are `yyyy yy MM dd HH mm ss`.
    InvalidDateFormat(String),
    MissingField {
        field: &'static str,
        photo: String,
    },
    InvalidName(String),
    InvalidOffset(String),
    /// Neither a `+/-HH:MM` offset nor an IANA zone name in the bundled database.
    UnknownTimeZone(String),
    /// The **From** zone's daylight-saving hour repeats, so this capture time happened twice
    /// and no offset is implied. An explicit `+/-HH:MM` offset is required.
    AmbiguousLocalTime {
        zone: String,
        time: String,
        first: String,
        second: String,
    },
    /// The **From** zone skips this capture time when the clocks go forward, so it never
    /// happened there. An explicit `+/-HH:MM` offset is required.
    NonexistentLocalTime {
        zone: String,
        time: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Part {
    Literal(String),
    Name,
    Original,
    Sequence(usize),
    /// Capture date and/or time in a format (`{date}`, `{time}`, `{datetime}` or a custom one).
    Stamp(StampFormat),
    Subsec,
    Model,
    Iso,
    Aperture,
    Shutter,
    Focal,
}

/// Placeholders: `{name}` current stem, `{original}` first recorded stem (falls back to
/// `{name}`), `{seq}` / `{seq:N}` zero-padded sequence, `{date}` YYYY-MM-DD, `{time}` HHMMSS,
/// `{datetime}` both, a custom `{date:dd-MM-yyyy}` / `{time:HH-mm-ss}` /
/// `{datetime:yyyyMMdd_HHmmss}` format,
/// `{subsec}`, `{model}`, `{iso}` (`400`), `{aperture}` (`2.8`), `{shutter}` (`1-250` below
/// one second, else seconds such as `2.5`) and `{focal}` (mm, `24`). Missing fields are
/// errors, never invented values.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NameTemplate {
    parts: Vec<Part>,
    shift: Option<TimeShift>,
    avoid_repeats: bool,
}

/// A rendered stem plus the parts of the current name that **Don't repeat parts already in
/// the name** removed before substituting `{name}`/`{original}`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RenderedName {
    pub stem: String,
    pub removed: Vec<String>,
}

/// Token lengths tried for a date/time already in a name, longest first: date+time
/// (19, 17, 15), date (10, 8), time (8, 6).
const STAMP_LENGTHS: [usize; 6] = [19, 17, 15, 10, 8, 6];

fn is_stamp_separator(byte: u8) -> bool {
    matches!(byte, b'_' | b'-' | b' ')
}

/// `YYYY-MM-DD`, `YYYY_MM_DD` or `YYYYMMDD` as days since the epoch.
fn stamp_date(token: &str) -> Option<i64> {
    let bytes = token.as_bytes();
    let digits: String = match bytes.len() {
        10 if bytes[4] == bytes[7] && matches!(bytes[4], b'-' | b'_') => {
            [&token[0..4], &token[5..7], &token[8..10]].concat()
        }
        8 => token.to_owned(),
        _ => return None,
    };
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let exif = format!(
        "{}:{}:{} 00:00:00",
        &digits[0..4],
        &digits[4..6],
        &digits[6..8]
    );
    capture_seconds(&exif).map(|seconds| seconds.div_euclid(86_400))
}

/// `HH-MM-SS`, `HH.MM.SS` or `HHMMSS` as seconds of the day.
fn stamp_time(token: &str) -> Option<i64> {
    let bytes = token.as_bytes();
    let digits: String = match bytes.len() {
        8 if bytes[2] == bytes[5] && matches!(bytes[2], b'-' | b'.') => {
            [&token[0..2], &token[3..5], &token[6..8]].concat()
        }
        6 => token.to_owned(),
        _ => return None,
    };
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let number = |range: std::ops::Range<usize>| digits[range].parse::<i64>().ok();
    let (hour, minute, second) = (number(0..2)?, number(2..4)?, number(4..6)?);
    (hour < 24 && minute < 60 && second < 60).then_some(hour * 3600 + minute * 60 + second)
}

/// Whether `token` is a date, time, or date+time naming this photo's own capture moment
/// (one of `times`, epoch seconds) within one second. Only kinds the template adds count.
fn stamp_matches(token: &str, date: bool, time: bool, times: &[i64]) -> bool {
    let near = |target: i64| times.iter().any(|time| (time - target).abs() <= 1);
    if date && time {
        for date_length in [10, 8] {
            if token.len() > date_length + 1
                && is_stamp_separator(token.as_bytes()[date_length])
                && let (Some(day), Some(second)) = (
                    stamp_date(&token[..date_length]),
                    stamp_time(&token[date_length + 1..]),
                )
                && near(day * 86_400 + second)
            {
                return true;
            }
        }
    }
    if date
        && let Some(day) = stamp_date(token)
        && times.iter().any(|time| {
            [-1, 0, 1]
                .iter()
                .any(|delta| (time + delta).div_euclid(86_400) == day)
        })
    {
        return true;
    }
    time && stamp_time(token).is_some_and(|second| {
        times.iter().any(|time| {
            let difference = (time.rem_euclid(86_400) - second).rem_euclid(86_400);
            difference <= 1 || difference >= 86_399
        })
    })
}

/// The metadata a template can read for one photo.
#[derive(Clone, Copy, Debug)]
pub struct NameFields<'a> {
    pub current_name: &'a str,
    pub original_name: Option<&'a str>,
    pub capture_time: Option<&'a str>,
    pub capture_subsec: Option<&'a str>,
    pub camera_model: Option<&'a str>,
    pub exposure: Exposure,
}

pub const PLACEHOLDERS: &str = "{name} {original} {seq} {seq:4} {date} {time} {datetime} {date:dd-MM-yyyy} {time:HH-mm-ss} {datetime:yyyyMMdd_HHmmss} {subsec} {model} {iso} {aperture} {shutter} {focal}";

/// Placeholder, meaning and an example value, for template help next to name fields.
pub const PLACEHOLDER_HELP: [(&str, &str, &str); 16] = [
    ("{name}", "Current file name, no extension", "DSC08971"),
    ("{original}", "First recorded name; else {name}", "DSC08971"),
    ("{seq}", "Sequence number across the job", "7"),
    ("{seq:4}", "Sequence padded to 1-9 digits", "0007"),
    ("{date}", "Capture date", "2026-02-26"),
    ("{time}", "Capture time HHMMSS", "145940"),
    ("{datetime}", "Capture date and time", "2026-02-26_145940"),
    (
        "{date:dd-MM-yyyy}",
        "Date in any order: yyyy yy MM dd",
        "26-02-2026",
    ),
    ("{time:HH-mm-ss}", "Time in any order: HH mm ss", "14-59-40"),
    (
        "{datetime:yyyyMMdd_HHmmss}",
        "Date and time, any tokens",
        "20260226_145940",
    ),
    ("{subsec}", "Sub-second digits of the capture time", "25"),
    ("{model}", "Camera model", "ILCE-7RM5"),
    ("{iso}", "ISO speed", "400"),
    ("{aperture}", "F-number", "2.8"),
    (
        "{shutter}",
        "Exposure: 1-N below 1 s, else seconds",
        "1-250",
    ),
    ("{focal}", "Focal length in mm", "24"),
];

fn stem(name: &str) -> &str {
    name.rfind('.')
        .filter(|index| *index > 0)
        .map_or(name, |index| &name[..index])
}

/// `"YYYY:MM:DD HH:MM:SS"` as calendar fields, or `None` when malformed.
fn capture_parts(value: &str) -> Option<Stamp> {
    Stamp::from_exif(value)
}

impl NameTemplate {
    pub fn parse(template: &str) -> Result<Self, NamingError> {
        let mut parts = Vec::new();
        let mut rest = template.trim();
        if rest.is_empty() {
            return Err(NamingError::Empty);
        }
        while let Some(open) = rest.find('{') {
            if open > 0 {
                parts.push(Part::Literal(rest[..open].to_owned()));
            }
            let close = rest[open..]
                .find('}')
                .ok_or(NamingError::UnclosedPlaceholder)?
                + open;
            let token = &rest[open + 1..close];
            parts.push(match token {
                "name" => Part::Name,
                "original" => Part::Original,
                "seq" => Part::Sequence(1),
                "date" => Part::Stamp(StampFormat::date()),
                "time" => Part::Stamp(StampFormat::time()),
                "datetime" => Part::Stamp(StampFormat::datetime()),
                "subsec" => Part::Subsec,
                "model" => Part::Model,
                "iso" => Part::Iso,
                "aperture" => Part::Aperture,
                "shutter" => Part::Shutter,
                "focal" => Part::Focal,
                _ => match token.split_once(':') {
                    Some(("seq", width)) => match width.parse() {
                        Ok(width @ 1..=9) => Part::Sequence(width),
                        _ => return Err(NamingError::UnknownPlaceholder(token.to_owned())),
                    },
                    Some(("date" | "time" | "datetime", format)) => {
                        Part::Stamp(StampFormat::parse(format)?)
                    }
                    _ => return Err(NamingError::UnknownPlaceholder(token.to_owned())),
                },
            });
            rest = &rest[close + 1..];
        }
        if rest.contains('}') {
            return Err(NamingError::UnknownPlaceholder("}".into()));
        }
        if !rest.is_empty() {
            parts.push(Part::Literal(rest.to_owned()));
        }
        Ok(Self {
            parts,
            shift: None,
            avoid_repeats: true,
        })
    }

    /// **Don't repeat parts already in the name**; on by default (design Section 10.4).
    pub fn with_repeat_guard(mut self, enabled: bool) -> Self {
        self.avoid_repeats = enabled;
        self
    }

    /// Applies the optional timezone conversion before date/time placeholders are formatted.
    pub fn with_time_shift(mut self, shift: Option<TimeShift>) -> Self {
        self.shift = shift;
        self
    }

    pub fn uses_sequence(&self) -> bool {
        self.parts
            .iter()
            .any(|part| matches!(part, Part::Sequence(_)))
    }

    /// True when a placeholder needs a capture field, so each photo's metadata must be read.
    /// `{name}`, `{original}`, `{seq}` and plain text need none (design PLF-06).
    pub fn reads_capture_fields(&self) -> bool {
        self.parts.iter().any(|part| {
            !matches!(
                part,
                Part::Literal(_) | Part::Name | Part::Original | Part::Sequence(_)
            )
        })
    }

    /// Renders the new stem; the caller appends the original extension and validates it.
    pub fn render(&self, fields: &NameFields<'_>, sequence: u64) -> Result<String, NamingError> {
        self.render_detailed(fields, sequence)
            .map(|rendered| rendered.stem)
    }

    /// Renders the new stem and reports what the repeated-name guard removed: an already
    /// applied name is kept, a template prefix/suffix already around `{name}` is not added
    /// again, and a leading/trailing token holding this photo's own capture date/time (within
    /// one second) is dropped when the template adds that date/time itself.
    pub fn render_detailed(
        &self,
        fields: &NameFields<'_>,
        sequence: u64,
    ) -> Result<RenderedName, NamingError> {
        let plain = self.render_parts(&self.parts, fields, sequence, None)?;
        let current = stem(fields.current_name);
        let mut names = self
            .parts
            .iter()
            .enumerate()
            .filter(|(_, part)| matches!(part, Part::Name | Part::Original));
        let (Some((index, part)), None) = (names.next(), names.next()) else {
            return Ok(RenderedName {
                stem: plain,
                removed: Vec::new(),
            });
        };
        if !self.avoid_repeats || plain == current {
            return Ok(RenderedName {
                stem: plain,
                removed: Vec::new(),
            });
        }
        let value = match part {
            Part::Original => stem(fields.original_name.unwrap_or(fields.current_name)),
            _ => current,
        };
        let mut middle = value;
        let mut removed = Vec::new();
        let prefix = self.render_parts(&self.parts[..index], fields, sequence, None)?;
        let suffix = self.render_parts(&self.parts[index + 1..], fields, sequence, None)?;
        if (!prefix.is_empty() || !suffix.is_empty())
            && middle.len() > prefix.len() + suffix.len()
            && middle.starts_with(&prefix)
            && middle.ends_with(&suffix)
        {
            middle = &middle[prefix.len()..middle.len() - suffix.len()];
            removed.extend([prefix, suffix].into_iter().filter(|part| !part.is_empty()));
        }
        let formats: Vec<&StampFormat> = self
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Stamp(format) => Some(format),
                _ => None,
            })
            .collect();
        let adds_date = formats.iter().any(|format| format.has_date());
        let adds_time = formats.iter().any(|format| format.has_time());
        if adds_date || adds_time {
            let times: Vec<i64> = [
                fields.capture_time.map(str::to_owned),
                self.shifted_capture_time(fields)?,
            ]
            .into_iter()
            .flatten()
            .filter_map(|value| capture_seconds(&value))
            .collect();
            // The template's own formats, rendered for this photo's capture within a second.
            let own: Vec<String> = formats
                .iter()
                .flat_map(|format| {
                    times.iter().flat_map(move |time| {
                        [-1, 0, 1].map(|delta| format.render(&Stamp::from_seconds(time + delta)))
                    })
                })
                .collect();
            let matches = |token: &str| stamp_matches(token, adds_date, adds_time, &times);
            // The longest of the template's own form and a common form is removed.
            let own_prefix = own
                .iter()
                .filter(|token| {
                    middle.len() > token.len() + 1
                        && middle.starts_with(token.as_str())
                        && is_stamp_separator(middle.as_bytes()[token.len()])
                })
                .map(String::len)
                .max();
            let common_prefix = STAMP_LENGTHS.into_iter().find(|length| {
                middle.len() > length + 1
                    && middle.is_char_boundary(*length)
                    && is_stamp_separator(middle.as_bytes()[*length])
                    && matches(&middle[..*length])
            });
            if let Some(length) = own_prefix.max(common_prefix) {
                removed.push(middle[..=length].to_owned());
                middle = &middle[length + 1..];
            }
            let own_suffix = own
                .iter()
                .filter(|token| {
                    middle.len() > token.len() + 1
                        && middle.ends_with(token.as_str())
                        && is_stamp_separator(middle.as_bytes()[middle.len() - token.len() - 1])
                })
                .map(String::len)
                .max();
            let common_suffix = STAMP_LENGTHS.into_iter().find(|length| {
                middle.len() > length + 1
                    && middle.is_char_boundary(middle.len() - length)
                    && is_stamp_separator(middle.as_bytes()[middle.len() - length - 1])
                    && matches(&middle[middle.len() - length..])
            });
            if let Some(length) = own_suffix.max(common_suffix) {
                removed.push(middle[middle.len() - length - 1..].to_owned());
                middle = &middle[..middle.len() - length - 1];
            }
        }
        if removed.is_empty() {
            return Ok(RenderedName {
                stem: plain,
                removed,
            });
        }
        let stem = self.render_parts(&self.parts, fields, sequence, Some(middle))?;
        Ok(RenderedName { stem, removed })
    }

    fn shifted_capture_time(&self, fields: &NameFields<'_>) -> Result<Option<String>, NamingError> {
        let (Some(shift), Some(time)) = (self.shift, fields.capture_time) else {
            return Ok(None);
        };
        shift.convert(time)
    }

    fn render_parts(
        &self,
        parts: &[Part],
        fields: &NameFields<'_>,
        sequence: u64,
        name_value: Option<&str>,
    ) -> Result<String, NamingError> {
        let missing = |field| NamingError::MissingField {
            field,
            photo: fields.current_name.to_owned(),
        };
        // Resolved inside the closure, so a template with no date or time never reports a
        // conversion problem it does not use.
        let capture = || {
            let shifted = self.shifted_capture_time(fields)?;
            let capture_time = match self.shift {
                Some(_) => shifted.as_deref(),
                None => fields.capture_time,
            };
            capture_time
                .and_then(capture_parts)
                .ok_or_else(|| missing("capture time"))
        };
        let mut output = String::new();
        for part in parts {
            match part {
                Part::Literal(text) => output.push_str(text),
                Part::Name => {
                    output.push_str(name_value.unwrap_or_else(|| stem(fields.current_name)))
                }
                Part::Original => {
                    output.push_str(name_value.unwrap_or_else(|| {
                        stem(fields.original_name.unwrap_or(fields.current_name))
                    }))
                }
                Part::Sequence(width) => output.push_str(&format!("{sequence:0width$}")),
                Part::Stamp(format) => output.push_str(&format.render(&capture()?)),
                Part::Subsec => output.push_str(
                    fields
                        .capture_subsec
                        .filter(|value| {
                            !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
                        })
                        .ok_or_else(|| missing("subseconds"))?,
                ),
                Part::Model => output.push_str(
                    fields
                        .camera_model
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .ok_or_else(|| missing("camera model"))?,
                ),
                Part::Iso => output.push_str(
                    &fields
                        .exposure
                        .iso
                        .ok_or_else(|| missing("ISO"))?
                        .to_string(),
                ),
                Part::Aperture => output.push_str(
                    &fields
                        .exposure
                        .aperture_text()
                        .ok_or_else(|| missing("aperture"))?,
                ),
                Part::Shutter => output.push_str(
                    &fields
                        .exposure
                        .shutter_text()
                        .ok_or_else(|| missing("shutter speed"))?
                        .replace('/', "-"),
                ),
                Part::Focal => output.push_str(
                    &fields
                        .exposure
                        .focal_length_text()
                        .ok_or_else(|| missing("focal length"))?,
                ),
            }
        }
        Ok(output)
    }
}

/// Portable filename check for Windows, macOS, and Linux destinations.
pub fn validate_file_name(name: &str) -> Result<(), NamingError> {
    let invalid = || NamingError::InvalidName(name.to_owned());
    if name.is_empty()
        || name.len() > 255
        || name == "."
        || name == ".."
        || name.ends_with([' ', '.'])
        || name.starts_with(' ')
        || name.to_ascii_lowercase().starts_with(".turbocull")
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
    {
        return Err(invalid());
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && matches!(base.as_bytes()[3], b'1'..=b'9'));
    if reserved { Err(invalid()) } else { Ok(()) }
}

/// File name for a copy of a folder's decisions saved in another folder, for example
/// `100MSDCF decisions 2026-09-30 141503Z.turbocull.db`. It never equals `.turbocull.db`,
/// so opening that other folder never mistakes the copy for its own database.
pub fn decisions_copy_name(folder_name: &str, unix_seconds: i64) -> String {
    let mut folder: String = folder_name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(100)
        .collect();
    folder = folder.trim_matches([' ', '.']).to_owned();
    if folder.is_empty() || validate_file_name(&folder).is_err() {
        folder = "folder".into();
    }
    let (year, month, day) = civil_from_days(unix_seconds.div_euclid(86_400));
    let seconds = unix_seconds.rem_euclid(86_400);
    format!(
        "{folder} decisions {year:04}-{month:02}-{day:02} {:02}{:02}{:02}Z.turbocull.db",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests;
