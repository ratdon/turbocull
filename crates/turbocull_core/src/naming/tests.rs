use super::*;

#[test]
fn placeholder_help_lists_every_placeholder_and_each_parses() {
    let listed: Vec<&str> = PLACEHOLDER_HELP.iter().map(|(name, ..)| *name).collect();
    assert_eq!(listed.join(" "), PLACEHOLDERS);
    for (placeholder, ..) in PLACEHOLDER_HELP {
        assert!(NameTemplate::parse(placeholder).is_ok(), "{placeholder}");
    }
}

#[test]
fn decisions_copy_names_are_valid_and_never_the_folder_database() {
    assert_eq!(
        decisions_copy_name("100MSDCF", 1_790_777_703),
        "100MSDCF decisions 2026-09-30 141503Z.turbocull.db"
    );
    for folder in ["", ".turbocull", "CON", "a:b/c", " . "] {
        let name = decisions_copy_name(folder, 0);
        assert!(validate_file_name(&name).is_ok(), "{name}");
        assert_ne!(name, ".turbocull.db");
    }
    assert_eq!(
        decisions_copy_name("a:b", 0),
        "a_b decisions 1970-01-01 000000Z.turbocull.db"
    );
}

fn fields<'a>(name: &'a str, time: Option<&'a str>) -> NameFields<'a> {
    NameFields {
        current_name: name,
        original_name: None,
        capture_time: time,
        capture_subsec: Some("042"),
        camera_model: Some("ILCE-1"),
        exposure: Exposure::default(),
    }
}

#[test]
fn exposure_placeholders_render_filename_safe_values_or_refuse_when_unknown() {
    use crate::discovery::Ratio;
    let template = NameTemplate::parse("ISO{iso}_f{aperture}_{shutter}s_{focal}mm").unwrap();
    let mut photo = fields("A.ARW", None);
    photo.exposure = Exposure {
        iso: Some(6400),
        f_number: Ratio::new(28, 10),
        exposure_time: Ratio::new(1, 250),
        focal_length: Ratio::new(240, 10),
    };
    let stem = template.render(&photo, 1).unwrap();
    assert_eq!(stem, "ISO6400_f2.8_1-250s_24mm");
    assert!(validate_file_name(&format!("{stem}.ARW")).is_ok());
    photo.exposure.exposure_time = Ratio::new(25, 10);
    photo.exposure.f_number = Ratio::new(11, 1);
    assert_eq!(template.render(&photo, 1).unwrap(), "ISO6400_f11_2.5s_24mm");
    for (placeholder, field) in [
        ("{iso}", "ISO"),
        ("{aperture}", "aperture"),
        ("{shutter}", "shutter speed"),
        ("{focal}", "focal length"),
    ] {
        assert_eq!(
            NameTemplate::parse(placeholder)
                .unwrap()
                .render(&fields("B.ARW", None), 1),
            Err(NamingError::MissingField {
                field,
                photo: "B.ARW".into()
            })
        );
    }
}

#[test]
fn templates_render_capture_fields_and_padded_sequences() {
    let template = NameTemplate::parse("{date}_{time}.{subsec}_{model}_{seq:4}_{name}").unwrap();
    assert!(template.uses_sequence());
    assert_eq!(
        template
            .render(&fields("DSC001.ARW", Some("2026:09:29 07:08:09")), 12)
            .unwrap(),
        "2026-09-29_070809.042_ILCE-1_0012_DSC001"
    );
    let original = NameTemplate::parse("{original}-{seq}").unwrap();
    let mut renamed = fields("trip.ARW", None);
    assert_eq!(original.render(&renamed, 3).unwrap(), "trip-3");
    renamed.original_name = Some("DSC001.ARW");
    assert_eq!(original.render(&renamed, 3).unwrap(), "DSC001-3");
}

