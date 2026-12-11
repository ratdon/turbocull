//! Convert-timezone support: fixed offsets and named IANA zones, zone search, and
//! EXIF local-time parsing.

use super::*;

/// Optional **Convert timezone** step: capture times recorded at `from` are named as local
/// time at `to`. Only generated names change; EXIF and stored capture evidence never do.
/// Each side is a fixed `+/-HH:MM` offset or a named IANA zone, and a named zone is resolved
/// **per photo**, so daylight saving is applied to that photo's own capture instant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TimeShift {
    from: TimeZone,
    to: TimeZone,
}

/// One side of a **Convert timezone** step. A fixed offset never observes daylight saving; a
/// named zone does, and its offset is read from the bundled IANA database.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TimeZone {
    /// Minutes east of UTC, as [`parse_utc_offset`] accepts.
    Fixed(i32),
    /// A named IANA zone, whose offset depends on the instant being converted.
    Named(Tz),
}

/// The IANA database version the bundled zone rules came from, so a generated name can be
/// traced to the rules that produced it.
pub const TIME_ZONE_DATABASE: &str = chrono_tz::IANA_TZDB_VERSION;

/// What the naming UI says a **Convert timezone** field accepts: a fixed offset or a named
/// zone. One sentence, so every dialog offering the option offers it the same way.
pub const NAME_TIMEZONE_HINT: &str = "UTC offset or IANA zone the camera clock used, as +HH:MM, -HH:MM or a zone name such as Europe/Berlin";

/// Offsets around a local time, sampled every six hours across the ±36 hours a `+/-14:00`
/// offset can reach. See [`TimeZone::local_offset_candidates`] for why this is exhaustive.
pub(super) const OFFSET_SAMPLE_HOURS: [i64; 13] =
    [-36, -30, -24, -18, -12, -6, 0, 6, 12, 18, 24, 30, 36];

/// What made a local capture time impossible to convert.
pub(super) enum LocalTime {
    /// The hour repeats when the clocks go back; both candidate offsets, as labels.
    Ambiguous(String, String),
    /// The hour never happened because the clocks went forward.
    Nonexistent,
}

impl TimeZone {
    /// A `+/-HH:MM` offset first, then a named IANA zone (matched case-insensitively). A
    /// picker row such as `Europe/Berlin (UTC+01:00)` is accepted too: the zone name decides,
    /// so daylight saving is still applied per photo. A shown offset that the zone never keeps
    /// is refused rather than ignored, because the two values conflict.
    pub fn parse(value: &str) -> Result<Self, NamingError> {
        let unknown = || NamingError::UnknownTimeZone(value.to_owned());
        let (name, shown) = split_zone_label(value);
        if shown.is_none()
            && let Ok(minutes) = parse_utc_offset(name)
        {
            return Ok(Self::Fixed(minutes));
        }
        let zone = chrono_tz::TZ_VARIANTS
            .iter()
            .copied()
            .find(|zone| zone.name().eq_ignore_ascii_case(name))
            .or_else(|| name.parse::<Tz>().ok())
            .ok_or_else(unknown)?;
        if let Some(shown) = shown {
            let minutes = parse_utc_offset(shown).map_err(|_| unknown())?;
            if !zone_keeps_offset(zone, minutes) {
                return Err(unknown());
            }
        }
        Ok(Self::Named(zone))
    }

    /// What this zone is called back: the canonical zone name, or the offset as `+HH:MM`.
    pub fn label(self) -> String {
        match self {
            Self::Fixed(minutes) => format_offset(i64::from(minutes)),
            Self::Named(zone) => zone.name().to_owned(),
        }
    }

