//! Custom capture date/time formats such as `{date:dd-MM-yyyy}` (design Section 10.4).

use super::{NamingError, civil_from_days};

/// One capture moment as calendar fields, in the (optionally converted) camera time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Stamp {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    minute: i64,
    second: i64,
}

impl Stamp {
    /// `"YYYY:MM:DD HH:MM:SS"`; `None` when malformed or the year is `0000`.
    pub(super) fn from_exif(value: &str) -> Option<Self> {
        let seconds = super::capture_seconds(value)?;
        (!value.starts_with("0000")).then(|| Self::from_seconds(seconds))
    }

    /// Seconds since the epoch, read as a calendar time without any zone.
    pub(super) fn from_seconds(seconds: i64) -> Self {
        let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
        let of_day = seconds.rem_euclid(86_400);
        Self {
            year,
            month,
            day,
            hour: of_day / 3600,
            minute: of_day / 60 % 60,
            second: of_day % 60,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Item {
    Year4,
    Year2,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Literal(String),
}

/// Tokens, longest first so `yyyy` wins over `yy`.
const TOKENS: [(&str, Item); 7] = [
    ("yyyy", Item::Year4),
    ("yy", Item::Year2),
    ("MM", Item::Month),
    ("dd", Item::Day),
    ("HH", Item::Hour),
    ("mm", Item::Minute),
    ("ss", Item::Second),
];

/// A parsed format: tokens `yyyy yy MM dd HH mm ss` with any other non-letter text between.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct StampFormat {
    items: Vec<Item>,
}

impl StampFormat {
    /// `{date}` as `yyyy-MM-dd`, `{time}` as `HHmmss`, `{datetime}` as both joined by `_`.
    pub(super) fn date() -> Self {
        Self::parse("yyyy-MM-dd").unwrap()
    }

    pub(super) fn time() -> Self {
        Self::parse("HHmmss").unwrap()
    }

    pub(super) fn datetime() -> Self {
        Self::parse("yyyy-MM-dd_HHmmss").unwrap()
    }

    /// Refuses a format without a token, and any letter that is not part of a token, so a
    /// typo such as `MMM` or `YYYY` is reported instead of written into every name.
    pub(super) fn parse(spec: &str) -> Result<Self, NamingError> {
        let invalid = || NamingError::InvalidDateFormat(spec.to_owned());
        let mut items = Vec::new();
        let mut rest = spec;
        while let Some(character) = rest.chars().next() {
            if let Some((token, item)) = TOKENS.iter().find(|(token, _)| rest.starts_with(token)) {
                items.push(item.clone());
                rest = &rest[token.len()..];
                continue;
            }
            if character.is_alphabetic() {
                return Err(invalid());
            }
            match items.last_mut() {
                Some(Item::Literal(text)) => text.push(character),
                _ => items.push(Item::Literal(character.to_string())),
            }
            rest = &rest[character.len_utf8()..];
        }
        if !items.iter().any(|item| !matches!(item, Item::Literal(_))) {
            return Err(invalid());
        }
        Ok(Self { items })
    }

    pub(super) fn has_date(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, Item::Year4 | Item::Year2 | Item::Month | Item::Day))
    }

    pub(super) fn has_time(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, Item::Hour | Item::Minute | Item::Second))
    }

    pub(super) fn render(&self, stamp: &Stamp) -> String {
        let mut output = String::new();
        for item in &self.items {
            match item {
                Item::Year4 => output.push_str(&format!("{:04}", stamp.year)),
                Item::Year2 => output.push_str(&format!("{:02}", stamp.year.rem_euclid(100))),
                Item::Month => output.push_str(&format!("{:02}", stamp.month)),
                Item::Day => output.push_str(&format!("{:02}", stamp.day)),
                Item::Hour => output.push_str(&format!("{:02}", stamp.hour)),
                Item::Minute => output.push_str(&format!("{:02}", stamp.minute)),
                Item::Second => output.push_str(&format!("{:02}", stamp.second)),
                Item::Literal(text) => output.push_str(text),
            }
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_render_each_token_and_refuse_unknown_letters() {
        let stamp = Stamp::from_exif("2026:02:26 14:59:40").unwrap();
        for (spec, expected) in [
            ("dd-MM-yyyy", "26-02-2026"),
            ("yyyy_MM_dd", "2026_02_26"),
            ("yyMMdd", "260226"),
            ("HH-mm-ss", "14-59-40"),
            ("HH.mm", "14.59"),
            ("yyyyMMdd_HHmmss", "20260226_145940"),
            ("dd MM yyyy", "26 02 2026"),
        ] {
            assert_eq!(StampFormat::parse(spec).unwrap().render(&stamp), expected);
        }
        assert_eq!(StampFormat::date().render(&stamp), "2026-02-26");
        assert_eq!(StampFormat::time().render(&stamp), "145940");
        assert_eq!(StampFormat::datetime().render(&stamp), "2026-02-26_145940");
        for bad in ["", "-", "YYYY", "MMM", "dd-mon", "hh"] {
            assert_eq!(
                StampFormat::parse(bad),
                Err(NamingError::InvalidDateFormat(bad.into())),
                "{bad}"
            );
        }
        let date = StampFormat::parse("dd-MM").unwrap();
        assert!(date.has_date() && !date.has_time());
        let time = StampFormat::parse("HHmm").unwrap();
        assert!(!time.has_date() && time.has_time());
        assert_eq!(Stamp::from_exif("0000:00:00 00:00:00"), None);
        assert_eq!(
            Stamp::from_seconds(crate::naming::capture_seconds("2026:02:26 14:59:40").unwrap()),
            stamp
        );
    }
}
