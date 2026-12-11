//! Name templates and the start of copy, move, rename and XMP jobs.

use crate::*;

impl DesktopApp {
    pub(crate) fn parsed_template(&mut self) -> Option<NameTemplate> {
        match NameTemplate::parse(&self.name_template)
            .and_then(|template| self.name_timezone.apply(template))
        {
            Ok(template) => Some(template),
            Err(error) => {
                // Only a rename or a rename at destination asks for a template, so a broken
                // one refuses that request rather than anything else.
                self.refuse_transfer(naming_error(error));
                None
            }
        }
    }

    /// The leaf-folder template with the shared timezone option; `None` when left empty.
    pub(crate) fn parsed_leaf(&self) -> Result<Option<NameTemplate>, String> {
        let text = self.leaf_template.trim();
        if text.is_empty() {
            return Ok(None);
        }
        NameTemplate::parse(text)
            .and_then(|template| self.name_timezone.apply(template))
            .map(Some)
            .map_err(|error| format!("Leaf folder: {}", naming_error(error)))
    }

    /// Up to three `photo -> leaf/` examples for the leaf-folder template.
    /// The displayed photo's own EXIF `OffsetTimeOriginal`. This is the only evidence the
    /// **Convert timezone** source zone is prefilled from, and core `exif_offset_timezone` decides
    /// whether that evidence is an unambiguous plain offset.
    pub(crate) fn displayed_capture_offset(&self) -> Option<String> {
        self.presented_photo
            .as_ref()
            .and_then(|presented| presented.photo.capture_offset.clone())
    }

    pub(crate) fn leaf_examples(&self) -> Result<Vec<String>, String> {
        let Some(leaf) = self.parsed_leaf()? else {
            return Ok(Vec::new());
        };
        let keys: Vec<_> = self.example_keys();
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let Some(photos) = self.shown_transfer_photos(&keys)? else {
            return Ok(Vec::new());
        };
        let routes = turbocull_core::transfer::route_leaves(&photos, &leaf, self.sequence_start)
            .map_err(|error| format!("Leaf folder: {}", transfer_error(error)))?;
        let photos = &photos;
        Ok(routes
            .iter()
            .flat_map(|(leaf, members)| {
                members
                    .iter()
                    .map(move |index| format!("{} -> {leaf}/", photos[*index].relative_path))
            })
            .collect())
    }

    /// Validates a copy/move request; a missing destination asks for confirmation first.
    pub(crate) fn begin_transfer(&mut self) {
        if !self.has_job_targets() || self.selected_review.is_some() {
            if self.selected_review.is_some() {
                self.refuse_transfer(
                    "Cannot start job while reviewing a photo identity. Close the review first.",
                );
            } else {
                self.refuse_transfer("No photo selected or displayed to copy/move.");
            }
            return;
        }
        if self.refuse_invalid_entries() {
            return;
        }
        self.create_folder_prompt = None;
        // A copy only reads this folder, so it may run beside a conversion (design Section 16.3);
        // a move waits for the conversion of this folder in the queue.
        if self.refuse_during_file_job() {
            return;
        }
        if self.settings.read_only_targets {
            self.refuse_transfer(format!("{}.", turbocull_egui::constants::READ_ONLY_TARGETS));
            return;
        }
        if self.transfer_kind == TransferKind::Move && !self.folder_write_enabled {
            self.refuse_transfer(format!(
                "Moving removes source files. {}.",
                turbocull_egui::constants::READ_ONLY_FOLDER
            ));
            return;
        }
        let destination = PathBuf::from(self.destination_path.trim());
        if !destination.is_absolute() {
            self.refuse_transfer("Enter the destination folder's full path.");
            return;
        }
        // Broken templates refuse before the create-folder question, so no folder is made for
        // a job that cannot run.
        if let Err(error) = self.parsed_leaf() {
            self.refuse_transfer(error);
            return;
        }
        if self.rename_during_transfer && self.parsed_template().is_none() {
            return;
        }
        if let Err(error) = self.extension_form.change() {
            self.refuse_transfer(transfer_error(error));
            return;
        }
        self.job_error = None;
        if self.target_ready(crate::app::create_folder::CreateFor::Transfer, &destination) {
            self.start_transfer(destination, false);
        }
    }

