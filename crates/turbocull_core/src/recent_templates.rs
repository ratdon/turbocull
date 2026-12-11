//! Recently used name templates (owner decision 2026-10-19 (c)): one store shared by the
//! copy, move, rename and JPEG conversion dialogs, with separate lists for folder-name and
//! file-name templates. Each list also keeps recent plain names (no placeholder; owner
//! decision 2026-10-26, item 12): a click in the name box offers those, the button beside it
//! offers the templates. Newest first, at most [`MAX_RECENT_TEMPLATES`] templates and as many
//! plain names per kind. Local convenience state in its own JSON document, never part of the
//! settings or a photo folder.

use serde_json::{Value, json};

pub const MAX_RECENT_TEMPLATES: usize = 20;
pub const RECENT_TEMPLATES_VERSION: u64 = 1;
pub const MAX_RECENT_TEMPLATES_BYTES: usize = 256 * 1024;
pub const MAX_TEMPLATE_CHARS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateKind {
    /// The optional folder created under a target, such as `{date}`.
    Folder,
    /// The new file name without its extension, such as `{date}_{seq:4}`.
    File,
}

#[derive(Debug)]
pub enum RecentTemplatesError {
    TooLarge,
    Json(serde_json::Error),
    UnsupportedVersion,
    Malformed(&'static str),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecentTemplates {
    folder: Vec<String>,
    file: Vec<String>,
}

/// True when `entry` holds no placeholder, so it names every photo the same way.
pub fn is_plain_name(entry: &str) -> bool {
    !entry.contains(['{', '}'])
}

impl RecentTemplates {
    /// Templates with placeholders of `kind`, newest first.
    pub fn templates(&self, kind: TemplateKind) -> impl Iterator<Item = &str> {
        self.list(kind)
            .iter()
            .map(String::as_str)
            .filter(|entry| !is_plain_name(entry))
    }

    /// Plain names (no placeholder) of `kind`, newest first.
    pub fn plain_names(&self, kind: TemplateKind) -> impl Iterator<Item = &str> {
        self.list(kind)
            .iter()
            .map(String::as_str)
            .filter(|entry| is_plain_name(entry))
    }

    /// Every entry of `kind`, templates and plain names together, newest first.
    pub fn list(&self, kind: TemplateKind) -> &[String] {
        match kind {
            TemplateKind::Folder => &self.folder,
            TemplateKind::File => &self.file,
        }
    }

    /// Puts `template` first; a template already listed moves up instead of repeating. An
    /// empty or over-long template changes nothing. Returns whether the list changed.
    pub fn remember(&mut self, kind: TemplateKind, template: &str) -> bool {
        let template = template.trim();
        if template.is_empty() || template.chars().count() > MAX_TEMPLATE_CHARS {
            return false;
        }
        let list = match kind {
            TemplateKind::Folder => &mut self.folder,
            TemplateKind::File => &mut self.file,
        };
        if list.first().map(String::as_str) == Some(template) {
            return false;
        }
        list.retain(|listed| listed != template);
        list.insert(0, template.to_owned());
        keep_newest_per_class(list);
        true
    }

    /// Reads a document written by [`Self::to_json`]. Entries past [`MAX_RECENT_TEMPLATES`]
    /// of their class (template or plain name) and repeats are dropped; anything else unexpected refuses the whole document.
    pub fn from_json(input: &[u8]) -> Result<Self, RecentTemplatesError> {
        if input.len() > MAX_RECENT_TEMPLATES_BYTES {
            return Err(RecentTemplatesError::TooLarge);
        }
        let value: Value = serde_json::from_slice(input).map_err(RecentTemplatesError::Json)?;
        let object = value
            .as_object()
            .ok_or(RecentTemplatesError::Malformed("document"))?;
        if object.get("version").and_then(Value::as_u64) != Some(RECENT_TEMPLATES_VERSION) {
            return Err(RecentTemplatesError::UnsupportedVersion);
        }
        Ok(Self {
            folder: read_list(object.get("folder"), "folder")?,
            file: read_list(object.get("file"), "file")?,
        })
    }