#[test]
fn custom_date_and_time_formats_render_route_and_avoid_repeats() {
    let photo = fields("DSC001.ARW", Some("2026:09:29 07:08:09"));
    for (template, expected) in [
        ("{date:dd-MM-yyyy}_{seq}", "29-09-2026_1"),
        ("{date:yyyy_MM_dd}", "2026_09_29"),
        ("{time:HH-mm-ss}", "07-08-09"),
        ("{datetime}", "2026-09-29_070809"),
        ("{datetime:yyMMdd HHmm}", "260929 0708"),
    ] {
        assert_eq!(
            NameTemplate::parse(template)
                .unwrap()
                .render(&photo, 1)
                .unwrap(),
            expected,
            "{template}"
        );
    }
    assert_eq!(
        NameTemplate::parse("{date:YYYY}"),
        Err(NamingError::InvalidDateFormat("YYYY".into()))
    );
    assert_eq!(
        NameTemplate::parse("{model:x}"),
        Err(NamingError::UnknownPlaceholder("model:x".into()))
    );
    // A timezone conversion applies before the custom format, as for {date} and {time}.
    let shifted = NameTemplate::parse("{date:dd.MM}")
        .unwrap()
        .with_time_shift(Some(TimeShift::parse("+00:00", "-08:00").unwrap()));
    assert_eq!(shifted.render(&photo, 1).unwrap(), "28.09");
    // The repeat guard recognizes the template's own format, one second either way.
    let guarded = NameTemplate::parse("{date:dd-MM-yyyy}_{name}").unwrap();
    let again = fields("29-09-2026_DSC001.ARW", Some("2026:09:29 07:08:09"));
    let rendered = guarded.render_detailed(&again, 1).unwrap();
    assert_eq!(rendered.stem, "29-09-2026_DSC001");
    let suffixed = NameTemplate::parse("{name}_{time:HH.mm.ss}").unwrap();
    let again = fields("DSC001_07.08.10.ARW", Some("2026:09:29 07:08:09"));
    let rendered = suffixed.render_detailed(&again, 1).unwrap();
    assert_eq!(rendered.stem, "DSC001_07.08.09");
    assert_eq!(rendered.removed, ["_07.08.10"]);
    // Another photo's date is never removed.
    let other = fields("01-01-2020_DSC001.ARW", Some("2026:09:29 07:08:09"));
    assert_eq!(
        guarded.render(&other, 1).unwrap(),
        "29-09-2026_01-01-2020_DSC001"
    );
}

#[test]
fn invalid_templates_and_missing_metadata_are_errors() {
    assert_eq!(NameTemplate::parse("  "), Err(NamingError::Empty));
    assert_eq!(
        NameTemplate::parse("{date"),
        Err(NamingError::UnclosedPlaceholder)
    );
    assert_eq!(
        NameTemplate::parse("{lens}"),
        Err(NamingError::UnknownPlaceholder("lens".into()))
    );
    assert!(NameTemplate::parse("{seq:0}").is_err());
    let date = NameTemplate::parse("{date}").unwrap();
    for time in [
        None,
        Some("0000:00:00 00:00:00"),
        Some("2026-09-29 07:08:09"),
    ] {
        assert_eq!(
            date.render(&fields("A.ARW", time), 1),
            Err(NamingError::MissingField {
                field: "capture time",
                photo: "A.ARW".into()
            })
        );
    }
}

