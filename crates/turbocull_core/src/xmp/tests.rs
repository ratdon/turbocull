use super::*;

const LIGHTROOM: &str = "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\" x:xmptk=\"Adobe XMP Core 7.0\">
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">
  <rdf:Description rdf:about=\"\"
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"
    xmlns:crs=\"http://ns.adobe.com/camera-raw-settings/1.0/\"
   xmp:Rating=\"2\"
   xmp:Label=\"Red &amp; blue\"
   crs:Exposure2012=\"+0.35\">
   <crs:ToneCurvePV2012>
    <rdf:Seq>
     <rdf:li>0, 0</rdf:li>
    </rdf:Seq>
   </crs:ToneCurvePV2012>
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end=\"w\"?>";

#[test]
fn updating_an_attribute_rating_keeps_every_other_byte() {
    assert_eq!(read_rating(LIGHTROOM), Ok(SidecarRating::Valid(2)));
    let updated = with_rating(LIGHTROOM, 0).unwrap();
    assert_eq!(
        updated,
        LIGHTROOM.replace("xmp:Rating=\"2\"", "xmp:Rating=\"0\"")
    );
    assert_eq!(read_rating(&updated), Ok(SidecarRating::Valid(0)));
}

#[test]
fn a_new_sidecar_carries_the_rating_keep_flag_and_marker() {
    let fresh = new_sidecar(4, true, 1_700_000_000_000_000);
    assert_eq!(read_rating(&fresh), Ok(SidecarRating::Valid(4)));
    assert_eq!(read_keep(&fresh), Ok(SidecarKeep::Keep));
    assert_eq!(
        read_marker(&fresh),
        Ok(SidecarMarker::Micros(1_700_000_000_000_000))
    );
    let unflagged = new_sidecar(0, false, 42);
    assert_eq!(read_keep(&unflagged), Ok(SidecarKeep::Unflagged));
    assert_eq!(read_rating(&unflagged), Ok(SidecarRating::Valid(0)));
    assert_eq!(read_marker(&unflagged), Ok(SidecarMarker::Micros(42)));

    // Only the three properties TurboCull writes, so purge can tell this file apart from
    // one another application has added fields to.
    for field in ["xmp:Rating", "xmp:Pick", "turbocull:updated_at"] {
        assert!(fresh.contains(field), "{field}");
    }
}
#[test]
fn a_decision_updates_all_three_properties_and_keeps_every_other_byte() {
    assert_eq!(read_rating(LIGHTROOM), Ok(SidecarRating::Valid(2)));
    let updated = with_decision(LIGHTROOM, 5, Some(true), 1_700_000_000_123_456).unwrap();
    assert_eq!(
            updated,
            LIGHTROOM
                .replace("xmp:Rating=\"2\"", "xmp:Rating=\"5\"")
                .replace(
                    "crs:Exposure2012=\"+0.35\">",
                    "crs:Exposure2012=\"+0.35\" xmp:Pick=\"1\" xmlns:turbocull=\"https://turbocull.org/ns/1.0/\" turbocull:updated_at=\"1700000000123456\">"
                )
        );
    assert_eq!(read_rating(&updated), Ok(SidecarRating::Valid(5)));
    assert_eq!(read_keep(&updated), Ok(SidecarKeep::Keep));
    assert_eq!(
        read_marker(&updated),
        Ok(SidecarMarker::Micros(1_700_000_000_123_456))
    );
    // Another tool's colour label and tone curve survive untouched.
    assert!(updated.contains("xmp:Label=\"Red &amp; blue\""));
    assert!(updated.contains("<crs:ToneCurvePV2012>"));

    // A second export replaces the values in place.
    let again = with_decision(&updated, 1, Some(false), 1_700_000_000_999_999).unwrap();
    assert_eq!(
        again,
        updated
            .replace("xmp:Rating=\"5\"", "xmp:Rating=\"1\"")
            .replace("xmp:Pick=\"1\"", "xmp:Pick=\"0\"")
            .replace("1700000000123456", "1700000000999999")
    );
}

