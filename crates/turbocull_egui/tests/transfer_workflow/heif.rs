//! HEIF/HEIC/HIF primaries and RAW+HIF pairs (design Section 5.7). No HEIF decoder is
//! loaded yet, so pixels are refused with a clear error while every decision path works.

use super::*;

use turbocull_core::preview::{PreviewError, PreviewPurpose};

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&((body.len() + 8) as u32).to_be_bytes()[..], kind, body].concat()
}

fn full_box(kind: &[u8; 4], version: u8, body: &[u8]) -> Vec<u8> {
    boxed(kind, &[&[version, 0, 0, 0][..], body].concat())
}

/// A HEIF container whose only item is an `Exif` item holding the test TIFF of `arw_at`
/// (model `cam`, capture time `capture`). It has no image data: discovery never decodes.
fn heif_at(capture: &str) -> Vec<u8> {
    let exif = [&0u32.to_be_bytes()[..], &arw_at(capture, 0)].concat();
    let ftyp = boxed(b"ftyp", b"heic\0\0\0\0mif1heic");
    let infe = full_box(
        b"infe",
        2,
        &[&1u16.to_be_bytes()[..], &[0, 0], b"Exif"].concat(),
    );
    let iinf = full_box(b"iinf", 0, &[&1u16.to_be_bytes()[..], &infe].concat());
    let iloc_len = 16 + 14;
    let meta_len = 12 + 32 + iinf.len() + iloc_len;
    let offset = (ftyp.len() + meta_len + 8) as u32;
    let iloc = full_box(
        b"iloc",
        0,
        &[
            &[0x44, 0x00][..],
            &1u16.to_be_bytes(),
            &1u16.to_be_bytes(),
            &0u16.to_be_bytes(),
            &1u16.to_be_bytes(),
            &offset.to_be_bytes(),
            &(exif.len() as u32).to_be_bytes(),
        ]
        .concat(),
    );
    assert_eq!(iloc.len(), iloc_len);
    let meta = full_box(
        b"meta",
        0,
        &[full_box(b"hdlr", 0, &[0; 20]), iinf, iloc].concat(),
    );
    assert_eq!(meta.len(), meta_len);
    [ftyp, meta, boxed(b"mdat", &exif)].concat()
}

#[test]
fn heif_photos_are_listed_rated_and_copied_and_hif_stays_the_raws_companion() {
    let scratch = Scratch::new();
    let folder = scratch.source();
    let s = heif_at("2026:10:21 12:00:01");
    fs::write(folder.join("S.HIF"), &s).unwrap();
    fs::write(folder.join("S.xmp"), b"<x:xmpmeta/>").unwrap();
    fs::write(folder.join("T.ARW"), arw(2, 0)).unwrap();
    fs::write(folder.join("T.HIF"), heif_at("2026:09:29 12:00:02")).unwrap();
    fs::write(folder.join("U.heic"), heif_at("2026:10:21 12:00:03")).unwrap();
    fs::write(folder.join("V.heif"), b"not a heif file").unwrap();
    let before = snapshot(&folder);
    let mut session = open(&folder, &scratch.locks(), LocalStateAccess::Open);
    let progress = session
        .discover_root_arws(&CancellationToken::default(), |_| {})
        .unwrap();
    // `V.heif` has no readable container: still listed under a name key and rateable
    // (owner decision 2026-11-18).
    assert_eq!(
        (progress.inserted, progress.invalid, progress.name_keyed),
        (4, 1, 1),
        "{progress:?}"
    );
    let all = keys(&session);
    let listed: Vec<&str> = all.iter().map(|key| key.relative_path.as_str()).collect();
    assert_eq!(listed, ["S.HIF", "T.ARW", "U.heic", "V.heif"]);

    let photo = session
        .reviewable_root_photos(None)
        .unwrap()
        .into_iter()
        .find(|photo| photo.relative_path == "S.HIF")
        .unwrap();
    let preview = session.load_reviewable_preview(
        &photo,
        PreviewPurpose::Display {
            min_long_edge: 2048,
        },
        &CancellationToken::default(),
    );
    // Without libheif the decoder is unavailable; with it, this pixel-less test container
    // is refused by the decoder. Either way the photo stays rateable.
    assert!(
        matches!(
            preview,
            Err(FolderSessionError::Preview(
                PreviewError::DecoderUnavailable | PreviewError::Undecodable(_)
            ))
        ),
        "{preview:?}"
    );
    rate(&mut session, &all[0], PhotoDecision::Rating(4));
    rate(&mut session, &all[2], PhotoDecision::Tagged(true));
    assert_eq!(snapshot(&folder), before);

    let mut destination = open(
        &scratch.destination(),
        &scratch.locks(),
        LocalStateAccess::Open,
    );
    let copied = transfer(
        &mut session,
        &mut destination,
        &all[..2],
        &options(TransferKind::Copy, CollisionPolicy::Stop),
    )
    .unwrap();
    assert_eq!(
        copied.transferred,
        ["T.ARW", "S.HIF"],
        "{:?}",
        copied.stopped
    );
    let mut names: Vec<String> = fs::read_dir(scratch.destination())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with(".turbocull"))
        .collect();
    names.sort();
    assert_eq!(names, ["S.HIF", "S.xmp", "T.ARW", "T.HIF"]);
    assert_eq!(fs::read(scratch.destination().join("S.HIF")).unwrap(), s);
    assert_eq!(
        decisions(&destination),
        [("S.HIF".into(), 4, false), ("T.ARW".into(), 0, false)]
    );
    assert_eq!(snapshot(&folder), before);
}
