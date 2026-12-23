//! In-memory editor for single-disk, classic ZIP archives (including JARs).
//!
//! Open and validate with [`Archive::open`], list with [`Archive::entries`],
//! and read or change entries using their original [`EntryId`] (central index
//! plus raw name). Indexes belong to one archive snapshot. [`Archive::apply`]
//! rebuilds and verifies the result; [`Archive::verify`] can independently
//! check bytes against the original and the same change set and timestamp.
//! Use [`Archive::read_nested`] or [`Archive::apply_nested`] with a chain of
//! IDs, outermost first. The caller supplies the modified time (use UTC); ZIP
//! stores it at two-second precision. The engine never accesses a filesystem.
//!
//! Untouched records, including their padding, are copied verbatim; central
//! offsets necessarily change when records move. Alignment padding is copied,
//! not recalculated for absolute offsets. Bytes in gaps, the prefix, and the
//! archive comment are also preserved. Signatures are identified, not removed
//! or updated. ZIP64, split, and encrypted archives are refused.

#![forbid(unsafe_code)]

pub(crate) mod editor;
mod format;
mod names;
mod rewrite;
pub(crate) mod store;

use chrono::NaiveDateTime;
use std::{borrow::Cow, path::PathBuf};

pub(crate) use format::Budget;
use format::{End, Record};

/// Exact byte/count ceilings. `total_bytes` bounds cumulative expansion in
/// each operation, including all levels read and verified by a nested edit.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub archive_bytes: usize,
    pub entry_bytes: usize,
    pub text_bytes: usize,
    pub total_bytes: usize,
    pub entries: usize,
    pub nesting: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            archive_bytes: 200_000_000,
            entry_bytes: 200_000_000,
            text_bytes: 5_000_000,
            total_bytes: 400_000_000,
            entries: 65_535,
            nesting: 3,
        }
    }
}

/// Failures exposed by [`Error::code`] without localized prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Structure,
    MultipleEnds,
    Overlap,
    HeaderMismatch,
    SizeMismatch,
    CrcMismatch,
    ArchiveLimit,
    EntryLimit,
    TextLimit,
    TotalLimit,
    CountLimit,
    DepthLimit,
    Encrypted,
    Zip64,
    Split,
    UnsupportedMethod,
    UnsupportedFlags,
    UnsafeName,
    DuplicateName,
    NameCollision,
    MissingEntry,
    IsDirectory,
    ConflictingChange,
    InvalidDate,
    Verification,
    Compression,
}

impl Error {
    /// Stable, language-independent code for the caller to translate.
    pub fn code(self) -> &'static str {
        match self {
            Self::Structure => "structure",
            Self::MultipleEnds => "multiple_ends",
            Self::Overlap => "overlap",
            Self::HeaderMismatch => "header_mismatch",
            Self::SizeMismatch => "size_mismatch",
            Self::CrcMismatch => "crc_mismatch",
            Self::ArchiveLimit => "archive_limit",
            Self::EntryLimit => "entry_limit",
            Self::TextLimit => "text_limit",
            Self::TotalLimit => "total_limit",
            Self::CountLimit => "count_limit",
            Self::DepthLimit => "depth_limit",
            Self::Encrypted => "encrypted",
            Self::Zip64 => "zip64",
            Self::Split => "split",
            Self::UnsupportedMethod => "unsupported_method",
            Self::UnsupportedFlags => "unsupported_flags",
            Self::UnsafeName => "unsafe_name",
            Self::DuplicateName => "duplicate_name",
            Self::NameCollision => "name_collision",
            Self::MissingEntry => "missing_entry",
            Self::IsDirectory => "is_directory",
            Self::ConflictingChange => "conflicting_change",
            Self::InvalidDate => "invalid_date",
            Self::Verification => "verification",
            Self::Compression => "compression",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Stored,
    Deflate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryId<'a> {
    pub index: usize,
    pub raw_name: &'a [u8],
}

#[derive(Debug)]
pub struct Entry<'a> {
    pub id: EntryId<'a>,
    pub display_name: Cow<'a, str>,
    pub utf8: bool,
    pub size: usize,
    pub compressed_size: usize,
    pub method: Method,
    pub modified: Option<NaiveDateTime>,
    pub directory: bool,
    pub encrypted: bool,
    pub signature: bool,
    /// Ambiguous entries can be read by raw identity, but not modified.
    pub ambiguity: Option<Error>,
}

/// An atomic edit batch. An original entry can be selected only once and a
/// new name cannot duplicate an original name, even if the latter is deleted.
#[derive(Debug, Clone, Copy)]
pub enum Change<'a> {
    Replace {
        entry: EntryId<'a>,
        data: &'a [u8],
    },
    Add {
        name: &'a str,
        data: &'a [u8],
    },
    Delete(EntryId<'a>),
    /// Delete the directory marker (if present) and its descendants. Both
    /// `dir` and `dir/` address the same raw-name prefix, never `dir-sibling`.
    DeleteFolder(&'a [u8]),
}

#[derive(Debug)]
pub struct Archive<'a> {
    bytes: &'a [u8],
    limits: Limits,
    entries: Vec<Entry<'a>>,
    records: Vec<Record>,
    physical: Vec<usize>,
    end: End<'a>,
}

impl<'a> Archive<'a> {
    /// Validate all headers and payloads (size and CRC) before listing entries.
    pub fn open(bytes: &'a [u8], limits: Limits) -> Result<Self, Error> {
        let archive = format::parse(bytes, limits)?;
        archive.validate(&mut Budget::new(limits))?;
        Ok(archive)
    }

