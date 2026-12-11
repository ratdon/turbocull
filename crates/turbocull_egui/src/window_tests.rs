// Window-level tests for DesktopApp.
// Extracted from main.rs during modularization (P3 Slice 1).

#[cfg(test)]
pub(crate) mod tests {
    use crate::*;
    use std::fs;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::time::{SystemTime, UNIX_EPOCH};
    use turbocull_core::db::PhotoDecision;
    use turbocull_core::filesystem::RelativeLocator;
    use turbocull_core::jobs::CancellationToken;
    use turbocull_core::naming::{NAME_TIMEZONE_HINT, TIME_ZONE_DATABASE, search_time_zones};
    use turbocull_core::preview_sources::SourceUse;
    use turbocull_core::review::PhotoRecordKey;
    use turbocull_core::review::{RatingRange, SortField};
    use turbocull_core::settings::SqliteDurability;
    use turbocull_core::xmp;

    static NEXT_DIRECTORY: AtomicU64 = AtomicU64::new(0);
    pub(crate) static PREVIEW_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn synthetic_arw_header_at(capture_time: &[u8; 20]) -> Vec<u8> {
        let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
        bytes.extend(2u16.to_le_bytes());
        for (tag, format, count, value) in [
            (0x0110u16, 2u16, 4u32, *b"cam\0"),
            (0x8769, 4, 1, 38u32.to_le_bytes()),
        ] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(format.to_le_bytes());
            bytes.extend(count.to_le_bytes());
            bytes.extend(value);
        }
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(0x9003u16.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(20u32.to_le_bytes());
        bytes.extend(56u32.to_le_bytes());
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(capture_time);
        bytes
    }

    /// `jpeg` with an APP1 Exif segment holding `tiff` spliced in after its SOI marker.
    fn jpeg_with_exif(mut jpeg: Vec<u8>, tiff: &[u8]) -> Vec<u8> {
        let mut exif = vec![0xff, 0xe1];
        exif.extend(((tiff.len() + 8) as u16).to_be_bytes());
        exif.extend(b"Exif\0\0");
        exif.extend(tiff);
        jpeg.splice(2..2, exif);
        jpeg
    }

    /// A camera JPEG's EXIF block that also records the photo's own UTC offset, so the naming
    /// path can be shown being offered the evidence the camera actually wrote. Same shape as
    /// `synthetic_arw_header_at` plus one more Exif entry.
    fn synthetic_header_with_offset_at(capture_time: &[u8; 20], offset: &[u8]) -> Vec<u8> {
        // 8 header + 2 count + 2 IFD0 entries + 4 next-IFD = 38, the Exif IFD pointer.
        let value_start = 68_u32;
        let offset_start = value_start + capture_time.len() as u32;
        let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
        bytes.extend(2u16.to_le_bytes());
        for (tag, format, count, value) in [
            (0x0110u16, 2u16, 4u32, *b"cam\0"),
            (0x8769, 4, 1, 38u32.to_le_bytes()),
        ] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(format.to_le_bytes());
            bytes.extend(count.to_le_bytes());
            bytes.extend(value);
        }
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        for (tag, count, value) in [
            (0x9003u16, 20u32, value_start),
            (0x9011, offset.len() as u32, offset_start),
        ] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(2u16.to_le_bytes());
            bytes.extend(count.to_le_bytes());
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(capture_time);
        bytes.extend(offset);
        bytes
    }

    fn sony_arw_preview_at(capture_time: &[u8; 20], jpeg: &[u8]) -> Vec<u8> {
        let mut bytes = b"II\x2a\0\x08\0\0\0".to_vec();
        bytes.extend(6u16.to_le_bytes());
        for (tag, format, count, value) in [
            (0x010fu16, 2u16, 5u32, 86u32.to_le_bytes()),
            (0x0110, 2, 7, 91u32.to_le_bytes()),
            (0x8769, 4, 1, 98u32.to_le_bytes()),
            (0x0201, 4, 1, 148u32.to_le_bytes()),
            (0x0202, 4, 1, (jpeg.len() as u32).to_le_bytes()),
            (0x0112, 3, 1, 1u32.to_le_bytes()),
        ] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(format.to_le_bytes());
            bytes.extend(count.to_le_bytes());
            bytes.extend(value);
        }
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(b"SONY\0ILCE-1\0");
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(0x9003u16.to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(20u32.to_le_bytes());
        bytes.extend(128u32.to_le_bytes());
        bytes.extend(0xa001u16.to_le_bytes());
        bytes.extend(3u16.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        bytes.extend(1u32.to_le_bytes());
        bytes.extend(0u32.to_le_bytes());
        bytes.extend(capture_time);
        assert_eq!(bytes.len(), 148);
        bytes.extend(jpeg);
        bytes
    }

    mod analysis;
    #[cfg(feature = "fault-injection")]
    mod closing;
    mod conversion;
    mod conversion_jobs;
    mod decisions;
    mod file_job_naming;
    mod file_jobs;
    mod folder_switch;
    #[cfg(feature = "fault-injection")]
    mod frame_reads;
    mod grid_keys;
    mod grid_text;
    #[cfg(feature = "fault-injection")]
    mod group_worker;
    mod groups;
    mod help;
    mod identity;
    mod identity_bulk;
    #[cfg(feature = "fault-injection")]
    mod identity_worker;
    mod idle_close;
    #[cfg(feature = "fault-injection")]
    mod job_open;
    mod job_queue;
    mod job_switch;
    mod large_preview;
    mod last_view;
    mod layout;
    mod low_memory;
    mod menus;
    mod navigation;
    #[cfg(feature = "fault-injection")]
    mod page_worker;
    mod paths;
    #[cfg(feature = "fault-injection")]
    mod plain_jobs;
    #[cfg(feature = "fault-injection")]
    mod plain_queue;
    mod resizing;
    mod rotation;
    mod saved_state;
    mod scan_listing;
    mod selection;
    mod session;
    mod settings_pages;
    mod sidecars;
    mod status_bar;
    mod storage_mode;
    mod sync;
    mod templates;
    mod text_fit;
    mod thumbnails;
    mod touch;
    mod very_large;
    mod view_menus;
    mod viewer;
    #[cfg(feature = "fault-injection")]
    mod worker_start;
    mod zoom;
}
