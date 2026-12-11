//! Rotate the displayed photo by a quarter turn clockwise (owner decision 2026-10-22; design
//! Section 13.5). Only a plain JPEG with no EXIF Orientation tag is saved, and only through a
//! lossless transform of its coded blocks. Every other photo turns on screen only, while it
//! stays displayed; nothing about that turn is stored.

use crate::discovery::PhotoFormat;

/// How a Rotate command acts on one photo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RotationPlan {
    /// Rotate the JPEG's coded blocks losslessly and replace the source file.
    SaveLossless,
    /// Turn the displayed image only; the file is not changed.
    DisplayOnly(DisplayOnlyReason),
}

/// Why a rotation is shown but not saved.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisplayOnlyReason {
    /// RAW files are never written (design Section 8).
    Raw,
    /// Rotating HEIF pixels needs an HEVC encoder, which TurboCull does not ship.
    Heif,
    /// The JPEG already has an EXIF Orientation tag; the owner's rule keeps such files as
    /// they are.
    OrientationTagged,
    /// The folder is open read-only, so no file in it is written.
    ReadOnlyFolder,
    /// The JPEG's height is not a whole number of coding blocks, or it uses a coding mode a
    /// lossless rotation does not cover, so a saved rotation would cut off or recode pixels.
    NotLossless,
}

impl DisplayOnlyReason {
    pub fn message(self) -> &'static str {
        match self {
            Self::Raw => "RAW files are never changed",
            Self::Heif => "HEIF pixels cannot be rotated without re-encoding",
            Self::OrientationTagged => "the JPEG already has an EXIF orientation tag",
            Self::ReadOnlyFolder => "the folder is open read-only",
            Self::NotLossless => "the JPEG cannot be rotated without losing edge pixels",
        }
    }
}

/// The plan for a photo of `format` before its contents are read. A JPEG still needs
/// [`plan_for_jpeg`] once its tag and coding are known.
pub fn plan_for_format(format: PhotoFormat) -> RotationPlan {
    match format {
        PhotoFormat::Raw => RotationPlan::DisplayOnly(DisplayOnlyReason::Raw),
        PhotoFormat::Heif => RotationPlan::DisplayOnly(DisplayOnlyReason::Heif),
        PhotoFormat::Jpeg => RotationPlan::SaveLossless,
    }
}

/// What the coding of a JPEG allows for a clockwise quarter turn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JpegCoding {
    pub height: u32,
    /// Height of one coding block row (MCU) in pixels; `None` when the subsampling is unknown.
    pub mcu_height: Option<u32>,
    /// Lossless-mode JPEG (SOF3), which a block transform does not cover.
    pub lossless_mode: bool,
}

/// The plan for a plain JPEG with `orientation_tag` (the EXIF tag's value, when present).
/// A clockwise quarter turn is exact only when no partial block row lies on the bottom edge.
pub fn plan_for_jpeg(orientation_tag: Option<u8>, coding: JpegCoding) -> RotationPlan {
    if orientation_tag.is_some() {
        return RotationPlan::DisplayOnly(DisplayOnlyReason::OrientationTagged);
    }
    let whole_rows = coding
        .mcu_height
        .is_some_and(|mcu| mcu != 0 && coding.height != 0 && coding.height.is_multiple_of(mcu));
    if coding.lossless_mode || !whole_rows {
        return RotationPlan::DisplayOnly(DisplayOnlyReason::NotLossless);
    }
    RotationPlan::SaveLossless
}

/// Clockwise quarter turns of the displayed image, 0 to 3.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct QuarterTurns(u8);

impl QuarterTurns {
    pub const NONE: Self = Self(0);

    pub fn clockwise(self) -> Self {
        Self((self.0 + 1) % 4)
    }

    pub fn count(self) -> u8 {
        self.0
    }

    /// A quarter or three-quarter turn swaps width and height.
    pub fn swaps_axes(self) -> bool {
        self.0 % 2 == 1
    }

    /// `[width, height]` as displayed after the turn.
    pub fn turned<T: Copy>(self, size: [T; 2]) -> [T; 2] {
        if self.swaps_axes() {
            [size[1], size[0]]
        } else {
            size
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coding(height: u32, mcu_height: Option<u32>) -> JpegCoding {
        JpegCoding {
            height,
            mcu_height,
            lossless_mode: false,
        }
    }

    #[test]
    fn raw_and_heif_turn_on_screen_only() {
        assert_eq!(
            plan_for_format(PhotoFormat::Raw),
            RotationPlan::DisplayOnly(DisplayOnlyReason::Raw)
        );
        assert_eq!(
            plan_for_format(PhotoFormat::Heif),
            RotationPlan::DisplayOnly(DisplayOnlyReason::Heif)
        );
        assert_eq!(
            plan_for_format(PhotoFormat::Jpeg),
            RotationPlan::SaveLossless
        );
    }

    #[test]
    fn a_tagged_jpeg_is_never_saved_whatever_the_tag_value() {
        for tag in 1..=8 {
            assert_eq!(
                plan_for_jpeg(Some(tag), coding(32, Some(16))),
                RotationPlan::DisplayOnly(DisplayOnlyReason::OrientationTagged)
            );
        }
    }

    #[test]
    fn an_untagged_jpeg_saves_only_with_whole_block_rows() {
        assert_eq!(
            plan_for_jpeg(None, coding(4000, Some(16))),
            RotationPlan::SaveLossless
        );
        assert_eq!(
            plan_for_jpeg(None, coding(4000, Some(8))),
            RotationPlan::SaveLossless
        );
        for refused in [
            coding(24, Some(16)),
            coding(4001, Some(8)),
            coding(32, None),
            coding(32, Some(0)),
            coding(0, Some(8)),
            JpegCoding {
                lossless_mode: true,
                ..coding(32, Some(8))
            },
        ] {
            assert_eq!(
                plan_for_jpeg(None, refused),
                RotationPlan::DisplayOnly(DisplayOnlyReason::NotLossless),
                "{refused:?}"
            );
        }
    }

    #[test]
    fn four_quarter_turns_return_to_the_start() {
        let mut turns = QuarterTurns::NONE;
        let mut seen = Vec::new();
        for _ in 0..4 {
            turns = turns.clockwise();
            seen.push((turns.count(), turns.turned([3, 2])));
        }
        assert_eq!(seen, [(1, [2, 3]), (2, [3, 2]), (3, [2, 3]), (0, [3, 2])]);
        assert_eq!(turns, QuarterTurns::NONE);
    }
}