    /// Entries in original central-directory order.
    pub fn entries(&self) -> &[Entry<'a>] {
        &self.entries
    }

    /// Expand a file entry within the configured limits.
    pub fn read(&self, entry: EntryId<'_>) -> Result<Vec<u8>, Error> {
        self.collect(self.lookup_file(entry)?, &mut Budget::new(self.limits))
    }

    /// Return undecoded bytes for the text editor, with its lower size ceiling.
    pub fn read_for_text(&self, entry: EntryId<'_>) -> Result<Vec<u8>, Error> {
        let index = self.lookup_file(entry)?;
        if self.entries[index].size > self.limits.text_bytes {
            return Err(Error::TextLimit);
        }
        self.collect(index, &mut Budget::new(self.limits))
    }

    /// Read and validate the archive bytes at the end of the chain. An empty
    /// chain refers to this archive. Call `open` on the result to list it.
    pub fn read_nested(&self, chain: &[EntryId<'_>]) -> Result<Vec<u8>, Error> {
        Ok(self
            .descend(chain, &mut Budget::new(self.limits))?
            .pop()
            .unwrap_or_else(|| self.bytes.to_vec()))
    }

    /// Return verified archive bytes with the requested changes applied.
    pub fn apply(&self, changes: &[Change<'_>], modified: NaiveDateTime) -> Result<Vec<u8>, Error> {
        rewrite::apply(self, changes, modified, &mut Budget::new(self.limits))
    }

    /// Change the innermost archive and rebuild and verify each parent in turn.
    /// A no-op is byte-identical at every level, including the outer archive.
    pub fn apply_nested(
        &self,
        chain: &[EntryId<'_>],
        changes: &[Change<'_>],
        modified: NaiveDateTime,
    ) -> Result<Vec<u8>, Error> {
        let mut budget = Budget::new(self.limits);
        let mut layers = self.descend(chain, &mut budget)?;
        let Some(leaf) = layers.pop() else {
            return rewrite::apply(self, changes, modified, &mut budget);
        };
        let inner = format::parse(&leaf, self.limits)?;
        let mut changed = rewrite::apply(&inner, changes, modified, &mut budget)?;
        if changed == leaf {
            return Ok(self.bytes.to_vec());
        }
        drop(leaf);
        let mut chain = chain.iter().rev();
        while let Some(parent) = layers.pop() {
            let archive = format::parse(&parent, self.limits)?;
            let entry = *chain.next().ok_or(Error::Structure)?;
            changed = rewrite::apply(
                &archive,
                &[Change::Replace {
                    entry,
                    data: &changed,
                }],
                modified,
                &mut budget,
            )?;
        }
        let entry = *chain.next().ok_or(Error::Structure)?;
        rewrite::apply(
            self,
            &[Change::Replace {
                entry,
                data: &changed,
            }],
            modified,
            &mut budget,
        )
    }

    /// Reparse candidate bytes, check every payload CRC/size, and prove that
    /// the specified batch is the only change (including envelope and order).
    pub fn verify(
        &self,
        candidate: &[u8],
        changes: &[Change<'_>],
        modified: NaiveDateTime,
    ) -> Result<(), Error> {
        rewrite::verify(
            self,
            candidate,
            changes,
            modified,
            &mut Budget::new(self.limits),
        )
    }

    fn lookup(&self, id: EntryId<'_>) -> Result<usize, Error> {
        match self.entries.get(id.index) {
            Some(entry) if entry.id.raw_name == id.raw_name => Ok(id.index),
            _ => Err(Error::MissingEntry),
        }
    }

    fn lookup_file(&self, id: EntryId<'_>) -> Result<usize, Error> {
        let index = self.lookup(id)?;
        if self.entries[index].directory {
            Err(Error::IsDirectory)
        } else {
            Ok(index)
        }
    }

    fn validate(&self, budget: &mut Budget) -> Result<(), Error> {
        for index in 0..self.entries.len() {
            format::decode(self, index, budget, |_| {})?;
        }
        Ok(())
    }

    fn collect(&self, index: usize, budget: &mut Budget) -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        format::decode(self, index, budget, |chunk| bytes.extend_from_slice(chunk))?;
        Ok(bytes)
    }

    fn descend(&self, chain: &[EntryId<'_>], budget: &mut Budget) -> Result<Vec<Vec<u8>>, Error> {
        if chain.len() > self.limits.nesting {
            return Err(Error::DepthLimit);
        }
        let mut layers: Vec<Vec<u8>> = Vec::new();
        for &entry in chain {
            let next = if let Some(bytes) = layers.last() {
                let parent = format::parse(bytes, self.limits)?;
                parent.read_child(entry, budget)?
            } else {
                self.read_child(entry, budget)?
            };
            format::parse(&next, self.limits)?.validate(budget)?;
            layers.push(next);
        }
        Ok(layers)
    }

    fn read_child(&self, entry: EntryId<'_>, budget: &mut Budget) -> Result<Vec<u8>, Error> {
        let index = self.lookup_file(entry)?;
        if self.entries[index].size > self.limits.archive_bytes {
            return Err(Error::ArchiveLimit);
        }
        self.collect(index, budget)
    }
}

/// Decode a name into a portable relative path (no traversal, NTFS streams,
/// drive paths or device names). This is lexical only: the caller must enforce
/// destination containment, prevent symlink following, and resolve any
/// name collisions on the destination filesystem before writing.
pub fn safe_relative_path(raw_name: &[u8], utf8: bool) -> Result<PathBuf, Error> {
    names::extraction_path(raw_name, utf8)
}

#[cfg(test)]
mod tests;
