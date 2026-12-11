//! Headless policy for preview-to-JPEG conversion: output geometry, leaf-folder and output
//! naming through the shared template engine, and collision handling across every resolved
//! folder. Inputs arrive in a frozen order; platform adapters read, encode and publish.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::discovery::Exposure;
use crate::naming::{NameFields, NameTemplate, NamingError, validate_file_name};
use crate::transfer::{CollisionPolicy, fold_name};

pub const DEFAULT_MAX_EDGE: u32 = 2048;
pub const MIN_MAX_EDGE: u32 = 64;
/// The JPEG format's largest edge: conversion has no lower fixed cap (design EXP-35).
pub const MAX_MAX_EDGE: u32 = 65_535;
pub const DEFAULT_QUALITY: u8 = 90;
pub const DEFAULT_LEAF_TEMPLATE: &str = "{date}";
pub const DEFAULT_NAME_TEMPLATE: &str = "{name}";
/// Conversion workers (each holds at most one preview, decoded image and output in flight).
/// The default is the idle cores (design ARC-14); this bound matches the Settings range.
pub const MAX_CONVERSION_WORKERS: usize = 64;
/// Prefix of job-owned staged outputs; user file names may not start with `.turbocull`.
pub const STAGED_PREFIX: &str = ".turbocull-export-";
const MAX_KEEP_BOTH_SUFFIX: usize = 999;
/// Leaf folder for a photo whose metadata cannot fill the leaf template (owner decision
/// 2026-10-14): it is still converted, under its source name, and the reason is reported.
pub const FALLBACK_LEAF: &str = "unknown-date";

/// Output size for an oriented preview: `scale = min(1, max_edge / longest)`, rounded to
/// positive pixels that never exceed `max_edge` or either source dimension.
pub fn fit_within(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let longest = width.max(height);
    if longest <= max_edge || longest == 0 {
        return (width, height);
    }
    let scale = |side: u32| {
        let scaled =
            (u64::from(side) * u64::from(max_edge) + u64::from(longest) / 2) / u64::from(longest);
        (scaled as u32).clamp(1, side.min(max_edge))
    };
    (scale(width), scale(height))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportSettings {
    pub size: OutputSize,
    pub quality: u8,
}

/// Conversion size options (design Section 16.2). Width and height refer to the oriented
/// preview; every option keeps the aspect ratio, never crops and never enlarges. Outputs are
/// additionally bounded by the JPEG format's [`MAX_MAX_EDGE`] longest edge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputSize {
    LongestEdge(u32),
    Width(u32),
    Height(u32),
    /// 1-100 percent of the oriented preview size.
    Percent(u32),
    KeepPreview,
    /// Keep the full embedded preview or source image size and apply JPEG quality.
    FullResolution,
}

impl OutputSize {
    pub fn is_valid(self) -> bool {
        match self {
            Self::LongestEdge(pixels) | Self::Width(pixels) | Self::Height(pixels) => {
                (MIN_MAX_EDGE..=MAX_MAX_EDGE).contains(&pixels)
            }
            Self::Percent(percent) => (1..=100).contains(&percent),
            Self::KeepPreview | Self::FullResolution => true,
        }
    }

    /// Output dimensions for an oriented `width` x `height` preview.
    pub fn target(self, width: u32, height: u32) -> (u32, u32) {
        let (width, height) = match self {
            Self::LongestEdge(pixels) => fit_within(width, height, pixels),
            Self::Width(pixels) => scale_by(width, height, pixels, width),
            Self::Height(pixels) => scale_by(width, height, pixels, height),
            Self::Percent(percent) => scale_by(width, height, percent, 100),
            Self::KeepPreview | Self::FullResolution => (width, height),
        };
        fit_within(width, height, MAX_MAX_EDGE)
    }
}

/// Scales both sides by `numerator / denominator` when that shrinks the image.
fn scale_by(width: u32, height: u32, numerator: u32, denominator: u32) -> (u32, u32) {
    if numerator >= denominator || denominator == 0 {
        return (width, height);
    }
    let scale = |side: u32| {
        let scaled = (u64::from(side) * u64::from(numerator) + u64::from(denominator) / 2)
            / u64::from(denominator);
        (scaled as u32).clamp(1, side.max(1))
    };
    (scale(width), scale(height))
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            size: OutputSize::LongestEdge(DEFAULT_MAX_EDGE),
            quality: DEFAULT_QUALITY,
        }
    }
}

