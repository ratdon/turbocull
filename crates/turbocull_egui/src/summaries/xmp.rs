//! Summaries of the XMP export, purge, import and rebuild jobs.

use super::list_names;
use crate::platform::xmp::{XmpExportReport, XmpImportReport, XmpPurgeReport, XmpRebuildReport};

/// XMP export summary.
pub fn xmp_export_summary(report: XmpExportReport) -> (String, Vec<String>) {
    let mut message = format!(
        "XMP ratings and Keep flags: {} sidecar(s) created, {} updated, {} already current.",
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
        "Purge XMP deleted {} sidecar(s) with verified ownership and kept {} after removing only their TurboCull marker. Database decisions are unchanged.",
        report.removed.len(),
        report.markers_removed.len(),
    );
    if !report.markers_removed.is_empty() {
        message.push_str(" Deletion requires an eligible ownership record in this database and unchanged file contents.");
    }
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
            "XMP import cancelled; no decisions changed.".into(),
            Vec::new(),
        );
    }
    let message = format!(
        "Imported XMP decisions for {} photo(s). {}",
        report.imported.len(),
        decision_counts(&report),
    );
    (message, decision_problems(report))
}

fn decision_counts(report: &XmpImportReport) -> String {
    format!(
        "{} already matched, {} had no rating or Keep flag, {} had an older sidecar.",
        report.unchanged.len(),
        report.no_decision.len(),
        report.older.len(),
    )
}

fn decision_problems(report: XmpImportReport) -> Vec<String> {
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
    if !report.unsupported_keep.is_empty() {
        let values: Vec<String> = report
            .unsupported_keep
            .into_iter()
            .map(|(name, value)| format!("{name} ({value})"))
            .collect();
        problems.push(format!(
            "Unsupported Keep flags left unchanged: {}.",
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
    problems
}

/// XMP rebuild summary.
pub fn xmp_rebuild_summary(report: XmpRebuildReport) -> (String, Vec<String>) {
    if report.decisions.cancelled {
        return (
            format!(
                "Rebuild from XMP cancelled; no decisions changed. Backup: {}.",
                report.backup_path
            ),
            Vec::new(),
        );
    }
    let message = format!(
        "Restored XMP decisions for {} photo(s). {} Backup: {}.",
        report.decisions.imported.len(),
        decision_counts(&report.decisions),
        report.backup_path,
    );
    (message, decision_problems(report.decisions))
}
