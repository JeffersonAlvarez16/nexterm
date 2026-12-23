//! A revisioned overlay over immutable opened bytes. Only publishing a verified
//! result replaces the baseline. Raw path components identify pending edits;
//! view IDs bind a projected entry index to its archive, level and revision.

use super::{format, names, rewrite, Archive, Change, EntryId, Error, Limits, Method};
use chrono::{NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

pub(crate) const PENDING_BYTES: usize = 200_000_000;
const PENDING_COUNT: usize = 65_535;
type Route = Vec<Vec<u8>>;

#[derive(Clone, Debug, Serialize)]
pub struct Rejection {
    pub code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Rejection {
    pub(crate) fn new(code: &'static str) -> Self {
        Self { code, detail: None }
    }
    pub(crate) fn detail(code: &'static str, detail: impl ToString) -> Self {
        Self {
            code,
            detail: Some(detail.to_string()),
        }
    }
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::new(if error == Error::MissingEntry {
            "not_found"
        } else {
            error.code()
        })
    }
}

pub(crate) type Result<T> = std::result::Result<T, Rejection>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveView {
    pub archive_id: Uuid,
    pub name: String,
    pub path: String,
    pub size: usize,
    pub level: Level,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Level {
    pub revision: u64,
    pub chain: Vec<String>,
    pub signed: bool,
    pub entries: Vec<EntryView>,
    pub changes: Vec<PendingView>,
    /// New revision's ID of the entry written by archive_write_text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited_entry_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EntryView {
    pub id: String,
    pub name: String,
    pub directory: bool,
    pub size: usize,
    pub compressed_size: usize,
    pub stored: bool,
    pub modified: Option<String>,
    pub signature: bool,
    pub archive: bool,
    pub ambiguous: bool,
    pub state: &'static str,
}

#[derive(Debug, Serialize)]
pub struct PendingView {
    pub id: Uuid,
    pub path: Vec<String>,
    pub kind: &'static str,
    pub size: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Encoding {
    #[serde(rename = "utf-8")]
    Utf8,
    #[serde(rename = "latin-1")]
    Latin1,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextView {
    pub text: String,
    pub encoding: Encoding,
    pub bom: bool,
    pub line_ending: &'static str,
}

#[derive(Clone)]
enum Edit {
    Put {
        data: Arc<Vec<u8>>,
        added: bool,
        compressed_size: usize,
    },
    Delete,
}

#[derive(Clone)]
struct Pending {
    id: Uuid,
    names: Vec<String>,
    order: u64,
    date: NaiveDateTime,
    edit: Edit,
}

#[derive(Clone)]
pub(crate) struct Document {
    pub id: Uuid,
    pub path: String,
    pub canonical: String,
    pub opened: Arc<Vec<u8>>,
    revision: u64,
    order: u64,
    pending: BTreeMap<Route, Pending>,
    questions: SaveQuestions,
}

/// A confirmation is single-use and describes exactly the prior outcome.
#[derive(Clone, Default)]
pub(crate) struct SaveQuestions {
    pub remote: Option<crate::ssh::sftp::safe_replace::ContentHash>,
    pub metadata: Option<crate::ssh::sftp::safe_replace::MetadataChange>,
}

#[derive(Clone)]
struct Item {
    raw: Vec<u8>,
    name: String,
    utf8: bool,
    directory: bool,
    size: usize,
    compressed_size: usize,
    method: Method,
    modified: Option<NaiveDateTime>,
    signature: bool,
    ambiguity: Option<Error>,
    original: Option<usize>,
    pending: Option<Pending>,
}

pub(crate) struct Selected {
    pub name: String,
    pub raw: Vec<u8>,
    pub utf8: bool,
    pub directory: bool,
    pub ambiguity: Option<Error>,
    data: Item,
}

pub(crate) struct Selection<'a> {
    document: &'a Document,
    location: Location,
    pub entries: Vec<Selected>,
}

impl Selection<'_> {
    pub(crate) fn reader(
        &self,
    ) -> Result<impl Fn(&Selected, &mut format::Budget) -> Result<Arc<Vec<u8>>> + '_> {
        let archive = format::parse(&self.location.bytes, Limits::default())?;
        let nested = self.document.child_names(&self.location.route);
        Ok(move |entry: &Selected, budget: &mut format::Budget| {
            let bytes = entry.data.read(&archive, budget)?;
            if !nested.contains(entry.raw.as_slice()) {
                return Ok(bytes);
            }
            let route = self.location.key(&entry.raw);
            let projected = self.document.build_at(&bytes, &route, budget)?;
            budget.charge(projected.len())?;
            Ok(Arc::new(projected))
        })
    }
}

fn is_archive(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| {
        ["jar", "war", "ear", "zip"]
            .iter()
            .any(|e| ext.eq_ignore_ascii_case(e))
    })
}