    /// Seconds east of UTC that this zone kept for the **local** time `local`. A fixed offset
    /// answers for every local time. A named zone answers `Err` for the daylight-saving hour
    /// that repeats and for the hour the clocks skip, because neither one offset is implied.
    pub(super) fn offset_at_local(self, local: NaiveDateTime) -> Result<i32, LocalTime> {
        let Some(zone) = self.zone() else {
            return Ok(self.offset_seconds());
        };
        if GapInfo::new(&local, &zone).is_some() {
            return Err(LocalTime::Nonexistent);
        }
        let mut valid: Vec<i32> = Vec::new();
        for candidate in self.local_offset_candidates(zone, local) {
            let instant = local - Duration::seconds(i64::from(candidate));
            let keeps = zone
                .offset_from_utc_datetime(&instant)
                .fix()
                .local_minus_utc();
            if keeps == candidate && !valid.contains(&candidate) {
                valid.push(candidate);
            }
        }
        match *valid.as_slice() {
            [only] => Ok(only),
            [] => Err(LocalTime::Nonexistent),
            [first, second, ..] => Err(LocalTime::Ambiguous(
                format_offset(i64::from(first) / 60),
                format_offset(i64::from(second) / 60),
            )),
        }
    }

    /// Every offset a local time near `local` could be in. The bundled database does not
    /// expose its timespan list, so the candidates are the offsets in force around `local`,
    /// sampled every six hours across the ±36 hours a ±14:00 offset can reach; each one is
    /// then checked exactly by [`TimeZone::offset_at_local`]. No offset in the database is in
    /// force for less than a month, so this set cannot miss one.
    pub(super) fn local_offset_candidates(self, zone: Tz, local: NaiveDateTime) -> Vec<i32> {
        let mut candidates = Vec::with_capacity(OFFSET_SAMPLE_HOURS.len());
        for hours in OFFSET_SAMPLE_HOURS {
            let instant = local + Duration::hours(hours);
            let offset = zone
                .offset_from_utc_datetime(&instant)
                .fix()
                .local_minus_utc();
            if !candidates.contains(&offset) {
                candidates.push(offset);
            }
        }
        candidates
    }

    /// Seconds east of UTC that this zone kept at the **UTC** instant `utc`, which is always
    /// unambiguous: a real instant maps to exactly one offset.
    pub(super) fn offset_at_utc(self, utc: NaiveDateTime) -> i32 {
        self.zone().map_or_else(
            || self.offset_seconds(),
            |zone| zone.offset_from_utc_datetime(&utc).fix().local_minus_utc(),
        )
    }

    pub(super) fn zone(self) -> Option<Tz> {
        match self {
            Self::Fixed(_) => None,
            Self::Named(zone) => Some(zone),
        }
    }

    pub(super) fn offset_seconds(self) -> i32 {
        match self {
            Self::Fixed(minutes) => minutes * 60,
            Self::Named(_) => 0,
        }
    }
}

impl TimeShift {
    pub fn parse(from: &str, to: &str) -> Result<Self, NamingError> {
        Ok(Self {
            from: TimeZone::parse(from)?,
            to: TimeZone::parse(to)?,
        })
    }

    pub fn from_zone(self) -> TimeZone {
        self.from
    }

    pub fn to_zone(self) -> TimeZone {
        self.to
    }

    /// The capture time as it reads in the **To** zone, or `Ok(None)` when there is no shift,
    /// no capture time, or a value this cannot represent. `Err` is reserved for a local time
    /// that cannot be converted at all, so the caller reports that instead of naming the photo
    /// from a guess.
    pub(super) fn convert(&self, capture_time: &str) -> Result<Option<String>, NamingError> {
        let malformed = Ok(None);
        let Some(local) = exif_local_time(capture_time) else {
            return malformed;
        };
        let offset = match self.from.offset_at_local(local) {
            Ok(offset) => Duration::seconds(i64::from(offset)),
            Err(LocalTime::Ambiguous(first, second)) => {
                return Err(NamingError::AmbiguousLocalTime {
                    zone: self.from.label(),
                    time: capture_time.to_owned(),
                    first,
                    second,
                });
            }
            Err(LocalTime::Nonexistent) => {
                return Err(NamingError::NonexistentLocalTime {
                    zone: self.from.label(),
                    time: capture_time.to_owned(),
                });
            }
        };
        let converted =
            (local - offset) + Duration::seconds(i64::from(self.to.offset_at_utc(local - offset)));
        Ok((1..=9999)
            .contains(&converted.year())
            .then(|| converted.format("%Y:%m:%d %H:%M:%S").to_string()))
    }
}

