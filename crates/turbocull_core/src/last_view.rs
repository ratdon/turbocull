//! The last used filter and sort order (owner decision 2026-10-26, new_bugs item 5): always
//! remembered across folders and restarts, with no setting. Local convenience state in its
//! own JSON document, never part of the settings or a photo folder. Group presentation
//! (`PhotoView::stacks`) is not part of it.

use serde_json::{Map, Value, json};

use crate::review::{
    FilterCombine, PhotoFilter, PhotoOrder, PhotoView, RatingRange, SortDirection, SortField,
    TagFilter,
};

pub const LAST_VIEW_VERSION: u64 = 1;
pub const MAX_LAST_VIEW_BYTES: usize = 4 * 1024;

#[derive(Debug)]
pub enum LastViewError {
    TooLarge,
    Json(serde_json::Error),
    UnsupportedVersion,
    Malformed(&'static str),
}

/// The remembered part of a [`PhotoView`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LastView {
    pub filter: PhotoFilter,
    pub order: PhotoOrder,
}

impl LastView {
    pub fn of(view: &PhotoView) -> Self {
        Self {
            filter: view.filter,
            order: view.order,
        }
    }

    /// `view` with this filter and order; its group presentation is unchanged.
    pub fn apply_to(self, view: PhotoView) -> PhotoView {
        PhotoView {
            filter: self.filter,
            order: self.order,
            ..view
        }
    }

    /// Reads a document written by [`Self::to_json`]. Anything unexpected refuses the whole
    /// document, so a damaged file never gives a half-applied view.
    pub fn from_json(input: &[u8]) -> Result<Self, LastViewError> {
        if input.len() > MAX_LAST_VIEW_BYTES {
            return Err(LastViewError::TooLarge);
        }
        let value: Value = serde_json::from_slice(input).map_err(LastViewError::Json)?;
        let object = value
            .as_object()
            .ok_or(LastViewError::Malformed("document"))?;
        if object.get("version").and_then(Value::as_u64) != Some(LAST_VIEW_VERSION) {
            return Err(LastViewError::UnsupportedVersion);
        }
        let tag = match text(object, "keep")? {
            "all" => TagFilter::All,
            "kept" => TagFilter::Tagged,
            "not_kept" => TagFilter::Untagged,
            _ => return Err(LastViewError::Malformed("keep")),
        };
        let rating = match object.get("stars") {
            Some(Value::Null) => None,
            Some(Value::Object(range)) => {
                let bound = |name| {
                    range
                        .get(name)
                        .and_then(Value::as_u64)
                        .and_then(|value| u8::try_from(value).ok())
                        .ok_or(LastViewError::Malformed("stars"))
                };
                Some(
                    RatingRange::new(bound("min")?, bound("max")?)
                        .map_err(|_| LastViewError::Malformed("stars"))?,
                )
            }
            _ => return Err(LastViewError::Malformed("stars")),
        };
        let combine = match text(object, "combine")? {
            "and" => FilterCombine::And,
            "or" => FilterCombine::Or,
            _ => return Err(LastViewError::Malformed("combine")),
        };
        let field = match text(object, "sort")? {
            "filename" => SortField::Filename,
            "capture_time" => SortField::CaptureTime,
            "camera_model" => SortField::CameraModel,
            "iso" => SortField::Iso,
            "aperture" => SortField::Aperture,
            "shutter_speed" => SortField::ShutterSpeed,
            "focal_length" => SortField::FocalLength,
            _ => return Err(LastViewError::Malformed("sort")),
        };
        let direction = match text(object, "direction")? {
            "ascending" => SortDirection::Ascending,
            "descending" => SortDirection::Descending,
            _ => return Err(LastViewError::Malformed("direction")),
        };
        Ok(Self {
            filter: PhotoFilter {
                tag,
                rating,
                combine,
            },
            order: PhotoOrder { field, direction },
        })
    }