#[test]
fn pick_values_map_to_keep_unflagged_and_rejected() {
    let rated = new_sidecar(3, true, 7);
    assert_eq!(read_keep(&rated), Ok(SidecarKeep::Keep));
    let rejected = rated.replace("xmp:Pick=\"1\"", "xmp:Pick=\"-1\"");
    assert_eq!(read_keep(&rejected), Ok(SidecarKeep::Rejected));
    let other = rated.replace("xmp:Pick=\"1\"", "xmp:Pick=\"yes\"");
    assert_eq!(
        read_keep(&other),
        Ok(SidecarKeep::Unsupported("yes".into()))
    );

    // TurboCull has no rejected state, so `keep: None` leaves another tool's value alone.
    let preserved = with_decision(&rejected, 4, None, 8).unwrap();
    assert_eq!(read_keep(&preserved), Ok(SidecarKeep::Rejected));
    assert!(preserved.contains("xmp:Pick=\"-1\""));
    assert_eq!(read_marker(&preserved), Ok(SidecarMarker::Micros(8)));
}

#[test]
fn an_absent_marker_is_what_another_tools_sidecar_looks_like() {
    // No marker means another tool wrote last, which by design Section 11.2 means the
    // sidecar wins a conflict with the database.
    assert_eq!(read_marker(LIGHTROOM), Ok(SidecarMarker::Absent));
    assert_eq!(
        read_marker(&new_sidecar(1, false, 5)),
        Ok(SidecarMarker::Micros(5))
    );
    let bad = new_sidecar(1, false, 5).replace(
        "turbocull:updated_at=\"5\"",
        "turbocull:updated_at=\"soon\"",
    );
    assert_eq!(
        read_marker(&bad),
        Ok(SidecarMarker::Unsupported("soon".into()))
    );
    assert_eq!(SidecarMarker::Absent.value(), None);
    assert_eq!(SidecarMarker::Micros(5).value(), Some(5));
    assert_eq!(SidecarMarker::Unsupported("x".into()).value(), None);
}

#[test]
fn a_tied_sidecar_wins_import_but_an_older_one_needs_external_fields_and_rebuild() {
    let older = new_sidecar(1, false, 5);
    assert_eq!(sidecar_decision_wins(&older, Some(5), false), Ok(true));
    assert_eq!(sidecar_decision_wins(&older, Some(6), true), Ok(false));
    let external = older.replace(
        "xmp:Rating=\"1\"",
        "xmp:Rating=\"1\" xmp:CreatorTool=\"External editor\"",
    );
    assert_eq!(sidecar_decision_wins(&external, Some(6), false), Ok(false));
    assert_eq!(sidecar_decision_wins(&external, Some(6), true), Ok(true));
}

#[test]
fn two_top_level_properties_of_the_same_kind_are_refused() {
    let twice = LIGHTROOM.replace(
        "<crs:ToneCurvePV2012>",
        "<xmp:Pick>1</xmp:Pick><crs:ToneCurvePV2012>",
    );
    assert_eq!(read_keep(&twice), Ok(SidecarKeep::Keep));
    let ambiguous = LIGHTROOM.replace(
        "<crs:ToneCurvePV2012>",
        "<xmp:Pick>1</xmp:Pick><xmp:Pick>0</xmp:Pick><crs:ToneCurvePV2012>",
    );
    assert_eq!(read_keep(&ambiguous), Err(XmpError::AmbiguousPick));
    assert_eq!(
        with_decision(&ambiguous, 1, Some(true), 1),
        Err(XmpError::AmbiguousPick)
    );
    let structured = LIGHTROOM.replace(
        "<crs:ToneCurvePV2012>",
        "<xmp:Pick><rdf:Alt/></xmp:Pick><crs:ToneCurvePV2012>",
    );
    assert_eq!(
        with_decision(&structured, 1, Some(true), 1),
        Err(XmpError::UnsupportedRatingForm)
    );
}