    pub(crate) fn start_transfer(&mut self, destination: PathBuf, create_destination: bool) {
        let Some(lock_directory) = self
            .lock_directory
            .clone()
            .or_else(platform::default_lock_directory)
        else {
            self.refuse_transfer(Self::folder_error(
                FolderSessionError::LocalStorageUnavailable,
            ));
            return;
        };
        self.start_transfer_in(destination, create_destination, lock_directory);
    }

    pub(crate) fn start_transfer_in(
        &mut self,
        destination: PathBuf,
        create_destination: bool,
        lock_directory: PathBuf,
    ) {
        let naming = if self.rename_during_transfer {
            match self.parsed_template() {
                Some(template) => Some(template),
                None => return,
            }
        } else {
            None
        };
        let leaf = match self.parsed_leaf() {
            Ok(leaf) => leaf,
            Err(error) => {
                self.refuse_transfer(error);
                return;
            }
        };
        let extension = match self.extension_form.change() {
            Ok(extension) => extension,
            Err(error) => {
                self.refuse_transfer(transfer_error(error));
                return;
            }
        };
        let job = FileJob::Transfer {
            target: TransferTarget {
                root: destination.clone(),
                leaf,
                lock_directory,
                durability: self.settings.sqlite_durability,
                earlier_state: LocalStateAccess::Open,
            },
            create_destination,
            options: TransferOptions {
                kind: self.transfer_kind,
                policy: self.collision_policy,
                choices: HashMap::new(),
                naming,
                sequence_start: self.sequence_start,
                source_writes_allowed: self.folder_write_enabled,
                destination_writes_allowed: !self.settings.read_only_targets,
                buffer_bytes: usize::try_from(self.settings.copy_buffer_bytes)
                    .unwrap_or(usize::MAX),
                sequence_numbers: None,
                sync_decisions_sidecars_companions: self.sync_decisions_sidecars_companions,
                extension,
                decisions: None,
            },
        };
        let label = if self.transfer_kind == TransferKind::Move {
            "Moving"
        } else {
            "Copying"
        };
        let moving = self.transfer_kind == TransferKind::Move;
        if moving && self.converting_open_folder() {
            self.queue_behind_conversion(job, label);
        } else {
            self.start_job(job, label, moving);
        }
        if self.pending_job.is_some() || self.job_queued.is_some() {
            self.remember_path(&crate::pickers::TRANSFER_TARGET, &destination);
            let leaf = self.leaf_template.clone();
            let name = self
                .rename_during_transfer
                .then(|| self.name_template.clone());
            self.remember_templates(Some(&leaf), name.as_deref());
        }
    }

    pub(crate) fn begin_rename(&mut self) {
        if !self.has_job_targets() || self.selected_review.is_some() {
            if self.selected_review.is_some() {
                self.refuse_transfer(
                    "Cannot start rename while reviewing a photo identity. Close the review first.",
                );
            } else {
                self.refuse_transfer("No photo selected or displayed to rename.");
            }
            return;
        }
        if self.refuse_invalid_entries() {
            return;
        }
        if self.refuse_during_file_job() {
            return;
        }
        if self.collision_policy == CollisionPolicy::Replace {
            self.refuse_transfer(transfer_error(TransferError::ReplaceUnsupported));
            return;
        }
        if !self.folder_write_enabled {
            self.refuse_transfer(format!(
                "Renaming changes this folder. {}.",
                turbocull_egui::constants::READ_ONLY_FOLDER
            ));
            return;
        }
        let Some(template) = self.parsed_template() else {
            return;
        };
        let extension = match self.extension_form.change() {
            Ok(extension) => extension,
            Err(error) => {
                self.refuse_transfer(transfer_error(error));
                return;
            }
        };
        let job = FileJob::Rename {
            template,
            sequence_start: self.sequence_start,
            policy: self.collision_policy,
            choices: HashMap::new(),
            writes_allowed: self.folder_write_enabled,
            sync_decisions_sidecars_companions: self.sync_decisions_sidecars_companions,
            extension,
        };
        if self.converting_open_folder() {
            self.queue_behind_conversion(job, "Renaming");
        } else {
            self.start_job(job, "Renaming", true);
        }
        if self.pending_job.is_some() || self.job_queued.is_some() {
            let name = self.name_template.clone();
            self.remember_templates(None, Some(&name));
        }
    }

