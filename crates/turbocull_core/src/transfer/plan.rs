//! The transfer planner: bundles, names, collisions and placements.

use super::*;

pub(super) struct Candidate<'a> {
    photo: TransferPhoto,
    /// Source entry and the byte length of its suffix after the stem (0 for the ARW).
    members: Vec<(&'a SourceEntry, usize)>,
    stem: String,
    original_stem: String,
    extension: String,
    original_extension: String,
}

impl Candidate<'_> {
    pub(super) fn names(&self, stem: &str) -> Vec<String> {
        self.members
            .iter()
            .map(|(entry, suffix)| {
                if stem == self.original_stem && self.extension == self.original_extension {
                    entry.name.clone()
                } else if *suffix == 0 {
                    format!("{stem}{}", self.extension)
                } else {
                    format!("{stem}{}", &entry.name[entry.name.len() - suffix..])
                }
            })
            .collect()
    }
}

/// Plans a copy, move, or in-folder rename. An ARW's companions are same-stem
/// `.jpg`/`.jpeg`/`.hif`/`.heic`/`.heif`/`.xmp` files and `<name>.ARW.xmp`; a JPEG or HEIF
/// primary's are same-stem `.xmp` and `<name>.<ext>.xmp`. A companion stem shared by two
/// primaries is refused rather than guessed, and a JPEG or HEIF with a same-stem ARW is that
/// ARW's companion, never a photo of its own. Sequence numbers follow capture order
/// (Unknown last), then locator.
pub fn plan_transfer(request: PlanRequest<'_>) -> Result<TransferPlan, TransferError> {
    let PlanRequest {
        operation_id,
        kind,
        mut photos,
        source,
        occupied,
        policy,
        choices,
        naming,
        sequence_start,
        sequence_numbers,
        replaceable,
        sync_decisions_sidecars_companions,
        extension: extension_change,
    } = request;
    if !valid_operation_id(operation_id) || operation_id.ends_with("-src") {
        return Err(TransferError::InvalidOperationId);
    }
    if let ExtensionChange::Custom(custom) = extension_change {
        ExtensionChange::custom(custom)?;
    }
    if kind == TransferKind::Rename
        && std::iter::once(&policy)
            .chain(choices.values())
            .any(|policy| *policy == CollisionPolicy::Replace)
    {
        return Err(TransferError::ReplaceUnsupported);
    }
    let taken = |name: &str, folded: &str, replacing: bool| {
        occupied.contains(folded) && !(replacing && replaceable.contains_key(name))
    };
    if photos.is_empty() {
        return Err(TransferError::EmptySelection);
    }
    photos.sort_by_key(capture_order);
    let by_name: HashMap<&str, &SourceEntry> = source
        .iter()
        .map(|entry| (entry.name.as_str(), entry))
        .collect();
    let mut by_folded: HashMap<String, Vec<&SourceEntry>> = HashMap::new();
    let mut arw_stems: HashMap<String, usize> = HashMap::new();
    let mut rendered_stems: HashMap<String, usize> = HashMap::new();
    for entry in source {
        by_folded
            .entry(fold_name(&entry.name))
            .or_default()
            .push(entry);
        if let Some((format, length)) = PhotoFormat::of(&entry.name) {
            let stems = if format.is_rendered() {
                &mut rendered_stems
            } else {
                &mut arw_stems
            };
            *stems
                .entry(fold_name(&entry.name[..entry.name.len() - length]))
                .or_default() += 1;
        }
    }

    let mut selected: HashSet<String> = HashSet::new();
    let mut candidates = Vec::with_capacity(photos.len());
    for (index, photo) in photos.into_iter().enumerate() {
        let name = photo.relative_path.clone();
        let Some((format, extension_length)) = PhotoFormat::of(&name).filter(|_| valid_name(&name))
        else {
            return Err(TransferError::NotRootArw(name));
        };
        let entry = by_name
            .get(name.as_str())
            .ok_or_else(|| TransferError::SourceMissing(name.clone()))?;
        if !selected.insert(name.clone()) {
            return Err(TransferError::DuplicateSelection(name));
        }
        if entry.version != photo.file_version || entry.version.is_empty() {
            return Err(TransferError::SourceChanged(name));
        }
        let (stem, extension) = name.split_at(name.len() - extension_length);
        let folded_stem = fold_name(stem);
        let stem_count = |stems: &HashMap<String, usize>| stems.get(&folded_stem).copied();
        let mut companions: Vec<(&SourceEntry, usize)> = Vec::new();
        if sync_decisions_sidecars_companions {
            let companion_extensions: &[&str] = if format.is_rendered() {
                &RENDERED_COMPANION_EXTENSIONS
            } else {
                &RAW_COMPANION_EXTENSIONS
            };
            let lookups = companion_extensions
                .iter()
                .map(|extension| (format!("{folded_stem}.{extension}"), extension.len() + 1))
                .chain([(format!("{}.xmp", fold_name(&name)), extension_length + 4)]);
            for (candidate, suffix) in lookups {
                if let Some(entries) = by_folded.get(&candidate) {
                    companions.extend(entries.iter().map(|entry| (*entry, suffix)));
                }
            }
        }
        if sync_decisions_sidecars_companions {
            let primaries = if !format.is_rendered() {
                stem_count(&arw_stems).unwrap_or(0)
            } else if stem_count(&arw_stems).is_some() {
                return Err(TransferError::AmbiguousCompanion(name));
            } else {
                stem_count(&rendered_stems).unwrap_or(0)
            };
            if !companions.is_empty() && primaries > 1 {
                return Err(TransferError::AmbiguousCompanion(name));
            }
            if companions
                .iter()
                .any(|(entry, suffix)| !entry.name.is_char_boundary(entry.name.len() - suffix))
            {
                return Err(TransferError::AmbiguousCompanion(name));
            }
            companions.sort_by(|left, right| left.0.name.cmp(&right.0.name));
            companions.dedup_by(|left, right| left.0.name == right.0.name);
            if companions.len() + 1 > MAX_BUNDLE_FILES {
                return Err(TransferError::AmbiguousCompanion(name));
            }
        }
        let number = sequence_numbers
            .and_then(|numbers| numbers.get(&name).copied())
            .unwrap_or_else(|| sequence_start.saturating_add(index as u64));
        let desired = match naming {
            Some(template) => template
                .render(&name_fields(&photo), number)
                .map_err(TransferError::Naming)?,
            None => stem.to_owned(),
        };
        let candidate = Candidate {
            members: std::iter::once((*entry, 0)).chain(companions).collect(),
            photo,
            stem: desired,
            original_stem: stem.to_owned(),
            extension: extension_change.apply(extension),
            original_extension: extension.to_owned(),
        };
        if naming.is_some() || candidate.extension != candidate.original_extension {
            for name in candidate.names(&candidate.stem) {
                validate_file_name(&name).map_err(TransferError::Naming)?;
            }
        }
        let unchanged = candidate
            .names(&candidate.stem)
            .iter()
            .zip(&candidate.members)
            .all(|(new, (entry, _))| *new == entry.name);
        if !(kind == TransferKind::Rename && unchanged) {
            candidates.push(candidate);
        }
    }

    let policies: Vec<CollisionPolicy> = candidates
        .iter()
        .map(|candidate| {
            choices
                .get(&candidate.photo.relative_path)
                .copied()
                .unwrap_or(policy)
        })
        .collect();
    let mut asked: Vec<(usize, BundleCollision)> = Vec::new();
    let mut excluded: HashSet<usize> = HashSet::new();
    let chosen = loop {
        let vacated: HashSet<String> = if kind == TransferKind::Rename {
            candidates
                .iter()
                .enumerate()
                .filter(|(index, _)| !excluded.contains(index))
                .flat_map(|(_, candidate)| candidate.members.iter())
                .map(|(entry, _)| fold_name(&entry.name))
                .collect()
        } else {
            HashSet::new()
        };
        let mut claimed: HashSet<String> = HashSet::new();
        let mut collisions = Vec::new();
        let mut next_excluded = excluded.clone();
        let mut chosen: Vec<Option<String>> = vec![None; candidates.len()];
        for (index, candidate) in candidates.iter().enumerate() {
            if excluded.contains(&index) {
                continue;
            }
            let policy = policies[index];
            let replacing = policy == CollisionPolicy::Replace;
            let collides = |name: &String| {
                let folded = fold_name(name);
                (taken(name, &folded, replacing) && !vacated.contains(&folded))
                    || claimed.contains(&folded)
            };
            let free = |stem: &str| !candidate.names(stem).iter().any(collides);
            let mut stems = vec![candidate.stem.clone()];
            if policy == CollisionPolicy::KeepBoth {
                stems.extend((1..=MAX_KEEP_BOTH_SUFFIX).map(|n| format!("{}-{n}", candidate.stem)));
            }
            match stems.into_iter().find(|stem| free(stem)) {
                Some(stem) => {
                    if policy == CollisionPolicy::KeepBoth {
                        for name in candidate.names(&stem) {
                            validate_file_name(&name).map_err(TransferError::Naming)?;
                        }
                    }
                    claimed.extend(candidate.names(&stem).iter().map(|name| fold_name(name)));
                    chosen[index] = Some(stem);
                }
                None if policy == CollisionPolicy::Skip => {
                    next_excluded.insert(index);
                }
                None if policy == CollisionPolicy::Ask => {
                    next_excluded.insert(index);
                    let names: Vec<String> = candidate
                        .names(&candidate.stem)
                        .into_iter()
                        .filter(collides)
                        .collect();
                    let replaceable = kind != TransferKind::Rename
                        && names.iter().all(|name| {
                            replaceable.contains_key(name) && !claimed.contains(&fold_name(name))
                        });
                    asked.push((
                        index,
                        BundleCollision {
                            source: candidate.photo.relative_path.clone(),
                            names,
                            replaceable,
                        },
                    ));
                }
                None => collisions.extend(
                    candidate
                        .names(&candidate.stem)
                        .into_iter()
                        .filter(collides),
                ),
            }
        }
        if !collisions.is_empty() {
            collisions.sort();
            collisions.dedup();
            return Err(TransferError::Collision(collisions));
        }
        if next_excluded == excluded {
            break chosen;
        }
        excluded = next_excluded;
    };
    if !asked.is_empty() {
        asked.sort_by_key(|(index, _)| *index);
        return Err(TransferError::NeedsChoice(
            asked.into_iter().map(|(_, asked)| asked).collect(),
        ));
    }

    let mut bundles = Vec::new();
    let mut skipped = Vec::new();
    for ((candidate, stem), policy) in candidates.into_iter().zip(chosen).zip(policies) {
        let Some(stem) = stem else {
            skipped.push(candidate.photo.relative_path);
            continue;
        };
        let replacing = policy == CollisionPolicy::Replace;
        let bundle_index = bundles.len();
        let files = candidate
            .names(&stem)
            .into_iter()
            .zip(&candidate.members)
            .enumerate()
            .map(|(file_index, (destination_name, (entry, _)))| {
                let replaces = if replacing && occupied.contains(&fold_name(&destination_name)) {
                    replaceable
                        .get(&destination_name)
                        .map(|(size, version)| ReplacedFile {
                            set_aside_name: set_aside_name(operation_id, bundle_index, file_index),
                            size: *size,
                            version: version.clone(),
                        })
                } else {
                    None
                };
                PlannedFile {
                    source_name: entry.name.clone(),
                    destination_name,
                    staged_name: staged_name(kind, operation_id, bundle_index, file_index),
                    size: entry.size,
                    source_version: entry.version.clone(),
                    replaces,
                    direct: false,
                }
            })
            .collect();
        bundles.push(PlannedBundle {
            photo: candidate.photo,
            files,
        });
    }
    if kind == TransferKind::Rename {
        mark_direct(&mut bundles);
    }
    Ok(TransferPlan {
        operation_id: operation_id.to_owned(),
        kind,
        bundles,
        skipped,
        decisions: DecisionChoice::default(),
    })
}

/// Marks each rename file whose new name is not the old name of any file in the job, by
/// the case-insensitive rule. The planner has already refused new names held by files
/// outside the job and duplicate new names, so such a file can take its new name at once.
pub(super) fn mark_direct(bundles: &mut [PlannedBundle]) {
    let old_names = old_names(bundles);
    for file in bundles.iter_mut().flat_map(|bundle| &mut bundle.files) {
        file.direct = !old_names.contains(&fold_name(&file.destination_name));
    }
}

/// Case-folded source names of every file in the plan.
pub(super) fn old_names(bundles: &[PlannedBundle]) -> HashSet<String> {
    bundles
        .iter()
        .flat_map(|bundle| &bundle.files)
        .map(|file| fold_name(&file.source_name))
        .collect()
}
