//! Versioned JSON encoding of transfer plans for the operation journal.

use super::*;

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || text.len() > 2 * MAX_TEXT {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2)?, 16).ok())
        .collect()
}

pub(super) fn text(object: &Map<String, Value>, key: &str) -> Option<String> {
    object
        .get(key)?
        .as_str()
        .filter(|value| value.len() <= MAX_TEXT)
        .map(str::to_owned)
}

pub(super) fn optional_text(object: &Map<String, Value>, key: &str) -> Option<Option<String>> {
    match object.get(key)? {
        Value::Null => Some(None),
        Value::String(value) if value.len() <= MAX_TEXT => Some(Some(value.clone())),
        _ => None,
    }
}

pub(super) fn optional_i64(object: &Map<String, Value>, key: &str) -> Option<Option<i64>> {
    match object.get(key)? {
        Value::Null => Some(None),
        value => value.as_i64().map(Some),
    }
}

pub(super) fn optional_f64(object: &Map<String, Value>, key: &str) -> Option<Option<f64>> {
    match object.get(key)? {
        Value::Null => Some(None),
        value => value.as_f64().map(Some),
    }
}

impl TransferStack {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "order": self.order,
            "collapsed": self.collapsed,
            "user_modified": self.user_modified,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
        })
    }

    pub(super) fn from_json(value: &Value) -> Option<Option<Self>> {
        let object = match value {
            Value::Null => return Some(None),
            Value::Object(object) => object,
            _ => return None,
        };
        let stack = Self {
            id: text(object, "id").filter(|id| !id.is_empty() && id.len() <= 256)?,
            order: object.get("order")?.as_i64()?,
            collapsed: object.get("collapsed")?.as_bool()?,
            user_modified: object.get("user_modified")?.as_bool()?,
            created_at: object.get("created_at")?.as_i64()?,
            updated_at: object.get("updated_at")?.as_i64()?,
        };
        (stack.order >= 0).then_some(Some(stack))
    }
}

impl TransferPhoto {
    pub(super) fn to_json(&self) -> Value {
        json!({
            "metadata_hash": self.metadata_hash,
            "relative_path": self.relative_path,
            "original_filename": self.original_filename,
            "capture_time": self.capture_time,
            "capture_subsec": self.capture_subsec,
            "capture_offset": self.capture_offset,
            "camera_model": self.camera_model,
            "camera_serial": self.camera_serial,
            "file_size": self.file_size,
            "iso": self.iso,
            "aperture": self.aperture,
            "exposure_seconds": self.exposure_seconds,
            "focal_length_mm": self.focal_length_mm,
            "rating": self.rating,
            "tagged": self.tagged,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "file_version": hex(&self.file_version),
            "stack": self.stack.as_ref().map(TransferStack::to_json),
        })
    }

    /// Plans before version 4 carry no group placement.
    pub(super) fn from_json(value: &Value, version: u64) -> Option<Self> {
        let object = value.as_object()?;
        let stack = match (version, object.get("stack")) {
            (1..=3, None) => None,
            (4..=6, Some(stack)) => TransferStack::from_json(stack)?,
            _ => return None,
        };
        let rating = u8::try_from(object.get("rating")?.as_u64()?).ok()?;
        let photo = Self {
            metadata_hash: text(object, "metadata_hash").filter(|hash| hash.len() <= 128)?,
            relative_path: text(object, "relative_path")?,
            original_filename: optional_text(object, "original_filename")?,
            capture_time: optional_text(object, "capture_time")?,
            capture_subsec: optional_text(object, "capture_subsec")?,
            capture_offset: optional_text(object, "capture_offset")?,
            camera_model: optional_text(object, "camera_model")?,
            camera_serial: optional_text(object, "camera_serial")?,
            file_size: optional_i64(object, "file_size")?,
            iso: optional_i64(object, "iso")?,
            aperture: optional_f64(object, "aperture")?,
            exposure_seconds: optional_f64(object, "exposure_seconds")?,
            focal_length_mm: optional_f64(object, "focal_length_mm")?,
            rating,
            tagged: object.get("tagged")?.as_bool()?,
            created_at: object.get("created_at")?.as_i64()?,
            updated_at: object.get("updated_at")?.as_i64()?,
            file_version: unhex(object.get("file_version")?.as_str()?)?,
            stack,
        };
        (rating <= 5
            && !photo.metadata_hash.is_empty()
            && photo.file_size.is_none_or(|size| size >= 0))
        .then_some(photo)
    }
}

impl TransferPlan {
    pub fn file_count(&self) -> usize {
        self.bundles.iter().map(|bundle| bundle.files.len()).sum()
    }

    pub fn byte_count(&self) -> u64 {
        self.bundles
            .iter()
            .flat_map(|bundle| &bundle.files)
            .map(|file| file.size)
            .fold(0, u64::saturating_add)
    }

    /// Flat journal member index of `files[file]` in `bundles[bundle]`.
    pub fn member_index(&self, bundle: usize, file: usize) -> usize {
        self.bundles[..bundle]
            .iter()
            .map(|bundle| bundle.files.len())
            .sum::<usize>()
            + file
    }

