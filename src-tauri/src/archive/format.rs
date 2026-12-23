use super::{names, Archive, Entry, EntryId, Error, Limits, Method};
use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};
use flate2::{Decompress, FlushDecompress, Status};
use std::ops::Range;

pub(super) const LOCAL: u32 = 0x0403_4b50;
pub(super) const CENTRAL: u32 = 0x0201_4b50;
pub(super) const END: u32 = 0x0605_4b50;
const DESCRIPTOR: u32 = 0x0807_4b50;
const ZIP64_LOCATOR: u32 = 0x0706_4b50;
const ZIP64_END: u32 = 0x0606_4b50;
pub(super) const UTF8: u16 = 1 << 11;
pub(super) const STREAMED: u16 = 1 << 3;
pub(super) const DEFLATE_OPTIONS: u16 = 0b110;
pub(super) const LOCAL_LEN: usize = 30;
pub(super) const CENTRAL_LEN: usize = 46;
pub(super) const END_LEN: usize = 22;

#[derive(Debug)]
pub(super) struct Record {
    pub local: Range<usize>,
    pub data: Range<usize>,
    pub central: Range<usize>,
    pub crc: u32,
}

#[derive(Debug)]
pub(super) struct End<'a> {
    pub base: usize,
    pub start: usize,
    pub comment: &'a [u8],
    position: usize,
    count: usize,
}

pub(super) fn add(a: usize, b: usize) -> Result<usize, Error> {
    a.checked_add(b).ok_or(Error::Structure)
}

pub(super) fn view(bytes: &[u8], at: usize, size: usize) -> Result<&[u8], Error> {
    bytes.get(at..add(at, size)?).ok_or(Error::Structure)
}

pub(super) fn word(bytes: &[u8], at: usize) -> Result<u16, Error> {
    let field = view(bytes, at, 2)?;
    Ok(u16::from_le_bytes([field[0], field[1]]))
}

pub(super) fn dword(bytes: &[u8], at: usize) -> Result<u32, Error> {
    let field = view(bytes, at, 4)?;
    Ok(u32::from_le_bytes([field[0], field[1], field[2], field[3]]))
}

pub(super) fn length(bytes: &[u8], at: usize) -> Result<usize, Error> {
    word(bytes, at).map(usize::from)
}

fn classic(value: u32) -> Result<usize, Error> {
    if value == u32::MAX {
        return Err(Error::Zip64);
    }
    usize::try_from(value).map_err(|_| Error::Structure)
}

fn region(bytes: &[u8], position: usize, size: usize) -> Result<Range<usize>, Error> {
    let end = add(position, size)?;
    if end > bytes.len() {
        return Err(Error::Structure);
    }
    Ok(position..end)
}

/// Parse a single TLV. Some writers put up to three alignment zeroes after
/// the last TLV; treat those as padding, not as an incomplete unknown field.
pub(super) fn extra_fields(
    mut bytes: &[u8],
    mut visit: impl FnMut(u16, &[u8]),
) -> Result<(), Error> {
    while bytes.len() >= 4 {
        let id = word(bytes, 0)?;
        let len = add(4, length(bytes, 2)?)?;
        visit(id, view(bytes, 0, len)?);
        bytes = &bytes[len..];
    }
    if bytes.iter().any(|&byte| byte != 0) {
        return Err(Error::Structure);
    }
    Ok(())
}

fn possible_end(bytes: &[u8], position: usize) -> Option<()> {
    let header = view(bytes, position, END_LEN).ok()?;
    let end = add(add(position, END_LEN).ok()?, length(header, 20).ok()?).ok()?;
    let size = classic(dword(header, 12).ok()?).ok()?;
    let start = position.checked_sub(size)?;
    if end > bytes.len() || start < classic(dword(header, 16).ok()?).ok()? {
        return None;
    }
    let count = length(header, 10).ok()?;
    if (count == 0 && size == 0)
        || (size / CENTRAL_LEN >= count && count != 0 && dword(bytes, start).ok()? == CENTRAL)
    {
        Some(())
    } else {
        None
    }
}

fn check_gap(bytes: &[u8], range: Range<usize>) -> Result<(), Error> {
    for (index, marker) in bytes[range.clone()].windows(4).enumerate() {
        if marker == END.to_le_bytes() && possible_end(bytes, add(range.start, index)?).is_some() {
            return Err(Error::MultipleEnds);
        }
    }
    Ok(())
}

