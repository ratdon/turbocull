//! Rating and pick XMP sidecar policy (design Section 11): sidecar association, reading and
//! writing `xmp:Rating`, `xmp:Pick` and TurboCull's own update marker inside an existing packet
//! while keeping every other byte, and content digests for ownership records. Parsing is
//! structured (namespace-resolved XML events); an edit splices only the property values or the
//! inserted attributes into the original text.
//!
//! The marker is `{TURBOCULL_NAMESPACE}updated_at` (written `turbocull:updated_at`), which is
//! both TurboCull's ownership evidence for a sidecar and the timestamp it compares against the
//! database's own `updated_at`. It is deliberately outside every namespace another application
//! writes, and no other application is expected to preserve it.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use quick_xml::NsReader;
use quick_xml::events::Event;
use quick_xml::name::{QName, ResolveResult};
use sha2::{Digest, Sha256};

use crate::discovery::PhotoFormat;
use crate::transfer::fold_name;

pub const XMP_NAMESPACE: &str = "http://ns.adobe.com/xap/1.0/";
/// TurboCull's private namespace. No other application writes into it.
pub const TURBOCULL_NAMESPACE: &str = "https://turbocull.org/ns/1.0/";
/// Local name of the marker property, `{TURBOCULL_NAMESPACE}updated_at`.
pub const MARKER_LOCAL: &str = "updated_at";
const RDF_NAMESPACE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const PREFIXES: [&str; 5] = ["xmp", "xap", "xmp1", "xmp2", "xmp3"];
const MARKER_PREFIXES: [&str; 3] = ["turbocull", "tc", "turbocull1"];

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum XmpError {
    /// Not enough free memory to read the whole sidecar.
    TooLarge,
    NotUtf8,
    /// Not well-formed XML, a document type declaration, or no single `rdf:RDF`.
    Malformed(String),
    /// No top-level `rdf:Description` to carry a new property.
    NoDescription,
    /// More than one top-level `xmp:Rating`.
    AmbiguousRating,
    /// More than one top-level `xmp:Pick`.
    AmbiguousPick,
    /// More than one top-level TurboCull marker.
    AmbiguousMarker,
    /// A property written as an empty or structured element.
    UnsupportedRatingForm,
}

/// The rating a sidecar holds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SidecarRating {
    Absent,
    Valid(u8),
    /// Present but not an integer 0-5 (for example `-1`, rejected); left untouched.
    Unsupported(String),
}

/// The keep flag a sidecar holds, as `xmp:Pick` (owner decision 2026-10-05: keep `1`,
/// unflagged `0`, rejected `-1`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SidecarKeep {
    Absent,
    /// `1`: picked (kept).
    Keep,
    /// `0`: unflagged.
    Unflagged,
    /// `-1`: rejected by another application. TurboCull has no rejected state, so this value
    /// is reported and left untouched rather than imported or overwritten.
    Rejected,
    Unsupported(String),
}

/// Supported fields supplied by a sidecar. Missing fields leave the decision unchanged.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SidecarDecision {
    pub rating: Option<u8>,
    pub keep: Option<bool>,
}

/// The TurboCull update marker: microseconds since the Unix epoch, the same value the database
/// stores in `updated_at`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SidecarMarker {
    Absent,
    Micros(u64),
    /// Present but not a non-negative integer; treated as absent for ordering and never
    /// overwritten silently.
    Unsupported(String),
}

impl SidecarMarker {
    pub fn value(self) -> Option<u64> {
        match self {
            Self::Micros(value) => Some(value),
            Self::Absent | Self::Unsupported(_) => None,
        }
    }
}

/// Under XMP-23, ties and unmarked sidecars win, as do sidecars without a database decision
/// to compete with. Rebuild also trusts older sidecars that contain another tool's properties.
pub fn sidecar_decision_wins(
    text: &str,
    database_updated_at: Option<u64>,
    rebuild: bool,
) -> Result<bool, XmpError> {
    Ok(read_marker(text)?
        .value()
        .zip(database_updated_at)
        .is_none_or(|(sidecar, database)| sidecar >= database)
        || (rebuild && has_extra_fields(text)))
}

