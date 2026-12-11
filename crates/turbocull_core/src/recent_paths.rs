//! The one list of recently used paths shared by every path field (owner decision
//! 2026-10-15 (f)). Newest first, at most [`MAX_RECENT_PATHS`]. It is local convenience state
//! in its own JSON document, never part of the settings or a photo folder.

use serde_json::{Value, json};

pub const MAX_RECENT_PATHS: usize = 15;
pub const RECENT_PATHS_VERSION: u64 = 1;
pub const MAX_RECENT_DOCUMENT_BYTES: usize = 64 * 1024;
pub const MAX_RECENT_PATH_CHARS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathKind {
    Folder,
    File,
}

impl PathKind {
    fn name(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::File => "file",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "folder" => Some(Self::Folder),
            "file" => Some(Self::File),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentPath {
    pub kind: PathKind,
    pub path: String,
}

#[derive(Debug)]
pub enum RecentPathsError {
    TooLarge,
    Json(serde_json::Error),
    UnsupportedVersion,
    Malformed(&'static str),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RecentPaths {
    entries: Vec<RecentPath>,
}

impl RecentPaths {
    pub fn entries(&self) -> &[RecentPath] {
        &self.entries
    }

    /// Puts `path` first; a path already listed moves up instead of repeating. `fold_case`
    /// treats paths that differ only in letter case as one (case-insensitive file systems).
    /// An empty or over-long path changes nothing. Returns whether the list changed.
    pub fn remember(&mut self, kind: PathKind, path: &str, fold_case: bool) -> bool {
        let path = path.trim();
        if path.is_empty() || path.chars().count() > MAX_RECENT_PATH_CHARS {
            return false;
        }
        let entry = RecentPath {
            kind,
            path: path.to_owned(),
        };
        if self.entries.first() == Some(&entry) {
            return false;
        }
        self.entries
            .retain(|listed| !same_path(&listed.path, path, fold_case));
        self.entries.insert(0, entry);
        self.entries.truncate(MAX_RECENT_PATHS);
        true
    }

    /// Paths of `kind`, newest first. Files are limited to `extensions` (any letter case);
    /// an empty list allows every file.
    pub fn matching<'a>(
        &'a self,
        kind: PathKind,
        extensions: &'a [&'a str],
    ) -> impl Iterator<Item = &'a str> + 'a {
        self.entries
            .iter()
            .filter(move |entry| {
                entry.kind == kind
                    && (kind == PathKind::Folder
                        || extensions.is_empty()
                        || entry.path.rsplit_once('.').is_some_and(|(_, extension)| {
                            extensions
                                .iter()
                                .any(|wanted| wanted.eq_ignore_ascii_case(extension))
                        }))
            })
            .map(|entry| entry.path.as_str())
    }

    /// Reads a document written by [`Self::to_json`]. Entries past [`MAX_RECENT_PATHS`] and
    /// repeats are dropped; anything else unexpected refuses the whole document.
    pub fn from_json(input: &[u8]) -> Result<Self, RecentPathsError> {
        if input.len() > MAX_RECENT_DOCUMENT_BYTES {
            return Err(RecentPathsError::TooLarge);
        }
        let value: Value = serde_json::from_slice(input).map_err(RecentPathsError::Json)?;
        let object = value
            .as_object()
            .ok_or(RecentPathsError::Malformed("document"))?;
        if object.get("version").and_then(Value::as_u64) != Some(RECENT_PATHS_VERSION) {
            return Err(RecentPathsError::UnsupportedVersion);
        }
        let paths = object
            .get("paths")
            .and_then(Value::as_array)
            .ok_or(RecentPathsError::Malformed("paths"))?;
        let mut parsed = Vec::new();
        for item in paths {
            let kind = item
                .get("kind")
                .and_then(Value::as_str)
                .and_then(PathKind::parse)
                .ok_or(RecentPathsError::Malformed("kind"))?;
            let path = item
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| {
                    !path.trim().is_empty() && path.chars().count() <= MAX_RECENT_PATH_CHARS
                })
                .ok_or(RecentPathsError::Malformed("path"))?;
            parsed.push(RecentPath {
                kind,
                path: path.trim().to_owned(),
            });
        }
        let mut entries: Vec<RecentPath> = Vec::new();
        for entry in parsed {
            if entries.len() == MAX_RECENT_PATHS {
                break;
            }
            if !entries.iter().any(|listed| listed.path == entry.path) {
                entries.push(entry);
            }
        }
        Ok(Self { entries })
    }