impl Item {
    fn id(&self) -> Result<EntryId<'_>> {
        Ok(EntryId {
            index: self.original.ok_or(Error::MissingEntry)?,
            raw_name: &self.raw,
        })
    }

    fn read(&self, archive: &Archive<'_>, budget: &mut format::Budget) -> Result<Arc<Vec<u8>>> {
        if self.directory {
            return Err(Error::IsDirectory.into());
        }
        if let Some(Pending {
            edit: Edit::Put { data, .. },
            ..
        }) = &self.pending
        {
            budget.charge(data.len())?;
            return Ok(data.clone());
        }
        let index = archive.lookup_file(self.id()?)?;
        Ok(Arc::new(archive.collect(index, budget)?))
    }

    fn editable(&self) -> Result<()> {
        self.ambiguity.map_or(Ok(()), |e| Err(e.into()))
    }
}

impl Document {
    pub(crate) fn open(id: Uuid, path: String, canonical: String, bytes: Vec<u8>) -> Result<Self> {
        Archive::open(&bytes, Limits::default())?;
        Ok(Self {
            id,
            path,
            canonical,
            opened: Arc::new(bytes),
            revision: 1,
            order: 0,
            pending: BTreeMap::new(),
            questions: SaveQuestions::default(),
        })
    }

    fn next_revision(&mut self) -> Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or_else(|| Rejection::new("stale"))?;
        self.questions = SaveQuestions::default();
        Ok(())
    }

    pub(crate) fn take_confirmation(
        &mut self,
        (allow_remote, allow_metadata): (bool, bool),
    ) -> SaveQuestions {
        let questions = std::mem::take(&mut self.questions);
        SaveQuestions {
            remote: questions.remote.filter(|_| allow_remote),
            metadata: questions.metadata.filter(|_| allow_metadata),
        }
    }

    pub(crate) fn remember_questions(&mut self, questions: SaveQuestions) {
        self.questions = questions;
    }

    pub(crate) fn name(&self) -> &str {
        self.path
            .rsplit('/')
            .find(|part| !part.is_empty())
            .unwrap_or(&self.path)
    }

    pub(crate) fn view(&self) -> Result<ArchiveView> {
        Ok(ArchiveView {
            archive_id: self.id,
            name: self.name().to_owned(),
            path: self.path.clone(),
            size: self.opened.len(),
            level: self.level(&[])?,
        })
    }

    fn scope(&self, parents: &[usize]) -> String {
        let suffix = parents
            .iter()
            .map(usize::to_string)
            .collect::<Vec<_>>()
            .join(".");
        format!("{}:{}:{suffix}:", self.id, self.revision)
    }

    fn index(&self, parents: &[usize], id: &str, count: usize) -> Result<usize> {
        id.strip_prefix(&self.scope(parents))
            .and_then(|i| i.parse::<usize>().ok())
            .filter(|&i| i < count)
            .ok_or_else(|| Rejection::new("stale"))
    }

    fn direct<'a>(
        &'a self,
        route: &'a [Vec<u8>],
    ) -> impl Iterator<Item = (&'a Route, &'a Pending)> {
        self.pending
            .range(route.to_vec()..)
            .take_while(|(key, _)| key.starts_with(route))
            .filter(|(key, _)| key.len() == route.len() + 1)
    }

    fn items(&self, bytes: &[u8], route: &[Vec<u8>]) -> Result<(Vec<Item>, bool)> {
        let archive = format::parse(bytes, Limits::default())?;
        let signed = archive.entries().iter().any(|e| e.signature);
        let direct: BTreeMap<_, _> = self
            .direct(route)
            .map(|(key, p)| (key[key.len() - 1].as_slice(), p))
            .collect();
        let mut items = Vec::with_capacity(archive.entries().len() + direct.len());
        for e in archive.entries() {
            let pending = direct.get(e.id.raw_name).copied();
            if pending.is_some_and(|p| matches!(p.edit, Edit::Delete)) {
                continue;
            }
            let (size, compressed_size, modified) = match pending {
                Some(Pending {
                    edit:
                        Edit::Put {
                            data,
                            compressed_size,
                            ..
                        },
                    date,
                    ..
                }) => (data.len(), *compressed_size, Some(*date)),
                _ => (e.size, e.compressed_size, e.modified),
            };
            items.push(Item {
                raw: e.id.raw_name.to_vec(),
                name: e.display_name.to_string(),
                utf8: e.utf8,
                directory: e.directory,
                size,
                compressed_size,
                method: e.method,
                modified,
                signature: e.signature,
                ambiguity: e.ambiguity,
                original: Some(e.id.index),
                pending: pending.cloned(),
            });
        }
        let mut additions: Vec<_> = direct
            .into_iter()
            .filter(|(_, p)| matches!(p.edit, Edit::Put { added: true, .. }))
            .collect();
        additions.sort_unstable_by_key(|(_, p)| p.order);
        for (raw, p) in additions {
            if let Edit::Put {
                data,
                compressed_size,
                ..
            } = &p.edit
            {
                let name = p.names.last().ok_or(Error::Structure)?.clone();
                items.push(Item {
                    raw: raw.to_vec(),
                    name,
                    utf8: true,
                    directory: false,
                    size: data.len(),
                    compressed_size: *compressed_size,
                    method: rewrite::new_method(raw),
                    modified: Some(p.date),
                    signature: names::signature(raw),
                    ambiguity: None,
                    original: None,
                    pending: Some(p.clone()),
                });
            }
        }
        Ok((items, signed))
    }

    fn resolve(&self, chain: &[String], budget: &mut format::Budget) -> Result<Location> {
        let limits = Limits::default();
        if chain.len() > limits.nesting {
            return Err(Error::DepthLimit.into());
        }
        let mut location = Location {
            bytes: self.opened.clone(),
            route: Vec::new(),
            names: Vec::new(),
            parents: Vec::new(),
        };
        for id in chain {
            let (items, _) = self.items(&location.bytes, &location.route)?;
            let i = self.index(&location.parents, id, items.len())?;
            location = location.child(i, &items[i], budget)?;
        }
        Ok(location)
    }

    pub(crate) fn level(&self, chain: &[String]) -> Result<Level> {
        let mut budget = format::Budget::new(Limits::default());
        self.level_at(&self.resolve(chain, &mut budget)?, &mut budget)
    }

    fn level_at(&self, location: &Location, budget: &mut format::Budget) -> Result<Level> {
        let (items, signed) = self.items(&location.bytes, &location.route)?;
        let signed = signed
            || (location.route.is_empty() && self.signed_descendant(location, &items, budget)?);
        let prefix = self.scope(&location.parents);
        let entries = items
            .into_iter()
            .enumerate()
            .map(|(i, item)| {
                let item_key = location.key(&item.raw);
                let nested =
                    self.pending
                        .range(item_key.clone()..)
                        .next()
                        .is_some_and(|(key, _)| {
                            key.len() > item_key.len() && key.starts_with(&item_key)
                        });
                let state = match item.pending.as_ref().map(|p| &p.edit) {
                    Some(Edit::Put { added: true, .. }) => "added",
                    Some(Edit::Put { .. }) => "changed",
                    _ if nested => "changed",
                    _ => "same",
                };
                EntryView {
                    id: format!("{prefix}{i}"),
                    archive: !item.directory && is_archive(&item.name),
                    name: item.name,
                    directory: item.directory,
                    size: item.size,
                    compressed_size: item.compressed_size,
                    stored: item.method == Method::Stored,
                    modified: item.modified.map(|d| d.and_utc().to_rfc3339()),
                    signature: item.signature,
                    ambiguous: item.ambiguity.is_some(),
                    state,
                }
            })
            .collect();
        let chain = location
            .parents
            .iter()
            .enumerate()
            .map(|(depth, i)| format!("{}{i}", self.scope(&location.parents[..depth])))
            .collect();
        let mut ordered: Vec<_> = self.pending.values().collect();
        ordered.sort_unstable_by_key(|p| p.order);
        let changes = ordered
            .into_iter()
            .map(|p| {
                let (kind, size) = match &p.edit {
                    Edit::Put { added, data, .. } => {
                        (if *added { "added" } else { "changed" }, Some(data.len()))
                    }
                    Edit::Delete => ("deleted", None),
                };
                PendingView {
                    id: p.id,
                    path: p.names.clone(),
                    kind,
                    size,
                }
            })
            .collect();
        Ok(Level {
            revision: self.revision,
            chain,
            signed,
            entries,
            changes,
            edited_entry_id: None,
        })
    }

    fn signed_descendant(
        &self,
        location: &Location,
        items: &[Item],
        budget: &mut format::Budget,
    ) -> Result<bool> {
        let children = self.child_names(&location.route);
        if children.is_empty() {
            return Ok(false);
        }
        for (i, item) in items.iter().enumerate() {
            if children.contains(item.raw.as_slice()) {
                let child = location.child(i, item, budget)?;
                let (items, signed) = self.items(&child.bytes, &child.route)?;
                if signed || self.signed_descendant(&child, &items, budget)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn child_names(&self, route: &[Vec<u8>]) -> BTreeSet<&[u8]> {
        self.pending
            .range(route.to_vec()..)
            .take_while(|(key, _)| key.starts_with(route))
            .filter(|(key, _)| key.len() > route.len() + 1)
            .map(|(key, _)| key[route.len()].as_slice())
            .collect()
    }

    fn check_change(&self, key: &Route) -> Result<()> {
        // Ancestor replacement/deletion and edits inside that same container
        // deliberately cannot coexist: reverting either is then independent.
        if (1..key.len()).any(|n| self.pending.contains_key(&key[..n]))
            || self
                .pending
                .range(key.clone()..)
                .take_while(|(k, _)| k.starts_with(key))
                .any(|(k, _)| k.len() > key.len())
        {
            return Err(Error::ConflictingChange.into());
        }
        Ok(())
    }

    fn change(&mut self, location: &Location, raw: &[u8], name: &str, edit: Edit) -> Result<()> {
        let key = location.key(raw);
        self.check_change(&key)?;
        self.order = self.order.checked_add(1).ok_or(Error::CountLimit)?;
        let old = self.pending.get(&key);
        let mut names = location.names.clone();
        names.push(name.to_owned());
        let pending = Pending {
            id: old.map_or_else(Uuid::new_v4, |p| p.id),
            names,
            order: old.map_or(self.order, |p| p.order),
            date: Utc::now().naive_utc(),
            edit,
        };
        self.pending.insert(key, pending);
        self.check_limits()?;
        Ok(())
    }

    fn check_limits(&self) -> Result<()> {
        if self.pending.len() > PENDING_COUNT {
            return Err(Error::CountLimit.into());
        }
        let size = self
            .pending
            .values()
            .try_fold(0_usize, |sum, p| {
                let data = match &p.edit {
                    Edit::Put { data, .. } => data.len(),
                    Edit::Delete => 0,
                };
                // Include both copies of path/name metadata and conservatively
                // charge the node/allocator overhead even for a deletion.
                let names = p.names.iter().try_fold(256_usize, |size, name| {
                    size.checked_add(name.len().checked_mul(4)?)
                })?;
                sum.checked_add(data)?.checked_add(names)
            })
            .ok_or(Error::TotalLimit)?;
        if size > PENDING_BYTES {
            return Err(Error::TotalLimit.into());
        }
        Ok(())
    }

    fn edit_at(
        &mut self,
        chain: &[String],
        edit: impl FnOnce(&mut Self, &Location, &[Item], &mut format::Budget) -> Result<()>,
    ) -> Result<Level> {
        let mut budget = format::Budget::new(Limits::default());
        let location = self.resolve(chain, &mut budget)?;
        let (items, _) = self.items(&location.bytes, &location.route)?;
        let mut next = self.clone();
        edit(&mut next, &location, &items, &mut budget)?;
        next.next_revision()?;
        let level = next.level_at(&location, &mut budget)?;
        *self = next;
        Ok(level)
    }

    fn put(
        &mut self,
        location: &Location,
        item: &Item,
        data: Arc<Vec<u8>>,
        budget: &mut format::Budget,
    ) -> Result<()> {
        item.editable()?;
        if item.directory {
            return Err(Error::IsDirectory.into());
        }
        if data.len() > Limits::default().entry_bytes {
            return Err(Error::EntryLimit.into());
        }
        self.check_change(&location.key(&item.raw))?;
        if item.original.is_some() {
            let archive = format::parse(&location.bytes, Limits::default())?;
            let mut original = item.clone();
            original.pending = None;
            if original.read(&archive, budget)? == data {
                self.pending.remove(&location.key(&item.raw));
                return Ok(());
            }
        }
        let compressed_size = packed_len(item.method, &data)?;
        self.change(
            location,
            &item.raw,
            &item.name,
            Edit::Put {
                data,
                added: item.original.is_none(),
                compressed_size,
            },
        )
    }

    pub(crate) fn replace(
        &mut self,
        chain: &[String],
        entry_id: &str,
        load: impl FnOnce() -> Result<Vec<u8>>,
    ) -> Result<Level> {
        self.edit_at(chain, |doc, location, items, budget| {
            let item = &items[doc.index(&location.parents, entry_id, items.len())?];
            item.editable()?;
            if item.directory {
                return Err(Error::IsDirectory.into());
            }
            doc.put(location, item, Arc::new(load()?), budget)
        })
    }

    pub(crate) fn add(
        &mut self,
        chain: &[String],
        folder: &str,
        paths: Vec<(String, std::path::PathBuf)>,
        replace_existing: bool,
        load: impl Fn(&std::path::Path) -> Result<Vec<u8>>,
    ) -> Result<Level> {
        if !folder.is_empty() {
            names::validate_raw(folder.as_bytes())?;
        }
        let folder = folder.strip_suffix('/').unwrap_or(folder);
        self.edit_at(chain, |doc, location, items, budget| {
            let archive = format::parse(&location.bytes, Limits::default())?;
            let mut existing: BTreeMap<_, _> = items
                .iter()
                .map(|item| (item.name.clone(), item.clone()))
                .collect();
            for (basename, path) in paths {
                let name = if folder.is_empty() {
                    basename
                } else {
                    format!("{folder}/{basename}")
                };
                names::validate_new(&name)?;
                if let Some(item) = existing.get(&name) {
                    if !replace_existing {
                        return Err(Error::DuplicateName.into());
                    }
                    if items
                        .iter()
                        .filter(|other| other.name == name)
                        .take(2)
                        .count()
                        > 1
                    {
                        return Err(Error::DuplicateName.into());
                    }
                    item.editable()?;
                    doc.put(location, item, Arc::new(load(&path)?), budget)?;
                    continue;
                }
                // Adding a file deleted earlier in this batch restores that
                // original entry (at its old position and with its method).
                if let Some(entry) = archive
                    .entries()
                    .iter()
                    .find(|e| e.id.raw_name == name.as_bytes())
                {
                    if !replace_existing
                        && !doc.pending.contains_key(&location.key(entry.id.raw_name))
                    {
                        return Err(Error::DuplicateName.into());
                    }
                    let item = Item {
                        raw: entry.id.raw_name.to_vec(),
                        name: entry.display_name.to_string(),
                        utf8: entry.utf8,
                        directory: entry.directory,
                        size: entry.size,
                        compressed_size: entry.compressed_size,
                        method: entry.method,
                        modified: entry.modified,
                        signature: entry.signature,
                        ambiguity: entry.ambiguity,
                        original: Some(entry.id.index),
                        pending: None,
                    };
                    doc.put(location, &item, Arc::new(load(&path)?), budget)?;
                    existing.insert(name, item);
                    continue;
                }
                let raw = name.as_bytes();
                let flags = names::ambiguities(
                    existing
                        .values()
                        .map(|e| (e.raw.as_slice(), e.name.as_str()))
                        .chain(std::iter::once((raw, name.as_str()))),
                );
                if let Some(error) = flags.last().copied().flatten() {
                    return Err(error.into());
                }
                let item = Item {
                    raw: raw.to_vec(),
                    name: name.clone(),
                    utf8: true,
                    directory: false,
                    size: 0,
                    compressed_size: 0,
                    method: rewrite::new_method(raw),
                    modified: None,
                    signature: names::signature(raw),
                    ambiguity: None,
                    original: None,
                    pending: None,
                };
                doc.put(location, &item, Arc::new(load(&path)?), budget)?;
                existing.insert(name, item);
            }
            if existing.len() > Limits::default().entries {
                return Err(Error::CountLimit.into());
            }
            Ok(())
        })
    }

    fn selected(
        &self,
        location: &Location,
        items: &[Item],
        ids: &[String],
        folders: &[String],
    ) -> Result<BTreeSet<usize>> {
        let mut selected = BTreeSet::new();
        for id in ids {
            selected.insert(self.index(&location.parents, id, items.len())?);
        }
        let mut prefixes = Vec::new();
        for folder in folders {
            names::validate_raw(folder.as_bytes())?;
            prefixes.push(format!("{}/", folder.strip_suffix('/').unwrap_or(folder)));
        }
        for &i in &selected {
            if items[i].directory {
                prefixes.push(items[i].name.clone());
            }
        }
        for folder in prefixes {
            let mut found = false;
            for (i, item) in items.iter().enumerate() {
                if item.name.starts_with(&folder) {
                    selected.insert(i);
                    found = true;
                }
            }
            if !found {
                return Err(Rejection::new("not_found"));
            }
        }
        Ok(selected)
    }

    pub(crate) fn delete(
        &mut self,
        chain: &[String],
        ids: &[String],
        folders: &[String],
    ) -> Result<Level> {
        self.edit_at(chain, |doc, location, items, _| {
            for i in doc.selected(location, items, ids, folders)? {
                let item = &items[i];
                item.editable()?;
                if item.original.is_some() {
                    doc.change(location, &item.raw, &item.name, Edit::Delete)?;
                } else {
                    doc.pending.remove(&location.key(&item.raw));
                }
            }
            Ok(())
        })
    }

    pub(crate) fn select(
        &self,
        chain: &[String],
        ids: &[String],
        folders: &[String],
        budget: &mut format::Budget,
    ) -> Result<Selection<'_>> {
        let location = self.resolve(chain, budget)?;
        let (items, _) = self.items(&location.bytes, &location.route)?;
        let entries = self
            .selected(&location, &items, ids, folders)?
            .into_iter()
            .map(|i| {
                let item = items[i].clone();
                Selected {
                    name: item.name.clone(),
                    raw: item.raw.clone(),
                    utf8: item.utf8,
                    directory: item.directory,
                    ambiguity: item.ambiguity,
                    data: item,
                }
            })
            .collect();
        Ok(Selection {
            document: self,
            location,
            entries,
        })
    }

    pub(crate) fn read_text(
        &self,
        chain: &[String],
        entry_id: &str,
        encoding: Encoding,
    ) -> Result<TextView> {
        let mut budget = format::Budget::new(Limits::default());
        let location = self.resolve(chain, &mut budget)?;
        let (items, _) = self.items(&location.bytes, &location.route)?;
        let item = &items[self.index(&location.parents, entry_id, items.len())?];
        item.editable()?;
        text(item, &location, encoding, &mut budget)
    }

    pub(crate) fn write_text(
        &mut self,
        chain: &[String],
        entry_id: &str,
        new: &str,
        encoding: Encoding,
    ) -> Result<Level> {
        let mut written = None;
        let mut level = self.edit_at(chain, |doc, location, items, budget| {
            let index = doc.index(&location.parents, entry_id, items.len())?;
            let item = &items[index];
            // Writing bytes neither moves nor removes the entry, including
            // when it restores the original. The same slot gets the new ID.
            written = Some(index);
            item.editable()?;
            let original = text(item, location, encoding, budget)?;
            if let Some(index) = item.original.filter(|_| item.pending.is_some()) {
                let archive = format::parse(&location.bytes, Limits::default())?;
                if archive.entries()[index].size <= Limits::default().text_bytes {
                    let baseline = archive.collect(index, budget)?;
                    let ext = item.name.rsplit_once('.').map_or("", |(_, ext)| ext);
                    if decode_text(&baseline, ext, encoding)
                        .is_ok_and(|before| same_lines(&before.text, new))
                    {
                        let key = location.key(&item.raw);
                        doc.check_change(&key)?;
                        doc.pending.remove(&key);
                        return Ok(());
                    }
                }
            }
            let data = encode_text(&original, new)?;
            doc.put(location, item, Arc::new(data), budget)
        })?;
        level.edited_entry_id = written
            .and_then(|index| level.entries.get(index))
            .map(|entry| entry.id.clone());
        Ok(level)
    }

    pub(crate) fn revert(&mut self, id: Uuid) -> Result<Level> {
        let key = self
            .pending
            .iter()
            .find(|(_, p)| p.id == id)
            .map(|(key, _)| key.clone())
            .ok_or_else(|| Rejection::new("not_found"))?;
        let mut next = self.clone();
        next.pending.remove(&key);
        next.next_revision()?;
        let level = next.level(&[])?;
        *self = next;
        Ok(level)
    }

    pub(crate) fn discard(&mut self) -> Result<Level> {
        let mut next = self.clone();
        next.pending.clear();
        next.next_revision()?;
        let level = next.level(&[])?;
        *self = next;
        Ok(level)
    }

    pub(crate) fn build(&self) -> Result<Arc<Vec<u8>>> {
        if self.pending.is_empty() {
            return Ok(self.opened.clone());
        }
        let mut budget = format::Budget::new(Limits::default());
        Ok(Arc::new(self.build_at(&self.opened, &[], &mut budget)?))
    }

    fn build_at(
        &self,
        bytes: &[u8],
        route: &[Vec<u8>],
        budget: &mut format::Budget,
    ) -> Result<Vec<u8>> {
        let archive = format::parse(bytes, Limits::default())?;
        let entries: BTreeMap<_, _> = archive
            .entries()
            .iter()
            .map(|e| (e.id.raw_name, e.id))
            .collect();
        let mut payloads = BTreeMap::new();
        for name in self.child_names(route) {
            let id = *entries.get(name).ok_or(Error::MissingEntry)?;
            let mut child = route.to_vec();
            child.push(name.to_vec());
            let before = archive.collect(archive.lookup_file(id)?, budget)?;
            let after = self.build_at(&before, &child, budget)?;
            payloads.insert(id.index, after);
        }
        let mut changes = Vec::new();
        for (index, data) in &payloads {
            changes.push(Change::Replace {
                entry: archive.entries()[*index].id,
                data,
            });
        }
        let mut direct: Vec<_> = self.direct(route).collect();
        direct.sort_unstable_by_key(|(_, p)| p.order);
        for (key, p) in direct {
            let raw = &key[key.len() - 1];
            let id = || {
                entries
                    .get(raw.as_slice())
                    .copied()
                    .ok_or(Error::MissingEntry)
            };
            changes.push(match &p.edit {
                Edit::Put {
                    added: true, data, ..
                } => Change::Add {
                    name: p.names.last().ok_or(Error::Structure)?,
                    data,
                },
                Edit::Put { data, .. } => Change::Replace { entry: id()?, data },
                Edit::Delete => Change::Delete(id()?),
            });
        }
        Ok(rewrite::apply(
            &archive,
            &changes,
            Utc::now().naive_utc(),
            budget,
        )?)
    }

    pub(crate) fn publish(&mut self, bytes: Arc<Vec<u8>>) -> Result<ArchiveView> {
        self.opened = bytes;
        self.pending.clear();
        self.next_revision()?;
        self.view()
    }
}

struct Location {
    bytes: Arc<Vec<u8>>,
    route: Route,
    names: Vec<String>,
    parents: Vec<usize>,
}

impl Location {
    fn key(&self, raw: &[u8]) -> Route {
        let mut key = self.route.clone();
        key.push(raw.to_vec());
        key
    }

    fn child(&self, index: usize, item: &Item, budget: &mut format::Budget) -> Result<Self> {
        item.editable()?;
        if item.size > Limits::default().archive_bytes {
            return Err(Error::ArchiveLimit.into());
        }
        let parent = format::parse(&self.bytes, Limits::default())?;
        let bytes = item.read(&parent, budget)?;
        format::parse(&bytes, Limits::default())?.validate(budget)?;
        let mut names = self.names.clone();
        names.push(item.name.clone());
        let mut parents = self.parents.clone();
        parents.push(index);
        Ok(Self {
            bytes,
            route: self.key(&item.raw),
            names,
            parents,
        })
    }
}

fn packed_len(method: Method, data: &[u8]) -> Result<usize> {
    if method == Method::Stored {
        return Ok(data.len());
    }
    use std::io::Write;
    #[derive(Default)]
    struct Count(usize);
    impl Write for Count {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0 += data.len();
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut c =
        flate2::write::DeflateEncoder::new(Count::default(), flate2::Compression::default());
    c.write_all(data).map_err(|_| Error::Compression)?;
    Ok(c.finish().map_err(|_| Error::Compression)?.0)
}

fn text(
    item: &Item,
    location: &Location,
    encoding: Encoding,
    budget: &mut format::Budget,
) -> Result<TextView> {
    if item.size > Limits::default().text_bytes {
        return Err(Error::TextLimit.into());
    }
    let ext = item.name.rsplit_once('.').map_or("", |(_, ext)| ext);
    if item.directory || is_archive(&item.name) || ext.eq_ignore_ascii_case("class") {
        return Err(Rejection::new("binary"));
    }
    let archive = format::parse(&location.bytes, Limits::default())?;
    let bytes = item.read(&archive, budget)?;
    decode_text(&bytes, ext, encoding)
}

fn decode_text(bytes: &[u8], ext: &str, encoding: Encoding) -> Result<TextView> {
    if bytes.contains(&0) {
        return Err(Rejection::new("binary"));
    }
    let (text, bom) = match encoding {
        Encoding::Utf8 => {
            let body = bytes.strip_prefix(b"\xef\xbb\xbf");
            let text = std::str::from_utf8(body.unwrap_or(bytes))
                .map_err(|_| Rejection::new("not_utf8"))?;
            (text.to_owned(), body.is_some())
        }
        Encoding::Latin1 if ext.eq_ignore_ascii_case("properties") => {
            (bytes.iter().map(|&b| char::from(b)).collect(), false)
        }
        Encoding::Latin1 => return Err(Rejection::new("not_utf8")),
    };
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x0c'))
    {
        return Err(Rejection::new("binary"));
    }
    let mut crlf = false;
    let mut lf = false;
    let mut cr = false;
    let mut it = text.bytes().peekable();
    while let Some(b) = it.next() {
        match b {
            b'\r' if it.next_if_eq(&b'\n').is_some() => crlf = true,
            b'\r' => cr = true,
            b'\n' => lf = true,
            _ => {}
        }
    }
    let line_ending = if cr || (crlf && lf) {
        "mixed"
    } else if crlf {
        "crlf"
    } else {
        "lf"
    };
    Ok(TextView {
        text,
        encoding,
        bom,
        line_ending,
    })
}

fn lines(mut text: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        if let Some(at) = text.find(['\r', '\n']) {
            let ending = if text[at..].starts_with("\r\n") { 2 } else { 1 };
            let (line, rest) = text.split_at(at);
            let (eol, next) = rest.split_at(ending);
            text = next;
            Some((line, eol))
        } else {
            Some((std::mem::take(&mut text), ""))
        }
    })
}