/// Where a photo's ratings sidecar lives.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SidecarTarget {
    /// The single existing `<stem>.xmp` (any letter case).
    Existing(String),
    /// No sidecar yet; TurboCull would create this name.
    New(String),
}

impl SidecarTarget {
    pub fn name(&self) -> &str {
        match self {
            Self::Existing(name) | Self::New(name) => name,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AssociationError {
    NotAPhoto,
    /// Another primary photo shares the stem, so `<stem>.xmp` could belong to either.
    SharedStem,
    /// Several `<stem>.xmp` files differing only in letter case.
    CaseTwins,
}

/// Case-folded stem counts of the primary photos among `names`.
pub fn primary_stems<'a>(names: impl IntoIterator<Item = &'a str>) -> HashMap<String, usize> {
    let mut stems = HashMap::new();
    let names: Vec<&str> = names.into_iter().collect();
    let arw: std::collections::HashSet<String> = names
        .iter()
        .filter_map(|name| match PhotoFormat::of(name) {
            Some((format, length)) if !format.is_rendered() => {
                Some(fold_name(&name[..name.len() - length]))
            }
            _ => None,
        })
        .collect();
    for name in names {
        if let Some((format, length)) = PhotoFormat::of(name) {
            let stem = fold_name(&name[..name.len() - length]);
            // A same-stem JPEG or HEIF is the RAW's companion, not a second photo.
            if format.is_rendered() && arw.contains(&stem) {
                continue;
            }
            *stems.entry(stem).or_insert(0) += 1;
        }
    }
    stems
}

/// Root names grouped by their case-folded form, for [`sidecar_target`]. Staged sidecar
/// writes are left out.
pub fn folded_names(names: impl IntoIterator<Item = String>) -> HashMap<String, Vec<String>> {
    let mut folded: HashMap<String, Vec<String>> = HashMap::new();
    for name in names {
        if !is_staged_sidecar_name(&name) {
            folded.entry(fold_name(&name)).or_default().push(name);
        }
    }
    folded
}

/// The `<stem>.xmp` sidecar of `photo` given the folder's root names: an existing file of
/// any letter case, or a new lowercase `.xmp` name. A RAW's same-stem JPEG companion does
/// not make the association ambiguous; two primaries sharing the stem do.
pub fn sidecar_target(
    photo: &str,
    primaries: &HashMap<String, usize>,
    folded_names: &HashMap<String, Vec<String>>,
) -> Result<SidecarTarget, AssociationError> {
    let (_, length) = PhotoFormat::of(photo).ok_or(AssociationError::NotAPhoto)?;
    let stem = &photo[..photo.len() - length];
    if primaries.get(&fold_name(stem)).copied().unwrap_or(0) > 1 {
        return Err(AssociationError::SharedStem);
    }
    match folded_names
        .get(&fold_name(&format!("{stem}.xmp")))
        .map(Vec::as_slice)
    {
        None | Some([]) => Ok(SidecarTarget::New(format!("{stem}.xmp"))),
        Some([name]) => Ok(SidecarTarget::Existing(name.clone())),
        Some(_) => Err(AssociationError::CaseTwins),
    }
}

/// `sha256:<hex>` of a sidecar's exact bytes.
pub fn content_digest(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(7 + 64);
    text.push_str("sha256:");
    for byte in digest {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

/// Job-owned staging name for sidecar writes; the next XMP job removes leftovers.
pub fn staged_sidecar_name(operation_id: &str, index: usize) -> String {
    format!(".turbocull-xmp-{operation_id}-{index}.tmp")
}

pub fn is_staged_sidecar_name(name: &str) -> bool {
    name.starts_with(".turbocull-xmp-") && name.ends_with(".tmp")
}

/// The value TurboCull writes for `xmp:Pick`; `None` leaves an existing value alone.
pub const fn pick_value(keep: bool) -> &'static str {
    if keep { "1" } else { "0" }
}

/// A new sidecar holding only the properties TurboCull writes.
pub fn new_sidecar(rating: u8, keep: bool, updated_at: u64) -> String {
    format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"{RDF_NAMESPACE}\">\n  <rdf:Description rdf:about=\"\"\n    xmlns:xmp=\"{XMP_NAMESPACE}\"\n    xmlns:turbocull=\"{TURBOCULL_NAMESPACE}\"\n   xmp:Rating=\"{}\"\n   xmp:Pick=\"{}\"\n   turbocull:updated_at=\"{updated_at}\"/>\n </rdf:RDF>\n</x:xmpmeta>\n",
        rating.min(5),
        pick_value(keep),
    )
}

/// The sidecar's top-level rating.
pub fn read_rating(text: &str) -> Result<SidecarRating, XmpError> {
    let scan = scan(text)?;
    match scan.values[Property::Rating as usize].as_slice() {
        [] => Ok(SidecarRating::Absent),
        [range] => {
            let value = unescape(text, range)?;
            match value.parse::<u8>() {
                Ok(rating) if rating <= 5 && !value.starts_with('+') => {
                    Ok(SidecarRating::Valid(rating))
                }
                _ => Ok(SidecarRating::Unsupported(value.chars().take(32).collect())),
            }
        }
        _ => Err(XmpError::AmbiguousRating),
    }
}

/// The sidecar's top-level keep flag.
pub fn read_keep(text: &str) -> Result<SidecarKeep, XmpError> {
    let scan = scan(text)?;
    match scan.values[Property::Pick as usize].as_slice() {
        [] => Ok(SidecarKeep::Absent),
        [range] => {
            let value = unescape(text, range)?;
            Ok(match value.trim() {
                "1" => SidecarKeep::Keep,
                "0" => SidecarKeep::Unflagged,
                "-1" => SidecarKeep::Rejected,
                other => SidecarKeep::Unsupported(other.chars().take(32).collect()),
            })
        }
        _ => Err(XmpError::AmbiguousPick),
    }
}

/// The sidecar's TurboCull update marker.
pub fn read_marker(text: &str) -> Result<SidecarMarker, XmpError> {
    let scan = scan(text)?;
    match scan.values[Property::Marker as usize].as_slice() {
        [] => Ok(SidecarMarker::Absent),
        [range] => {
            let value = unescape(text, range)?;
            Ok(match value.trim().parse::<u64>() {
                Ok(micros) if !value.trim().starts_with('+') => SidecarMarker::Micros(micros),
                _ => SidecarMarker::Unsupported(value.trim().chars().take(32).collect()),
            })
        }
        _ => Err(XmpError::AmbiguousMarker),
    }
}

/// `text` with its rating, keep flag and TurboCull marker set; every other byte is kept.
/// `keep` of `None` leaves an existing `xmp:Pick` exactly as it is, which is how a value
/// another application wrote that TurboCull cannot represent is preserved.
pub fn with_decision(
    text: &str,
    rating: u8,
    keep: Option<bool>,
    updated_at: u64,
) -> Result<String, XmpError> {
    let mut updated = with_property(text, Property::Rating, &rating.min(5).to_string())?;
    if let Some(keep) = keep {
        updated = with_property(&updated, Property::Pick, pick_value(keep))?;
    }
    with_property(&updated, Property::Marker, &updated_at.to_string())
}

/// `text` with its top-level rating set to `rating`; every other byte is kept.
pub fn with_rating(text: &str, rating: u8) -> Result<String, XmpError> {
    with_property(text, Property::Rating, &rating.min(5).to_string())
}

/// `text` with the TurboCull marker attribute removed and everything else kept byte for byte.
/// `Ok(None)` when the sidecar carries no marker. The namespace declaration is left in place:
/// it is harmless, and removing it would mean re-splicing a second range.
pub fn without_marker(text: &str) -> Result<Option<String>, XmpError> {
    let scan = scan(text)?;
    let ranges = &scan.values[Property::Marker as usize];
    let [range] = ranges.as_slice() else {
        return match ranges.is_empty() {
            true => Ok(None),
            false => Err(XmpError::AmbiguousMarker),
        };
    };
    let (start, end) = attribute_span(text, range.clone())?;
    let mut updated = String::with_capacity(text.len() - (end - start));
    updated.push_str(&text[..start]);
    updated.push_str(&text[end..]);
    Ok(Some(updated))
}

/// The byte span of the whole `name="value"` attribute holding `value`.
fn attribute_span(text: &str, value: Range<usize>) -> Result<(usize, usize), XmpError> {
    // The span starts at the whitespace that separates the attribute from the previous one, so
    // removing it leaves no double space and no space before `>`.
    let name_start = text[..value.start]
        .rfind(char::is_whitespace)
        .ok_or(XmpError::UnsupportedRatingForm)?;
    let tail = &text[name_start..];
    let quote_start = name_start + tail.find('=').ok_or(XmpError::UnsupportedRatingForm)? + 1;
    let quote = text[quote_start..]
        .chars()
        .next()
        .filter(|character| *character == '"' || *character == '\'')
        .ok_or(XmpError::UnsupportedRatingForm)?;
    let value_start = quote_start + quote.len_utf8();
    let closing = text[value_start..]
        .find(quote)
        .map(|closing| value_start + closing + quote.len_utf8())
        .ok_or(XmpError::UnsupportedRatingForm)?;
    // Take the run of whitespace that follows with the attribute, but only when it is the
    // whitespace before the tag's `>`, so the next attribute's indentation is left alone.
    let trailing = text[closing..].len() - text[closing..].trim_start().len();
    let end = if text[closing + trailing..].starts_with('>') {
        closing + trailing
    } else {
        closing
    };
    Ok((name_start, end))
}

fn unescape(text: &str, range: &Range<usize>) -> Result<String, XmpError> {
    quick_xml::escape::unescape(&text[range.clone()])
        .map(|value| value.trim().to_string())
        .map_err(|error| XmpError::Malformed(error.to_string()))
}

/// One property set to `value`, replacing an existing value in place or inserted as an
/// attribute of the first top-level `rdf:Description`.
fn with_property(text: &str, property: Property, value: &str) -> Result<String, XmpError> {
    let scan = scan(text)?;
    let slot = property as usize;
    let updated = match scan.values[slot].as_slice() {
        [range] => {
            let mut updated = String::with_capacity(text.len());
            updated.push_str(&text[..range.start]);
            updated.push_str(value);
            updated.push_str(&text[range.end..]);
            updated
        }
        [] => {
            let (position, prefix, declare) =
                scan.insertions[slot].ok_or(XmpError::NoDescription)?;
            let declaration = if declare {
                format!(" xmlns:{prefix}=\"{}\"", property.namespace())
            } else {
                String::new()
            };
            format!(
                "{}{declaration} {prefix}:{}=\"{value}\"{}",
                &text[..position],
                property.local(),
                &text[position..]
            )
        }
        _ => return Err(property.ambiguous()),
    };
    if read_property(&updated, property) != value {
        return Err(XmpError::UnsupportedRatingForm);
    }
    Ok(updated)
}

/// Reads a property back as the exact string that was written.
fn read_property(text: &str, property: Property) -> String {
    let Ok(scan) = scan(text) else {
        return String::new();
    };
    match scan.values[property as usize].as_slice() {
        [range] => unescape(text, range).unwrap_or_default(),
        _ => String::new(),
    }
}

/// Checks the encoding before parsing sidecar bytes. Size is bounded only by free memory
/// when the bytes are read (FR-23).
pub fn sidecar_text(bytes: &[u8]) -> Result<&str, XmpError> {
    std::str::from_utf8(bytes).map_err(|_| XmpError::NotUtf8)
}

/// A top-level property TurboCull reads or writes.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Property {
    Rating,
    Pick,
    Marker,
}

impl Property {
    const ALL: [Property; 3] = [Property::Rating, Property::Pick, Property::Marker];