    pub fn to_json(&self) -> Vec<u8> {
        let keep = match self.filter.tag {
            TagFilter::All => "all",
            TagFilter::Tagged => "kept",
            TagFilter::Untagged => "not_kept",
        };
        let stars = self.filter.rating.map_or(
            Value::Null,
            |range| json!({ "min": range.min(), "max": range.max() }),
        );
        let combine = match self.filter.combine {
            FilterCombine::And => "and",
            FilterCombine::Or => "or",
        };
        let sort = match self.order.field {
            SortField::Filename => "filename",
            SortField::CaptureTime => "capture_time",
            SortField::CameraModel => "camera_model",
            SortField::Iso => "iso",
            SortField::Aperture => "aperture",
            SortField::ShutterSpeed => "shutter_speed",
            SortField::FocalLength => "focal_length",
        };
        let direction = match self.order.direction {
            SortDirection::Ascending => "ascending",
            SortDirection::Descending => "descending",
        };
        let value = json!({
            "version": LAST_VIEW_VERSION,
            "keep": keep,
            "stars": stars,
            "combine": combine,
            "sort": sort,
            "direction": direction,
        });
        serde_json::to_vec_pretty(&value).unwrap_or_default()
    }
}

fn text<'a>(object: &'a Map<String, Value>, name: &'static str) -> Result<&'a str, LastViewError> {
    object
        .get(name)
        .and_then(Value::as_str)
        .ok_or(LastViewError::Malformed(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_filter_and_sort_value_round_trips() {
        let fields = [
            SortField::Filename,
            SortField::CaptureTime,
            SortField::CameraModel,
            SortField::Iso,
            SortField::Aperture,
            SortField::ShutterSpeed,
            SortField::FocalLength,
        ];
        let tags = [TagFilter::All, TagFilter::Tagged, TagFilter::Untagged];
        let ratings = [
            None,
            Some(RatingRange::exactly(0).unwrap()),
            Some(RatingRange::new(3, 5).unwrap()),
        ];
        for (index, field) in fields.into_iter().enumerate() {
            let view = LastView {
                filter: PhotoFilter {
                    tag: tags[index % tags.len()],
                    rating: ratings[index % ratings.len()],
                    combine: if index % 2 == 0 {
                        FilterCombine::And
                    } else {
                        FilterCombine::Or
                    },
                },
                order: PhotoOrder {
                    field,
                    direction: if index % 2 == 0 {
                        SortDirection::Descending
                    } else {
                        SortDirection::Ascending
                    },
                },
            };
            assert_eq!(LastView::from_json(&view.to_json()).unwrap(), view);
        }
    }

    #[test]
    fn apply_keeps_group_presentation() {
        let remembered = LastView {
            filter: PhotoFilter {
                tag: TagFilter::Tagged,
                ..PhotoFilter::default()
            },
            order: PhotoOrder {
                field: SortField::Iso,
                direction: SortDirection::Descending,
            },
        };
        let current = PhotoView {
            stacks: true,
            ..PhotoView::default()
        };
        let applied = remembered.apply_to(current);
        assert!(applied.stacks);
        assert_eq!(LastView::of(&applied), remembered);
    }

    #[test]
    fn damaged_documents_are_refused_whole() {
        let good = LastView::default().to_json();
        assert!(LastView::from_json(&good).is_ok());
        let cases: [(&[u8], &str); 7] = [
            (br#"{"version":2}"#, "version"),
            (
                br#"{"version":1,"keep":"maybe","stars":null,"combine":"and","sort":"iso","direction":"ascending"}"#,
                "keep",
            ),
            (
                br#"{"version":1,"keep":"all","stars":{"min":4,"max":2},"combine":"and","sort":"iso","direction":"ascending"}"#,
                "stars",
            ),
            (
                br#"{"version":1,"keep":"all","stars":{"min":0,"max":6},"combine":"and","sort":"iso","direction":"ascending"}"#,
                "stars",
            ),
            (
                br#"{"version":1,"keep":"all","combine":"and","sort":"iso","direction":"ascending"}"#,
                "stars",
            ),
            (
                br#"{"version":1,"keep":"all","stars":null,"combine":"and","sort":"size","direction":"ascending"}"#,
                "sort",
            ),
            (
                br#"{"version":1,"keep":"all","stars":null,"combine":"and","sort":"iso"}"#,
                "direction",
            ),
        ];
        for (document, expected) in cases {
            match (LastView::from_json(document), expected) {
                (Err(LastViewError::UnsupportedVersion), "version") => {}
                (Err(LastViewError::Malformed(name)), expected) => assert_eq!(name, expected),
                (other, _) => panic!("{expected}: {other:?}"),
            }
        }
        assert!(matches!(
            LastView::from_json(&vec![b' '; MAX_LAST_VIEW_BYTES + 1]),
            Err(LastViewError::TooLarge)
        ));
        assert!(matches!(
            LastView::from_json(b"not json"),
            Err(LastViewError::Json(_))
        ));
    }
}