fn same_lines(a: &str, b: &str) -> bool {
    lines(a)
        .map(|(line, eol)| (line, !eol.is_empty()))
        .eq(lines(b).map(|(line, eol)| (line, !eol.is_empty())))
}

fn encode_text(original: &TextView, supplied: &str) -> Result<Vec<u8>> {
    let limit = Limits::default().text_bytes;
    // A Latin-1 document can take two UTF-8 bytes per character in IPC.
    if supplied.len() > 2 * limit {
        return Err(Error::TextLimit.into());
    }
    if supplied
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x0c'))
    {
        return Err(Rejection::new("binary"));
    }
    let rebuilt = rebuild_endings(&original.text, supplied);
    let mut result = Vec::new();
    if original.bom {
        result.extend(b"\xef\xbb\xbf");
    }
    match original.encoding {
        Encoding::Utf8 => result.extend(rebuilt.as_bytes()),
        Encoding::Latin1 => {
            for c in rebuilt.chars() {
                result
                    .push(u8::try_from(u32::from(c)).map_err(|_| Rejection::new("not_encodable"))?);
            }
        }
    }
    if result.len() > limit {
        return Err(Error::TextLimit.into());
    }
    Ok(result)
}

fn rebuild_endings(original: &str, supplied: &str) -> String {
    let old: Vec<_> = lines(original).collect();
    let new: Vec<_> = lines(supplied).collect();
    // Keep matching prefix/suffix endings and preserve line positions for
    // same-length edits. Inserted or moved lines in an uneven middle use the
    // first ending unless still matching at the same position.
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a.0 == b.0).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a.0 == b.0)
        .count();
    let default = old
        .iter()
        .find(|(_, e)| !e.is_empty())
        .map_or("\n", |(_, e)| e);
    let mut rebuilt = String::with_capacity(supplied.len());
    let mut previous_unchanged = false;
    for (i, &(line, ending)) in new.iter().enumerate() {
        let keep = if i < prefix {
            old.get(i)
        } else if i >= new.len() - suffix {
            old.get(old.len() - (new.len() - i))
        } else {
            old.get(i).filter(|(prev, _)| {
                i < old.len() - suffix && (old.len() == new.len() || *prev == line)
            })
        };
        let unchanged =
            keep.is_some_and(|&(old_line, old_ending)| old_line == line && !old_ending.is_empty());
        let mut ending = if ending.is_empty() {
            ""
        } else {
            keep.map(|item| item.1)
                .filter(|e| !e.is_empty())
                .unwrap_or(default)
        };
        // A bare CR followed by an empty line ending in LF would merge the
        // two separators. Promote just one to CRLF, preferring the edited line.
        if line.is_empty() && ending == "\n" && rebuilt.ends_with('\r') {
            if unchanged && !previous_unchanged {
                rebuilt.push('\n');
            } else {
                ending = "\r\n";
            }
        }
        rebuilt.push_str(line);
        rebuilt.push_str(ending);
        previous_unchanged = unchanged;
    }
    rebuilt
}