    fn namespace(self) -> &'static str {
        match self {
            Self::Rating | Self::Pick => XMP_NAMESPACE,
            Self::Marker => TURBOCULL_NAMESPACE,
        }
    }

    fn local(self) -> &'static str {
        match self {
            Self::Rating => "Rating",
            Self::Pick => "Pick",
            Self::Marker => MARKER_LOCAL,
        }
    }

    fn prefixes(self) -> &'static [&'static str] {
        match self {
            Self::Rating | Self::Pick => &PREFIXES,
            Self::Marker => &MARKER_PREFIXES,
        }
    }

    fn index(self) -> usize {
        self as usize
    }

    fn ambiguous(self) -> XmpError {
        match self {
            Self::Rating => XmpError::AmbiguousRating,
            Self::Pick => XmpError::AmbiguousPick,
            Self::Marker => XmpError::AmbiguousMarker,
        }
    }

    /// The property a resolved namespace and local name identify, if any.
    fn of(resolved: &ResolveResult<'_>, local: &[u8]) -> Option<Property> {
        let ResolveResult::Bound(bound) = resolved else {
            return None;
        };
        Property::ALL.into_iter().find(|property| {
            property.namespace().as_bytes() == bound.as_ref()
                && property.local().as_bytes() == local
        })
    }
}

