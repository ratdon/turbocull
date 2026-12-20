//! What the bottom status bar shows, and in which order (owner decision 2026-10-26 (h)).
//! Errors always show and are not listed here. Messages can be hidden. Each element stays
//! in its own row; the user reorders it only within that row.

use serde_json::{Map, Value, json};

use super::SettingsError;

const FIELDS: [&str; 3] = ["messages", "folder_row", "photo_row"];

/// The status-bar row that holds an element.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusRow {
    Folder,
    Photo,
}

/// Which side of its row an element is drawn on. The order applies within each side.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusSide {
    Left,
    Right,
}

/// One element the user can show, hide and reorder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusElement {
    Position,
    ScanCounts,
    SavedState,
    MemberPosition,
    GroupPosition,
    Selection,
    HeldState,
    PhotoDetails,
    Zoom,
    DetailDecoding,
    Skimming,
    Peaking,
    OpenAnotherFolder,
    AutoAdvance,
    EditTarget,
}

impl StatusElement {
    /// Default folder-row order, left to right.
    pub const FOLDER_ROW: [Self; 6] = [
        Self::Position,
        Self::ScanCounts,
        Self::SavedState,
        Self::MemberPosition,
        Self::GroupPosition,
        Self::Selection,
    ];
    /// Default photo-row order, left to right.
    pub const PHOTO_ROW: [Self; 9] = [
        Self::HeldState,
        Self::PhotoDetails,
        Self::Zoom,
        Self::DetailDecoding,
        Self::Skimming,
        Self::Peaking,
        Self::OpenAnotherFolder,
        Self::AutoAdvance,
        Self::EditTarget,
    ];

    pub fn row(self) -> StatusRow {
        if Self::FOLDER_ROW.contains(&self) {
            StatusRow::Folder
        } else {
            StatusRow::Photo
        }
    }

