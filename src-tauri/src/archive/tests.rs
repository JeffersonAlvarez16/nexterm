use super::*;
use chrono::NaiveDate;
use flate2::{write::DeflateEncoder, Compression};
use std::io::{Cursor, Read, Write};
use zip::{CompressionMethod, ZipArchive};

const PREFIX: &[u8] = b"#!/bin/sh\nexit 0\n";
const COMMENT: &[u8] = b"archive comment PK\x05\x06 (not an end record)";
const EXTRA: &[u8] = &[0xfe, 0xca, 2, 0, 3, 4];
const TIME_EXTRA: &[u8] = &[0x55, 0x54, 5, 0, 1, 0, 0, 0, 0];
const ALIGN_EXTRA: &[u8] = &[0x1e, 0xa1, 4, 0, 4, 0, 0, 0, 0, 0];
const ATTR: u32 = 0o100751 << 16;
const DATE: u16 = 0x5021;
const STAMP: u16 = 0x4000;

#[derive(Clone, Copy)]
struct File<'a> {
    name: &'a [u8],
    bytes: &'a [u8],
    method: u16,
    descriptor: Option<bool>,
    wide: bool,
    local_only_extra: &'a [u8],
    utf8: bool,
    extra: &'a [u8],
    comment: &'a [u8],
    gap: &'a [u8],
}

fn file<'a>(name: &'a [u8], bytes: &'a [u8]) -> File<'a> {
    File {
        name,
        bytes,
        method: 0,
        descriptor: None,
        wide: false,
        local_only_extra: &[],
        utf8: true,
        extra: &[],
        comment: &[],
        gap: &[],
    }
}

struct Fixture {
    bytes: Vec<u8>,
    local: Vec<std::ops::Range<usize>>,
    central: Vec<std::ops::Range<usize>>,
    data: Vec<usize>,
    end: usize,
}

fn push16(out: &mut Vec<u8>, value: u16) {
    out.extend(value.to_le_bytes());
}

fn push32(out: &mut Vec<u8>, value: u32) {
    out.extend(value.to_le_bytes());
}

fn get16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn get32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn set16(bytes: &mut [u8], at: usize, value: u16) {
    bytes[at..at + 2].copy_from_slice(&value.to_le_bytes());
}

fn set32(bytes: &mut [u8], at: usize, value: u32) {
    bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn fixture(files: &[File<'_>], prefix: &[u8], relative: bool, reverse: bool) -> Fixture {
    let mut bytes = prefix.to_vec();
    let base = if relative { prefix.len() } else { 0 };
    let mut local = Vec::new();
    let mut data = Vec::new();
    let mut directory = Vec::new();
    for file in files {
        let start = bytes.len();
        let offset = start - base;
        let compressed = if file.method == 8 {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(file.bytes).unwrap();
            encoder.finish().unwrap()
        } else {
            file.bytes.to_vec()
        };
        let flags = (u16::from(file.utf8) << 11) | (u16::from(file.descriptor.is_some()) << 3);
        let mut common = Vec::new();
        for value in [20, flags, file.method, STAMP, DATE] {
            push16(&mut common, value);
        }
        let crc = crc32fast::hash(file.bytes);
        let mut sizes = Vec::new();
        for value in [crc, compressed.len() as u32, file.bytes.len() as u32] {
            push32(&mut sizes, value);
        }
        let mut lengths = Vec::new();
        push16(&mut lengths, file.name.len() as u16);
        push16(&mut lengths, file.extra.len() as u16);
        push32(&mut bytes, 0x0403_4b50);
        bytes.extend(&common);
        if file.descriptor.is_some() {
            bytes.extend([0; 4]);
            let placeholder = if file.wide { u32::MAX } else { 0 };
            push32(&mut bytes, placeholder);
            push32(&mut bytes, placeholder);
        } else {
            bytes.extend(&sizes);
        }
        push16(&mut bytes, file.name.len() as u16);
        push16(
            &mut bytes,
            (file.extra.len() + file.local_only_extra.len()) as u16,
        );
        bytes.extend(file.name);
        bytes.extend(file.extra);
        bytes.extend(file.local_only_extra);
        data.push(bytes.len());
        bytes.extend(&compressed);
        if let Some(signed) = file.descriptor {
            if signed {
                push32(&mut bytes, 0x0807_4b50);
            }
            if file.wide {
                push32(&mut bytes, crc);
                bytes.extend((compressed.len() as u64).to_le_bytes());
                bytes.extend((file.bytes.len() as u64).to_le_bytes());
            } else {
                bytes.extend(&sizes);
            }
        }
        local.push(start..bytes.len());
        bytes.extend(file.gap);

        let mut record = Vec::new();
        push32(&mut record, 0x0201_4b50);
        push16(&mut record, 0x0314);
        record.extend(&common);
        record.extend(&sizes);
        record.extend(&lengths);
        push16(&mut record, file.comment.len() as u16);
        push16(&mut record, 0);
        push16(&mut record, 1);
        push32(&mut record, ATTR);
        push32(&mut record, offset as u32);
        record.extend(file.name);
        record.extend(file.extra);
        record.extend(file.comment);
        directory.push(record);
    }
    if reverse {
        directory.reverse();
    }
    let start = bytes.len();
    let mut central = Vec::new();
    for record in directory {
        let start = bytes.len();
        bytes.extend(record);
        central.push(start..bytes.len());
    }
    let end = bytes.len();
    push32(&mut bytes, 0x0605_4b50);
    for value in [0, 0, files.len() as u16, files.len() as u16] {
        push16(&mut bytes, value);
    }
    push32(&mut bytes, (end - start) as u32);
    push32(&mut bytes, (start - base) as u32);
    push16(&mut bytes, COMMENT.len() as u16);
    bytes.extend(COMMENT);
    Fixture {
        bytes,
        local,
        central,
        data,
        end,
    }
}

fn when() -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2025, 4, 3)
        .unwrap()
        .and_hms_opt(2, 1, 0)
        .unwrap()
}