#[test]
fn a_named_zone_reads_the_offset_in_force_at_each_photo() {
    let render = |from: &str, to: &str, time: &str| {
        NameTemplate::parse("{date}_{time}")
            .unwrap()
            .with_time_shift(Some(TimeShift::parse(from, to).unwrap()))
            .render(&fields("A.ARW", Some(time)), 1)
    };
    // Berlin is +01:00 in January and +02:00 in July, so the same clock reading names a
    // different Tokyo time in each. That is the whole reason a zone is more than an offset.
    assert_eq!(
        render("Europe/Berlin", "Asia/Tokyo", "2026:01:15 12:00:00").unwrap(),
        "2026-01-15_200000"
    );
    assert_eq!(
        render("Europe/Berlin", "Asia/Tokyo", "2026:07:15 12:00:00").unwrap(),
        "2026-07-15_190000"
    );
    // A fixed offset is one offset all year, which is exactly what differs here.
    assert_eq!(
        render("+01:00", "Asia/Tokyo", "2026:07:15 12:00:00").unwrap(),
        "2026-07-15_200000"
    );
    // Either side may be the named one, and going east to west crosses a day correctly.
    assert_eq!(
        render("Asia/Tokyo", "Pacific/Honolulu", "2026:07:16 07:30:00").unwrap(),
        "2026-07-15_123000"
    );
    assert_eq!(
        render("europe/berlin", "utc", "2026:01:15 12:00:00").unwrap(),
        "2026-01-15_110000"
    );
    // A zone the daylight rules have not reached yet, and one that never keeps daylight.
    assert_eq!(
        render("Asia/Kolkata", "UTC", "2026:07:15 12:00:00").unwrap(),
        "2026-07-15_063000"
    );
    assert_eq!(
        render("America/Phoenix", "UTC", "2026:01:15 12:00:00").unwrap(),
        "2026-01-15_190000"
    );
    let shift = TimeShift::parse("Europe/Berlin", "Asia/Tokyo").unwrap();
    assert_eq!(shift.from_zone().label(), "Europe/Berlin");
    assert_eq!(shift.to_zone().label(), "Asia/Tokyo");
    assert_eq!(
        TimeShift::parse("+05:30", "-08:00")
            .unwrap()
            .from_zone()
            .label(),
        "+05:30"
    );
}

#[test]
fn a_repeated_or_skipped_local_hour_is_refused_rather_than_guessed() {
    let render = |from: &str, time: &str| {
        NameTemplate::parse("{date}_{time}")
            .unwrap()
            .with_time_shift(Some(TimeShift::parse(from, "UTC").unwrap()))
            .render(&fields("A.ARW", Some(time)), 1)
    };
    // 2026-11-01 01:30 happens twice in New York, once at -04:00 and once at -05:00, so
    // neither name is the photo's without being told which.
    let Err(NamingError::AmbiguousLocalTime {
        zone,
        time,
        first,
        second,
    }) = render("America/New_York", "2026:11:01 01:30:00")
    else {
        panic!("the repeated hour must be refused");
    };
    assert_eq!(zone, "America/New_York");
    assert_eq!(time, "2026:11:01 01:30:00");
    let mut offsets = [first, second];
    offsets.sort();
    assert_eq!(offsets, ["-04:00", "-05:00"]);

    // 2026-03-08 02:30 never happens in New York: the clocks jump from 02:00 to 03:00.
    assert_eq!(
        render("America/New_York", "2026:03:08 02:30:00"),
        Err(NamingError::NonexistentLocalTime {
            zone: "America/New_York".into(),
            time: "2026:03:08 02:30:00".into()
        })
    );
    // The same clock reading is ordinary once the user gives the offset instead, which is
    // what the two refusals ask for.
    assert_eq!(
        render("-04:00", "2026:11:01 01:30:00").unwrap(),
        "2026-11-01_053000"
    );
    assert_eq!(
        render("-05:00", "2026:03:08 02:30:00").unwrap(),
        "2026-03-08_073000"
    );
    // A zone with no daylight saving has no such hour to refuse.
    assert_eq!(
        render("America/Phoenix", "2026:11:01 01:30:00").unwrap(),
        "2026-11-01_083000"
    );
    // Nor does the **To** side: a real instant maps to exactly one offset, so naming a
    // repeated local hour in the target zone needs no choice either.
    assert_eq!(
        NameTemplate::parse("{date}_{time}")
            .unwrap()
            .with_time_shift(Some(TimeShift::parse("UTC", "America/New_York").unwrap()))
            .render(&fields("A.ARW", Some("2026:11:01 05:30:00")), 1)
            .unwrap(),
        "2026-11-01_013000"
    );
}