#[test]
fn element_ratings_and_other_prefixes_are_found_by_namespace() {
    let element = "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description xmlns:a=\"http://ns.adobe.com/xap/1.0/\"><a:Rating> 4 </a:Rating><a:Other>1</a:Other></rdf:Description></rdf:RDF>";
    assert_eq!(read_rating(element), Ok(SidecarRating::Valid(4)));
    let updated = with_rating(element, 5).unwrap();
    assert_eq!(updated, element.replace(" 4 ", "5"));

    let empty_element = element.replace(" 4 ", "");
    assert_eq!(
        with_rating(&empty_element, 3).unwrap(),
        element.replace(" 4 ", "3")
    );
}

#[test]
fn a_missing_rating_is_added_with_a_free_prefix() {
    let bare = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" dc:format=\"image/x-sony-arw\"/></rdf:RDF></x:xmpmeta>";
    assert_eq!(read_rating(bare), Ok(SidecarRating::Absent));
    let updated = with_rating(bare, 3).unwrap();
    assert!(updated.contains(
            "dc:format=\"image/x-sony-arw\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmp:Rating=\"3\"/>"
        ));
    assert_eq!(read_rating(&updated), Ok(SidecarRating::Valid(3)));

    // `xmp` already means something else here, so another prefix is declared.
    let clash = bare.replace(
        "xmlns:dc=",
        "xmlns:xmp=\"urn:other\" xmlns:xap=\"http://ns.adobe.com/xap/1.0/\" xmlns:dc=",
    );
    let updated = with_rating(&clash, 1).unwrap();
    assert!(updated.contains(" xap:Rating=\"1\"/>"));
    assert!(!updated.contains("xmlns:xap=\"http://ns.adobe.com/xap/1.0/\" xap:Rating"));
    assert_eq!(read_rating(&updated), Ok(SidecarRating::Valid(1)));

    let fresh = new_sidecar(4, false, 1);
    assert_eq!(read_rating(&fresh), Ok(SidecarRating::Valid(4)));
    assert_eq!(
        read_rating(&with_rating(&fresh, 0).unwrap()),
        Ok(SidecarRating::Valid(0))
    );
}

#[test]
fn unsupported_and_ambiguous_ratings_are_reported_not_rewritten() {
    let rejected = LIGHTROOM.replace("xmp:Rating=\"2\"", "xmp:Rating=\"-1\"");
    assert_eq!(
        read_rating(&rejected),
        Ok(SidecarRating::Unsupported("-1".into()))
    );
    let fraction = LIGHTROOM.replace("xmp:Rating=\"2\"", "xmp:Rating=\"2.5\"");
    assert_eq!(
        read_rating(&fraction),
        Ok(SidecarRating::Unsupported("2.5".into()))
    );
    let twice = LIGHTROOM.replace(
        "<crs:ToneCurvePV2012>",
        "<xmp:Rating>3</xmp:Rating><crs:ToneCurvePV2012>",
    );
    assert_eq!(read_rating(&twice), Err(XmpError::AmbiguousRating));
    assert_eq!(with_rating(&twice, 1), Err(XmpError::AmbiguousRating));

    // A nested rating belongs to another structure and is left alone.
    let nested = LIGHTROOM.replace(
        "<rdf:li>0, 0</rdf:li>",
        "<rdf:li xmp:Rating=\"5\">0</rdf:li>",
    );
    assert_eq!(read_rating(&nested), Ok(SidecarRating::Valid(2)));

    let structured = LIGHTROOM.replace("xmp:Rating=\"2\"", "").replace(
        "<crs:ToneCurvePV2012>",
        "<xmp:Rating><rdf:Alt/></xmp:Rating><crs:ToneCurvePV2012>",
    );
    assert_eq!(
        with_rating(&structured, 1),
        Err(XmpError::UnsupportedRatingForm)
    );
}

