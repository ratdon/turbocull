//! Writes the application icon (`OUT_DIR/turbocull.ico`) from `src/icon_art.rs` and, for
//! Windows MSVC targets, links it into the executable as a compiled resource file.

use std::path::Path;

#[path = "src/icon_art.rs"]
mod icon_art;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed=src/icon_art.rs");
    println!("cargo:rerun-if-changed=build.rs");
    let out = std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR");
    let out = Path::new(&out);
    let images: Vec<(u32, Vec<u8>)> = icon_art::ICON_SIZES
        .iter()
        .map(|&size| (size, dib(size, &icon_art::icon_rgba(size))))
        .collect();
    std::fs::write(out.join("turbocull.ico"), ico(&images)).expect("write turbocull.ico");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc");
    if windows && msvc {
        let res = out.join("turbocull.res");
        std::fs::write(&res, resource_file(&images)).expect("write turbocull.res");
        // link.exe converts a .res input itself; only the application binary needs it.
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}

/// One 32-bit icon image: BITMAPINFOHEADER, bottom-up BGRA rows, then an all-zero AND mask.
fn dib(size: u32, rgba: &[u8]) -> Vec<u8> {
    let mask_row = size.div_ceil(32) * 4;
    let mut data = Vec::new();
    for value in [40u32, size, size * 2] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&32u16.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&(size * size * 4 + mask_row * size).to_le_bytes());
    data.extend_from_slice(&[0; 16]);
    for row in (0..size).rev() {
        let start = (row * size * 4) as usize;
        for &[red, green, blue, alpha] in
            rgba[start..start + (size * 4) as usize].as_chunks::<4>().0
        {
            data.extend_from_slice(&[blue, green, red, alpha]);
        }
    }
    data.resize(data.len() + (mask_row * size) as usize, 0);
    data
}

/// Directory entry fields shared by `.ico` files and RT_GROUP_ICON resources.
fn entry_head(size: u32, bytes: usize) -> Vec<u8> {
    let side = if size >= 256 { 0 } else { size as u8 };
    let mut entry = vec![side, side, 0, 0];
    entry.extend_from_slice(&1u16.to_le_bytes());
    entry.extend_from_slice(&32u16.to_le_bytes());
    entry.extend_from_slice(&(bytes as u32).to_le_bytes());
    entry
}

fn icon_dir(count: usize) -> Vec<u8> {
    let mut head = vec![0, 0, 1, 0];
    head.extend_from_slice(&(count as u16).to_le_bytes());
    head
}

fn ico(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut file = icon_dir(images.len());
    let mut offset = 6 + 16 * images.len();
    for (size, data) in images {
        file.extend(entry_head(*size, data.len()));
        file.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += data.len();
    }
    for (_, data) in images {
        file.extend_from_slice(data);
    }
    file
}

/// A compiled `.res` file: the empty leading entry, one RT_ICON per image, one RT_GROUP_ICON.
fn resource_file(images: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut file = Vec::new();
    resource(&mut file, 0, 0, 0, &[]);
    let mut group = icon_dir(images.len());
    for (index, (size, data)) in images.iter().enumerate() {
        let id = index as u16 + 1;
        resource(&mut file, RT_ICON, id, 0x1010, data);
        group.extend(entry_head(*size, data.len()));
        group.extend_from_slice(&id.to_le_bytes());
    }
    resource(&mut file, RT_GROUP_ICON, 1, 0x1030, &group);
    file
}

fn resource(file: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    file.extend_from_slice(&(data.len() as u32).to_le_bytes());
    file.extend_from_slice(&32u32.to_le_bytes());
    for value in [0xFFFF, kind, 0xFFFF, name] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    file.extend_from_slice(&0u32.to_le_bytes());
    file.extend_from_slice(&flags.to_le_bytes());
    let language: u16 = if kind == 0 { 0 } else { 0x0409 };
    file.extend_from_slice(&language.to_le_bytes());
    file.extend_from_slice(&[0; 8]);
    file.extend_from_slice(data);
    file.resize(file.len().next_multiple_of(4), 0);
}
