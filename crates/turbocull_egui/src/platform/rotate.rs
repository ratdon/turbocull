//! Rotate and save a plain JPEG at its source (owner decision 2026-10-22; design Section 13.5).
//! The coded blocks are turned losslessly by libjpeg-turbo; no pixel is decoded or re-encoded
//! and every marker (EXIF, ICC) is copied. The result is staged beside the photo, checked, and
//! renamed over it, so a crash leaves the old or the new file, never a partial one.

use turbocull_core::preview::read_rotation_source;
use turbocull_core::rotation::{
    DisplayOnlyReason, JpegCoding, RotationPlan, plan_for_format, plan_for_jpeg,
};

use super::transfer::sync_folder;
use super::*;

/// The staged result's name prefix; [`remove_staged_rotations`] deletes leftovers.
const STAGED_PREFIX: &str = ".turbocull-rotate-";

/// What a Rotate command did to the file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RotateOutcome {
    /// The file was replaced by its lossless clockwise quarter turn and its record updated.
    Saved,
    /// The file was left unchanged; the window turns the displayed image only.
    DisplayOnly(DisplayOnlyReason),
}

/// `.turbocull-rotate-<pid>-<n>.tmp`, a rotation staged by this folder's lock holder.
fn is_staged_rotation(name: &str) -> bool {
    name.strip_prefix(STAGED_PREFIX)
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(|middle| {
            let parts: Vec<_> = middle.split('-').collect();
            parts.len() == 2
                && parts
                    .iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
        })
}

/// Deletes rotations an interrupted Rotate staged. Only the folder lock holder stages them,
/// and it runs one file job at a time, so none can belong to a running rotation.
fn remove_staged_rotations(folder: &Path) -> Result<(), FolderSessionError> {
    for entry in fs::read_dir(folder).map_err(FolderSessionError::StateIo)? {
        let entry = entry.map_err(FolderSessionError::StateIo)?;
        if entry.file_name().to_str().is_some_and(is_staged_rotation)
            && entry
                .file_type()
                .map_err(FolderSessionError::StateIo)?
                .is_file()
        {
            fs::remove_file(entry.path()).map_err(FolderSessionError::StateIo)?;
        }
    }
    Ok(())
}

/// The coding facts of `jpeg` a clockwise quarter turn depends on.
fn jpeg_coding(jpeg: &[u8]) -> Result<JpegCoding, FolderSessionError> {
    let header = turbojpeg::read_header(jpeg)
        .map_err(|_| FolderSessionError::Preview(PreviewError::InvalidCandidate))?;
    let mcu_height = match header.subsamp {
        turbojpeg::Subsamp::Unknown => None,
        subsamp => u32::try_from(subsamp.mcu_height()).ok(),
    };
    Ok(JpegCoding {
        height: u32::try_from(header.height).unwrap_or(0),
        mcu_height,
        lossless_mode: header.is_lossless,
    })
}

/// The lossless clockwise quarter turn of `jpeg`, checked to have the turned size.
fn turn_clockwise(jpeg: &[u8]) -> Result<Vec<u8>, FolderSessionError> {
    let refused = |_| FolderSessionError::Preview(PreviewError::InvalidCandidate);
    let before = turbojpeg::read_header(jpeg).map_err(refused)?;
    let mut transform = turbojpeg::Transform::op(turbojpeg::TransformOp::Rot90);
    transform.perfect = true;
    transform.arithmetic = before.is_arithmetic;
    let turned = turbojpeg::Transformer::new()
        .and_then(|mut transformer| transformer.transform_to_vec(&transform, jpeg))
        .map_err(refused)?;
    let after = turbojpeg::read_header(&turned).map_err(refused)?;
    if (after.width, after.height) != (before.height, before.width) {
        return Err(FolderSessionError::Preview(PreviewError::InvalidCandidate));
    }
    Ok(turned)
}

