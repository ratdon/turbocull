//! Conflict preflight of a plain job (PLF-11..PLF-13, OWN-2026-12-01-e). Before any change,
//! the job plans with every taken name asked. Names held by a file or by a record of the
//! target folder's `.turbocull.db` are taken. Without an answer the job stops with every
//! collision and its evidence: sizes from the directory; capture time, rating and Keep only
//! from database rows (no header is read, PLF-05). A taken name whose record has the matching
//! key the incoming photo would have there is the same photo: Copy and Move ask **Skip** /
//! **Replace** for those, a Rename refuses it with nothing changed. With the answers the job
//! plans again for the whole job; a replaced same photo whose decisions differ at the same
//! edit time stops it once more for **Different decisions found** (WC-6).

use super::*;
use turbocull_core::db::{PlainRow, PlainRows};
use turbocull_core::filesystem::RelativeLocator;
use turbocull_core::transfer::{BundleCollision, CollisionPolicy, PlainPlan, TransferPhoto};

/// What is known about one file of a collision.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Evidence {
    pub name: String,
    /// `None`: no file holds the name, only a database record.
    pub size: Option<u64>,
    pub capture_time: Option<String>,
    pub rating: Option<u8>,
    pub keep: Option<bool>,
}

/// A photo whose planned names are taken in the target folder.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlainCollision {
    /// The source photo (its primary file).
    pub source: Evidence,
    /// Each taken name.
    pub taken: Vec<Evidence>,
    /// A taken name's record is the same photo (PLF-13).
    pub same_photo: bool,
}

/// A collision and, for the same photo, its target record and the incoming row at that name.
struct Found {
    collision: PlainCollision,
    same: Option<(PlainRow, PlainRow)>,
}

/// The rows a job reads: its source rows and the target folder's database.
pub(super) trait JobRows {
    fn source_rows(&self, names: &[String]) -> Result<PlainRows, PlainError>;
    fn target_rows(&self, names: &[String]) -> Result<PlainRows, PlainError>;
    /// Every name with a record in the target database, in ASCII lower case.
    fn target_names(&self) -> Result<HashSet<String>, PlainError>;
}

/// The folder databases a job opens before it plans: both folders of a copy or move, or the
/// one folder of a rename.
pub(super) enum Opened {
    None,
    Transfer(rows::Databases),
    Rename(rename_rows::RenameRows),
}

impl Opened {
    pub(super) fn open(
        folders: &PlainFolders,
        source_rows: Option<rows::SourceRows>,
        renaming: bool,
    ) -> Result<Self, PlainError> {
        Ok(match source_rows {
            None => Self::None,
            Some(_) if renaming => Self::Rename(rename_rows::RenameRows::open(folders)?),
            Some(mode) => Self::Transfer(rows::Databases::open(folders, mode)?),
        })
    }

    pub(super) fn rows(&self) -> Option<&dyn JobRows> {
        match self {
            Self::None => None,
            Self::Transfer(databases) => Some(databases),
            Self::Rename(rows) => Some(rows),
        }
    }

    /// Refuses the job, with nothing changed, when the target database already has records
    /// the plan's rows would take.
    pub(super) fn check(&self, plan: &TransferPlan) -> Result<(), PlainError> {
        match self {
            Self::None => Ok(()),
            Self::Transfer(databases) => databases.check(plan),
            Self::Rename(rows) => rows.check(plan),
        }
    }

    /// Closes what is open after a refusal; the refusal is what the caller reports.
    pub(super) fn discard(self) {
        match self {
            Self::None => {}
            Self::Transfer(databases) => {
                let _ = databases.close();
            }
            Self::Rename(rows) => {
                let _ = rows.close();
            }
        }
    }
}

/// One plain job to plan.
pub(super) struct Preflight<'a> {
    pub(super) id: &'a str,
    pub(super) operation: &'a PlainOperation,
    pub(super) entries: &'a [SourceEntry],
    pub(super) occupied: &'a HashSet<String>,
    pub(super) target: &'a FolderLock,
    pub(super) rows: Option<&'a dyn JobRows>,
}

/// Plans the job. Taken names stop it with [`PlainError::Collisions`] until the operation
/// carries an answer for each kind present; **Overwrite** and **Replace** apply only to a
/// single regular file at exactly that name, so any other taken name of that photo gets a
/// `-n` name instead (as XFR-21). A replaced same photo with a decision tie stops it with
/// [`PlainError::DecisionTies`] until the operation carries [`PlainOperation::decisions`].
pub(super) fn plan(
    job: &Preflight<'_>,
    photos: Vec<TransferPhoto>,
) -> Result<PlainPlan, PlainError> {
    let (no_choices, none): (HashMap<String, CollisionPolicy>, _) = Default::default();
    let request = |policy, choices, replaceable| PlainRequest {
        operation_id: job.id,
        kind: job.operation.kind,
        source: job.entries,
        occupied: job.occupied,
        naming: job.operation.naming.as_ref(),
        sequence_start: job.operation.sequence_start,
        policy,
        choices,
        replaceable,
    };
    let transfer = |error| PlainError::from(FolderSessionError::Transfer(error));
    let collisions = match plan_plain(
        request(CollisionPolicy::Ask, &no_choices, &none),
        photos.clone(),
    ) {
        Err(TransferError::NeedsChoice(list)) => list,
        planned => return planned.map_err(transfer),
    };
    let found = evidence(job, &collisions)?;
    let present = |same: bool| found.iter().any(|found| found.collision.same_photo == same);
    // A kind with no collision needs no answer.
    let answer = |given: Option<CollisionPolicy>, same| {
        given.or((!present(same)).then_some(CollisionPolicy::Skip))
    };
    let (Some(different), Some(same)) = (
        answer(job.operation.collisions, false),
        answer(job.operation.same_photos, true),
    ) else {
        return Err(PlainError::Collisions(
            found.into_iter().map(|found| found.collision).collect(),
        ));
    };
    let policy_of = |found: &Found| {
        if found.collision.same_photo {
            same
        } else {
            different
        }
    };
    let names = found
        .iter()
        .zip(&collisions)
        .filter(|(found, _)| policy_of(found) == CollisionPolicy::Replace)
        .flat_map(|(_, collision)| &collision.names);
    let replaceable = replaceable(job.target, names)?;
    let mut ties = Vec::new();
    let mut choices = HashMap::with_capacity(collisions.len());
    for (found, collision) in found.iter().zip(collisions) {
        let whole = collision
            .names
            .iter()
            .all(|name| replaceable.contains_key(name));
        let policy = match policy_of(found) {
            CollisionPolicy::Replace if !whole => CollisionPolicy::KeepBoth,
            policy => policy,
        };
        if policy == CollisionPolicy::Replace
            && let Some((held, incoming)) = &found.same
            && held.decision_tie(incoming)
        {
            ties.push(found.collision.clone());
        }
        choices.insert(collision.source, policy);
    }
    let decisions = match job.operation.decisions {
        None if !ties.is_empty() => return Err(PlainError::DecisionTies(ties)),
        decisions => decisions.unwrap_or_default(),
    };
    let mut planned = plan_plain(
        request(CollisionPolicy::Stop, &choices, &replaceable),
        photos,
    )
    .map_err(transfer)?;
    planned.plan.decisions = decisions;
    Ok(planned)
}