fn open(bytes: &[u8]) -> Archive<'_> {
    Archive::open(bytes, Limits::default()).unwrap()
}

fn independent(bytes: &[u8]) -> ZipArchive<Cursor<&[u8]>> {
    ZipArchive::new(Cursor::new(bytes)).unwrap()
}

fn contents<R: Read + std::io::Seek>(reader: &mut ZipArchive<R>, index: usize) -> Vec<u8> {
    let mut out = Vec::new();
    reader
        .by_index(index)
        .unwrap()
        .read_to_end(&mut out)
        .unwrap();
    out
}

#[test]
fn round_trip_copies_untouched_records_and_archive_envelope() {
    for relative in [false, true] {
        let legacy_extra = [EXTRA, ALIGN_EXTRA].concat();
        let replaced_extra = [EXTRA, TIME_EXTRA].concat();
        let f = fixture(
            &[
                File {
                    method: 8,
                    descriptor: Some(true),
                    extra: EXTRA,
                    comment: b"manifest comment",
                    gap: &[0, 0, 0, 0],
                    ..file(b"META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\r\n")
                },
                File {
                    descriptor: Some(true),
                    extra: &replaced_extra,
                    comment: b"replacement comment",
                    gap: &[0, 0x23, 0],
                    ..file(b"config", b"old")
                },
                File {
                    method: 8,
                    descriptor: Some(false),
                    extra: &legacy_extra,
                    comment: b"legacy comment",
                    utf8: false,
                    ..file(b"caf\x82", b"untouched deflated data")
                },
            ],
            PREFIX,
            relative,
            false,
        );
        let archive = open(&f.bytes);
        assert_eq!(archive.apply(&[], when()).unwrap(), f.bytes);
        assert_eq!(archive.entries()[2].display_name, "café");
        assert!(!archive.entries()[2].utf8);
        let change = [Change::Replace {
            entry: archive.entries()[1].id,
            data: b"substantially longer replacement",
        }];
        let next = archive.apply(&change, when()).unwrap();
        archive.verify(&next, &change, when()).unwrap();
        let mut reader = independent(&next);
        assert_eq!(&next[..PREFIX.len()], PREFIX);
        assert_eq!(reader.comment(), COMMENT);
        assert_eq!(reader.len(), 3);
        for (index, expected) in [
            (0, b"Manifest-Version: 1.0\r\n".as_slice()),
            (1, b"substantially longer replacement".as_slice()),
            (2, b"untouched deflated data".as_slice()),
        ] {
            assert_eq!(contents(&mut reader, index), expected);
        }
        let entry = reader.by_index(1).unwrap();
        assert_eq!(entry.name(), "config");
        assert_eq!(entry.compression(), CompressionMethod::Stored);
        assert_eq!(entry.unix_mode(), Some(0o100751));
        assert_eq!(entry.comment(), "replacement comment");
        assert_eq!(entry.last_modified().unwrap().year(), 2025);
        let local = entry.header_start() as usize;
        let central = entry.central_header_start() as usize;
        assert_eq!(get16(&next, local + 6) & 8, 0);
        assert_eq!(
            get32(&next, local + 14),
            crc32fast::hash(change_data(&change[0]))
        );
        assert_eq!(
            get32(&next, local + 18),
            change_data(&change[0]).len() as u32
        );
        assert_eq!(
            get32(&next, local + 22),
            change_data(&change[0]).len() as u32
        );
        assert_eq!(get32(&next, central + 38), ATTR);
        assert_eq!(get16(&next, local + 28), EXTRA.len() as u16);
        assert_eq!(&next[local + 36..entry.data_start() as usize], EXTRA);
        assert_eq!(&next[central + 52..central + 52 + EXTRA.len()], EXTRA);
        drop(entry);
        for (index, gap) in [(0, [0, 0, 0, 0].as_slice()), (2, [].as_slice())] {
            let entry = reader.by_index(index).unwrap();
            let old = &f.local[index];
            let offset = entry.header_start() as usize;
            assert_eq!(&next[offset..offset + old.len()], &f.bytes[old.clone()]);
            assert_eq!(
                &next[offset + old.len()..offset + old.len() + gap.len()],
                gap
            );
            let old = &f.central[index];
            let offset = entry.central_header_start() as usize;
            assert_eq!(
                &next[offset..offset + 42],
                &f.bytes[old.start..old.start + 42]
            );
            assert_eq!(
                &next[offset + 46..offset + old.len()],
                &f.bytes[old.start + 46..old.end]
            );
        }
        let entries = open(&next);
        assert_eq!(entries.entries()[1].modified, Some(when()));
        assert_eq!(entries.entries()[2].id.raw_name, b"caf\x82");
        let next_local = reader.by_index(2).unwrap().header_start() as usize;
        assert_eq!(&next[next_local - 3..next_local], &[0, 0x23, 0]);
    }
}