    pub fn side(self) -> StatusSide {
        match self {
            Self::Selection | Self::OpenAnotherFolder | Self::AutoAdvance | Self::EditTarget => {
                StatusSide::Right
            }
            _ => StatusSide::Left,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Position => "Folder name, photo position and count",
            Self::ScanCounts => "Scan counts",
            Self::SavedState => "Saved state",
            Self::MemberPosition => "Photo position in group (starts at 0)",
            Self::GroupPosition => "Group position and count",
            Self::Selection => "Selection summary, Select all, Clear",
            Self::HeldState => "Held photo state",
            Self::PhotoDetails => "Photo details",
            Self::Zoom => "Zoom percent",
            Self::DetailDecoding => "Detail decoding",
            Self::Skimming => "Skimming and skim interval",
            Self::Peaking => "Focus peaking",
            Self::OpenAnotherFolder => "Open another folder (last photo)",
            Self::AutoAdvance => "Auto-advance note",
            Self::EditTarget => "What rating keys change",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Position => "position",
            Self::ScanCounts => "scan_counts",
            Self::SavedState => "saved_state",
            Self::MemberPosition => "member_position",
            Self::GroupPosition => "group_position",
            Self::Selection => "selection",
            Self::HeldState => "held_state",
            Self::PhotoDetails => "photo_details",
            Self::Zoom => "zoom",
            Self::DetailDecoding => "detail_decoding",
            Self::Skimming => "skimming",
            Self::Peaking => "peaking",
            Self::OpenAnotherFolder => "open_another_folder",
            Self::AutoAdvance => "auto_advance",
            Self::EditTarget => "edit_target",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        Self::FOLDER_ROW
            .into_iter()
            .chain(Self::PHOTO_ROW)
            .find(|element| element.name() == name)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StatusItem {
    pub element: StatusElement,
    pub visible: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StatusBarSettings {
    /// Non-error messages (job done, sync, review status). Errors always show.
    pub messages: bool,
    pub folder_row: Vec<StatusItem>,
    pub photo_row: Vec<StatusItem>,
}

impl Default for StatusBarSettings {
    fn default() -> Self {
        let shown = |element| StatusItem {
            element,
            visible: true,
        };
        Self {
            messages: true,
            folder_row: StatusElement::FOLDER_ROW.map(shown).to_vec(),
            photo_row: StatusElement::PHOTO_ROW.map(shown).to_vec(),
        }
    }
}

impl StatusBarSettings {
    pub fn row(&self, row: StatusRow) -> &[StatusItem] {
        match row {
            StatusRow::Folder => &self.folder_row,
            StatusRow::Photo => &self.photo_row,
        }
    }

    pub fn row_mut(&mut self, row: StatusRow) -> &mut Vec<StatusItem> {
        match row {
            StatusRow::Folder => &mut self.folder_row,
            StatusRow::Photo => &mut self.photo_row,
        }
    }

    pub fn is_visible(&self, element: StatusElement) -> bool {
        self.row(element.row())
            .iter()
            .any(|item| item.element == element && item.visible)
    }

    /// The visible elements of one row and side, left to right.
    pub fn shown(&self, row: StatusRow, side: StatusSide) -> Vec<StatusElement> {
        self.row(row)
            .iter()
            .filter(|item| item.visible && item.element.side() == side)
            .map(|item| item.element)
            .collect()
    }

    /// Swaps the item at `index` with its neighbour above (`up`) or below; no change at an end.
    pub fn move_item(&mut self, row: StatusRow, index: usize, up: bool) {
        let items = self.row_mut(row);
        let other = if up {
            index.checked_sub(1)
        } else {
            index.checked_add(1).filter(|next| *next < items.len())
        };
        if let Some(other) = other
            && index < items.len()
        {
            items.swap(index, other);
        }
    }

    /// Each row holds each of its own elements exactly once.
    pub fn validate(&self) -> Result<(), SettingsError> {
        let complete = |items: &[StatusItem], expected: &[StatusElement]| {
            items.len() == expected.len()
                && expected.iter().all(|element| {
                    items.iter().filter(|item| item.element == *element).count() == 1
                })
        };
        if complete(&self.folder_row, &StatusElement::FOLDER_ROW)
            && complete(&self.photo_row, &StatusElement::PHOTO_ROW)
        {
            Ok(())
        } else {
            Err(invalid())
        }
    }

    pub(super) fn as_value(&self) -> Value {
        let row = |items: &[StatusItem]| {
            items
                .iter()
                .map(|item| json!({ "element": item.element.name(), "visible": item.visible }))
                .collect::<Vec<_>>()
        };
        json!({
            "messages": self.messages,
            "folder_row": row(&self.folder_row),
            "photo_row": row(&self.photo_row),
        })
    }

    pub(super) fn from_value(value: &Value) -> Result<Self, SettingsError> {
        let object = value.as_object().ok_or_else(invalid)?;
        if object.len() != FIELDS.len() || object.keys().any(|key| !FIELDS.contains(&key.as_str()))
        {
            return Err(invalid());
        }
        let settings = Self {
            messages: object
                .get("messages")
                .and_then(Value::as_bool)
                .ok_or_else(invalid)?,
            folder_row: items(object, "folder_row")?,
            photo_row: items(object, "photo_row")?,
        };
        settings.validate()?;
        Ok(settings)
    }
}

fn items(object: &Map<String, Value>, name: &str) -> Result<Vec<StatusItem>, SettingsError> {
    let list = object
        .get(name)
        .and_then(Value::as_array)
        .ok_or_else(invalid)?;
    if list.len() > StatusElement::PHOTO_ROW.len() {
        return Err(invalid());
    }
    list.iter()
        .map(|entry| {
            let entry = entry.as_object().filter(|entry| entry.len() == 2);
            let element = entry
                .and_then(|entry| entry.get("element"))
                .and_then(Value::as_str)
                .and_then(StatusElement::parse);
            let visible = entry
                .and_then(|entry| entry.get("visible"))
                .and_then(Value::as_bool);
            match (element, visible) {
                (Some(element), Some(visible)) => Ok(StatusItem { element, visible }),
                _ => Err(invalid()),
            }
        })
        .collect()
}

fn invalid() -> SettingsError {
    SettingsError::InvalidValue("status_bar")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_show_everything_in_the_previous_order_and_round_trip() {
        let settings = StatusBarSettings::default();
        settings.validate().unwrap();
        assert!(settings.messages);
        assert_eq!(
            settings.shown(StatusRow::Folder, StatusSide::Left),
            [
                StatusElement::Position,
                StatusElement::ScanCounts,
                StatusElement::SavedState,
                StatusElement::MemberPosition,
                StatusElement::GroupPosition
            ]
        );
        assert_eq!(
            settings.shown(StatusRow::Photo, StatusSide::Right),
            [
                StatusElement::OpenAnotherFolder,
                StatusElement::AutoAdvance,
                StatusElement::EditTarget
            ]
        );
        assert_eq!(
            StatusBarSettings::from_value(&settings.as_value()).unwrap(),
            settings
        );
    }

    #[test]
    fn hidden_and_moved_items_round_trip_and_stay_in_their_row() {
        let mut settings = StatusBarSettings {
            messages: false,
            ..Default::default()
        };
        settings.move_item(StatusRow::Folder, 2, true);
        settings.move_item(StatusRow::Folder, 0, true);
        settings.move_item(StatusRow::Photo, 8, false);
        settings.photo_row[1].visible = false;
        assert_eq!(
            settings.shown(StatusRow::Folder, StatusSide::Left),
            [
                StatusElement::Position,
                StatusElement::SavedState,
                StatusElement::ScanCounts,
                StatusElement::MemberPosition,
                StatusElement::GroupPosition
            ]
        );
        assert_eq!(settings.photo_row[8].element, StatusElement::EditTarget);
        assert!(!settings.is_visible(StatusElement::PhotoDetails));
        assert!(settings.is_visible(StatusElement::Zoom));
        assert_eq!(
            StatusBarSettings::from_value(&settings.as_value()).unwrap(),
            settings
        );
    }

    #[test]
    fn incomplete_duplicate_or_misplaced_rows_are_rejected() {
        let good = StatusBarSettings::default().as_value();
        let mut cases = Vec::new();
        let mut missing = good.clone();
        missing["folder_row"].as_array_mut().unwrap().pop();
        cases.push(missing);
        let mut duplicate = good.clone();
        duplicate["folder_row"][1] = duplicate["folder_row"][0].clone();
        cases.push(duplicate);
        let mut misplaced = good.clone();
        misplaced["folder_row"][0]["element"] = "zoom".into();
        cases.push(misplaced);
        let mut unknown = good.clone();
        unknown["photo_row"][0]["element"] = "battery".into();
        cases.push(unknown);
        let mut extra_key = good.clone();
        extra_key["photo_row"][0]["colour"] = "red".into();
        cases.push(extra_key);
        let mut extra_field = good.clone();
        extra_field["errors"] = false.into();
        cases.push(extra_field);
        let mut not_bool = good;
        not_bool["messages"] = 1.into();
        cases.push(not_bool);
        for value in cases {
            assert!(
                matches!(
                    StatusBarSettings::from_value(&value),
                    Err(SettingsError::InvalidValue("status_bar"))
                ),
                "{value}"
            );
        }
    }
}