/// Every IANA zone name this build knows, sorted once and deduplicated.
pub fn time_zone_names() -> &'static [&'static str] {
    static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names: Vec<&'static str> = chrono_tz::TZ_VARIANTS
            .iter()
            .map(|zone| zone.name())
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    })
}

/// Region of a zone name: its first path component (`Europe` for `Europe/Berlin`), or `Other`
/// for names without one, such as `UTC` or `EST5EDT`.
pub fn zone_region(name: &str) -> &str {
    name.split_once('/').map_or("Other", |(region, _)| region)
}

/// Every zone name grouped by [`zone_region`], regions sorted with `Other` last, names sorted
/// within each region. Every name of [`time_zone_names`] appears exactly once.
pub fn time_zones_by_region() -> &'static [(&'static str, Vec<&'static str>)] {
    static REGIONS: OnceLock<Vec<(&'static str, Vec<&'static str>)>> = OnceLock::new();
    REGIONS.get_or_init(|| {
        let mut regions: Vec<(&'static str, Vec<&'static str>)> = Vec::new();
        for name in time_zone_names() {
            let region = zone_region(name);
            match regions.iter_mut().find(|(listed, _)| *listed == region) {
                Some((_, names)) => names.push(name),
                None => regions.push((region, vec![name])),
            }
        }
        regions.sort_by_key(|(region, _)| (*region == "Other", *region));
        regions
    })
}

/// Every zone name containing all whitespace-separated terms of `query`, case-insensitively,
/// so `new yo` finds `America/New_York`. An empty query matches every name. Bounded by the
/// bundled database (a few hundred names).
pub fn search_time_zones(query: &str) -> Vec<&'static str> {
    static FOLDED: OnceLock<Vec<String>> = OnceLock::new();
    let folded = FOLDED.get_or_init(|| {
        time_zone_names()
            .iter()
            .map(|name| name.to_ascii_lowercase())
            .collect()
    });
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|term| term.to_lowercase())
        .collect();
    time_zone_names()
        .iter()
        .zip(folded)
        .filter(|(_, name)| terms.iter().all(|term| name.contains(term.as_str())))
        .map(|(name, _)| *name)
        .collect()
}

/// The offset a named zone keeps at the UTC instant `utc_seconds` (seconds since the Unix
/// epoch), as `UTC+HH:MM`; `None` for an unknown name or an instant chrono cannot hold. The
/// picker shows it beside each zone name. Daylight saving is still applied per photo.
pub fn zone_offset_label(name: &str, utc_seconds: i64) -> Option<String> {
    let zone = match TimeZone::parse(name).ok()? {
        TimeZone::Named(zone) => TimeZone::Named(zone),
        TimeZone::Fixed(_) => return None,
    };
    let utc = chrono::DateTime::from_timestamp(utc_seconds, 0)?.naive_utc();
    let minutes = i64::from(zone.offset_at_utc(utc)) / 60;
    Some(format!("UTC{}", format_offset(minutes)))
}

/// The zone name of a picker row such as `Europe/Berlin (UTC+01:00)` and the offset shown with
/// it (`+01:00`); a value without that suffix comes back whole and trimmed, with `None`.
pub fn split_zone_label(value: &str) -> (&str, Option<&str>) {
    let trimmed = value.trim();
    trimmed
        .strip_suffix(')')
        .and_then(|rest| rest.rsplit_once(" (UTC"))
        .map_or((trimmed, None), |(name, offset)| {
            (name.trim_end(), Some(offset.trim()))
        })
}

/// Whether `zone` keeps `minutes` east of UTC at some instant from 1970 to 2100, sampled every
/// 15 days. Offsets stay in force for months, so a sample cannot step over one. Bounded: about
/// 3,200 lookups, and only for a value that carries a shown offset.
fn zone_keeps_offset(zone: Tz, minutes: i32) -> bool {
    const STEP_DAYS: i64 = 15;
    const SAMPLES: i64 = 131 * 365 / STEP_DAYS;
    let start = NaiveDate::from_ymd_opt(1970, 1, 1)
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .expect("1970-01-01 is a valid date");
    (0..=SAMPLES).any(|step| {
        let instant = start + Duration::days(step * STEP_DAYS);
        zone.offset_from_utc_datetime(&instant)
            .fix()
            .local_minus_utc()
            == minutes * 60
    })
}

