//! Summaries of the XMP export, purge, import and rebuild jobs.

use super::list_names;
use crate::platform::xmp::{XmpExportReport, XmpImportReport, XmpPurgeReport, XmpRebuildReport};

/// XMP export summary.
pub fn xmp_export_summary(report: XmpExportReport) -> (String, Vec<String>) {
    let mut message = format!(
        "XMP star ratings: {} sidecar(s) created, {} updated, {} already current.",
        report.created.len(),
        report.updated.len(),
        report.unchanged.len()
    );
    if report.cancelled {
        message.push_str(" Cancelled; sidecars already written were kept.");
    }
    let mut problems = Vec::new();
    if !report.revoked.is_empty() {
        problems.push(format!(
            "Changed by another app since TurboCull wrote them, so Purge XMP will keep them: {}.",
            list_names(&report.revoked)
        ));
    }
    if !report.failed.is_empty() {
        let failed: Vec<String> = report
            .failed
            .into_iter()
            .map(|(photo, reason)| format!("{photo} ({reason})"))
            .collect();
        problems.push(format!("Not written: {}.", list_names(&failed)));
    }
    (message, problems)
}

/// XMP purge summary.
pub fn xmp_purge_summary(report: XmpPurgeReport) -> (String, Vec<String>) {
    let mut message = format!(
        "Purge XMP removed {} sidecar(s) TurboCull created; ratings in TurboCull are unchanged.",
        report.removed.len()
    );
    if report.cancelled {
        message.push_str(" Cancelled.");
    }
    if !report.kept.is_empty() {
        let kept: Vec<String> = report
            .kept
            .into_iter()
            .map(|(name, reason)| format!("{name} ({reason})"))
            .collect();
        message.push_str(&format!(" Kept: {}.", list_names(&kept)));
    }
    (message, Vec::new())
}

/// XMP import summary.
pub fn xmp_import_summary(report: XmpImportReport) -> (String, Vec<String>) {
    if report.cancelled {
        return (
            "Import Star Ratings cancelled; no rating was changed.".into(),
            Vec::new(),
        );
    }
    let mut message = format!(
        "Imported {} star rating(s) from XMP sidecars; {} already matched, {} had no rating (kept as they were). Sync Now to publish them.",
        report.imported.len(),
        report.unchanged.len(),
        report.no_rating.len()
    );
    if let Some((photo, rating)) = report.imported.first() {
        message.push_str(&format!(" For example {photo} is now {rating} star(s)."));
    }
    let mut problems = Vec::new();
    if !report.unsupported.is_empty() {
        let values: Vec<String> = report
            .unsupported
            .into_iter()
            .map(|(name, value)| format!("{name} ({value})"))
            .collect();
        problems.push(format!(
            "Not imported, ratings other than 0-5 are left in the sidecar: {}.",
            list_names(&values)
        ));
    }
    if !report.failed.is_empty() {
        let failed: Vec<String> = report
            .failed
            .into_iter()
            .map(|(photo, reason)| format!("{photo} ({reason})"))
            .collect();
        problems.push(format!("Not imported: {}.", list_names(&failed)));
    }
    (message, problems)
}

/// XMP rebuild summary.
pub fn xmp_rebuild_summary(report: XmpRebuildReport) -> (String, Vec<String>) {
    if report.cancelled {
        return (
            "Rebuild Database From XMP cancelled; no database was replaced.".into(),
            Vec::new(),
        );
    }
    let mut message = format!(
        "Rebuilt database from {} sidecar(s); {} had no rating, backup at {}.",
        report.rebuilt.len(),
        report.no_rating.len(),
        report.backup_path.as_deref().unwrap_or("unknown")
    );
    if let Some((photo, rating)) = report.rebuilt.first() {
        message.push_str(&format!(" For example {photo} is now {rating} star(s)."));
    }
    let mut problems = Vec::new();
    if !report.unsupported.is_empty() {
        let values: Vec<String> = report
            .unsupported
            .into_iter()
            .map(|(name, value)| format!("{name} ({value})"))
            .collect();
        problems.push(format!(
            "Not imported, ratings other than 0-5 are left in the sidecar: {}.",
            list_names(&values)
        ));
    }
    if !report.failed.is_empty() {
        let failed: Vec<String> = report
            .failed
            .into_iter()
            .map(|(photo, reason)| format!("{photo} ({reason})"))
            .collect();
        problems.push(format!("Failed: {}.", list_names(&failed)));
    }
    (message, problems)
}
