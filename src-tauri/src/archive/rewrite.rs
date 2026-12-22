use super::{format as zip, names, Archive, Change, Error, Method};
use chrono::NaiveDateTime;
use flate2::{write::DeflateEncoder, Compression};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    ops::Bound::{Included, Unbounded},
};

#[derive(Clone, Copy)]
enum Action<'a> {
    Keep,
    Replace(&'a [u8]),
    Delete,
}

#[derive(Clone, Copy)]
struct Put<'a> {
    name: &'a [u8],
    method: Method,
    data: &'a [u8],
}

struct Plan<'a> {
    actions: Vec<Action<'a>>,
    additions: Vec<Put<'a>>,
    count: u16,
    date: (u16, u16),
    changed: bool,
}

impl<'a> Plan<'a> {
    fn new(
        archive: &Archive<'_>,
        changes: &[Change<'a>],
        modified: NaiveDateTime,
    ) -> Result<Self, Error> {
        let mut actions = vec![Action::Keep; archive.entries.len()];
        let mut additions = Vec::new();
        let existing: BTreeMap<_, _> = archive
            .entries
            .iter()
            .map(|e| (e.id.raw_name, e.id.index))
            .collect();
        let mut prefix = Vec::new();
        let mut target = |index: usize, action: Action<'a>| {
            if let Some(error) = archive.entries[index].ambiguity {
                return Err(error);
            }
            if !matches!(actions[index], Action::Keep) {
                return Err(Error::ConflictingChange);
            }
            actions[index] = action;
            Ok(())
        };
        for &change in changes {
            match change {
                Change::Replace { entry, data } => {
                    let index = archive.lookup_file(entry)?;
                    check_input(archive, data)?;
                    target(index, Action::Replace(data))?;
                }
                Change::Add { name, data } => {
                    names::validate_new(name)?;
                    check_input(archive, data)?;
                    let name = name.as_bytes();
                    if existing.contains_key(name) {
                        return Err(Error::DuplicateName);
                    }
                    additions.push(Put {
                        name,
                        data,
                        method: new_method(name),
                    });
                }
                Change::Delete(entry) => target(archive.lookup(entry)?, Action::Delete)?,
                Change::DeleteFolder(name) => {
                    names::validate_raw(name)?;
                    prefix.clear();
                    prefix.extend_from_slice(name.strip_suffix(b"/").unwrap_or(name));
                    prefix.push(b'/');
                    let mut matching = existing
                        .range::<[u8], _>((Included(prefix.as_slice()), Unbounded))
                        .take_while(|(name, _)| name.starts_with(&prefix))
                        .peekable();
                    if matching.peek().is_none() {
                        return Err(Error::MissingEntry);
                    }
                    for (_, &index) in matching {
                        target(index, Action::Delete)?;
                    }
                }
            }
        }
        let kept = archive
            .entries
            .iter()
            .zip(&actions)
            .filter(|(_, action)| !matches!(action, Action::Delete));
        let count = kept
            .clone()
            .count()
            .checked_add(additions.len())
            .ok_or(Error::CountLimit)?;
        if count > archive.limits.entries {
            return Err(Error::CountLimit);
        }
        let count = u16::try_from(count).map_err(|_| Error::CountLimit)?;
        if !additions.is_empty() {
            let flags = names::ambiguities(
                kept.map(|(e, _)| (e.id.raw_name, e.display_name.as_ref()))
                    .chain(additions.iter().map(|put| {
                        (
                            put.name,
                            std::str::from_utf8(put.name).expect("new names are UTF-8"),
                        )
                    })),
            );
            if let Some(error) = flags[flags.len() - additions.len()..]
                .iter()
                .flatten()
                .next()
            {
                return Err(*error);
            }
        }
        let date =
            if actions.iter().any(|a| matches!(a, Action::Replace(_))) || !additions.is_empty() {
                zip::encode_date(modified)?
            } else {
                (0, 0)
            };
        Ok(Self {
            actions,
            additions,
            count,
            date,
            changed: !changes.is_empty(),
        })
    }
}

fn check_input(archive: &Archive<'_>, data: &[u8]) -> Result<(), Error> {
    if data.len() > archive.limits.entry_bytes {
        return Err(Error::EntryLimit);
    }
    if data.len() > archive.limits.total_bytes {
        return Err(Error::TotalLimit);
    }
    classic(data.len())?;
    Ok(())
}

pub(super) fn new_method(name: &[u8]) -> Method {
    if [b"BOOT-INF/lib/".as_slice(), b"WEB-INF/lib/"]
        .iter()
        .any(|root| name.starts_with(root))
        && name
            .get(name.len().saturating_sub(4)..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(b".jar"))
    {
        Method::Stored
    } else {
        Method::Deflate
    }
}