impl FolderSession {
    /// Turns the root JPEG `photo` a quarter clockwise and saves it in place when the owner's
    /// rule allows it; otherwise returns why it stays a display-only turn. Refuses a file
    /// that changed since it was listed, a read-only folder, and a result whose identity
    /// evidence differs from the photo's, before anything is replaced.
    pub fn rotate_clockwise(
        &mut self,
        photo: &ReviewablePhoto,
        writes_allowed: bool,
        cancellation: &CancellationToken,
    ) -> Result<RotateOutcome, FolderSessionError> {
        self.verify_identity()?;
        if !self.has_database() {
            return Err(FolderSessionError::DatabaseNotOpen);
        }
        let interrupted = self.incomplete_operations()?;
        if interrupted != 0 {
            return Err(FolderSessionError::InterruptedOperations(interrupted));
        }
        let format =
            root_photo_format(&photo.relative_path).ok_or(FolderSessionError::Provider(
                ProviderError::Unsupported("only root photos can be rotated"),
            ))?;
        if let RotationPlan::DisplayOnly(reason) = plan_for_format(format) {
            return Ok(RotateOutcome::DisplayOnly(reason));
        }
        let provider = native_provider::NativeProvider::new(&self.lock);
        let locator = RelativeLocator::new(vec![photo.relative_path.clone()])
            .map_err(FolderSessionError::Provider)?;
        let file = provider
            .resolve_file(&provider.root(), &locator, cancellation)
            .map_err(FolderSessionError::Provider)?;
        let unchanged = |provider: &native_provider::NativeProvider<'_>| {
            let current = provider
                .metadata(&file, cancellation)
                .map_err(FolderSessionError::Provider)?;
            if current.version.as_deref() != Some(photo.file_version.as_slice()) {
                return Err(FolderSessionError::Database(
                    DatabaseError::FileVersionMismatch,
                ));
            }
            Ok(())
        };
        unchanged(&provider)?;
        let source = read_rotation_source(
            &provider,
            &file,
            crate::decode_memory::limits(),
            cancellation,
        )
        .map_err(FolderSessionError::Preview)?;
        if let RotationPlan::DisplayOnly(reason) =
            plan_for_jpeg(source.orientation_tag, jpeg_coding(&source.jpeg)?)
        {
            return Ok(RotateOutcome::DisplayOnly(reason));
        }
        if !writes_allowed {
            return Ok(RotateOutcome::DisplayOnly(
                DisplayOnlyReason::ReadOnlyFolder,
            ));
        }
        let turned = turn_clockwise(&source.jpeg)?;
        if cancellation.is_cancelled() {
            return Err(FolderSessionError::Provider(ProviderError::Cancelled));
        }
        remove_staged_rotations(self.folder())?;
        let staged_name = format!(
            "{STAGED_PREFIX}{}-{}.tmp",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
        );
        let staged = self.folder().join(&staged_name);
        let target = self.folder().join(&photo.relative_path);
        let result = (|| {
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staged)
                .map_err(FolderSessionError::StateIo)?;
            output
                .write_all(&turned)
                .and_then(|()| output.sync_all())
                .map_err(FolderSessionError::StateIo)?;
            drop(output);
            // The staged file must carry the same identity evidence as the photo, so the
            // record and its decisions stay attached after the replace.
            let staged_locator = RelativeLocator::new(vec![staged_name.clone()])
                .map_err(FolderSessionError::Provider)?;
            let staged_file = provider
                .resolve_file(&provider.root(), &staged_locator, cancellation)
                .map_err(FolderSessionError::Provider)?;
            let evidence = read_photo_metadata(&provider, &staged_file, format, cancellation)
                .map_err(metadata_error)?;
            if metadata_hash(&locator, &evidence).as_deref() != Some(&photo.metadata_hash) {
                return Err(FolderSessionError::Database(
                    DatabaseError::PhotoEvidenceMismatch,
                ));
            }
            self.verify_identity()?;
            unchanged(&provider)?;
            fs::rename(&staged, &target).map_err(FolderSessionError::StateIo)
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(&staged);
            return Err(error);
        }
        sync_folder(self.folder())?;
        self.record_rotated(&locator, format, cancellation)?;
        Ok(RotateOutcome::Saved)
    }

    /// Records the replaced file's new version on the same record, as a rescan would.
    fn record_rotated(
        &mut self,
        locator: &RelativeLocator,
        format: PhotoFormat,
        cancellation: &CancellationToken,
    ) -> Result<(), FolderSessionError> {
        let provider = native_provider::NativeProvider::new(&self.lock);
        let file = provider
            .resolve_file(&provider.root(), locator, cancellation)
            .map_err(FolderSessionError::Provider)?;
        let metadata =
            read_photo_metadata(&provider, &file, format, cancellation).map_err(metadata_error)?;
        let file_metadata = provider
            .metadata(&file, cancellation)
            .map_err(FolderSessionError::Provider)?;
        self.verify_identity()?;
        match self
            .db_mut()?
            .observe_photo_versioned(
                locator,
                &metadata,
                file_metadata.size_bytes,
                file_metadata.version.as_deref(),
            )
            .map_err(FolderSessionError::Database)?
        {
            ObservationOutcome::Existing { .. } => Ok(()),
            _ => Err(FolderSessionError::Database(
                DatabaseError::PhotoEvidenceMismatch,
            )),
        }
    }
}