fn change_data<'a>(change: &Change<'a>) -> &'a [u8] {
    match change {
        Change::Replace { data, .. } | Change::Add { data, .. } => data,
        _ => panic!("test change has no data"),
    }
}

#[test]
fn batch_keeps_both_orders_and_adds_at_end_with_jar_methods() {
    let original = fixture(
        &[
            file(b"first", b"physical first"),
            file(b"tree/", b""),
            file(b"tree/a", b"child"),
            File {
                method: 8,
                ..file(b"last", b"old")
            },
            file(b"tree-sibling", b"keep"),
        ],
        PREFIX,
        true,
        true,
    );
    let archive = open(&original.bytes);
    let next = archive
        .apply(
            &[
                Change::DeleteFolder(b"tree"),
                Change::Replace {
                    entry: archive.entries()[1].id,
                    data: b"changed deflate",
                },
                Change::Add {
                    name: "app-é.txt",
                    data: b"deflated",
                },
                Change::Add {
                    name: "BOOT-INF/lib/a.jar",
                    data: b"boot",
                },
                Change::Add {
                    name: "WEB-INF/lib/b.JAR",
                    data: b"web",
                },
            ],
            when(),
        )
        .unwrap();
    let mut reader = independent(&next);
    assert_eq!(
        reader.file_names().collect::<Vec<_>>(),
        [
            "tree-sibling",
            "last",
            "first",
            "app-é.txt",
            "BOOT-INF/lib/a.jar",
            "WEB-INF/lib/b.JAR"
        ]
    );
    assert!(open(&next).entries()[3].utf8);
    assert_eq!(open(&next).entries()[3].id.raw_name, "app-é.txt".as_bytes());
    let offsets: Vec<_> = (0..reader.len())
        .map(|i| reader.by_index(i).unwrap().header_start())
        .collect();
    assert!(
        offsets[2] < offsets[1]
            && offsets[1] < offsets[0]
            && offsets[0] < offsets[3]
            && offsets[3] < offsets[4]
            && offsets[4] < offsets[5]
    );
    for (i, method, value) in [
        (
            1,
            CompressionMethod::Deflated,
            b"changed deflate".as_slice(),
        ),
        (3, CompressionMethod::Deflated, b"deflated".as_slice()),
        (4, CompressionMethod::Stored, b"boot".as_slice()),
        (5, CompressionMethod::Stored, b"web".as_slice()),
    ] {
        assert_eq!(reader.by_index(i).unwrap().compression(), method);
        assert_eq!(
            reader.by_index(i).unwrap().last_modified().unwrap().year(),
            2025
        );
        assert_eq!(contents(&mut reader, i), value);
    }
}