#[test]
fn a_template_that_never_formats_a_date_never_reports_a_conversion_problem() {
    let shift = TimeShift::parse("America/New_York", "UTC").unwrap();
    let name_only = NameTemplate::parse("{name}_{seq}")
        .unwrap()
        .with_time_shift(Some(shift));
    // A repeated hour the template does not print is none of the template's business.
    assert_eq!(
        name_only
            .render(&fields("A.ARW", Some("2026:11:01 01:30:00")), 7)
            .unwrap(),
        "A_7"
    );
    assert_eq!(name_only.render(&fields("A.ARW", None), 7).unwrap(), "A_7");
}

#[test]
fn zone_names_are_searchable_and_every_suggestion_names_a_real_zone() {
    let names = time_zone_names();
    assert!(names.len() > 300, "{}", names.len());
    assert!(
        names.windows(2).all(|pair| pair[0] < pair[1]),
        "sorted and deduplicated"
    );
    assert!(names.contains(&"Europe/Berlin") && names.contains(&"UTC"));
    assert_eq!(
        search_time_zones("").len(),
        names.len(),
        "empty matches all"
    );
    let regions = time_zones_by_region();
    assert_eq!(
        regions.iter().map(|(_, zones)| zones.len()).sum::<usize>(),
        names.len(),
        "every zone in exactly one region"
    );
    assert!(regions.iter().any(|(region, _)| *region == "America"));
    assert!(regions.iter().any(|(region, _)| *region == "Asia"));
    assert_eq!(regions.last().map(|(region, _)| *region), Some("Other"));
    assert!(regions.last().unwrap().1.contains(&"UTC"));
    for offset in COMMON_UTC_OFFSETS {
        assert!(parse_utc_offset(offset).is_ok(), "{offset}");
    }
    for query in [
        "berlin",
        "BERLIN",
        "new yo",
        "tokyo",
        "america/",
        "nosuchzone",
    ] {
        let found = search_time_zones(query);
        assert!(found.len() <= names.len(), "{query}");
        for name in &found {
            assert_eq!(
                TimeZone::parse(name).map(|zone| zone.label()),
                Ok((*name).to_owned()),
                "{query} -> {name}"
            );
        }
    }
    assert!(search_time_zones("new yo").contains(&"America/New_York"));
    assert!(search_time_zones("berlin").contains(&"Europe/Berlin"));
    assert!(search_time_zones("europe/ber").first() == Some(&"Europe/Berlin"));
    assert!(search_time_zones("nosuchzone").is_empty());
    assert!(!TIME_ZONE_DATABASE.is_empty());
}

