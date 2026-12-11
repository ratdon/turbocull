use std::ffi::{CStr, c_void};
use std::hint::black_box;
use std::ptr::NonNull;
use std::time::Instant;

use turbocull_core::inspection::DEFAULT_INSPECTION_BYTES;
use turbocull_core::profiling::LatencySummary;
use turbojpeg::{PixelFormat, Subsamp, Transform, raw};

use super::{fixture, inputs};

#[derive(Clone, Copy)]
struct Region {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Region {
    fn bytes(self) -> usize {
        self.w * self.h * 4
    }
}

struct Decoder<'a> {
    handle: NonNull<c_void>,
    jpeg: &'a [u8],
    full: Region,
    mcu_width: usize,
}

impl<'a> Decoder<'a> {
    fn new(jpeg: &'a [u8]) -> Self {
        let header = turbojpeg::read_header(jpeg).unwrap();
        let full = Region {
            x: 0,
            y: 0,
            w: header.width,
            h: header.height,
        };
        assert!(
            full.w
                .checked_mul(full.h)
                .and_then(|n| n.checked_mul(4))
                .is_some_and(|n| n as u64 <= DEFAULT_INSPECTION_BYTES)
                && full.w > 0
                && full.h > 0
                && full.w <= usize::from(u16::MAX)
                && full.h <= usize::from(u16::MAX)
        );
        let jpeg_len = jpeg.len().try_into().expect("JPEG too large for TurboJPEG");
        // SAFETY: initialization takes only a valid TurboJPEG mode.
        let handle = unsafe { raw::tj3Init(raw::TJINIT_TJINIT_DECOMPRESS as i32) };
        let decoder = Self {
            handle: NonNull::new(handle).expect("cannot create TurboJPEG decoder"),
            jpeg,
            full,
            mcu_width: header.subsamp.mcu_width(),
        };
        // SAFETY: the decoder owns the handle and the input slice supplies the stated bytes.
        unsafe {
            decoder.check(raw::tj3Set(
                handle,
                raw::TJPARAM_TJPARAM_SCANLIMIT as i32,
                100,
            ));
            decoder.check(raw::tj3DecompressHeader(handle, jpeg.as_ptr(), jpeg_len));
        }
        decoder
    }

    fn check(&self, status: i32) {
        if status != 0 {
            // SAFETY: TurboJPEG supplies a NUL-terminated message for this live handle.
            let message = unsafe { CStr::from_ptr(raw::tj3GetErrorStr(self.handle.as_ptr())) };
            panic!("TurboJPEG decode failed: {}", message.to_string_lossy());
        }
    }

    fn decode(&mut self, crop: Region, pixels: &mut [u8]) {
        assert!(crop.w > 0 && crop.h > 0);
        assert!(crop.x.is_multiple_of(self.mcu_width));
        assert!(crop.x <= self.full.w && crop.w <= self.full.w - crop.x);
        assert!(crop.y <= self.full.h && crop.h <= self.full.h - crop.y);
        assert_eq!(pixels.len(), crop.bytes());
        let handle = self.handle.as_ptr();
        let jpeg_len = self
            .jpeg
            .len()
            .try_into()
            .expect("JPEG too large for TurboJPEG");
        // SAFETY: the header came from this same input. The checked crop fits that header,
        // all dimensions fit i32, and the output has exactly h rows at the specified pitch.
        unsafe {
            self.check(raw::tj3SetCroppingRegion(
                handle,
                raw::tjregion {
                    x: crop.x as i32,
                    y: crop.y as i32,
                    w: crop.w as i32,
                    h: crop.h as i32,
                },
            ));
            self.check(raw::tj3Decompress8(
                handle,
                self.jpeg.as_ptr(),
                jpeg_len,
                pixels.as_mut_ptr(),
                (crop.w * 4) as i32,
                PixelFormat::RGBA as i32,
            ));
        }
    }
}

impl Drop for Decoder<'_> {
    fn drop(&mut self) {
        // SAFETY: this is the sole owner of the initialized handle.
        unsafe { raw::tj3Destroy(self.handle.as_ptr()) };
    }
}