    pub fn to_json(&self) -> Vec<u8> {
        let bundles: Vec<Value> = self
            .bundles
            .iter()
            .map(|bundle| {
                let files: Vec<Value> = bundle
                    .files
                    .iter()
                    .map(|file| {
                        json!({
                            "source": file.source_name,
                            "destination": file.destination_name,
                            "staged": file.staged_name,
                            "size": file.size,
                            "source_version": hex(&file.source_version),
                            "replaces": file.replaces.as_ref().map(|prior| json!({
                                "set_aside": prior.set_aside_name,
                                "size": prior.size,
                                "version": hex(&prior.version),
                            })),
                            "direct": file.direct,
                        })
                    })
                    .collect();
                json!({ "photo": bundle.photo.to_json(), "files": files })
            })
            .collect();
        json!({
            "version": TRANSFER_PLAN_VERSION,
            "kind": self.kind.as_str(),
            "operation_id": self.operation_id,
            "bundles": bundles,
            "skipped": self.skipped,
            "decisions": self.decisions.as_str(),
        })
        .to_string()
        .into_bytes()
    }

    /// Decodes and revalidates a journalled plan; any unexpected shape is refused.
    /// Versions 1 (copy-only, unchanged names), 2 (no replacements), 3 (no group
    /// placement), 4 (no decision choice) and 5 (no direct renames) remain readable.
    pub fn from_json(bytes: &[u8]) -> Result<Self, TransferError> {
        Self::decode(bytes).ok_or(TransferError::InvalidPlan)
    }

    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        let value: Value = serde_json::from_slice(bytes).ok()?;
        let object = value.as_object()?;
        let version = object.get("version")?.as_u64()?;
        let kind = match version {
            1 => TransferKind::Copy,
            2..=6 => TransferKind::parse(object.get("kind")?.as_str()?)?,
            _ => return None,
        };
        let operation_id = text(object, "operation_id").filter(|id| valid_operation_id(id))?;
        let raw_bundles = object.get("bundles")?.as_array()?;
        let mut destinations = HashSet::new();
        let mut sources = HashSet::new();
        let mut bundles = Vec::with_capacity(raw_bundles.len());
        for (bundle_index, raw) in raw_bundles.iter().enumerate() {
            let raw = raw.as_object()?;
            let photo = TransferPhoto::from_json(raw.get("photo")?, version)?;
            let raw_files = raw.get("files")?.as_array()?;
            if raw_files.is_empty() || raw_files.len() > MAX_BUNDLE_FILES {
                return None;
            }
            let mut files = Vec::with_capacity(raw_files.len());
            for (file_index, file) in raw_files.iter().enumerate() {
                let file = file.as_object()?;
                let replaces = match (version, file.get("replaces")) {
                    (1 | 2, None) | (3..=6, Some(Value::Null)) => None,
                    (3..=6, Some(Value::Object(prior))) if kind != TransferKind::Rename => {
                        let prior = ReplacedFile {
                            set_aside_name: text(prior, "set_aside")?,
                            size: prior.get("size")?.as_u64()?,
                            version: unhex(prior.get("version")?.as_str()?)?,
                        };
                        if prior.set_aside_name
                            != set_aside_name(&operation_id, bundle_index, file_index)
                            || prior.version.is_empty()
                        {
                            return None;
                        }
                        Some(prior)
                    }
                    _ => return None,
                };
                let direct = match (version, file.get("direct")) {
                    (1..=5, None) => false,
                    (6, Some(Value::Bool(direct))) => *direct,
                    _ => return None,
                };
                let planned = PlannedFile {
                    source_name: text(file, "source")?,
                    destination_name: text(file, "destination")?,
                    staged_name: text(file, "staged")?,
                    size: file.get("size")?.as_u64()?,
                    source_version: unhex(file.get("source_version")?.as_str()?)?,
                    replaces,
                    direct,
                };
                let staged = if version == 1 {
                    format!(".turbocull-copy-{operation_id}-{bundle_index}-{file_index}.tmp")
                } else {
                    staged_name(kind, &operation_id, bundle_index, file_index)
                };
                if !valid_name(&planned.source_name)
                    || !valid_name(&planned.destination_name)
                    || (version == 1 && planned.destination_name != planned.source_name)
                    || planned.staged_name != staged
                    || !destinations.insert(fold_name(&planned.destination_name))
                    || !sources.insert(planned.source_name.clone())
                {
                    return None;
                }
                files.push(planned);
            }
            if files[0].source_name != photo.relative_path
                || PhotoFormat::of(&photo.relative_path).map(|(format, _)| format)
                    != PhotoFormat::of(&files[0].destination_name).map(|(format, _)| format)
                || !is_primary(&photo.relative_path)
                || files[0].source_version != photo.file_version
            {
                return None;
            }
            bundles.push(PlannedBundle { photo, files });
        }
        let skipped = object
            .get("skipped")?
            .as_array()?
            .iter()
            .map(|name| {
                name.as_str()
                    .filter(|name| valid_name(name))
                    .map(str::to_owned)
            })
            .collect::<Option<Vec<_>>>()?;
        let decisions = match (version, object.get("decisions")) {
            (1..=4, None) => DecisionChoice::default(),
            (5 | 6, Some(Value::String(choice))) => DecisionChoice::parse(choice)?,
            _ => return None,
        };
        // A direct mark is accepted only where the planner would set it.
        if version >= 6 {
            let old_names = super::plan::old_names(&bundles);
            let wrong = bundles.iter().flat_map(|bundle| &bundle.files).any(|file| {
                file.direct
                    != (kind == TransferKind::Rename
                        && !old_names.contains(&fold_name(&file.destination_name)))
            });
            if wrong {
                return None;
            }
        }
        Some(Self {
            operation_id,
            kind,
            bundles,
            skipped,
            decisions,
        })
    }
}