    pub fn to_json(&self) -> Vec<u8> {
        let paths: Vec<Value> = self
            .entries
            .iter()
            .map(|entry| json!({ "kind": entry.kind.name(), "path": entry.path }))
            .collect();
        let value = json!({ "version": RECENT_PATHS_VERSION, "paths": paths });
        serde_json::to_vec_pretty(&value).unwrap_or_default()
    }
}

fn same_path(left: &str, right: &str, fold_case: bool) -> bool {
    if fold_case {
        left.to_lowercase() == right.to_lowercase()
    } else {
        left == right
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_without_repeats_and_bounded() {
        let mut recent = RecentPaths::default();
        for index in 0..20 {
            assert!(recent.remember(PathKind::Folder, &format!("D:\\Photos\\{index}"), true));
        }
        assert_eq!(recent.entries().len(), MAX_RECENT_PATHS);
        assert_eq!(recent.entries()[0].path, "D:\\Photos\\19");
        assert_eq!(recent.entries()[14].path, "D:\\Photos\\5");
        // A repeat moves up; with case folding a different spelling is the same path.
        assert!(recent.remember(PathKind::Folder, "d:\\photos\\10", true));
        assert_eq!(recent.entries()[0].path, "d:\\photos\\10");
        assert_eq!(recent.entries().len(), MAX_RECENT_PATHS);
        assert!(!recent.remember(PathKind::Folder, "d:\\photos\\10", true));
        assert!(recent.remember(PathKind::Folder, "D:\\Photos\\10", false));
        assert_eq!(recent.entries()[1].path, "d:\\photos\\10");
        assert!(!recent.remember(PathKind::Folder, "   ", true));
        let long = "x".repeat(MAX_RECENT_PATH_CHARS + 1);
        assert!(!recent.remember(PathKind::File, &long, true));
    }

    #[test]
    fn each_field_sees_only_its_kind() {
        let mut recent = RecentPaths::default();
        recent.remember(PathKind::Folder, "/photos/a.json", false);
        recent.remember(PathKind::File, "/settings/mine.JSON", false);
        recent.remember(PathKind::File, "/copies/decisions.db", false);
        recent.remember(PathKind::Folder, "/photos", false);
        let folders: Vec<_> = recent.matching(PathKind::Folder, &[]).collect();
        assert_eq!(folders, ["/photos", "/photos/a.json"]);
        let json: Vec<_> = recent.matching(PathKind::File, &["json"]).collect();
        assert_eq!(json, ["/settings/mine.JSON"]);
        let all: Vec<_> = recent.matching(PathKind::File, &[]).collect();
        assert_eq!(all, ["/copies/decisions.db", "/settings/mine.JSON"]);
    }

    #[test]
    fn json_round_trip_and_refusals() {
        let mut recent = RecentPaths::default();
        recent.remember(PathKind::Folder, "/a", false);
        recent.remember(PathKind::File, "/b.db", false);
        assert_eq!(RecentPaths::from_json(&recent.to_json()).unwrap(), recent);
        assert!(matches!(
            RecentPaths::from_json(br#"{"version":2,"paths":[]}"#),
            Err(RecentPathsError::UnsupportedVersion)
        ));
        assert!(matches!(
            RecentPaths::from_json(br#"{"version":1,"paths":[{"kind":"disk","path":"/a"}]}"#),
            Err(RecentPathsError::Malformed("kind"))
        ));
        assert!(matches!(
            RecentPaths::from_json(br#"{"version":1,"paths":[{"kind":"file","path":" "}]}"#),
            Err(RecentPathsError::Malformed("path"))
        ));
        assert!(matches!(
            RecentPaths::from_json(b"not json"),
            Err(RecentPathsError::Json(_))
        ));
        assert!(matches!(
            RecentPaths::from_json(&vec![b' '; MAX_RECENT_DOCUMENT_BYTES + 1]),
            Err(RecentPathsError::TooLarge)
        ));
        let many: Vec<Value> = (0..20)
            .map(|index| json!({ "kind": "folder", "path": format!("/{}", index % 18) }))
            .collect();
        let document = serde_json::to_vec(&json!({ "version": 1, "paths": many })).unwrap();
        let read = RecentPaths::from_json(&document).unwrap();
        assert_eq!(read.entries().len(), MAX_RECENT_PATHS);
        assert_eq!(read.entries()[14].path, "/14");
    }
}
