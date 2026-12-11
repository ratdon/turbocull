use super::*;

mod bundle_cases;
mod collision_cases;
mod extension_cases;
mod rename_cases;

fn photo(name: &str, version: u8) -> TransferPhoto {
    TransferPhoto {
        metadata_hash: format!("hash-{name}"),
        relative_path: name.into(),
        original_filename: None,
        capture_time: Some("2026:09:29 10:00:00".into()),
        capture_subsec: Some("12".into()),
        capture_offset: None,
        camera_model: Some("ILCE-1".into()),
        camera_serial: None,
        file_size: Some(10),
        iso: None,
        aperture: Some(2.8),
        exposure_seconds: None,
        focal_length_mm: None,
        rating: 4,
        tagged: true,
        created_at: 1,
        updated_at: 2,
        file_version: vec![version],
        stack: None,
    }
}

fn entry(name: &str, version: u8) -> SourceEntry {
    SourceEntry {
        name: name.into(),
        size: 10 + u64::from(version),
        version: vec![version],
    }
}

fn names(bundle: &PlannedBundle) -> Vec<&str> {
    bundle
        .files
        .iter()
        .map(|file| file.destination_name.as_str())
        .collect()
}

fn plan(
    kind: TransferKind,
    photos: Vec<TransferPhoto>,
    source: &[SourceEntry],
    occupied: &HashSet<String>,
    policy: CollisionPolicy,
    naming: Option<&NameTemplate>,
) -> Result<TransferPlan, TransferError> {
    plan_transfer(PlanRequest {
        operation_id: "op",
        kind,
        photos,
        source,
        occupied,
        policy,
        choices: &HashMap::new(),
        naming,
        sequence_start: 1,
        sequence_numbers: None,
        replaceable: &HashMap::new(),
        sync_decisions_sidecars_companions: true,
        extension: &crate::transfer::ExtensionChange::Keep,
    })
}

fn copy(
    photos: Vec<TransferPhoto>,
    source: &[SourceEntry],
    occupied: &HashSet<String>,
    policy: CollisionPolicy,
) -> Result<TransferPlan, TransferError> {
    plan(TransferKind::Copy, photos, source, occupied, policy, None)
}