fn classic(value: usize) -> Result<u32, Error> {
    let value = u32::try_from(value).map_err(|_| Error::Zip64)?;
    if value == u32::MAX {
        Err(Error::Zip64)
    } else {
        Ok(value)
    }
}

fn field16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn field32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn keep_extra(bytes: &[u8], out: &mut Vec<u8>) -> Result<u16, Error> {
    let start = out.len();
    zip::extra_fields(bytes, |id, field| {
        // Replacing content updates the DOS timestamp. Drop supplementary
        // timestamps and layout-dependent alignment/padding on changed entries.
        // Names/comments (and therefore their Unicode extra-field CRCs) persist.
        if !matches!(
            id,
            0x0000 | 0x0001 | 0x000a | 0x000d | 0x5455 | 0x5855 | 0xa11e | 0xd935
        ) {
            out.extend_from_slice(field);
        }
    })?;
    u16::try_from(out.len() - start).map_err(|_| Error::Structure)
}

#[derive(Clone, Copy)]
struct Packed {
    crc: u32,
    compressed: u32,
    size: u32,
}

impl Packed {
    fn write(self, bytes: &mut [u8], at: usize) {
        field32(bytes, at, self.crc);
        field32(bytes, at + 4, self.compressed);
        field32(bytes, at + 8, self.size);
    }
}

struct Headers<'a, 'b> {
    archive: &'a Archive<'a>,
    source: Option<usize>,
    put: Put<'b>,
    date: (u16, u16),
}

impl Headers<'_, '_> {
    fn core(&self, out: &mut [u8]) -> Result<(), Error> {
        let method = match self.put.method {
            Method::Stored => 0,
            Method::Deflate => 8,
        };
        let flags = if self.source.is_some() {
            zip::word(out, 2)? & !(zip::STREAMED | zip::DEFLATE_OPTIONS)
        } else {
            field16(out, 0, if method == 0 { 10 } else { 20 });
            zip::UTF8
        };
        field16(out, 2, flags);
        field16(out, 4, method);
        field16(out, 6, self.date.1);
        field16(out, 8, self.date.0);
        Ok(())
    }

    fn local(&self) -> Result<Vec<u8>, Error> {
        let mut header = vec![0; zip::LOCAL_LEN];
        if let Some(index) = self.source {
            let record = &self.archive.records[index];
            let old = &self.archive.bytes[record.local.start..record.data.start];
            header.copy_from_slice(&old[..zip::LOCAL_LEN]);
            header.extend_from_slice(self.put.name);
            let extra_at = zip::add(zip::LOCAL_LEN, self.put.name.len())?;
            let len = keep_extra(&old[extra_at..], &mut header)?;
            field16(&mut header, 28, len);
        } else {
            field32(&mut header, 0, zip::LOCAL);
            header.extend_from_slice(self.put.name);
        }
        field16(&mut header, 26, self.put.name.len() as u16);
        self.core(&mut header[4..14])?;
        Ok(header)
    }

    fn central(&self, packed: Packed, offset: u32) -> Result<Vec<u8>, Error> {
        let mut header = vec![0; zip::CENTRAL_LEN];
        if let Some(index) = self.source {
            let old = &self.archive.bytes[self.archive.records[index].central.clone()];
            header.copy_from_slice(&old[..zip::CENTRAL_LEN]);
            header.extend_from_slice(self.put.name);
            let extra_at = zip::add(zip::CENTRAL_LEN, self.put.name.len())?;
            let comment_at = zip::add(extra_at, zip::length(old, 30)?)?;
            let len = keep_extra(&old[extra_at..comment_at], &mut header)?;
            field16(&mut header, 30, len);
            header.extend_from_slice(&old[comment_at..]);
        } else {
            field32(&mut header, 0, zip::CENTRAL);
            field16(&mut header, 4, 0x0314);
            field32(&mut header, 38, 0o100644 << 16);
            header.extend_from_slice(self.put.name);
        }
        self.core(&mut header[6..16])?;
        packed.write(&mut header, 16);
        field16(&mut header, 28, self.put.name.len() as u16);
        field32(&mut header, 42, offset);
        Ok(header)
    }
}

fn replacement<'a, 'b>(
    archive: &'a Archive<'_>,
    index: usize,
    data: &'b [u8],
    date: (u16, u16),
) -> Headers<'a, 'b>
where
    'a: 'b,
{
    let entry = &archive.entries[index];
    Headers {
        archive,
        source: Some(index),
        put: Put {
            name: entry.id.raw_name,
            method: entry.method,
            data,
        },
        date,
    }
}