/// Whole and part-hour UTC offsets in use somewhere, for picking a fixed offset.
pub const COMMON_UTC_OFFSETS: [&str; 38] = [
    "-12:00", "-11:00", "-10:00", "-09:30", "-09:00", "-08:00", "-07:00", "-06:00", "-05:00",
    "-04:00", "-03:30", "-03:00", "-02:00", "-01:00", "+00:00", "+01:00", "+02:00", "+03:00",
    "+03:30", "+04:00", "+04:30", "+05:00", "+05:30", "+05:45", "+06:00", "+06:30", "+07:00",
    "+08:00", "+08:45", "+09:00", "+09:30", "+10:00", "+10:30", "+11:00", "+12:00", "+12:45",
    "+13:00", "+14:00",
];
/// The **From** zone to prefill from a photo's EXIF `OffsetTimeOriginal`: `Some` only for an
/// unambiguous plain `+/-HH:MM` offset. An absent value, a zone name, or an abbreviation is
/// never turned into a zone, because a guess would silently mis-date every generated name
/// (implementation-plan Phase 6 item 10).
pub fn exif_offset_timezone(value: Option<&str>) -> Option<TimeZone> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .and_then(|value| parse_utc_offset(value).ok())
        .map(TimeZone::Fixed)
}

/// `+HH:MM` or `-HH:MM` between -14:00 and +14:00, in minutes east of UTC.
pub fn parse_utc_offset(value: &str) -> Result<i32, NamingError> {
    let invalid = || NamingError::InvalidOffset(value.to_owned());
    let bytes = value.trim().as_bytes();
    if bytes.len() != 6 || bytes[3] != b':' {
        return Err(invalid());
    }
    let sign = match bytes[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return Err(invalid()),
    };
    let number = |range: std::ops::Range<usize>| {
        bytes[range].iter().try_fold(0_i32, |value, byte| {
            byte.is_ascii_digit()
                .then(|| value * 10 + i32::from(byte - b'0'))
        })
    };
    let (hours, minutes) = (
        number(1..3).ok_or_else(invalid)?,
        number(4..6).ok_or_else(invalid)?,
    );
    if hours > 14 || minutes > 59 || (hours == 14 && minutes != 0) {
        return Err(invalid());
    }
    Ok(sign * (hours * 60 + minutes))
}

pub(super) fn format_offset(minutes: i64) -> String {
    let sign = if minutes < 0 { '-' } else { '+' };
    let minutes = minutes.unsigned_abs();
    format!("{sign}{:02}:{:02}", minutes / 60, minutes % 60)
}

/// Days since 1970-01-01 turned back into a proleptic Gregorian date. The forward direction
/// lives in chrono now, where the timezone rules read the same calendar.
pub(super) fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// An EXIF `"YYYY:MM:DD HH:MM:SS"` value as the local time it reads in the camera's zone;
/// `None` for anything malformed, including an impossible date or an hour above 23. Trailing
/// text (subseconds) is ignored, as it is in the EXIF the camera wrote.
pub(super) fn exif_local_time(value: &str) -> Option<NaiveDateTime> {
    let bytes = value.as_bytes();
    if bytes.len() < 19 || bytes[4] != b':' || bytes[7] != b':' || bytes[10] != b' ' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<u32> {
        bytes[range.clone()]
            .iter()
            .all(u8::is_ascii_digit)
            .then(|| value[range].parse().ok())?
    };
    NaiveDate::from_ymd_opt(
        i32::try_from(number(0..4)?).ok()?,
        number(5..7)?,
        number(8..10)?,
    )?
    .and_hms_opt(number(11..13)?, number(14..16)?, number(17..19)?)
}

/// Seconds since the Unix epoch for a valid EXIF `"YYYY:MM:DD HH:MM:SS"` value.
pub(crate) fn capture_seconds(value: &str) -> Option<i64> {
    exif_local_time(value).map(|local| local.and_utc().timestamp())
}