    pub fn to_json(&self) -> Vec<u8> {
        let value = json!({
            "version": RECENT_TEMPLATES_VERSION,
            "folder": self.folder,
            "file": self.file,
        });
        serde_json::to_vec_pretty(&value).unwrap_or_default()
    }
}

/// Keeps the newest [`MAX_RECENT_TEMPLATES`] templates and as many plain names.
fn keep_newest_per_class(list: &mut Vec<String>) {
    let (mut templates, mut plain) = (0, 0);
    list.retain(|entry| {
        let count = if is_plain_name(entry) {
            &mut plain
        } else {
            &mut templates
        };
        *count += 1;
        *count <= MAX_RECENT_TEMPLATES
    });
}

fn read_list(
    value: Option<&Value>,
    name: &'static str,
) -> Result<Vec<String>, RecentTemplatesError> {
    let items = value
        .and_then(Value::as_array)
        .ok_or(RecentTemplatesError::Malformed(name))?;
    let mut list: Vec<String> = Vec::new();
    for item in items {
        let template = item
            .as_str()
            .map(str::trim)
            .filter(|template| {
                !template.is_empty() && template.chars().count() <= MAX_TEMPLATE_CHARS
            })
            .ok_or(RecentTemplatesError::Malformed(name))?;
        if !list.iter().any(|listed| listed == template) {
            list.push(template.to_owned());
        }
    }
    keep_newest_per_class(&mut list);
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_keeps_its_own_newest_first_list_without_repeats() {
        let mut recent = RecentTemplates::default();
        for index in 0..25 {
            assert!(recent.remember(TemplateKind::File, &format!("{{date}}_{index}")));
        }
        assert!(recent.remember(TemplateKind::Folder, "{date}"));
        assert_eq!(recent.list(TemplateKind::File).len(), MAX_RECENT_TEMPLATES);
        assert_eq!(recent.list(TemplateKind::File)[0], "{date}_24");
        assert_eq!(recent.list(TemplateKind::Folder), ["{date}"]);
        assert!(recent.remember(TemplateKind::File, " {date}_10 "));
        assert_eq!(recent.list(TemplateKind::File)[0], "{date}_10");
        assert_eq!(recent.list(TemplateKind::File).len(), MAX_RECENT_TEMPLATES);
        assert!(!recent.remember(TemplateKind::File, "{date}_10"));
        assert!(!recent.remember(TemplateKind::Folder, "  "));
        assert!(!recent.remember(TemplateKind::Folder, &"x".repeat(MAX_TEMPLATE_CHARS + 1)));
    }

    #[test]
    fn plain_names_and_templates_are_offered_and_capped_separately() {
        let mut recent = RecentTemplates::default();
        recent.remember(TemplateKind::File, "{date}_{seq:4}");
        for index in 0..25 {
            recent.remember(TemplateKind::File, &format!("Holiday {index}"));
        }
        recent.remember(TemplateKind::File, "{name}_a");
        recent.remember(TemplateKind::Folder, "Selected");
        assert!(is_plain_name("Holiday 3") && !is_plain_name("x}") && !is_plain_name("{name"));
        assert_eq!(
            recent.templates(TemplateKind::File).collect::<Vec<_>>(),
            ["{name}_a", "{date}_{seq:4}"]
        );
        let plain: Vec<_> = recent.plain_names(TemplateKind::File).collect();
        assert_eq!(plain.len(), MAX_RECENT_TEMPLATES);
        assert_eq!((plain[0], plain[19]), ("Holiday 24", "Holiday 5"));
        assert_eq!(
            recent.list(TemplateKind::File).len(),
            2 + MAX_RECENT_TEMPLATES
        );
        assert_eq!(recent.templates(TemplateKind::Folder).count(), 0);
        assert_eq!(
            recent.plain_names(TemplateKind::Folder).collect::<Vec<_>>(),
            ["Selected"]
        );
        assert_eq!(
            RecentTemplates::from_json(&recent.to_json()).unwrap(),
            recent
        );
    }

    #[test]
    fn json_round_trip_and_refusals() {
        let mut recent = RecentTemplates::default();
        recent.remember(TemplateKind::Folder, "{date}");
        recent.remember(TemplateKind::File, "{date}_{seq:4}");
        assert_eq!(
            RecentTemplates::from_json(&recent.to_json()).unwrap(),
            recent
        );
        assert!(matches!(
            RecentTemplates::from_json(br#"{"version":2,"folder":[],"file":[]}"#),
            Err(RecentTemplatesError::UnsupportedVersion)
        ));
        assert!(matches!(
            RecentTemplates::from_json(br#"{"version":1,"folder":[" "],"file":[]}"#),
            Err(RecentTemplatesError::Malformed("folder"))
        ));
        assert!(matches!(
            RecentTemplates::from_json(br#"{"version":1,"folder":[]}"#),
            Err(RecentTemplatesError::Malformed("file"))
        ));
        assert!(matches!(
            RecentTemplates::from_json(&vec![b' '; MAX_RECENT_TEMPLATES_BYTES + 1]),
            Err(RecentTemplatesError::TooLarge)
        ));
        let many: Vec<String> = (0..30).map(|index| format!("{}", index % 25)).collect();
        let document =
            serde_json::to_vec(&json!({ "version": 1, "folder": [], "file": many })).unwrap();
        let read = RecentTemplates::from_json(&document).unwrap();
        assert_eq!(read.list(TemplateKind::File).len(), MAX_RECENT_TEMPLATES);
    }
}