struct Scan {
    /// Byte ranges of each property's top-level value, indexed by [`Property`].
    values: [Vec<Range<usize>>; 3],
    /// Insertion point in the first top-level description, the prefix to use and whether
    /// it must be declared there, per property.
    insertions: [Option<(usize, &'static str, bool)>; 3],
    /// How many top-level properties of a description TurboCull does not manage. A property
    /// counts once whether it is an attribute or an element, and its nested content does not
    /// add to the count. `rdf:about` and the other RDF attributes describe the description
    /// itself, so they are structure and never fields.
    foreign_properties: usize,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Element {
    Rdf,
    Description,
    /// A top-level property element whose content starts at this byte.
    Property(Property, usize),
    Other,
}

/// Byte offset of `part` inside `text`, when it is a borrowed slice of it.
fn offset_in(text: &str, part: &[u8]) -> Option<usize> {
    let base = text.as_ptr() as usize;
    let start = part.as_ptr() as usize;
    (start >= base && start + part.len() <= base + text.len()).then(|| start - base)
}

fn malformed(error: impl std::fmt::Display) -> XmpError {
    XmpError::Malformed(error.to_string())
}

fn is(resolved: &ResolveResult<'_>, namespace: &str) -> bool {
    matches!(resolved, ResolveResult::Bound(bound) if bound.as_ref() == namespace.as_bytes())
}

fn scan(text: &str) -> Result<Scan, XmpError> {
    let mut reader = NsReader::from_str(text);
    let mut stack: Vec<Element> = Vec::new();
    let mut rdf_count = 0;
    let mut result = Scan {
        values: [Vec::new(), Vec::new(), Vec::new()],
        insertions: [None; 3],
        foreign_properties: 0,
    };
    loop {
        let (resolved, event) = reader.read_resolved_event().map_err(malformed)?;
        let parent = stack.last().copied();
        let (event, empty) = match event {
            Event::Empty(start) => (Event::Start(start), true),
            event => (event, false),
        };
        match event {
            Event::Start(start) => {
                if matches!(parent, Some(Element::Property(_, _))) {
                    return Err(XmpError::UnsupportedRatingForm);
                }
                let local = start.local_name();
                let element = if is(&resolved, RDF_NAMESPACE) && local.as_ref() == b"RDF" {
                    rdf_count += 1;
                    Element::Rdf
                } else if parent == Some(Element::Rdf)
                    && is(&resolved, RDF_NAMESPACE)
                    && local.as_ref() == b"Description"
                {
                    Element::Description
                } else if parent == Some(Element::Description) {
                    match Property::of(&resolved, local.as_ref()) {
                        Some(property) => {
                            if empty {
                                return Err(XmpError::UnsupportedRatingForm);
                            }
                            let content = offset_in(text, &start)
                                .ok_or(XmpError::UnsupportedRatingForm)?
                                + start.len()
                                + 1;
                            Element::Property(property, content)
                        }
                        None => {
                            // A foreign top-level property, counted once here and never again
                            // for its nested content.
                            result.foreign_properties += 1;
                            Element::Other
                        }
                    }
                } else {
                    Element::Other
                };
                drop(resolved);
                if element == Element::Description {
                    let resolver = reader.resolver();
                    for attribute in start.attributes() {
                        let attribute = attribute.map_err(malformed)?;
                        let key = attribute.key.as_ref();
                        if key == b"xmlns" || key.starts_with(b"xmlns:") {
                            continue;
                        }
                        let (namespace, local) = resolver.resolve_attribute(attribute.key);
                        let Some(property) = Property::of(&namespace, local.as_ref()) else {
                            // A foreign top-level property. The RDF attributes (`rdf:about`
                            // and friends) identify the description itself, not a field.
                            if !is(&namespace, RDF_NAMESPACE) {
                                result.foreign_properties += 1;
                            }
                            continue;
                        };
                        let Cow::Borrowed(value) = attribute.value else {
                            return Err(XmpError::UnsupportedRatingForm);
                        };
                        let begin =
                            offset_in(text, value).ok_or(XmpError::UnsupportedRatingForm)?;
                        result.values[property.index()].push(begin..begin + value.len());
                    }
                    for property in Property::ALL {
                        let slot = property.index();
                        if result.insertions[slot].is_some() {
                            continue;
                        }
                        let position = offset_in(text, &start)
                            .ok_or(XmpError::UnsupportedRatingForm)?
                            + start.len();
                        let choice = property.prefixes().iter().find_map(|prefix| {
                            let name = format!("{prefix}:{}", property.local());
                            match resolver.resolve_attribute(QName(name.as_bytes())).0 {
                                ResolveResult::Bound(bound)
                                    if bound.as_ref() == property.namespace().as_bytes() =>
                                {
                                    Some((*prefix, false))
                                }
                                ResolveResult::Unknown(_) => Some((*prefix, true)),
                                _ => None,
                            }
                        });
                        if let Some((prefix, declare)) = choice {
                            result.insertions[slot] = Some((position, prefix, declare));
                        }
                    }
                }
                if !empty {
                    stack.push(element);
                }
            }
            Event::End(end) => {
                if let Some(Element::Property(property, content)) = stack.pop() {
                    let end_start = offset_in(text, &end)
                        .and_then(|name| name.checked_sub(2))
                        .filter(|start| text.get(*start..*start + 2) == Some("</"))
                        .ok_or(XmpError::UnsupportedRatingForm)?;
                    if end_start < content {
                        return Err(XmpError::UnsupportedRatingForm);
                    }
                    result.values[property.index()].push(content..end_start);
                }
            }
            Event::CData(_) if matches!(parent, Some(Element::Property(_, _))) => {
                return Err(XmpError::UnsupportedRatingForm);
            }
            Event::DocType(_) => return Err(malformed("document type declarations")),
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(malformed("unclosed element"));
    }
    if rdf_count != 1 {
        return Err(malformed("expected exactly one rdf:RDF element"));
    }
    Ok(result)
}

/// Returns true when the sidecar holds at least one top-level property TurboCull does not
/// manage, besides the three it writes (`xmp:Rating`, `xmp:Pick`, `turbocull:updated_at`).
/// A sidecar another application has added fields to loses the marker comparison in the
/// rebuild/import conflict rule, because those fields are decisions TurboCull cannot see.
/// A malformed sidecar reports `false`, so the marker rule still applies to it.
pub fn has_extra_fields(text: &str) -> bool {
    scan(text)
        .map(|scan| scan.foreign_properties > 0)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests;