fn end_record(bytes: &[u8], limits: Limits) -> Result<End<'_>, Error> {
    let last = bytes.len().checked_sub(END_LEN).ok_or(Error::Structure)?;
    let first = last.saturating_sub(usize::from(u16::MAX));
    let mut position = None;
    let mut fallback = None;
    for offset in (first..=last).rev() {
        if dword(bytes, offset)? == END && length(bytes, add(offset, 20)?)? == last - offset {
            // Prefer actual directory geometry over coincidental signatures in
            // the comment. Keep a malformed candidate for typed diagnostics.
            fallback.get_or_insert(offset);
            if possible_end(bytes, offset).is_some() && position.replace(offset).is_some() {
                return Err(Error::MultipleEnds);
            }
        }
    }
    let position = position.or(fallback).ok_or(Error::Structure)?;
    let header = view(bytes, position, END_LEN)?;
    let count = length(header, 10)?;
    if word(header, 4)? != 0 || word(header, 6)? != 0 || length(header, 8)? != count {
        return Err(Error::Split);
    }
    if let Some(locator) = position.checked_sub(20) {
        if dword(bytes, locator)? == ZIP64_LOCATOR
            && (possible_end(bytes, position).is_none()
                || locator
                    .checked_sub(56)
                    .is_some_and(|record| dword(bytes, record) == Ok(ZIP64_END)))
        {
            return Err(Error::Zip64);
        }
    }
    let size = classic(dword(header, 12)?)?;
    let start = position.checked_sub(size).ok_or(Error::Structure)?;
    let base = start
        .checked_sub(classic(dword(header, 16)?)?)
        .ok_or(Error::Structure)?;
    if count > limits.entries {
        return Err(Error::CountLimit);
    }
    if count > size / CENTRAL_LEN || (count == 0 && size != 0) {
        return Err(Error::Structure);
    }
    let comment_start = add(position, END_LEN)?;
    check_gap(bytes, comment_start..bytes.len())?;
    Ok(End {
        base,
        start,
        comment: &bytes[comment_start..],
        position,
        count,
    })
}

pub(super) fn encode_date(date: NaiveDateTime) -> Result<(u16, u16), Error> {
    let year = date.year();
    if !(1980..=2107).contains(&year) {
        return Err(Error::InvalidDate);
    }
    let day = ((year - 1980) as u16) << 9 | (date.month() as u16) << 5 | date.day() as u16;
    let time =
        (date.hour() as u16) << 11 | (date.minute() as u16) << 5 | ((date.second() as u16) / 2);
    Ok((day, time))
}

fn decode_date(day: u16, time: u16) -> Option<NaiveDateTime> {
    NaiveDate::from_ymd_opt(
        i32::from(day >> 9) + 1980,
        u32::from((day >> 5) & 15),
        u32::from(day & 31),
    )?
    .and_hms_opt(
        u32::from(time >> 11),
        u32::from((time >> 5) & 63),
        u32::from(time & 31) * 2,
    )
}

fn method(id: u16, flags: u16) -> Result<Method, Error> {
    if flags & 0x2041 != 0 {
        return Err(Error::Encrypted);
    }
    let (method, options) = match id {
        0 => (Method::Stored, 0),
        8 => (Method::Deflate, DEFLATE_OPTIONS),
        _ => return Err(Error::UnsupportedMethod),
    };
    if flags & !(UTF8 | STREAMED | options) != 0 {
        return Err(Error::UnsupportedFlags);
    }
    Ok(method)
}

fn descriptor_end(
    bytes: &[u8],
    start: usize,
    expected: &[u8],
    local_zip64: bool,
) -> Result<usize, Error> {
    let mut wide = [0; 20];
    wide[..8].copy_from_slice(&expected[..8]);
    wide[12..16].copy_from_slice(&expected[8..12]);
    let matching = |descriptor| {
        if local_zip64 && view(bytes, descriptor, wide.len()) == Ok(&wide[..]) {
            Some(wide.len())
        } else if view(bytes, descriptor, expected.len()) == Ok(expected) {
            Some(expected.len())
        } else {
            None
        }
    };
    let signed_start = add(start, 4)?;
    let signed = (dword(bytes, start) == Ok(DESCRIPTOR))
        .then(|| matching(signed_start))
        .flatten();
    match (matching(start), signed) {
        (Some(len), None) => add(start, len),
        (None, Some(len)) => add(signed_start, len),
        _ => Err(Error::HeaderMismatch),
    }
}