impl ExportSettings {
    pub fn validate(&self) -> Result<(), ExportError> {
        if self.size.is_valid() && (1..=100).contains(&self.quality) {
            Ok(())
        } else {
            Err(ExportError::InvalidSettings)
        }
    }
}

/// One supported photo of the frozen input snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportPhoto {
    pub relative_path: String,
    pub original_filename: Option<String>,
    pub capture_time: Option<String>,
    pub capture_subsec: Option<String>,
    pub camera_model: Option<String>,
    pub exposure: Exposure,
}

impl ExportPhoto {
    pub fn fields(&self) -> NameFields<'_> {
        NameFields {
            current_name: &self.relative_path,
            original_name: self.original_filename.as_deref(),
            capture_time: self.capture_time.as_deref(),
            capture_subsec: self.capture_subsec.as_deref(),
            camera_model: self.camera_model.as_deref(),
            exposure: self.exposure,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExportItem {
    /// Index into the frozen input snapshot.
    pub input: usize,
    pub leaf: String,
    pub output_name: String,
    /// Replace: an existing file of this name in the leaf is overwritten after the new output
    /// is complete (never a file planned earlier in the same job).
    pub replaces: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExportPlan {
    pub items: Vec<ExportItem>,
    /// Inputs left out by the Skip collision policy.
    pub skipped: Vec<usize>,
    /// Inputs whose metadata could not fill the name template; they keep their source stem.
    pub fallback: Vec<usize>,
}

/// Resolved leaf folder per input, and the inputs that went to [`FALLBACK_LEAF`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Leaves {
    pub names: Vec<String>,
    pub fallback: Vec<usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ExportError {
    Empty,
    InvalidSettings,
    Naming(NamingError),
    /// `leaf/name` outputs that already exist or repeat within the batch.
    Collision(Vec<String>),
}

/// Resolved leaf folder for each input, spelled as first seen for case-insensitive media. A
/// photo whose metadata lacks a field the template needs goes to [`FALLBACK_LEAF`]; any
/// other template problem refuses the whole job.
pub fn resolve_leaves(
    photos: &[ExportPhoto],
    leaf: Option<&NameTemplate>,
    sequence_start: u64,
) -> Result<Leaves, ExportError> {
    if photos.is_empty() {
        return Err(ExportError::Empty);
    }
    let Some(leaf) = leaf else {
        return Ok(Leaves {
            names: vec![String::new(); photos.len()],
            fallback: Vec::new(),
        });
    };
    let mut spelling: HashMap<String, String> = HashMap::new();
    let mut leaves = Leaves::default();
    for (index, photo) in photos.iter().enumerate() {
        let name = match leaf.render(&photo.fields(), sequence_start.saturating_add(index as u64)) {
            Err(NamingError::MissingField { .. }) => {
                leaves.fallback.push(index);
                FALLBACK_LEAF.to_owned()
            }
            result => result.map_err(ExportError::Naming)?,
        };
        validate_file_name(&name).map_err(ExportError::Naming)?;
        let name = spelling
            .entry(fold_name(&name))
            .or_insert_with(|| name.clone())
            .clone();
        leaves.names.push(name);
    }
    Ok(leaves)
}

/// Distinct leaves in deterministic (sorted) order, the order in which they are locked.
pub fn distinct_leaves(leaves: &[String]) -> Vec<String> {
    leaves
        .iter()
        .map(|leaf| (fold_name(leaf), leaf))
        .collect::<BTreeMap<_, _>>()
        .into_values()
        .cloned()
        .collect()
}

/// Plans every output name. `occupied` maps a folded leaf to the folded names already in it.
/// Sequence numbers follow the frozen input order across all folders; skipped inputs keep
/// their number so outputs do not shift. A photo whose metadata lacks a field of the name
/// template keeps its source stem. `Stop` and `Ask` report every collision; `Skip`,
/// `KeepBoth` (`-1`, `-2` ...) and `Replace` resolve them for the whole job. `Replace` never
/// overwrites an output planned earlier in the same job; that one gets a `-n` suffix.
pub fn plan_export(
    photos: &[ExportPhoto],
    leaves: &[String],
    naming: &NameTemplate,
    sequence_start: u64,
    policy: CollisionPolicy,
    occupied: &HashMap<String, HashSet<String>>,
) -> Result<ExportPlan, ExportError> {
    if photos.is_empty() || photos.len() != leaves.len() {
        return Err(ExportError::Empty);
    }
    let mut claimed: HashSet<(String, String)> = HashSet::new();
    let mut plan = ExportPlan::default();
    let mut collisions = Vec::new();
    for (index, (photo, leaf)) in photos.iter().zip(leaves).enumerate() {
        let stem = match naming.render(&photo.fields(), sequence_start.saturating_add(index as u64))
        {
            Err(NamingError::MissingField { .. }) => {
                plan.fallback.push(index);
                source_stem(&photo.relative_path).to_owned()
            }
            result => result.map_err(ExportError::Naming)?,
        };
        let folded_leaf = fold_name(leaf);
        let on_disk = |name: &str| {
            occupied
                .get(&folded_leaf)
                .is_some_and(|names| names.contains(&fold_name(name)))
        };
        let planned = |name: &str| claimed.contains(&(folded_leaf.clone(), fold_name(name)));
        let mut names = vec![format!("{stem}.jpg")];
        if matches!(policy, CollisionPolicy::KeepBoth | CollisionPolicy::Replace) {
            names.extend((1..=MAX_KEEP_BOTH_SUFFIX).map(|n| format!("{stem}-{n}.jpg")));
        }
        let free = if policy == CollisionPolicy::Replace {
            names.iter().find(|name| !planned(name))
        } else {
            names.iter().find(|name| !planned(name) && !on_disk(name))
        };
        match free {
            Some(name) => {
                validate_file_name(name).map_err(ExportError::Naming)?;
                let replaces = on_disk(name);
                claimed.insert((folded_leaf.clone(), fold_name(name)));
                plan.items.push(ExportItem {
                    input: index,
                    leaf: leaf.clone(),
                    output_name: name.clone(),
                    replaces,
                });
            }
            None if policy == CollisionPolicy::Skip => plan.skipped.push(index),
            None => collisions.push(output_relative_name(leaf, &names[0])),
        }
    }
    if !collisions.is_empty() {
        return Err(ExportError::Collision(collisions));
    }
    Ok(plan)
}

pub fn output_relative_name(leaf: &str, output_name: &str) -> String {
    if leaf.is_empty() {
        output_name.to_owned()
    } else {
        format!("{leaf}/{output_name}")
    }
}

fn source_stem(name: &str) -> &str {
    name.rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or(name, |(stem, _)| stem)
}

pub fn staged_name(job_id: &str, item: usize) -> String {
    format!("{STAGED_PREFIX}{job_id}-{item}.tmp")
}

/// Deterministic order for a folder inventory without a sort view: capture time and
/// subseconds (Unknown last), then case-folded name, then exact name.
pub fn source_order(photos: &[ExportPhoto]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..photos.len()).collect();
    order.sort_by(|&left, &right| {
        let key = |photo: &ExportPhoto| {
            (
                photo.capture_time.is_none(),
                photo.capture_time.clone(),
                photo.capture_subsec.clone(),
                fold_name(&photo.relative_path),
            )
        };
        key(&photos[left])
            .cmp(&key(&photos[right]))
            .then_with(|| photos[left].relative_path.cmp(&photos[right].relative_path))
    });
    order
}

/// Case-folded stem of `name`: the part before the last `.`.
pub fn folded_stem(name: &str) -> String {
    fold_name(name.rsplit_once('.').map_or(name, |(stem, _)| stem))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn photo(name: &str, time: Option<&str>) -> ExportPhoto {
        ExportPhoto {
            relative_path: name.into(),
            original_filename: None,
            capture_time: time.map(Into::into),
            capture_subsec: None,
            camera_model: Some("ILCE-1".into()),
            exposure: Default::default(),
        }
    }

    #[test]
    fn geometry_never_upscales_crops_or_exceeds_the_maximum() {
        assert_eq!(fit_within(6000, 4000, 2048), (2048, 1365));
        assert_eq!(fit_within(4000, 6000, 2048), (1365, 2048));
        assert_eq!(fit_within(1600, 1200, 2048), (1600, 1200));
        assert_eq!(fit_within(2048, 10, 2048), (2048, 10));
        assert_eq!(fit_within(9000, 1, 2048), (2048, 1));
        for max_edge in [MIN_MAX_EDGE, 100, 1080, 2048, 3000, MAX_MAX_EDGE] {
            for (width, height) in [(7680, 5120), (5120, 7680), (1616, 1080), (33, 4097)] {
                let (out_width, out_height) = fit_within(width, height, max_edge);
                assert!(out_width.max(out_height) <= max_edge);
                assert!(out_width <= width && out_height <= height);
                assert!(out_width >= 1 && out_height >= 1);
                if width.max(height) > max_edge {
                    assert_eq!(out_width.max(out_height), max_edge);
                }
            }
        }
        assert!(ExportSettings::default().validate().is_ok());
        for bad in [
            ExportSettings {
                size: OutputSize::LongestEdge(63),
                quality: 90,
            },
            ExportSettings {
                size: OutputSize::Width(MAX_MAX_EDGE + 1),
                quality: 90,
            },
            ExportSettings {
                size: OutputSize::Percent(0),
                quality: 90,
            },
            ExportSettings {
                size: OutputSize::Percent(101),
                quality: 90,
            },
            ExportSettings {
                size: OutputSize::Height(2048),
                quality: 0,
            },
            ExportSettings {
                size: OutputSize::KeepPreview,
                quality: 101,
            },
        ] {
            assert_eq!(bad.validate(), Err(ExportError::InvalidSettings));
        }
    }

    #[test]
    fn size_options_keep_the_aspect_ratio_and_never_enlarge() {
        assert_eq!(OutputSize::Width(1500).target(6000, 4000), (1500, 1000));
        assert_eq!(OutputSize::Height(1000).target(6000, 4000), (1500, 1000));
        assert_eq!(OutputSize::Height(1000).target(4000, 6000), (667, 1000));
        assert_eq!(OutputSize::Percent(25).target(1616, 1080), (404, 270));
        assert_eq!(OutputSize::Percent(100).target(1616, 1080), (1616, 1080));
        assert_eq!(OutputSize::KeepPreview.target(1616, 1080), (1616, 1080));
        assert_eq!(OutputSize::Width(3000).target(1616, 1080), (1616, 1080));
        assert_eq!(OutputSize::Height(3000).target(1616, 1080), (1616, 1080));
        // No 4096 px cap: full-size previews keep their size up to the JPEG limit (EXP-35).
        assert_eq!(OutputSize::KeepPreview.target(7680, 5120), (7680, 5120));
        assert_eq!(OutputSize::Percent(100).target(8640, 5760), (8640, 5760));
        assert_eq!(
            OutputSize::LongestEdge(8000).target(8640, 5760),
            (8000, 5333)
        );
        assert_eq!(
            OutputSize::LongestEdge(MAX_MAX_EDGE).target(MAX_MAX_EDGE, 4000),
            (MAX_MAX_EDGE, 4000)
        );
        assert_eq!(
            OutputSize::KeepPreview.target(2 * MAX_MAX_EDGE, 1000),
            (MAX_MAX_EDGE, 500)
        );
        assert_eq!(OutputSize::Percent(1).target(50, 30), (1, 1));
        for size in [
            OutputSize::LongestEdge(MIN_MAX_EDGE),
            OutputSize::Width(1080),
            OutputSize::Height(MAX_MAX_EDGE),
            OutputSize::Percent(37),
            OutputSize::KeepPreview,
        ] {
            assert!(size.is_valid());
            for (width, height) in [(7680, 5120), (5120, 7680), (1616, 1080), (33, 4097), (1, 1)] {
                let (out_width, out_height) = size.target(width, height);
                assert!(out_width <= width && out_height <= height, "{size:?}");
                assert!(out_width >= 1 && out_height >= 1);
                assert!(out_width.max(out_height) <= MAX_MAX_EDGE);
            }
        }
    }

    #[test]
    fn leaves_fan_out_by_date_and_sequence_spans_the_whole_job() {
        let photos = [
            photo("B.ARW", Some("2026:09:28 23:59:59")),
            photo("A.ARW", Some("2026:09:29 00:00:01")),
            photo("C.ARW", Some("2026:09:28 08:00:00")),
        ];
        let leaf = NameTemplate::parse(DEFAULT_LEAF_TEMPLATE).unwrap();
        let leaves = resolve_leaves(&photos, Some(&leaf), 1).unwrap().names;
        assert_eq!(leaves, ["2026-09-28", "2026-09-29", "2026-09-28"]);
        assert_eq!(distinct_leaves(&leaves), ["2026-09-28", "2026-09-29"]);
        let naming = NameTemplate::parse("trip_{seq:3}").unwrap();
        let plan = plan_export(
            &photos,
            &leaves,
            &naming,
            5,
            CollisionPolicy::Stop,
            &HashMap::new(),
        )
        .unwrap();
        let outputs: Vec<_> = plan
            .items
            .iter()
            .map(|item| format!("{}/{}", item.leaf, item.output_name))
            .collect();
        assert_eq!(
            outputs,
            [
                "2026-09-28/trip_005.jpg",
                "2026-09-29/trip_006.jpg",
                "2026-09-28/trip_007.jpg"
            ]
        );

        let shifted = leaf.with_time_shift(Some(
            crate::naming::TimeShift::parse("+00:00", "+02:00").unwrap(),
        ));
        assert_eq!(
            resolve_leaves(&photos, Some(&shifted), 1).unwrap().names,
            ["2026-09-29", "2026-09-29", "2026-09-28"]
        );
        let static_leaf = NameTemplate::parse("keepsake").unwrap();
        assert_eq!(
            distinct_leaves(
                &resolve_leaves(&photos, Some(&static_leaf), 1)
                    .unwrap()
                    .names
            ),
            ["keepsake"]
        );
        let mixed = NameTemplate::parse("{name}").unwrap();
        let cased = [photo("x.ARW", None), photo("X.ARW", None)];
        let static_trip = NameTemplate::parse("Trip").unwrap();
        assert_eq!(
            resolve_leaves(&cased, Some(&static_trip), 1).unwrap().names,
            ["Trip", "Trip"]
        );
        assert!(matches!(
            plan_export(
                &cased,
                &["Trip".into(), "Trip".into()],
                &NameTemplate::parse("{model}").unwrap(),
                1,
                CollisionPolicy::Stop,
                &HashMap::new()
            ),
            Err(ExportError::Collision(names)) if names == ["Trip/ILCE-1.jpg"]
        ));
        assert!(
            plan_export(
                &cased,
                &["Trip".into(), "trip".into()],
                &mixed,
                1,
                CollisionPolicy::Stop,
                &HashMap::new()
            )
            .is_err()
        );
    }

    #[test]
    fn invalid_leaves_and_collisions_fail_before_any_output() {
        let photos = [photo("A.ARW", None)];
        for template in ["a/b", "..", "CON", ".turbocull"] {
            let leaf = NameTemplate::parse(template).unwrap();
            assert!(
                matches!(
                    resolve_leaves(&photos, Some(&leaf), 1),
                    Err(ExportError::Naming(_))
                ),
                "{template}"
            );
        }
        assert_eq!(resolve_leaves(&[], None, 1), Err(ExportError::Empty));
        // No folder-count cap (FR-22): 10,001 leaves were refused above 1,000 before.
        let many: Vec<_> = (0..=10_000)
            .map(|index| photo(&format!("{index}.ARW"), None))
            .collect();
        let leaves =
            resolve_leaves(&many, Some(&NameTemplate::parse("{name}").unwrap()), 1).unwrap();
        assert_eq!(distinct_leaves(&leaves.names).len(), 10_001);

        let photos = [photo("A.ARW", None), photo("B.ARW", None)];
        let leaves = vec!["out".to_owned(), "out".to_owned()];
        let naming = NameTemplate::parse("{name}").unwrap();
        let occupied = HashMap::from([("out".to_owned(), HashSet::from(["a.jpg".to_owned()]))]);
        assert_eq!(
            plan_export(
                &photos,
                &leaves,
                &naming,
                1,
                CollisionPolicy::Stop,
                &occupied
            ),
            Err(ExportError::Collision(vec!["out/A.jpg".into()]))
        );
        let skipped = plan_export(
            &photos,
            &leaves,
            &naming,
            1,
            CollisionPolicy::Skip,
            &occupied,
        )
        .unwrap();
        assert_eq!(skipped.skipped, [0]);
        assert_eq!(skipped.items[0].output_name, "B.jpg");
        let both = plan_export(
            &photos,
            &leaves,
            &naming,
            1,
            CollisionPolicy::KeepBoth,
            &occupied,
        )
        .unwrap();
        assert_eq!(both.items[0].output_name, "A-1.jpg");
        assert!(!both.items[0].replaces);
        let replaced = plan_export(
            &photos,
            &leaves,
            &naming,
            1,
            CollisionPolicy::Replace,
            &occupied,
        )
        .unwrap();
        assert_eq!(replaced.items[0].output_name, "A.jpg");
        assert!(replaced.items[0].replaces && !replaced.items[1].replaces);
        // Replace never overwrites an output of the same job.
        let same = plan_export(
            &photos,
            &leaves,
            &NameTemplate::parse("x").unwrap(),
            1,
            CollisionPolicy::Replace,
            &HashMap::new(),
        )
        .unwrap();
        let names: Vec<_> = same.items.iter().map(|item| &item.output_name).collect();
        assert_eq!(names, ["x.jpg", "x-1.jpg"]);
        assert_eq!(
            plan_export(
                &photos,
                &leaves,
                &naming,
                1,
                CollisionPolicy::Ask,
                &occupied
            ),
            Err(ExportError::Collision(vec!["out/A.jpg".into()]))
        );
        assert!(staged_name("job", 3).starts_with(STAGED_PREFIX));
    }

    #[test]
    fn photos_without_metadata_keep_their_name_in_the_fallback_leaf() {
        let photos = [
            photo("A.ARW", Some("2026:09:29 10:00:00")),
            photo("plain.jpg", None),
        ];
        let leaf = NameTemplate::parse("{date}").unwrap();
        let leaves = resolve_leaves(&photos, Some(&leaf), 1).unwrap();
        assert_eq!(leaves.names, ["2026-09-29", FALLBACK_LEAF]);
        assert_eq!(leaves.fallback, [1]);
        let naming = NameTemplate::parse("{date:dd-MM-yyyy}_{seq:2}").unwrap();
        let plan = plan_export(
            &photos,
            &leaves.names,
            &naming,
            1,
            CollisionPolicy::Stop,
            &HashMap::new(),
        )
        .unwrap();
        let outputs: Vec<_> = plan
            .items
            .iter()
            .map(|item| format!("{}/{}", item.leaf, item.output_name))
            .collect();
        assert_eq!(
            outputs,
            ["2026-09-29/29-09-2026_01.jpg", "unknown-date/plain.jpg"]
        );
        assert_eq!(plan.fallback, [1]);
        // A template error that is not missing metadata still refuses the job.
        assert!(matches!(
            resolve_leaves(&photos, Some(&NameTemplate::parse("a/b").unwrap()), 1),
            Err(ExportError::Naming(_))
        ));
    }

    #[test]
    fn folder_inventory_orders_by_capture_time_with_unknown_last() {
        let photos = [
            photo("b.jpg", None),
            photo("C.jpg", Some("2026:09:29 10:00:00")),
            photo("a.jpg", None),
            photo("A.jpg", None),
            photo("D.ARW", Some("2026:09:28 10:00:00")),
        ];
        assert_eq!(source_order(&photos), [4, 1, 3, 2, 0]);
        assert_eq!(folded_stem("DSC001.ARW"), folded_stem("dsc001.jpeg"));
        assert_eq!(folded_stem("no_extension"), fold_name("no_extension"));
        assert_ne!(folded_stem("a.b.jpg"), folded_stem("a.jpg"));
    }
}