struct Output {
    bytes: Vec<u8>,
    limit: usize,
}

impl Output {
    fn push(&mut self, bytes: &[u8]) -> Result<(), Error> {
        let end = self
            .bytes
            .len()
            .checked_add(bytes.len())
            .ok_or(Error::ArchiveLimit)?;
        if end > self.limit {
            return Err(Error::ArchiveLimit);
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn position(&self) -> usize {
        self.bytes.len()
    }
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.push(bytes)
            .map_err(|_| io::Error::other("archive_limit"))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn write_local(out: &mut Output, headers: &Headers<'_, '_>) -> Result<Packed, Error> {
    let start = out.position();
    out.push(&headers.local()?)?;
    let data_start = out.position();
    let data = headers.put.data;
    match headers.put.method {
        Method::Stored => out.push(data)?,
        Method::Deflate => {
            let mut compressor = DeflateEncoder::new(&mut *out, Compression::default());
            compressor
                .write_all(data)
                .map_err(|_| Error::ArchiveLimit)?;
            compressor.finish().map_err(|_| Error::ArchiveLimit)?;
        }
    }
    let packed = Packed {
        crc: crc32fast::hash(data),
        compressed: classic(out.position() - data_start)?,
        size: classic(data.len())?,
    };
    packed.write(&mut out.bytes[start..data_start], 14);
    Ok(packed)
}

fn gaps<'a>(archive: &'a Archive<'_>) -> impl Iterator<Item = (&'a [u8], Option<usize>)> {
    archive
        .physical
        .iter()
        .copied()
        .map(Some)
        .chain(std::iter::once(None))
        .scan(0, |at, index| {
            let gap_end = index.map_or(archive.end.start, |i| archive.records[i].local.start);
            let gap = &archive.bytes[*at..gap_end];
            *at = index.map_or(gap_end, |i| archive.records[i].local.end);
            Some((gap, index))
        })
}

fn write(archive: &Archive<'_>, plan: &Plan<'_>) -> Result<Vec<u8>, Error> {
    if !plan.changed {
        return Ok(archive.bytes.to_vec());
    }
    let mut out = Output {
        bytes: Vec::new(),
        limit: archive.limits.archive_bytes,
    };
    let mut offsets = vec![0; archive.entries.len()];
    let mut packed = vec![None; archive.entries.len()];
    for (gap, index) in gaps(archive) {
        out.push(gap)?;
        let Some(index) = index else { break };
        let action = plan.actions[index];
        if matches!(action, Action::Delete) {
            continue;
        }
        offsets[index] = classic(
            out.position()
                .checked_sub(archive.end.base)
                .ok_or(Error::Structure)?,
        )?;
        match action {
            Action::Keep => out.push(&archive.bytes[archive.records[index].local.clone()])?,
            Action::Replace(data) => {
                packed[index] = Some(write_local(
                    &mut out,
                    &replacement(archive, index, data, plan.date),
                )?)
            }
            Action::Delete => {}
        }
    }
    let mut added = Vec::with_capacity(plan.additions.len());
    for &put in &plan.additions {
        let offset = classic(out.position() - archive.end.base)?;
        let headers = Headers {
            archive,
            put,
            source: None,
            date: plan.date,
        };
        added.push((offset, write_local(&mut out, &headers)?));
    }
    let central = out.position();
    for (index, &action) in plan.actions.iter().enumerate() {
        let offset = offsets[index];
        match action {
            Action::Keep => {
                let old = &archive.bytes[archive.records[index].central.clone()];
                out.push(&old[..42])?;
                out.push(&offset.to_le_bytes())?;
                out.push(&old[46..])?;
            }
            Action::Replace(data) => out.push(
                &replacement(archive, index, data, plan.date)
                    .central(packed[index].ok_or(Error::Structure)?, offset)?,
            )?,
            Action::Delete => {}
        }
    }
    for (&put, (offset, packed)) in plan.additions.iter().zip(added) {
        out.push(
            &Headers {
                archive,
                put,
                source: None,
                date: plan.date,
            }
            .central(packed, offset)?,
        )?;
    }
    let mut end = [0; zip::END_LEN];
    field32(&mut end, 0, zip::END);
    field16(&mut end, 8, plan.count);
    field16(&mut end, 10, plan.count);
    field32(&mut end, 12, classic(out.position() - central)?);
    field32(&mut end, 16, classic(central - archive.end.base)?);
    field16(&mut end, 20, archive.end.comment.len() as u16);
    out.push(&end)?;
    out.push(archive.end.comment)?;
    Ok(out.bytes)
}

fn prove_put(
    headers: &Headers<'_, '_>,
    candidate: &Archive<'_>,
    index: usize,
    budget: &mut zip::Budget,
) -> Result<(), Error> {
    let record = &candidate.records[index];
    let entry = &candidate.entries[index];
    let mut remaining = Some(headers.put.data);
    zip::decode(candidate, index, budget, |chunk| {
        remaining = remaining.and_then(|bytes| bytes.strip_prefix(chunk));
    })?;
    if remaining != Some(&[]) {
        return Err(Error::Verification);
    }
    let packed = Packed {
        crc: record.crc,
        compressed: classic(entry.compressed_size)?,
        size: classic(entry.size)?,
    };
    let mut local = headers.local()?;
    packed.write(&mut local, 14);
    let offset = classic(record.local.start - candidate.end.base)?;
    let central = headers.central(packed, offset)?;
    if candidate.bytes[record.local.start..record.data.start] != local
        || candidate.bytes[record.central.clone()] != central
        || record.local.end != record.data.end
    {
        return Err(Error::Verification);
    }
    Ok(())
}

fn prove(
    archive: &Archive<'_>,
    bytes: &[u8],
    plan: &Plan<'_>,
    budget: &mut zip::Budget,
) -> Result<(), Error> {
    let candidate = zip::parse(bytes, archive.limits)?;
    if !plan.changed {
        candidate.validate(budget)?;
        return if archive.bytes == bytes {
            Ok(())
        } else {
            Err(Error::Verification)
        };
    }
    if candidate.end.base != archive.end.base
        || candidate.end.comment != archive.end.comment
        || candidate.entries.len() != usize::from(plan.count)
    {
        return Err(Error::Verification);
    }
    // Map the old central order to the projected central order. Then walk the
    // *physical* order separately to prove offsets, gaps and record boundaries.
    let mut central = 0;
    let positions: Vec<_> = plan
        .actions
        .iter()
        .map(|action| {
            if matches!(action, Action::Delete) {
                None
            } else {
                let position = central;
                central += 1;
                Some(position)
            }
        })
        .collect();
    let mut at = 0;
    for (gap, index) in gaps(archive) {
        if zip::view(bytes, at, gap.len()) != Ok(gap) {
            return Err(Error::Verification);
        }
        at = zip::add(at, gap.len())?;
        let Some(index) = index else { break };
        let Some(next) = positions[index] else {
            continue;
        };
        let record = &candidate.records[next];
        if record.local.start != at {
            return Err(Error::Verification);
        }
        match plan.actions[index] {
            Action::Keep => {
                zip::decode(&candidate, next, budget, |_| {})?;
                let old = &archive.records[index];
                let old_central = &archive.bytes[old.central.clone()];
                let new_central = &bytes[record.central.clone()];
                if archive.bytes[old.local.clone()] != bytes[record.local.clone()]
                    || old_central[..42] != new_central[..42]
                    || old_central[46..] != new_central[46..]
                {
                    return Err(Error::Verification);
                }
            }
            Action::Replace(data) => prove_put(
                &replacement(archive, index, data, plan.date),
                &candidate,
                next,
                budget,
            )?,
            Action::Delete => return Err(Error::Verification),
        }
        at = record.local.end;
    }
    for (&put, record) in plan.additions.iter().zip(&candidate.records[central..]) {
        if record.local.start != at {
            return Err(Error::Verification);
        }
        prove_put(
            &Headers {
                archive,
                put,
                source: None,
                date: plan.date,
            },
            &candidate,
            central,
            budget,
        )?;
        central += 1;
        at = record.local.end;
    }
    if at != candidate.end.start {
        return Err(Error::Verification);
    }
    Ok(())
}

pub(super) fn apply(
    archive: &Archive<'_>,
    changes: &[Change<'_>],
    modified: NaiveDateTime,
    budget: &mut zip::Budget,
) -> Result<Vec<u8>, Error> {
    let plan = Plan::new(archive, changes, modified)?;
    let bytes = write(archive, &plan)?;
    prove(archive, &bytes, &plan, budget)?;
    Ok(bytes)
}

pub(super) fn verify(
    archive: &Archive<'_>,
    bytes: &[u8],
    changes: &[Change<'_>],
    modified: NaiveDateTime,
    budget: &mut zip::Budget,
) -> Result<(), Error> {
    prove(
        archive,
        bytes,
        &Plan::new(archive, changes, modified)?,
        budget,
    )
}