#[test]
fn only_a_property_another_tool_wrote_counts_as_an_extra_field() {
    // A sidecar TurboCull wrote itself carries nothing foreign, before or after an edit.
    let fresh = new_sidecar(4, true, 1_700_000_000_000_000);
    assert!(!has_extra_fields(&fresh));
    assert!(!has_extra_fields(
        &with_decision(&fresh, 2, Some(false), 9).unwrap()
    ));

    // The Lightroom fixture carries a colour label, an exposure and a structured tone
    // curve, so it wins the rebuild conflict rule whatever the marker says.
    assert!(has_extra_fields(LIGHTROOM));
    // Removing TurboCull's marker does not make those fields ours.
    let with_ours = with_decision(LIGHTROOM, 5, Some(true), 7).unwrap();
    assert!(has_extra_fields(&with_ours));
    assert!(has_extra_fields(
        &without_marker(&with_ours).unwrap().unwrap()
    ));

    // A foreign element counts once, however deep its nested content is.
    let structured = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\"><crs:ToneCurvePV2012><rdf:Seq><rdf:li>0, 0</rdf:li></rdf:Seq></crs:ToneCurvePV2012></rdf:Description></rdf:RDF></x:xmpmeta>";
    assert!(has_extra_fields(structured));
    // A foreign attribute counts the same way.
    let one_attribute = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" dc:format=\"image/x-sony-arw\"/></rdf:RDF></x:xmpmeta>";
    assert!(has_extra_fields(one_attribute));

    // `rdf:about` identifies the description itself and is not a field.
    let about_only = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\"/></rdf:RDF></x:xmpmeta>";
    assert!(!has_extra_fields(about_only));

    // A malformed sidecar keeps the marker rule, because it cannot be inspected.
    for text in [
        "",
        "not xml",
        about_only.replace("rdf:RDF", "rdf:Other").as_str(),
    ] {
        assert!(!has_extra_fields(text), "{text}");
    }
}

#[test]
fn malformed_sidecars_are_refused() {
    for text in [
        "",
        "not xml",
        "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description>",
        "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"></rdf:Description></rdf:RDF>",
        "<!DOCTYPE x [<!ENTITY a \"b\">]><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"/>",
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"/>",
    ] {
        assert!(
            matches!(with_rating(text, 1), Err(XmpError::Malformed(_))),
            "{text}"
        );
    }
    let no_description =
        "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"></rdf:RDF>";
    assert_eq!(with_rating(no_description, 1), Err(XmpError::NoDescription));
    assert_eq!(sidecar_text(&[0xff, 0xfe]), Err(XmpError::NotUtf8));
}

#[test]
fn sidecars_associate_by_stem_and_refuse_ambiguous_names() {
    let names = [
        "A.ARW", "A.JPG", "a.XMP", "B.jpg", "B.jpeg", "C.ARW", "C.xmp", "c.xmp", "D.ARW", "E.JPG",
    ];
    let primaries = primary_stems(names);
    let folded = folded_names(
        names
            .map(String::from)
            .into_iter()
            .chain([staged_sidecar_name("x-1", 0)]),
    );
    assert!(!folded.contains_key(&fold_name(&staged_sidecar_name("x-1", 0))));
    let target = |photo| sidecar_target(photo, &primaries, &folded);
    assert_eq!(target("A.ARW"), Ok(SidecarTarget::Existing("a.XMP".into())));
    assert_eq!(target("B.jpg"), Err(AssociationError::SharedStem));
    assert_eq!(target("C.ARW"), Err(AssociationError::CaseTwins));
    assert_eq!(target("D.ARW"), Ok(SidecarTarget::New("D.xmp".into())));
    assert_eq!(target("E.JPG"), Ok(SidecarTarget::New("E.xmp".into())));
    assert_eq!(target("notes.txt"), Err(AssociationError::NotAPhoto));
    let heif = primary_stems(["F.ARW", "f.HIF", "G.HEIC", "H.heif", "H.JPG"]);
    let heif_folded = folded_names(["F.xmp".to_owned()]);
    assert_eq!(
        sidecar_target("F.ARW", &heif, &heif_folded),
        Ok(SidecarTarget::Existing("F.xmp".into()))
    );
    assert_eq!(
        sidecar_target("G.HEIC", &heif, &heif_folded),
        Ok(SidecarTarget::New("G.xmp".into()))
    );
    assert_eq!(
        sidecar_target("H.heif", &heif, &heif_folded),
        Err(AssociationError::SharedStem)
    );
    assert_eq!(content_digest(b"").len(), 71);
    assert!(is_staged_sidecar_name(&staged_sidecar_name("x-1", 2)));
}