fn local_zip64(extra: &[u8], streamed: bool, expected: &[u8]) -> Result<bool, Error> {
    let mut field = None;
    let mut invalid = false;
    extra_fields(extra, |id, bytes| {
        if id != 1 {
            return;
        }
        if field.is_some() || bytes.len() != 20 {
            invalid = true;
        } else {
            field = Some((
                dword(bytes, 4),
                dword(bytes, 8),
                dword(bytes, 12),
                dword(bytes, 16),
            ));
        }
    })?;
    if invalid {
        return Err(Error::Zip64);
    }
    if let Some((size, size_high, compressed, compressed_high)) = field {
        if size_high? != 0 || compressed_high? != 0 {
            return Err(Error::Zip64);
        }
        let size = size?;
        let compressed = compressed?;
        // Zero means "see the descriptor", so it is only valid when streamed.
        let agrees = |value, real| value == real || (streamed && value == 0);
        if !agrees(size, dword(expected, 8)?) || !agrees(compressed, dword(expected, 4)?) {
            return Err(Error::HeaderMismatch);
        }
    }
    Ok(field.is_some())
}

fn parse_record<'a>(
    bytes: &'a [u8],
    end: &End<'_>,
    at: usize,
    index: usize,
    limits: Limits,
) -> Result<(Entry<'a>, Record), Error> {
    let central_bytes = &bytes[..end.position];
    let fixed = view(central_bytes, at, CENTRAL_LEN)?;
    if dword(fixed, 0)? != CENTRAL {
        return Err(Error::Structure);
    }
    let flags = word(fixed, 8)?;
    let method = method(word(fixed, 10)?, flags)?;
    if word(fixed, 34)? != 0 {
        return Err(Error::Split);
    }
    let compressed_size = classic(dword(fixed, 20)?)?;
    let size = classic(dword(fixed, 24)?)?;
    if size > limits.entry_bytes {
        return Err(Error::EntryLimit);
    }
    let name_at = add(at, CENTRAL_LEN)?;
    let raw_name = view(central_bytes, name_at, length(fixed, 28)?)?;
    let extra_at = add(name_at, raw_name.len())?;
    let extra = view(central_bytes, extra_at, length(fixed, 30)?)?;
    let mut has_zip64 = false;
    extra_fields(extra, |id, _| has_zip64 |= id == 1)?;
    if has_zip64 {
        return Err(Error::Zip64);
    }
    let comment_at = add(extra_at, extra.len())?;
    let comment = view(central_bytes, comment_at, length(fixed, 32)?)?;
    let central = at..add(comment_at, comment.len())?;
    let utf8 = flags & UTF8 != 0;
    names::validate_raw(raw_name)?;
    let display_name = names::decode(raw_name, utf8)?;
    let directory = raw_name.ends_with(b"/");
    let attributes = dword(fixed, 38)?;
    let unix_directory = fixed[5] == 3 && attributes >> 16 & 0o170000 == 0o040000;
    if (!directory && (attributes & 0x10 != 0 || unix_directory)) || (directory && size != 0) {
        return Err(Error::HeaderMismatch);
    }

    let locals = &bytes[..end.start];
    let local_start = add(end.base, classic(dword(fixed, 42)?)?)?;
    let local = view(locals, local_start, LOCAL_LEN)?;
    // Writers can choose different minimum extraction versions; compare the
    // actual features, method and timestamp, not that advisory version field.
    if dword(local, 0)? != LOCAL || local[6..14] != fixed[8..16] {
        return Err(Error::HeaderMismatch);
    }
    let expected = &fixed[16..28];
    let streamed = flags & STREAMED != 0;
    let name_at = add(local_start, LOCAL_LEN)?;
    if view(locals, name_at, length(local, 26)?)? != raw_name {
        return Err(Error::HeaderMismatch);
    }
    let extra_at = add(name_at, raw_name.len())?;
    let extra = view(locals, extra_at, length(local, 28)?)?;
    let local_zip64 = local_zip64(extra, streamed, expected)?;
    for offset in [0, 4, 8] {
        let actual = dword(&local[14..26], offset)?;
        if offset != 0 && actual == u32::MAX {
            if local_zip64 {
                continue;
            }
            return Err(Error::Zip64);
        }
        if !(streamed && actual == 0) && actual != dword(expected, offset)? {
            return Err(Error::HeaderMismatch);
        }
    }
    let data = region(locals, add(extra_at, extra.len())?, compressed_size)?;
    let local_end = if streamed {
        descriptor_end(locals, data.end, expected, local_zip64)?
    } else {
        data.end
    };
    let entry = Entry {
        id: EntryId { index, raw_name },
        display_name,
        utf8,
        size,
        compressed_size,
        method,
        modified: decode_date(word(fixed, 14)?, word(fixed, 12)?),
        directory,
        encrypted: false,
        signature: !directory && names::signature(raw_name),
        ambiguity: None,
    };
    Ok((
        entry,
        Record {
            local: local_start..local_end,
            data,
            central,
            crc: dword(fixed, 16)?,
        },
    ))
}