#[test]
fn nested_edits_rebuild_each_level_and_keep_stored_libraries_valid() {
    let inner = fixture(
        &[file(b"config", b"old"), file(b"keep", b"same")],
        &[],
        false,
        false,
    );
    let middle = fixture(
        &[file(b"WEB-INF/lib/inner.jar", &inner.bytes)],
        &[],
        false,
        false,
    );
    let outer = fixture(
        &[
            file(b"sibling", b"same sibling"),
            File {
                descriptor: Some(false),
                ..file(b"BOOT-INF/lib/middle.jar", &middle.bytes)
            },
        ],
        PREFIX,
        true,
        false,
    );
    let archive = open(&outer.bytes);
    let middle = open(&middle.bytes);
    let inner = open(&inner.bytes);
    let chain = [archive.entries()[1].id, middle.entries()[0].id];
    assert_eq!(
        archive.read_nested(&chain).unwrap(),
        middle.read(chain[1]).unwrap()
    );
    assert_eq!(
        archive.apply_nested(&chain, &[], when()).unwrap(),
        outer.bytes
    );
    let updated = archive
        .apply_nested(
            &chain,
            &[Change::Replace {
                entry: inner.entries()[0].id,
                data: b"new config",
            }],
            when(),
        )
        .unwrap();
    let mut reader = independent(&updated);
    assert_eq!(contents(&mut reader, 0), b"same sibling");
    let middle = stored_library(&updated, 1);
    let inner = stored_library(&middle, 0);
    let mut reader = independent(&inner);
    assert_eq!(contents(&mut reader, 0), b"new config");
    assert_eq!(contents(&mut reader, 1), b"same");
    let limited = Archive::open(
        &outer.bytes,
        Limits {
            nesting: 1,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(limited.read_nested(&chain), Err(Error::DepthLimit));
    assert_eq!(
        limited.apply_nested(&chain, &[], when()),
        Err(Error::DepthLimit)
    );
    let limited = Archive::open(
        &outer.bytes,
        Limits {
            total_bytes: outer.bytes.len(),
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(limited.read_nested(&chain), Err(Error::TotalLimit));
}

fn stored_library(bytes: &[u8], index: usize) -> Vec<u8> {
    let mut reader = independent(bytes);
    let entry = reader.by_index(index).unwrap();
    let start = entry.header_start() as usize;
    assert_eq!(entry.compression(), CompressionMethod::Stored);
    assert_eq!(get16(bytes, start + 6) & 8, 0);
    drop(entry);
    let expanded = contents(&mut reader, index);
    assert_eq!(get32(bytes, start + 14), crc32fast::hash(&expanded));
    assert_eq!(get32(bytes, start + 18), expanded.len() as u32);
    assert_eq!(get32(bytes, start + 22), expanded.len() as u32);
    expanded
}

#[test]
fn checks_raw_identity_creation_extraction_and_folder_boundaries() {
    let f = fixture(
        &[
            file(b"a", b"same"),
            file(b"dir/child", b"same"),
            file(b"dir/", b""),
        ],
        &[],
        false,
        false,
    );
    let archive = open(&f.bytes);
    for name in [
        "", "..", "x/../a", "x//a", "/a", "x/", "C:a", "x/Z:/a", "x\\a", "x\0a", "x\u{85}a",
        "x\u{7f}a", "x/./a", "a:b", "con.txt", "dir/x.",
    ] {
        assert_eq!(
            archive.apply(&[Change::Add { name, data: b"" }], when()),
            Err(Error::UnsafeName),
            "{name:?}"
        );
        if name != "x/" {
            assert_eq!(
                safe_relative_path(name.as_bytes(), true),
                Err(Error::UnsafeName),
                "{name:?}"
            );
        }
    }
    assert_eq!(
        safe_relative_path(b"folder/caf\x82", false).unwrap(),
        PathBuf::from("folder").join("café")
    );
    assert_eq!(
        safe_relative_path(b"folder/", true).unwrap(),
        PathBuf::from("folder")
    );
    assert_eq!(
        archive.read(EntryId {
            index: 0,
            raw_name: b"wrong"
        }),
        Err(Error::MissingEntry)
    );
    assert_eq!(
        archive.read(EntryId {
            index: 1,
            raw_name: b"a"
        }),
        Err(Error::MissingEntry)
    );
    assert_eq!(
        archive.read(archive.entries()[2].id),
        Err(Error::IsDirectory)
    );
    for (name, error) in [
        ("a", Error::DuplicateName),
        ("dir", Error::NameCollision),
        ("a/b", Error::NameCollision),
        ("dir/child/a", Error::NameCollision),
    ] {
        assert_eq!(
            archive.apply(&[Change::Add { name, data: b"" }], when()),
            Err(error)
        );
    }
    assert_eq!(
        archive.apply(&[Change::DeleteFolder(b"missing/")], when()),
        Err(Error::MissingEntry)
    );
    let next = archive
        .apply(
            &[
                Change::DeleteFolder(b"dir/"),
                Change::Delete(archive.entries()[0].id),
            ],
            when(),
        )
        .unwrap();
    assert!(independent(&next).is_empty());
    assert!(open(&next).entries().is_empty());
    assert_eq!(archive.read(archive.entries()[0].id).unwrap(), b"same");
    let limited = Archive::open(
        &f.bytes,
        Limits {
            text_bytes: 3,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(
        limited.read_for_text(archive.entries()[0].id),
        Err(Error::TextLimit)
    );
    assert_eq!(limited.read(archive.entries()[0].id).unwrap(), b"same");
}

#[test]
fn decoded_duplicate_names_are_ambiguous_across_zip_encodings() {
    use super::editor::{Document, Encoding};

    let legacy = File {
        utf8: false,
        ..file(b"caf\x82.txt", b"first")
    };
    let original = fixture(
        &[
            legacy,
            file("café.txt".as_bytes(), b"second"),
            file(b"other.txt", b"unrelated"),
        ],
        &[],
        false,
        false,
    );
    let archive = open(&original.bytes);
    let mut doc = Document::open(
        uuid::Uuid::nil(),
        "a.jar".into(),
        "/tmp/a.jar".into(),
        original.bytes.clone(),
    )
    .unwrap();
    let view = doc.view().unwrap();
    for (entry, visible) in archive.entries()[..2].iter().zip(&view.level.entries) {
        assert_eq!(entry.display_name, "café.txt");
        assert_eq!(entry.ambiguity, Some(Error::DuplicateName));
        assert_eq!(visible.name, "café.txt");
        assert!(visible.ambiguous);
        assert_eq!(
            doc.read_text(&[], &visible.id, Encoding::Utf8)
                .unwrap_err()
                .code,
            "duplicate_name"
        );
        assert_eq!(
            doc.write_text(&[], &visible.id, "changed", Encoding::Utf8)
                .unwrap_err()
                .code,
            "duplicate_name"
        );
        assert_eq!(
            archive.apply(&[Change::Delete(entry.id)], when()),
            Err(Error::DuplicateName)
        );
    }
    assert_eq!(doc.level(&[]).unwrap().revision, view.level.revision);
    assert_eq!(doc.build().unwrap().as_slice(), original.bytes);
    let next = archive
        .apply(
            &[Change::Replace {
                entry: archive.entries()[2].id,
                data: b"changed",
            }],
            when(),
        )
        .unwrap();
    let original_legacy = fixture(&[legacy], &[], false, false);
    assert_eq!(
        open(&original_legacy.bytes).apply(
            &[Change::Add {
                name: "café.txt",
                data: b"new"
            }],
            when(),
        ),
        Err(Error::DuplicateName),
    );
    for index in [0, 1] {
        assert_eq!(&original.bytes[original.local[index].clone()], {
            let parsed = open(&next);
            &next[parsed.records[index].local.clone()]
        });
    }
}

#[test]
fn mixed_line_endings_preserve_the_edited_text_including_empty_lines() {
    use super::editor::{Document, Encoding};

    fn check(original: &str, edited: &str) -> String {
        let original_bytes = fixture(
            &[file(b"config.txt", original.as_bytes())],
            &[],
            false,
            false,
        )
        .bytes;
        let mut doc = Document::open(
            uuid::Uuid::nil(),
            "a.jar".into(),
            "/tmp/a.jar".into(),
            original_bytes,
        )
        .unwrap();
        let view = doc.view().unwrap();
        let before_id = &view.level.entries[0].id;
        let level = doc
            .write_text(&[], before_id, edited, Encoding::Utf8)
            .unwrap();
        assert_ne!(&level.entries[0].id, before_id);
        assert_eq!(level.edited_entry_id.as_ref(), Some(&level.entries[0].id));
        let written = doc.build().unwrap();
        let result = String::from_utf8(contents(&mut independent(&written), 0)).unwrap();
        let normalized = result.replace("\r\n", "\n").replace('\r', "\n");
        assert_eq!(
            normalized, edited,
            "original {original:?}, rebuilt {result:?}"
        );
        result
    }

    assert_eq!(
        check("a\rb\nc\nd\n", "a\n\nc\nd\n").as_bytes(),
        b"a\r\r\nc\nd\n"
    );
    assert_eq!(check("a\rb\nc\nd", "a\n\nC\nd").as_bytes(), b"a\r\r\nC\nd");
    // Preserve the untouched empty line's LF over the edited line's bare CR.
    assert_eq!(
        check("lead\rold\nremoved\n\nend\n", "lead\nchanged\n\nend\n").as_bytes(),
        b"lead\rchanged\r\n\nend\n"
    );
    let mut seed = 0x5eed_1293_u32;
    let mut pick = |n| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 16) as usize % n
    };
    let lines = ["", "a", "bé", "c", "d"];
    let endings = ["\n", "\r", "\r\n"];
    for _ in 0..256 {
        let source: Vec<_> = (0..1 + pick(16))
            .map(|_| lines[pick(lines.len())])
            .collect();
        let mut original = String::new();
        for (i, line) in source.iter().enumerate() {
            original.push_str(line);
            if i + 1 < source.len() {
                original.push_str(endings[pick(endings.len())]);
            }
        }
        let normalized = original.replace("\r\n", "\n").replace('\r', "\n");
        let mut edited: Vec<_> = normalized.split('\n').collect();
        for _ in 0..1 + pick(6) {
            match pick(3) {
                0 => edited.insert(pick(edited.len() + 1), lines[pick(lines.len())]),
                1 if !edited.is_empty() => {
                    edited.remove(pick(edited.len()));
                }
                _ if !edited.is_empty() => {
                    let index = pick(edited.len());
                    edited[index] = lines[pick(lines.len())];
                }
                _ => {}
            }
        }
        let edited = edited.join("\n");
        let prefix = format!(
            "prefix-a{}prefix-b{}prefix-c\n",
            endings[pick(endings.len())],
            endings[pick(endings.len())]
        );
        let suffix = format!(
            "suffix-a{}suffix-b{}",
            endings[pick(endings.len())],
            endings[pick(endings.len())]
        );
        let source = format!("{prefix}{original}\r\n{suffix}");
        let normalize = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n");
        let target = format!("{}{edited}\n{}", normalize(&prefix), normalize(&suffix));
        let result = check(&source, &target);
        assert!(
            result.as_bytes().starts_with(prefix.as_bytes()),
            "untouched prefix in {source:?} became {result:?}"
        );
        assert!(
            result.as_bytes().ends_with(suffix.as_bytes()),
            "untouched suffix in {source:?} became {result:?}"
        );
    }
}

#[test]
fn signatures_are_direct_meta_inf_files_case_insensitively() {
    let f = fixture(
        &[
            file(b"meta-inf/a.sF", b""),
            file(b"META-INF/B.Rsa", b""),
            file(b"MEta-INF/C.DSa", b""),
            file(b"META-INF/D.ec", b""),
            file(b"META-INF/sIG-tool", b""),
            file(b"META-INF/sub/no.SF", b""),
            file(b"foo/META-INF/e.SF", b""),
            file(b"META-INF/MANIFEST.MF", b""),
            file(b"META-INF/SIG-DIR/", b""),
        ],
        &[],
        false,
        false,
    );
    let archive = open(&f.bytes);
    assert_eq!(
        archive
            .entries()
            .iter()
            .map(|entry| entry.signature)
            .collect::<Vec<_>>(),
        [true, true, true, true, true, false, false, false, false]
    );
    assert!(archive.entries().iter().all(|entry| !entry.encrypted));
}

#[test]
fn refuses_hostile_structures_and_wrong_payloads() {
    let f = fixture(&[file(b"abc", b"data")], &[], false, false);
    let central = f.central[0].start;
    let rejected = |bytes: &[u8], expected| {
        assert_eq!(
            Archive::open(bytes, Limits::default()).unwrap_err(),
            expected
        );
    };
    for length in 0..f.bytes.len() {
        rejected(&f.bytes[..length], Error::Structure);
    }
    let mut bad = f.bytes.clone();
    bad[f.data[0]] ^= 0xff;
    rejected(&bad, Error::CrcMismatch);
    let mut bad = f.bytes.clone();
    bad[30] = b'X';
    rejected(&bad, Error::HeaderMismatch);
    let mut bad = f.bytes.clone();
    set32(&mut bad, 22, 3);
    set32(&mut bad, central + 24, 3);
    rejected(&bad, Error::SizeMismatch);
    for (pos, value, expected) in [
        (central + 8, 1, Error::Encrypted),
        (central + 10, 99, Error::UnsupportedMethod),
        (central + 34, 1, Error::Split),
        (f.end + 4, 1, Error::Split),
    ] {
        let mut bad = f.bytes.clone();
        set16(&mut bad, pos, value);
        rejected(&bad, expected);
    }
    let mut bad = f.bytes.clone();
    set32(&mut bad, central + 20, u32::MAX);
    rejected(&bad, Error::Zip64);
    let z64 = fixture(
        &[File {
            extra: &[1, 0, 0, 0],
            ..file(b"abc", b"data")
        }],
        &[],
        false,
        false,
    );
    rejected(&z64.bytes, Error::Zip64);
    let mut twice = f.bytes.clone();
    twice.extend(&f.bytes);
    rejected(&twice, Error::MultipleEnds);
    let bad_name = fixture(&[file(b"../evil", b"x")], &[], false, false);
    rejected(&bad_name.bytes, Error::UnsafeName);
    let bad_name = fixture(&[file(b"/absolute", b"x")], &[], false, false);
    rejected(&bad_name.bytes, Error::UnsafeName);
    let mut overlap = fixture(&[file(b"abc", b"x"), file(b"xyz", b"y")], &[], false, false);
    let compressed = overlap.local[1].end - overlap.data[0];
    set32(&mut overlap.bytes, 18, compressed as u32);
    set32(
        &mut overlap.bytes,
        overlap.central[0].start + 20,
        compressed as u32,
    );
    rejected(&overlap.bytes, Error::Overlap);
}

#[test]
fn limits_check_actual_inflate_output_even_when_declared_size_is_small() {
    let mut f = fixture(
        &[File {
            method: 8,
            ..file(b"expand", &[0; 40_000])
        }],
        &[],
        false,
        false,
    );
    set32(&mut f.bytes, 22, 1);
    set32(&mut f.bytes, f.central[0].start + 24, 1);
    for (limits, err) in [
        (
            Limits {
                entry_bytes: 4096,
                ..Limits::default()
            },
            Error::EntryLimit,
        ),
        (
            Limits {
                total_bytes: 4096,
                ..Limits::default()
            },
            Error::TotalLimit,
        ),
        (
            Limits {
                entries: 0,
                ..Limits::default()
            },
            Error::CountLimit,
        ),
        (
            Limits {
                archive_bytes: f.bytes.len() - 1,
                ..Limits::default()
            },
            Error::ArchiveLimit,
        ),
        (Limits::default(), Error::SizeMismatch),
    ] {
        assert_eq!(Archive::open(&f.bytes, limits).unwrap_err(), err);
    }
    set32(&mut f.bytes, 22, 40_000);
    set32(&mut f.bytes, f.central[0].start + 24, 40_000);
    let exact = Archive::open(
        &f.bytes,
        Limits {
            entry_bytes: 40_000,
            total_bytes: 40_000,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(exact.read(exact.entries()[0].id).unwrap(), [0; 40_000]);
    let two = fixture(&[file(b"a", b"ab"), file(b"b", b"cd")], &[], false, false);
    assert!(Archive::open(
        &two.bytes,
        Limits {
            total_bytes: 4,
            ..Limits::default()
        }
    )
    .is_ok());
    assert_eq!(
        Archive::open(
            &two.bytes,
            Limits {
                total_bytes: 3,
                ..Limits::default()
            }
        )
        .unwrap_err(),
        Error::TotalLimit
    );
}

#[test]
fn default_count_limit_allows_the_last_classic_zip_count() {
    let names: Vec<_> = (0..u32::from(u16::MAX))
        .map(|i| format!("item-{i:05}"))
        .collect();
    let files: Vec<_> = names
        .iter()
        .map(|name| file(name.as_bytes(), b""))
        .collect();
    let f = fixture(&files, &[], false, false);
    let archive = open(&f.bytes);
    assert_eq!(archive.entries().len(), usize::from(u16::MAX));
    assert_eq!(
        archive.apply(
            &[Change::Add {
                name: "one-too-many",
                data: b""
            }],
            when()
        ),
        Err(Error::CountLimit)
    );
}

#[test]
fn verification_checks_crc_and_more_than_changed_payloads() {
    let f = fixture(
        &[file(b"a", b"old"), file(b"b", b"keep")],
        PREFIX,
        true,
        false,
    );
    let archive = open(&f.bytes);
    let put = Change::Replace {
        entry: archive.entries()[0].id,
        data: b"new",
    };
    let other = Change::Replace {
        entry: archive.entries()[1].id,
        data: b"also changed",
    };
    let next = archive.apply(&[put], when()).unwrap();
    assert_eq!(archive.verify(&next, &[put], when()), Ok(()));
    let modified_twice = archive.apply(&[put, other], when()).unwrap();
    assert_eq!(
        archive.verify(&modified_twice, &[put], when()),
        Err(Error::Verification)
    );
    assert_eq!(archive.verify(&next, &[], when()), Err(Error::Verification));
    assert_eq!(
        archive.verify(
            &next,
            &[Change::Replace {
                entry: archive.entries()[0].id,
                data: b"bad"
            }],
            when()
        ),
        Err(Error::Verification)
    );
    let mut broken = next.clone();
    let start = independent(&next).by_index(1).unwrap().data_start() as usize;
    broken[start] ^= 1;
    assert_eq!(
        archive.verify(&broken, &[put], when()),
        Err(Error::CrcMismatch)
    );
    let mut changed_attrs = next.clone();
    let central = independent(&next)
        .by_index(1)
        .unwrap()
        .central_header_start() as usize;
    set32(&mut changed_attrs, central + 38, 0o100600 << 16);
    assert!(Archive::open(&changed_attrs, Limits::default()).is_ok());
    assert_eq!(
        archive.verify(&changed_attrs, &[put], when()),
        Err(Error::Verification)
    );
    let mut prefix = next.clone();
    prefix[0] ^= 1;
    assert_eq!(
        archive.verify(&prefix, &[put], when()),
        Err(Error::Verification)
    );
    let mut comment = next;
    *comment.last_mut().unwrap() ^= 1;
    assert_eq!(
        archive.verify(&comment, &[put], when()),
        Err(Error::Verification)
    );
}

#[test]
fn l5_version_needed_can_differ_without_ignoring_flags() {
    let mut f = fixture(&[file(b"config", b"text")], &[], false, false);
    set16(&mut f.bytes, 4, 10);
    let archive = open(&f.bytes);
    assert_eq!(archive.apply(&[], when()).unwrap(), f.bytes);
    set16(&mut f.bytes, 6, 0);
    assert_eq!(
        Archive::open(&f.bytes, Limits::default()).unwrap_err(),
        Error::HeaderMismatch
    );
}

#[test]
fn l5_streamed_local_zip64_is_tolerated_only_with_classic_central_sizes() {
    let extra = [1, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    for signed in [false, true] {
        for wide in [false, true] {
            let f = fixture(
                &[
                    File {
                        method: 8,
                        descriptor: Some(signed),
                        wide,
                        local_only_extra: &extra,
                        ..file(b"streamed", b"data")
                    },
                    file(b"other", b"before"),
                ],
                &[],
                false,
                false,
            );
            let archive = open(&f.bytes);
            assert_eq!(archive.apply(&[], when()).unwrap(), f.bytes);
            let next = archive
                .apply(
                    &[Change::Replace {
                        entry: archive.entries()[1].id,
                        data: b"after",
                    }],
                    when(),
                )
                .unwrap();
            assert_eq!(next[f.local[0].clone()], f.bytes[f.local[0].clone()]);
            assert_eq!(contents(&mut independent(&next), 0), b"data");
            let next = archive
                .apply(
                    &[Change::Replace {
                        entry: archive.entries()[0].id,
                        data: b"updated",
                    }],
                    when(),
                )
                .unwrap();
            assert_eq!(get16(&next, 28), 0);
            assert_eq!(get16(&next, 6) & 8, 0);
            assert_eq!(contents(&mut independent(&next), 0), b"updated");
            let mut wrong = f.bytes;
            wrong[f.local[0].end - if wide { 8 } else { 4 }] ^= 1;
            assert_eq!(
                Archive::open(&wrong, Limits::default()).unwrap_err(),
                Error::HeaderMismatch
            );
        }
    }
}

#[test]
fn l5_redundant_local_zip64_without_descriptor_is_tolerated_when_sizes_agree() {
    // lombok, tomcat-embed and groovy: classic sizes plus a redundant field.
    let extra = [1, 0, 16, 0, 4, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0];
    let build = |extra: &[u8]| {
        fixture(
            &[
                File {
                    local_only_extra: extra,
                    ..file(b"redundant", b"data")
                },
                file(b"other", b"before"),
            ],
            &[],
            false,
            false,
        )
    };
    let f = build(&extra);
    let archive = open(&f.bytes);
    assert_eq!(archive.apply(&[], when()).unwrap(), f.bytes);
    let next = archive
        .apply(
            &[Change::Replace {
                entry: archive.entries()[1].id,
                data: b"after",
            }],
            when(),
        )
        .unwrap();
    assert_eq!(next[f.local[0].clone()], f.bytes[f.local[0].clone()]);
    let next = archive
        .apply(
            &[Change::Replace {
                entry: archive.entries()[0].id,
                data: b"updated",
            }],
            when(),
        )
        .unwrap();
    assert_eq!(get16(&next, 28), 0);
    assert_eq!(contents(&mut independent(&next), 0), b"updated");

    let refused = |at: usize, value: u8, expected| {
        let mut wrong = extra;
        wrong[at] = value;
        assert_eq!(
            Archive::open(&build(&wrong).bytes, Limits::default()).unwrap_err(),
            expected
        );
    };
    for (at, value) in [(4, 5), (12, 5), (4, 0), (12, 0)] {
        refused(at, value, Error::HeaderMismatch);
    }
    refused(8, 1, Error::Zip64);
}

#[test]
fn l5_duplicate_or_colliding_entries_can_be_preserved_but_not_changed() {
    for (entries, error) in [
        (
            [file(b"ambiguous", b"a"), file(b"ambiguous", b"b")],
            Error::DuplicateName,
        ),
        (
            [file(b"ambiguous", b"a"), file(b"ambiguous/sub", b"b")],
            Error::NameCollision,
        ),
    ] {
        let f = fixture(
            &[entries[0], entries[1], file(b"clean", b"before")],
            &[],
            false,
            false,
        );
        let archive = open(&f.bytes);
        assert_eq!(archive.entries().len(), 3);
        for entry in &archive.entries()[..2] {
            assert_eq!(
                archive.apply(&[Change::Delete(entry.id)], when()),
                Err(error)
            );
            assert_eq!(
                archive.apply(
                    &[Change::Replace {
                        entry: entry.id,
                        data: b"other"
                    }],
                    when()
                ),
                Err(error)
            );
        }
        assert_eq!(archive.apply(&[], when()).unwrap(), f.bytes);
        assert_eq!(
            archive.apply(
                &[Change::Add {
                    name: "ambiguous/new",
                    data: b""
                }],
                when()
            ),
            Err(Error::NameCollision)
        );
        let next = archive
            .apply(
                &[Change::Replace {
                    entry: archive.entries()[2].id,
                    data: b"new",
                }],
                when(),
            )
            .unwrap();
        for r in &f.local[..2] {
            assert_eq!(next[r.clone()], f.bytes[r.clone()]);
        }
        assert_eq!(
            open(&next).read(open(&next).entries()[2].id).unwrap(),
            b"new"
        );
    }
}

#[test]
fn deterministic_mutations_never_panic() {
    let f = fixture(
        &[
            File {
                method: 8,
                descriptor: Some(true),
                extra: EXTRA,
                ..file(b"abc", b"deflated data")
            },
            File {
                descriptor: Some(false),
                ..file(b"xyz", b"stored data")
            },
        ],
        PREFIX,
        true,
        false,
    );
    let base = open(&f.bytes);
    for at in 0..f.bytes.len() {
        for mask in [1, 8, 128, 255] {
            let mut bytes = f.bytes.clone();
            bytes[at] ^= mask;
            if let Ok(archive) = Archive::open(&bytes, Limits::default()) {
                for entry in archive.entries().iter().filter(|entry| !entry.directory) {
                    archive.read(entry.id).unwrap();
                }
                assert_eq!(archive.apply(&[], when()).unwrap(), bytes);
            }
            let _ = base.verify(&bytes, &[], when());
        }
    }
}
