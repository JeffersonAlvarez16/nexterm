use super::Error;
use std::{borrow::Cow, path::PathBuf};

// PKWARE's default code page when bit 11 is clear. Lookup and rewriting use
// raw identity; decoded names are also checked for ambiguity.
const CP437: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ',
    'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ',
    'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕',
    '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦',
    '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐',
    '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±',
    '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

pub(super) fn validate_raw(name: &[u8]) -> Result<(), Error> {
    let path = name.strip_suffix(b"/").unwrap_or(name);
    if path.split(|&b| b == b'/').any(|part| {
        part.is_empty()
            || part == b"."
            || part == b".."
            || matches!(part, [letter, b':', ..] if letter.is_ascii_alphabetic())
            || part.iter().any(|b| b.is_ascii_control() || *b == b'\\')
    }) {
        return Err(Error::UnsafeName);
    }
    Ok(())
}

pub(super) fn decode(name: &[u8], utf8: bool) -> Result<Cow<'_, str>, Error> {
    if utf8 || name.is_ascii() {
        let text = std::str::from_utf8(name).map_err(|_| Error::UnsafeName)?;
        if text.chars().any(char::is_control) {
            return Err(Error::UnsafeName);
        }
        Ok(Cow::Borrowed(text))
    } else {
        Ok(Cow::Owned(
            name.iter()
                .map(|&b| {
                    if b.is_ascii() {
                        char::from(b)
                    } else {
                        CP437[usize::from(b - 128)]
                    }
                })
                .collect(),
        ))
    }
}

fn portable_parts(name: &str) -> impl Iterator<Item = &str> {
    name.strip_suffix('/').unwrap_or(name).split('/')
}

fn device(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).trim_end_matches(' ');
    ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
        || stem.get(..3).is_some_and(|prefix| {
            (prefix.eq_ignore_ascii_case("COM") || prefix.eq_ignore_ascii_case("LPT"))
                && matches!(
                    &stem[3..],
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
        })
}

fn validate_portable(name: &str) -> Result<(), Error> {
    if portable_parts(name).any(|part| {
        part.ends_with(['.', ' '])
            || part.contains([':', '*', '?', '"', '<', '>', '|'])
            || device(part)
    }) {
        return Err(Error::UnsafeName);
    }
    Ok(())
}

pub(super) fn extraction_path(name: &[u8], utf8: bool) -> Result<PathBuf, Error> {
    validate_raw(name)?;
    let name = decode(name, utf8)?;
    validate_portable(&name)?;
    Ok(portable_parts(&name).collect())
}

pub(super) fn validate_new(name: &str) -> Result<(), Error> {
    if name.len() > usize::from(u16::MAX) || name.ends_with('/') {
        return Err(Error::UnsafeName);
    }
    validate_raw(name.as_bytes())?;
    if name.chars().any(char::is_control) {
        return Err(Error::UnsafeName);
    }
    validate_portable(name)
}

pub(super) fn ambiguities<'a>(
    entries: impl Iterator<Item = (&'a [u8], &'a str)>,
) -> Vec<Option<Error>> {
    let entries: Vec<_> = entries.collect();
    let raw = spelling_ambiguities(entries.iter().map(|&(raw, _)| raw));
    if entries.iter().all(|&(raw, name)| raw == name.as_bytes()) {
        return raw;
    }
    let decoded = spelling_ambiguities(entries.iter().map(|&(_, name)| name.as_bytes()));
    raw.into_iter()
        .zip(decoded)
        .map(|(raw, decoded)| raw.or(decoded))
        .collect()
}

fn spelling_ambiguities<'a>(names: impl Iterator<Item = &'a [u8]>) -> Vec<Option<Error>> {
    let mut sorted: Vec<_> = names.enumerate().collect();
    sorted.sort_unstable_by_key(|&(_, name)| name);
    let mut flags = vec![None; sorted.len()];
    for pair in sorted.windows(2) {
        if pair[0].1 == pair[1].1 {
            flags[pair[0].0] = Some(Error::DuplicateName);
            flags[pair[1].0] = Some(Error::DuplicateName);
        }
    }
    // A file and every entry under its same-named folder are ambiguous. Mark
    // whole intervals in a sweep to avoid walking the subtree per ancestor.
    let mut delta = vec![0_i32; sorted.len() + 1];
    let mut prefix = Vec::new();
    for &(index, name) in &sorted {
        if name.ends_with(b"/") {
            continue;
        }
        prefix.clear();
        prefix.extend_from_slice(name);
        prefix.push(b'/');
        let first = sorted.partition_point(|&(_, name)| name < prefix.as_slice());
        *prefix.last_mut().expect("suffix was just appended") = b'0';
        let last = sorted.partition_point(|&(_, name)| name < prefix.as_slice());
        if first < last {
            flags[index].get_or_insert(Error::NameCollision);
            delta[first] += 1;
            delta[last] -= 1;
        }
    }
    let mut active = 0;
    for ((index, _), change) in sorted.into_iter().zip(delta) {
        active += change;
        if active > 0 {
            flags[index].get_or_insert(Error::NameCollision);
        }
    }
    flags
}

pub(super) fn signature(name: &[u8]) -> bool {
    let Some((parent, file)) = name
        .iter()
        .position(|&b| b == b'/')
        .map(|i| (&name[..i], &name[i + 1..]))
    else {
        return false;
    };
    parent.eq_ignore_ascii_case(b"META-INF")
        && !file.contains(&b'/')
        && (file
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"SIG-"))
            || [b".SF".as_slice(), b".RSA", b".DSA", b".EC"]
                .iter()
                .any(|suffix| {
                    file.get(file.len().saturating_sub(suffix.len())..)
                        .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
                }))
}