pub(super) fn parse(bytes: &[u8], limits: Limits) -> Result<Archive<'_>, Error> {
    if bytes.len() > limits.archive_bytes {
        return Err(Error::ArchiveLimit);
    }
    let end = end_record(bytes, limits)?;
    let mut entries = Vec::with_capacity(end.count);
    let mut records = Vec::with_capacity(end.count);
    let mut at = end.start;
    for index in 0..end.count {
        let (entry, record) = parse_record(bytes, &end, at, index, limits)?;
        at = record.central.end;
        entries.push(entry);
        records.push(record);
    }
    if at != end.position {
        return Err(Error::Structure);
    }
    let mut physical: Vec<_> = (0..records.len()).collect();
    physical.sort_unstable_by_key(|&i| records[i].local.start);
    let mut at = 0;
    for &index in &physical {
        let range = &records[index].local;
        if range.start < at {
            return Err(Error::Overlap);
        }
        check_gap(bytes, at..range.start)?;
        at = range.end;
    }
    check_gap(bytes, at..end.start)?;
    let ambiguities = names::ambiguities(
        entries
            .iter()
            .map(|entry| (entry.id.raw_name, entry.display_name.as_ref())),
    );
    for (entry, ambiguity) in entries.iter_mut().zip(ambiguities) {
        entry.ambiguity = ambiguity;
    }
    Ok(Archive {
        bytes,
        limits,
        entries,
        records,
        physical,
        end,
    })
}

pub(crate) struct Budget(usize);

impl Budget {
    pub fn new(limits: Limits) -> Self {
        Self(limits.total_bytes)
    }

    pub(super) fn charge(&mut self, len: usize) -> Result<(), Error> {
        self.0 = self.0.checked_sub(len).ok_or(Error::TotalLimit)?;
        Ok(())
    }
}

/// Decode exactly one stream and feed its verified size/CRC accounting. The
/// caller can compare or collect chunks without allocating on plain validation.
pub(super) fn decode(
    archive: &Archive<'_>,
    index: usize,
    budget: &mut Budget,
    mut visit: impl FnMut(&[u8]),
) -> Result<(), Error> {
    let entry = &archive.entries[index];
    let record = &archive.records[index];
    let bytes = &archive.bytes[record.data.clone()];
    let mut crc = crc32fast::Hasher::new();
    let mut expanded = 0_usize;
    let limit = archive.limits.entry_bytes;
    let mut consume = |chunk: &[u8], budget: &mut Budget, expanded: &mut usize| {
        *expanded = add(*expanded, chunk.len())?;
        if *expanded > limit {
            return Err(Error::EntryLimit);
        }
        budget.charge(chunk.len())?;
        crc.update(chunk);
        visit(chunk);
        Ok(())
    };
    match entry.method {
        Method::Stored => consume(bytes, budget, &mut expanded)?,
        Method::Deflate => {
            let mut decoder = Decompress::new(false);
            let mut input = 0_usize;
            let mut output = [0; 8192];
            loop {
                // Allow at most one byte beyond the stricter limit to distinguish
                // a stream ending exactly at the ceiling from one that exceeds it.
                let allowance = output
                    .len()
                    .min((limit - expanded).min(budget.0).saturating_add(1));
                let status = decoder
                    .decompress(
                        &bytes[input..],
                        &mut output[..allowance],
                        FlushDecompress::None,
                    )
                    .map_err(|_| Error::Compression)?;
                let next = usize::try_from(decoder.total_in()).map_err(|_| Error::Compression)?;
                let total = usize::try_from(decoder.total_out()).map_err(|_| Error::Compression)?;
                let chunk = total
                    .checked_sub(expanded)
                    .and_then(|len| output.get(..len))
                    .ok_or(Error::Compression)?;
                let progressed = next > input || !chunk.is_empty();
                consume(chunk, budget, &mut expanded)?;
                if status == Status::StreamEnd {
                    if next != bytes.len() {
                        return Err(Error::SizeMismatch);
                    }
                    break;
                }
                if !progressed || next > bytes.len() {
                    return Err(Error::Compression);
                }
                input = next;
            }
        }
    }
    if expanded != entry.size {
        return Err(Error::SizeMismatch);
    }
    if crc.finalize() != record.crc {
        return Err(Error::CrcMismatch);
    }
    Ok(())
}