    /// Freezes the scope of an XMP export, purge or import and asks to continue.
    pub(crate) fn begin_xmp(&mut self, action: XmpAction) {
        if self.refuse_during_file_job() {
            return;
        }
        if action != XmpAction::Import && !self.folder_write_enabled {
            self.job_error = Some(format!(
                "XMP sidecars are written in this folder. {}.",
                turbocull_egui::constants::READ_ONLY_FOLDER
            ));
            return;
        }
        let Some(folder) = &self.folder else {
            return;
        };
        if self.xmp_whole_folder && folder.scan_listing_limited() {
            self.job_error = Some(crate::app::scan::SCAN_INCOMPLETE.into());
            return;
        }
        let targets = if self.xmp_whole_folder {
            match folder.read_filter_keys(&PhotoFilter::default(), self.page_load.read_wait) {
                Ok(keys) => keys,
                Err(error) => {
                    self.job_error = Some(Self::folder_error(error));
                    return;
                }
            }
        } else {
            match self.job_targets() {
                Ok(targets) => targets,
                Err(error) => {
                    self.job_error = Some(Self::folder_error(error));
                    return;
                }
            }
        };
        if targets.is_empty() {
            self.job_error = Some("No photos to include.".into());
            return;
        }
        self.job_error = None;
        self.xmp_confirm = Some((action, targets));
    }

    pub(crate) fn continue_xmp(&mut self) {
        let Some((action, targets)) = self.xmp_confirm.take() else {
            return;
        };
        let job = FileJob::Xmp {
            action,
            writes_allowed: self.folder_write_enabled,
        };
        let label = match action {
            XmpAction::Purge => "Purging XMP",
            XmpAction::Export => "Exporting star ratings",
            XmpAction::Import => "Importing star ratings",
            XmpAction::Rebuild => "Rebuilding database from XMP",
        };
        // An import changes the targets' decisions, so the viewer must not edit them meanwhile.
        self.start_job_for(job, label, action == XmpAction::Import, targets);
    }

    /// Up to three photos of the job targets for name examples.
    fn example_keys(&self) -> Vec<PhotoRecordKey> {
        if self.selection.is_empty() {
            self.selected_photo.iter().map(record_key).collect()
        } else {
            self.selection.iter().take(3).cloned().collect()
        }
    }

    /// The extension, without its dot, of the displayed or first selected photo.
    pub(crate) fn current_extension(&self) -> Option<String> {
        let key = self.example_keys().into_iter().next()?;
        let name = key.relative_path;
        let (_, length) = turbocull_core::discovery::PhotoFormat::of(&name)?;
        Some(name[name.len() - length + 1..].to_owned())
    }

    /// Up to three `old -> new` examples for the current template, or the template error.
    pub(crate) fn name_examples(&self) -> Result<Vec<String>, String> {
        let template = NameTemplate::parse(&self.name_template)
            .and_then(|template| self.name_timezone.apply(template))
            .map_err(naming_error)?;
        let Some(photos) = self.shown_transfer_photos(&self.example_keys())? else {
            return Ok(Vec::new());
        };
        let change = self.extension_form.change().map_err(transfer_error)?;
        photos
            .iter()
            .enumerate()
            .map(|(index, photo)| {
                let rendered = template
                    .render_detailed(
                        &turbocull_core::transfer::name_fields(photo),
                        self.sequence_start + index as u64,
                    )
                    .map_err(naming_error)?;
                let name = &photo.relative_path;
                let length = turbocull_core::discovery::PhotoFormat::of(name)
                    .map_or(0, |(_, length)| length);
                let extension = change.apply(&name[name.len() - length..]);
                let new_name = format!("{}{extension}", rendered.stem);
                Ok(if new_name == photo.relative_path {
                    format!("{} (unchanged)", photo.relative_path)
                } else {
                    format!(
                        "{} -> {new_name}{}",
                        photo.relative_path,
                        removed_note(&rendered.removed)
                    )
                })
            })
            .collect()
    }
}