#[test]
fn a_zone_row_label_shows_the_offset_at_the_given_instant() {
    let at = |month, day| {
        NaiveDate::from_ymd_opt(2026, month, day)
            .unwrap()
            .and_hms_opt(12, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp()
    };
    let (winter, summer) = (at(1, 15), at(7, 15));
    let label = |name, when| zone_offset_label(name, when);
    assert_eq!(label("Europe/Berlin", winter).as_deref(), Some("UTC+01:00"));
    assert_eq!(label("Europe/Berlin", summer).as_deref(), Some("UTC+02:00"));
    assert_eq!(label("asia/kolkata", summer).as_deref(), Some("UTC+05:30"));
    assert_eq!(
        label("America/St_Johns", winter).as_deref(),
        Some("UTC-03:30")
    );
    assert_eq!(label("UTC", winter).as_deref(), Some("UTC+00:00"));
    assert_eq!(
        label("+05:30", winter),
        None,
        "a fixed offset is its own label"
    );
    assert_eq!(label("Nowhere/Zone", winter), None);
    assert_eq!(label("Europe/Berlin", i64::MAX), None);
}

#[test]
fn the_from_zone_is_offered_only_from_an_unambiguous_exif_offset() {
    assert_eq!(
        exif_offset_timezone(Some(" +09:30 ")),
        Some(TimeZone::Fixed(570))
    );
    assert_eq!(
        exif_offset_timezone(Some("-05:00")),
        Some(TimeZone::Fixed(-300))
    );
    // Absent, blank, malformed, or a zone name is never turned into a zone: a guess here
    // would silently mis-date every generated name.
    for refused in [None, Some(""), Some("   "), Some("UTC"), Some("+9:30")] {
        assert_eq!(exif_offset_timezone(refused), None, "{refused:?}");
    }
    // A zone name is a real zone, but it is not what an EXIF offset field can be assumed
    // to mean, so it is not offered as a prefill.
    assert_eq!(exif_offset_timezone(Some("Europe/Berlin")), None);
    assert_eq!(
        TimeZone::parse("Europe/Berlin").unwrap().label(),
        "Europe/Berlin"
    );
}

#[test]
fn an_unknown_zone_is_named_in_the_error() {
    assert_eq!(
        TimeShift::parse("Mars/Olympus_Mons", "UTC"),
        Err(NamingError::UnknownTimeZone("Mars/Olympus_Mons".into()))
    );
    assert_eq!(
        TimeShift::parse("+01:00", "Mars/Olympus_Mons"),
        Err(NamingError::UnknownTimeZone("Mars/Olympus_Mons".into()))
    );
    // `parse_utc_offset` is still the plain offset parser it always was.
    assert_eq!(
        parse_utc_offset("Mars/Olympus_Mons"),
        Err(NamingError::InvalidOffset("Mars/Olympus_Mons".into()))
    );
}

#[test]
fn a_picker_row_with_its_shown_offset_parses_as_the_named_zone() {
    let berlin = TimeZone::parse("Europe/Berlin").unwrap();
    // Winter and summer offsets are both kept by the zone; the name still decides per photo.
    assert_eq!(TimeZone::parse("Europe/Berlin (UTC+01:00)"), Ok(berlin));
    assert_eq!(TimeZone::parse(" europe/berlin (UTC+02:00) "), Ok(berlin));
    assert_eq!(TimeZone::parse("UTC (UTC+00:00)").unwrap().label(), "UTC");
    assert_eq!(
        TimeShift::parse("Asia/Kolkata (UTC+05:30)", "+08:00")
            .unwrap()
            .from_zone()
            .label(),
        "Asia/Kolkata"
    );
    assert_eq!(
        split_zone_label("Asia/Kolkata (UTC+05:30)"),
        ("Asia/Kolkata", Some("+05:30"))
    );
    assert_eq!(split_zone_label(" +05:30 "), ("+05:30", None));
    // A shown offset the zone never keeps conflicts with the name, so it is refused.
    for conflicting in [
        "Asia/Kolkata (UTC+09:00)",
        "Europe/Berlin (UTC+05:30)",
        "Asia/Kolkata (UTC+5:30)",
        "+05:30 (UTC+05:30)",
    ] {
        assert_eq!(
            TimeZone::parse(conflicting),
            Err(NamingError::UnknownTimeZone(conflicting.into())),
            "{conflicting}"
        );
    }
}

#[test]
fn timezone_conversion_changes_only_generated_date_and_time() {
    assert_eq!(parse_utc_offset("+05:30"), Ok(330));
    assert_eq!(parse_utc_offset(" -08:00 "), Ok(-480));
    for bad in [
        "5:30", "+5:30", "+14:30", "+15:00", "+05:60", "UTC", "+05-30",
    ] {
        assert!(parse_utc_offset(bad).is_err(), "{bad}");
    }
    let shift = TimeShift::parse("+00:00", "-08:00").unwrap();
    let template = NameTemplate::parse("{date}_{time}.{subsec}")
        .unwrap()
        .with_time_shift(Some(shift));
    assert_eq!(
        template
            .render(&fields("A.ARW", Some("2026:03:01 03:15:09")), 1)
            .unwrap(),
        "2026-02-28_191509.042"
    );
    let east = template.with_time_shift(Some(TimeShift::parse("-10:00", "+14:00").unwrap()));
    assert_eq!(
        east.render(&fields("A.ARW", Some("2024:12:31 12:00:00")), 1)
            .unwrap(),
        "2025-01-01_120000.042"
    );
    assert_eq!(
        east.render(&fields("A.ARW", Some("2024:02:28 12:00:00")), 1)
            .unwrap(),
        "2024-02-29_120000.042"
    );
    for invalid in [
        "2026:02:30 00:00:00",
        "2026:13:01 00:00:00",
        "0000:00:00 00:00:00",
    ] {
        assert!(matches!(
            east.render(&fields("A.ARW", Some(invalid)), 1),
            Err(NamingError::MissingField { .. })
        ));
    }
    for days in [-800_000_i64, -1, 0, 59, 365 * 30 + 7, 2_900_000] {
        let (year, month, day) = civil_from_days(days);
        let back = NaiveDate::from_ymd_opt(year as i32, month as u32, day as u32)
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .map(|local| local.and_utc().timestamp() / 86_400);
        assert_eq!(back, Some(days), "{days}");
    }
}

#[test]
fn repeated_name_parts_are_not_added_again() {
    let time = Some("2026:02:26 14:59:40");
    let full = NameTemplate::parse("{date}_{time}_{name}").unwrap();
    let render = |template: &NameTemplate, name: &str| {
        template.render_detailed(&fields(name, time), 1).unwrap()
    };
    assert_eq!(
        render(&full, "DSC08971.ARW").stem,
        "2026-02-26_145940_DSC08971"
    );
    let again = render(&full, "2026-02-26_145940_DSC08971.ARW");
    assert_eq!(again.stem, "2026-02-26_145940_DSC08971");
    assert_eq!(again.removed, ["2026-02-26_145940_"]);
    for (name, removed) in [
        ("20260226_145941_DSC08971.ARW", "20260226_145941_"),
        ("2026_02_26 14.59.39-DSC08971.ARW", "2026_02_26 14.59.39-"),
        ("DSC08971_2026-02-26-14-59-40.ARW", "_2026-02-26-14-59-40"),
    ] {
        let result = render(&full, name);
        assert_eq!(result.stem, "2026-02-26_145940_DSC08971", "{name}");
        assert_eq!(result.removed, [removed], "{name}");
    }

    let date = NameTemplate::parse("{date}_{name}").unwrap();
    assert_eq!(
        render(&date, "DSC08971-20260226.ARW").stem,
        "2026-02-26_DSC08971"
    );
    let partial = render(&date, "20260226_145940_DSC08971.ARW");
    assert_eq!(partial.stem, "2026-02-26_145940_DSC08971");
    assert_eq!(partial.removed, ["20260226_"]);
    for unrelated in ["20250101_DSC.ARW", "20260228_DSC.ARW", "145940_DSC.ARW"] {
        let result = render(&date, unrelated);
        assert!(result.removed.is_empty(), "{unrelated}");
        assert_eq!(
            result.stem,
            format!("2026-02-26_{}", &unrelated[..unrelated.len() - 4])
        );
    }
    let clock = NameTemplate::parse("{time}_{name}").unwrap();
    assert_eq!(render(&clock, "14.59.40_DSC.ARW").stem, "145940_DSC");
    assert_eq!(
        render(&clock, "2026-02-26_DSC.ARW").stem,
        "145940_2026-02-26_DSC"
    );
    assert_eq!(
        render(&date, "2026-02-26.ARW").stem,
        "2026-02-26_2026-02-26"
    );

    let off = full.clone().with_repeat_guard(false);
    assert_eq!(
        render(&off, "2026-02-26_145940_DSC08971.ARW").stem,
        "2026-02-26_145940_2026-02-26_145940_DSC08971"
    );
    let shifted = full
        .clone()
        .with_time_shift(Some(TimeShift::parse("+00:00", "+01:00").unwrap()));
    let first = render(&shifted, "2026-02-26_145940_DSC.ARW");
    assert_eq!(first.stem, "2026-02-26_155940_DSC");
    let second = render(&shifted, "2026-02-26_155940_DSC.ARW");
    assert_eq!(second.stem, "2026-02-26_155940_DSC");
    let sequence = NameTemplate::parse("trip_{seq:3}_{name}").unwrap();
    assert_eq!(render(&sequence, "trip_001_A.ARW").stem, "trip_001_A");
    assert_eq!(
        render(&sequence, "trip_004_A.ARW").stem,
        "trip_001_trip_004_A"
    );
    let twice = NameTemplate::parse("{date}_{name}_{name}").unwrap();
    assert!(render(&twice, "2026-02-26_A.ARW").removed.is_empty());
}

#[test]
fn file_names_are_checked_for_every_desktop_platform() {
    for good in ["DSC001.ARW", "trip 2026-09-29 (1).ARW", "a.b.ARW"] {
        assert_eq!(validate_file_name(good), Ok(()), "{good}");
    }
    for bad in [
        "",
        ".",
        "..",
        "a/b.ARW",
        "a\\b.ARW",
        "a:b.ARW",
        "a?.ARW",
        "name.",
        "name ",
        "CON.ARW",
        "com1.arw",
        "LPT9.jpg",
        ".turbocull.db",
        "tab\t.ARW",
    ] {
        assert!(validate_file_name(bad).is_err(), "{bad:?}");
    }
    assert!(validate_file_name("COM10.ARW").is_ok());
    assert!(validate_file_name(&"x".repeat(256)).is_err());
}

#[test]
fn a_named_zone_matches_the_utc_side_lookup_across_a_whole_year_of_transitions() {
    use super::timezone::LocalTime;
    // Northern and southern DST, a 30-minute DST shift, a 45-minute zone, a zone that
    // dropped DST in 2019, and one without DST.
    let zones = [
        "Europe/Berlin",
        "America/New_York",
        "Australia/Sydney",
        "Australia/Lord_Howe",
        "Pacific/Chatham",
        "America/Sao_Paulo",
        "Asia/Kolkata",
    ];
    let start = NaiveDate::from_ymd_opt(2020, 1, 1)
        .unwrap()
        .and_hms_opt(0, 0, 0)
        .unwrap();
    for name in zones {
        let zone: Tz = name.parse().unwrap();
        let named = TimeZone::Named(zone);
        let (mut transitions, mut ambiguous) = (0, 0);
        let mut previous = None;
        for step in 0..(366 * 48) {
            let utc = start + Duration::minutes(30 * step);
            let expected = zone.offset_from_utc_datetime(&utc).fix().local_minus_utc();
            assert_eq!(named.offset_at_utc(utc), expected, "{name} {utc}");
            transitions += usize::from(previous.is_some_and(|offset| offset != expected));
            previous = Some(expected);
            let local = utc + Duration::seconds(i64::from(expected));
            match named.offset_at_local(local) {
                Ok(offset) => assert_eq!(offset, expected, "{name} {local}"),
                Err(LocalTime::Ambiguous(first, second)) => {
                    ambiguous += 1;
                    let label = format_offset(i64::from(expected) / 60);
                    assert!(label == first || label == second, "{name} {local}");
                }
                Err(LocalTime::Nonexistent) => panic!("{name} {local} is a real instant"),
            }
        }
        let observes_dst = !matches!(name, "Asia/Kolkata" | "America/Sao_Paulo");
        assert_eq!(transitions > 0, observes_dst, "{name}");
        assert_eq!(ambiguous > 0, observes_dst, "{name}");
    }
}