/// The evidence of every collision. A taken name whose record has the matching key the
/// incoming photo would have there is the same photo (PLF-13); a Rename refuses it.
fn evidence(job: &Preflight<'_>, collisions: &[BundleCollision]) -> Result<Vec<Found>, PlainError> {
    let sources: Vec<String> = collisions.iter().map(|c| c.source.clone()).collect();
    let taken: Vec<String> = collisions.iter().flat_map(|c| c.names.clone()).collect();
    let (source_rows, target_rows) = match job.rows {
        Some(rows) => (rows.source_rows(&sources)?, rows.target_rows(&taken)?),
        None => Default::default(),
    };
    let row = |rows: &PlainRows, name: &str| {
        let mut found = rows.photos.iter();
        found.find(|row| row.photo.relative_path == name).cloned()
    };
    let sizes: HashMap<&str, u64> = job
        .entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry.size))
        .collect();
    let folder = job.target.folder();
    let mut refused = Vec::new();
    let mut found = Vec::with_capacity(collisions.len());
    for collision in collisions {
        let incoming = row(&source_rows, &collision.source);
        let mut same = None;
        let mut taken = Vec::with_capacity(collision.names.len());
        for name in &collision.names {
            let held = row(&target_rows, name);
            if let (Some(incoming), Some(held)) = (&incoming, &held)
                && let Ok(moved) = incoming.clone().renamed(&held.photo.relative_path)
                && moved.photo.metadata_hash == held.photo.metadata_hash
            {
                same = Some((held.clone(), moved));
            }
            let size = regular_file(folder, name)?.map(|file| file.len());
            taken.push(described(name, size, held.as_ref()));
        }
        if same.is_some() && job.operation.kind == TransferKind::Rename {
            refused.push(collision.source.clone());
        }
        let size = sizes.get(collision.source.as_str()).copied();
        found.push(Found {
            collision: PlainCollision {
                source: described(&collision.source, size, incoming.as_ref()),
                taken,
                same_photo: same.is_some(),
            },
            same,
        });
    }
    if refused.is_empty() {
        Ok(found)
    } else {
        Err(PlainError::DatabaseOverlap(refused))
    }
}

fn described(name: &str, size: Option<u64>, row: Option<&PlainRow>) -> Evidence {
    Evidence {
        name: name.to_owned(),
        size,
        capture_time: row.and_then(|row| row.photo.capture_time.clone()),
        rating: row.map(|row| row.photo.rating),
        keep: row.map(|row| row.photo.tagged),
    }
}

/// The `names` that **Overwrite** may replace: a regular file with exactly that name and no
/// other entry under another letter case, with its size and version now.
fn replaceable<'a>(
    target: &FolderLock,
    names: impl Iterator<Item = &'a String>,
) -> Result<HashMap<String, (u64, Vec<u8>)>, PlainError> {
    let folder = target.folder();
    let mut listed: HashMap<String, Vec<String>> = HashMap::new();
    for entry in fs::read_dir(folder).map_err(io_error)? {
        let name = entry
            .map_err(io_error)?
            .file_name()
            .to_string_lossy()
            .into_owned();
        listed.entry(fold_name(&name)).or_default().push(name);
    }
    let provider = NativeProvider::new(target);
    let (root, token) = (provider.root(), CancellationToken::default());
    let mut replaceable = HashMap::new();
    for name in names {
        let exact = listed
            .get(&fold_name(name))
            .is_some_and(|found| found.as_slice() == [name.clone()]);
        if !exact || regular_file(folder, name)?.is_none() {
            continue;
        }
        let locator =
            RelativeLocator::new(vec![name.clone()]).map_err(FolderSessionError::Provider)?;
        let metadata = provider
            .resolve_file(&root, &locator, &token)
            .and_then(|reference| provider.metadata(&reference, &token))
            .map_err(FolderSessionError::Provider)?;
        if let (Some(size), Some(version)) = (metadata.size_bytes, metadata.version)
            && !version.is_empty()
        {
            replaceable.insert(name.clone(), (size, version));
        }
    }
    Ok(replaceable)
}