fn crops(full: Region, mcu_width: usize) -> impl Iterator<Item = (&'static str, usize, Region)> {
    let Region { w, h, .. } = full;
    let x = (w / 4 / mcu_width) * mcu_width;
    [10, 25, 50].into_iter().flat_map(move |percent| {
        let height = h * percent / 100;
        [
            ("upper", 0),
            ("middle", (h - height) / 2),
            ("lower", h - height),
        ]
        .into_iter()
        .map(move |(label, y)| {
            (
                label,
                percent,
                Region {
                    x,
                    y,
                    w: w / 2,
                    h: height,
                },
            )
        })
    })
}

fn compare(full: Region, reference: &[u8], crop: Region, actual: &[u8]) -> u8 {
    let mut edge_max = 0;
    for (y, row) in actual.chunks_exact(crop.w * 4).enumerate() {
        let start = ((crop.y + y) * full.w + crop.x) * 4;
        for (i, (&value, &expected)) in row.iter().zip(&reference[start..]).enumerate() {
            let x = i / 4;
            if i % 4 != 3 && (x == 0 || x + 1 == crop.w || y == 0 || y + 1 == crop.h) {
                edge_max = edge_max.max(value.abs_diff(expected));
            } else {
                assert_eq!(value, expected, "pixel mismatch at crop coordinate {x},{y}");
            }
        }
    }
    edge_max
}

fn progressive(jpeg: &[u8]) -> turbojpeg::OwnedBuf {
    let mut transform = Transform::default();
    transform.progressive = true;
    turbojpeg::transform(&transform, jpeg).unwrap()
}

#[test]
fn packed_roi_matches_full_decode_inside_crop_edges() {
    for subsamp in [Subsamp::None, Subsamp::Sub2x1, Subsamp::Sub2x2] {
        let baseline = fixture(513, 391, subsamp, 4);
        let progressive = progressive(&baseline.jpeg);
        for jpeg in [baseline.jpeg.as_slice(), progressive.as_ref()] {
            let mut decoder = Decoder::new(jpeg);
            let full = decoder.full;
            let mut reference = vec![0; full.bytes()];
            decoder.decode(full, &mut reference);
            for (_, _, crop) in crops(full, decoder.mcu_width) {
                let mut actual = vec![0; crop.bytes()];
                decoder.decode(crop, &mut actual);
                compare(full, &reference, crop, &actual);
            }
        }
    }
}

fn profile(label: &str, jpeg: &[u8]) {
    let mut decoder = Decoder::new(jpeg);
    let full = decoder.full;
    let cases: Vec<_> = std::iter::once(("full", 100, full))
        .chain(crops(full, decoder.mcu_width))
        .collect();
    let mut reference = vec![0; full.bytes()];
    decoder.decode(full, &mut reference);
    println!(
        "{label}: {}x{}, {} compressed bytes",
        full.w,
        full.h,
        jpeg.len()
    );
    println!("position | height % | RGBA bytes | p50 ms | p95 ms | max edge delta");
    for (position, height, crop) in cases {
        let mut pixels = vec![0; crop.bytes()];
        decoder.decode(crop, &mut pixels);
        let edge_max = compare(full, &reference, crop, &pixels);
        let times: Vec<_> = (0..5)
            .map(|_| {
                let start = Instant::now();
                decoder.decode(crop, black_box(&mut pixels));
                start.elapsed()
            })
            .collect();
        let summary = LatencySummary::of(&times).unwrap();
        println!(
            "{position} | {height} | {} | {:.2} | {:.2} | {edge_max}",
            crop.bytes(),
            summary.p50.as_secs_f64() * 1000.0,
            summary.p95.as_secs_f64() * 1000.0,
        );
    }
}

#[test]
#[ignore = "release CPU microbenchmark using synthetic ~50 MP JPEGs"]
fn profile_packed_roi_synthetic() {
    let baseline = fixture(8640, 5760, Subsamp::Sub2x1, 4);
    profile("synthetic baseline", &baseline.jpeg);
    profile("synthetic progressive", &progressive(&baseline.jpeg));
}

#[test]
#[ignore = "requires TURBOCULL_PROFILE_FOLDER with RAW files"]
fn profile_packed_roi_embedded() {
    for (index, preview) in inputs::load(3, 128 * 1024 * 1024).iter().enumerate() {
        profile(&format!("embedded JPEG {}", index + 1), &preview.jpeg);
    }
}
