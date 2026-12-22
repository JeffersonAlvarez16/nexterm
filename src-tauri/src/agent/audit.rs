//! Local agent audit trail. Redaction is defense in depth, not a guarantee:
//! arbitrary, unlabeled, split, or obfuscated secrets may be indistinguishable
//! from ordinary text. Do not give agents access to credentials or rely on
//! redaction in place of least-privilege SSH accounts.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::VecDeque,
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

const OUTPUT_EXCERPT_BYTES: usize = 4 * 1024;
const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;
const LOG_FILES: usize = 5;
const MASK: &str = "***";

/// Redact common credential forms in captured commands, paths, or output.
/// AWS secret access keys require a label; unlike access key IDs, the secret
/// by itself has no distinguishing prefix. This is not a shell or JSON parser.
pub fn mask_secrets(input: &str) -> String {
    redact(input, true)
}

fn redact(input: &str, dotenv: bool) -> String {
    let without_keys = mask_private_keys(input);
    mask_tokens(&mask_context(&without_keys, dotenv))
}

#[derive(Clone, Copy)]
struct Redaction {
    start: usize,
    end: usize,
    resume: usize,
}

impl Redaction {
    fn new(start: usize, end: usize) -> Option<Self> {
        (start < end).then_some(Self {
            start,
            end,
            resume: end,
        })
    }

    fn write(self, input: &str, output: &mut String, copied: &mut usize) {
        output.push_str(&input[*copied..self.start]);
        output.push_str(MASK);
        *copied = self.end;
    }
}

fn mask_context(input: &str, dotenv: bool) -> Cow<'_, str> {
    let bytes = input.as_bytes();
    let mut output = String::new();
    let (mut i, mut copied) = (0, 0);
    let (mut line_start, mut mysql, mut quote) = (true, false, None);
    while i < bytes.len() {
        let byte = bytes[i];
        let mut next = i + 1;
        let mut closes_key_quote = false;
        let redaction = if byte == b':' && bytes.get(i..i + 3) == Some(b"://") {
            url_password(bytes, i)
        } else if is_key_byte(byte) && (i == 0 || !is_key_byte(bytes[i - 1])) {
            next = take(bytes, i, is_key_byte);
            let word = &input[i..next];
            if matches!(
                word,
                "mysql"
                    | "mariadb"
                    | "mysqldump"
                    | "mariadb-dump"
                    | "mysqladmin"
                    | "mysqlcheck"
                    | "mysqlimport"
                    | "mysqlshow"
            ) {
                mysql = true;
            }
            let quoted_key = quote.is_some()
                && i > 0
                && Some(bytes[i - 1]) == quote
                && bytes.get(next) == quote.as_ref();
            let parsed = if mysql && word.starts_with("-p") && !word.starts_with("--") {
                value_span(bytes, i + 2, quote, ValueStyle::Word)
            } else {
                let key_end = next + usize::from(quoted_key);
                field_value(
                    bytes,
                    word,
                    key_end,
                    dotenv && line_start,
                    quoted_key,
                    quote,
                )
            };
            closes_key_quote = quoted_key && parsed.is_some();
            parsed
        } else {
            None
        };
        if let Some(redaction) = redaction {
            redaction.write(input, &mut output, &mut copied);
            i = redaction.resume;
            line_start = false;
            if closes_key_quote {
                quote = None;
            }
            continue;
        }
        if byte == b'\n' {
            line_start = true;
        } else if !matches!(byte, b' ' | b'\t' | b'\r') {
            line_start = false;
        }
        if byte == b'\\' && quote != Some(b'\'') && next < bytes.len() {
            // Keep escaped quotes and command separators out of shell state.
            // Skip one *byte*, not one character; pattern anchors are ASCII.
            next += 1;
        } else if matches!(byte, b'\'' | b'"') {
            if quote == Some(byte) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(byte);
            }
        } else if quote.is_none() && matches!(byte, b'\n' | b';' | b'|' | b'&') {
            mysql = false;
        }
        i = next;
    }
    if copied == 0 {
        Cow::Borrowed(input)
    } else {
        output.push_str(&input[copied..]);
        Cow::Owned(output)
    }
}

fn take(bytes: &[u8], mut i: usize, accepts: impl Fn(u8) -> bool) -> usize {
    while bytes.get(i).is_some_and(|&b| accepts(b)) {
        i += 1;
    }
    i
}

fn is_key_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

fn skip_space(bytes: &[u8], i: usize) -> usize {
    take(bytes, i, |b| matches!(b, b' ' | b'\t'))
}

fn field_value(
    bytes: &[u8],
    word: &str,
    key_end: usize,
    dotenv_line: bool,
    quoted_key: bool,
    quote: Option<u8>,
) -> Option<Redaction> {
    let delimiter = skip_space(bytes, key_end);
    let separator = bytes.get(delimiter).copied();
    let quote = if quoted_key { None } else { quote };
    if word.eq_ignore_ascii_case("authorization") && separator == Some(b':') {
        let start = skip_space(bytes, delimiter + 1);
        let value_quote = bytes
            .get(start)
            .copied()
            .filter(|b| matches!(b, b'\'' | b'"'));
        let bearer = start + usize::from(value_quote.is_some());
        let after = bearer + 6;
        if bytes.get(bearer..after)?.eq_ignore_ascii_case(b"bearer") {
            let value = skip_space(bytes, after);
            if value > after {
                let mut found = value_span(bytes, value, value_quote.or(quote), ValueStyle::Word)?;
                if value_quote.is_some() && bytes.get(found.end) == value_quote.as_ref() {
                    found.resume += 1;
                }
                return Some(found);
            }
        }
        return None;
    }
    let key = word.strip_prefix("--").unwrap_or(word);
    let common = [
        "password",
        "passwd",
        "pwd",
        "token",
        "secret",
        "api_key",
        "api-key",
        "apikey",
        "aws_secret_access_key",
        "aws_secret_key",
        "secret_access_key",
        "secretaccesskey",
    ]
    .iter()
    .any(|candidate| key.eq_ignore_ascii_case(candidate));
    let env_key = !key.is_empty()
        && !key.as_bytes()[0].is_ascii_digit()
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    let upper_env = env_key
        && !key.bytes().any(|b| b.is_ascii_lowercase())
        && ["SECRET", "TOKEN", "PASSWORD", "PASS", "KEY", "CREDENTIAL"]
            .iter()
            .any(|part| key.contains(part));
    let env_component = env_key
        && key.split('_').any(|part| {
            [
                "secret",
                "token",
                "password",
                "passwd",
                "pass",
                "key",
                "credential",
                "credentials",
            ]
            .iter()
            .any(|candidate| part.eq_ignore_ascii_case(candidate))
        });
    if !(common || upper_env || env_component) {
        return None;
    }
    let start = if matches!(separator, Some(b'=' | b':')) {
        skip_space(bytes, delimiter + 1)
    } else if common && word.starts_with("--") && delimiter > key_end {
        delimiter
    } else {
        return None;
    };
    if bytes.get(start..start + 2) == Some(b"--")
        && (separator != Some(b'=') || start > delimiter + 1)
    {
        return None;
    }
    let style = if quoted_key {
        ValueStyle::Json
    } else if dotenv_line
        && env_key
        && !word.starts_with("--")
        && separator == Some(b'=')
        && quote.is_none()
    {
        ValueStyle::DotEnv
    } else {
        ValueStyle::Word
    };
    value_span(bytes, start, quote, style)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ValueStyle {
    Word,
    Json,
    DotEnv,
}

fn value_span(
    bytes: &[u8],
    start: usize,
    enclosing: Option<u8>,
    style: ValueStyle,
) -> Option<Redaction> {
    let first = *bytes.get(start)?;
    if style == ValueStyle::DotEnv && !matches!(first, b'\'' | b'"') {
        if first == b'#' {
            return None;
        }
        let end = take(bytes, start, |b| !matches!(b, b'\r' | b'\n'));
        return Redaction::new(start, end);
    }
    let mut end = start;
    let mut quotes = None;
    let mut initial_quote = matches!(first, b'\'' | b'"');
    while let Some(&b) = bytes.get(end) {
        if quotes.is_none()
            && (enclosing == Some(b)
                || b.is_ascii_whitespace()
                || matches!(b, b'&' | b';' | b'|' | b'<' | b'>')
                || (style == ValueStyle::Json && matches!(b, b',' | b']' | b'}')))
        {
            break;
        }
        if b == b'\\' && quotes != Some(b'\'') {
            end = (end + 2).min(bytes.len());
            continue;
        }
        if quotes == Some(b) {
            quotes = None;
            // Preserve delimiters if the entire value is one quoted segment.
            if initial_quote
                && (style == ValueStyle::Json
                    || bytes.get(end + 1).is_none_or(|&next| {
                        Some(next) == enclosing
                            || next.is_ascii_whitespace()
                            || matches!(next, b'&' | b';' | b'|' | b'<' | b'>')
                    }))
            {
                return Redaction::new(start + 1, end).map(|mut span| {
                    span.resume += 1;
                    span
                });
            }
            initial_quote = false;
        } else if quotes.is_none() && matches!(b, b'\'' | b'"') {
            quotes = Some(b);
        }
        end += 1;
    }
    Redaction::new(start, end)
}

fn mask_private_keys(input: &str) -> Cow<'_, str> {
    const BEGIN: &str = "-----BEGIN ";
    let mut output = String::new();
    let mut copied = 0;
    for (start, _) in input.match_indices(BEGIN) {
        if start < copied {
            continue;
        }
        // PEM labels are short ASCII strings; keep a malformed header from
        // spanning into a later header or scanning arbitrarily long lines.
        let rest = start + BEGIN.len();
        let label_end = take(input.as_bytes(), rest, |b| {
            b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' '
        });
        if !input[label_end..].starts_with("-----") {
            continue;
        }
        let label = &input[rest..label_end];
        if label != "PRIVATE KEY" && !label.ends_with(" PRIVATE KEY") {
            continue;
        }
        let body = label_end + 5;
        let footer = format!("-----END {label}-----");
        let end = input[body..]
            .find(&footer)
            .map_or(input.len(), |offset| body + offset + footer.len());
        if let Some(redaction) = Redaction::new(start, end) {
            redaction.write(input, &mut output, &mut copied);
        }
    }
    if copied == 0 {
        Cow::Borrowed(input)
    } else {
        output.push_str(&input[copied..]);
        Cow::Owned(output)
    }
}

fn url_password(bytes: &[u8], colon: usize) -> Option<Redaction> {
    if colon == 0 || !bytes[colon - 1].is_ascii_alphanumeric() {
        return None;
    }
    let start = colon + 3;
    let end = take(bytes, start, |b| {
        !b.is_ascii_whitespace() && !matches!(b, b'/' | b'?' | b'#' | b'"' | b'\'' | b'<' | b'>')
    });
    let authority = &bytes[start..end];
    let at = authority.iter().rposition(|&b| b == b'@')?;
    let separator = authority[..at].iter().position(|&b| b == b':')?;
    Redaction::new(start + separator + 1, start + at)
}

fn mask_tokens(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::new();
    let (mut i, mut copied) = (0, 0);
    while i < bytes.len() {
        if !is_key_byte(bytes[i]) {
            i += 1;
            continue;
        }
        let end = take(bytes, i, is_key_byte);
        let word = &bytes[i..end];
        let vendor = [
            b"ghp_".as_slice(),
            b"gho_",
            b"github_pat_",
            b"glpat-",
            b"xoxa-",
            b"xoxb-",
            b"xoxp-",
            b"xoxr-",
        ]
        .iter()
        .any(|prefix| word.starts_with(prefix) && word.len() > prefix.len());
        let aws = (word.starts_with(b"AKIA") || word.starts_with(b"ASIA"))
            && word.len() == 20
            && word[4..]
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        let jwt = if word.starts_with(b"eyJ") && bytes.get(end) == Some(&b'.') {
            let payload = take(bytes, end + 1, is_key_byte);
            (payload > end + 1 && bytes.get(payload) == Some(&b'.'))
                .then(|| take(bytes, payload + 1, is_key_byte))
        } else {
            None
        };
        let agent_credential = if word == b"nxa1" && bytes.get(end) == Some(&b'.') {
            let id_end = take(bytes, end + 1, is_key_byte);
            let id = &input[end + 1..id_end];
            (id.len() == 36
                && uuid::Uuid::parse_str(id).is_ok()
                && bytes.get(id_end) == Some(&b'.'))
            .then(|| take(bytes, id_end + 1, is_key_byte))
        } else {
            None
        };
        let redaction = if vendor || aws {
            Redaction::new(i, end)
        } else {
            jwt.or(agent_credential)
                .and_then(|end| Redaction::new(i, end))
        };
        if let Some(redaction) = redaction {
            redaction.write(input, &mut output, &mut copied);
            i = redaction.resume;
        } else {
            i = end;
        }
    }
    output.push_str(&input[copied..]);
    output
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allowed,
    Approved,
    Denied,
    Rejected,
    NeedsApproval,
    Expired,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Approver {
    AutoRule,
    User,
    None,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct AuditResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<uuid::Uuid>,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub stdout_bytes: u64,
    pub stderr_bytes: u64,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
}

pub struct AuditEvent<'a> {
    pub agent_id: &'a str,
    pub agent_name: &'a str,
    pub request_kind: &'a str,
    pub profile_id: Option<&'a str>,
    pub host_label: Option<&'a str>,
    pub command_or_path: Option<&'a str>,
    pub decision: Decision,
    pub approver: Approver,
    pub result: Option<AuditResult>,
    /// Captured text, before taking the audit excerpt. Redaction precedes capping.
    pub output: Option<&'a str>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct AuditRecord {
    pub timestamp: DateTime<Utc>,
    pub agent_id: String,
    pub agent_name: String,
    pub request_kind: String,
    pub profile_id: Option<String>,
    pub host_label: Option<String>,
    pub command_or_path: Option<String>,
    pub decision: Decision,
    pub approver: Approver,
    pub result: Option<AuditResult>,
    pub output_excerpt: Option<String>,
    pub output_excerpt_truncated: bool,
}

/// Share one instance (e.g. `Arc<AuditLog>`) per path in the app. The mutex
/// protects both append/rotation and reads; it is not an inter-process lock.
/// The path must be under the trusted app data directory, with a dedicated
/// owner-only parent. Use a blocking thread for this synchronous disk I/O.
pub struct AuditLog {
    path: PathBuf,
    max_file_bytes: u64,
    lock: Mutex<()>,
}

impl AuditLog {
    pub fn new(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::with_max_file_bytes(path, MAX_FILE_BYTES)
    }

    /// Keep the active file plus four archives. A single oversized event is
    /// kept intact (the next append rotates it out of the active file).
    pub fn with_max_file_bytes(path: impl AsRef<Path>, max_file_bytes: u64) -> io::Result<Self> {
        let path = path.as_ref();
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        let Some(parent) = parent.filter(|_| path.file_name().is_some() && max_file_bytes > 0)
        else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid audit log path or size limit",
            ));
        };
        prepare_parent(parent)?;
        Ok(Self {
            path: path.to_owned(),
            max_file_bytes,
            lock: Mutex::new(()),
        })
    }

    /// Sync the record and its directory before reporting success. An I/O
    /// error after writing may leave an already-visible record; do not retry
    /// blindly if the caller needs exactly-once logging.
    pub fn append(&self, event: AuditEvent<'_>) -> io::Result<()> {
        self.append_with(|| AuditRecord::from(event))
    }

    // Phone audit uses the same writer, but a separate file and a schema
    // incapable of carrying a command, path or output.
    #[cfg(all(desktop, unix))]
    pub(crate) fn append_record(&self, record: impl Serialize) -> io::Result<()> {
        self.append_with(|| record)
    }

    fn append_with<T: Serialize>(&self, record: impl FnOnce() -> T) -> io::Result<()> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| io::Error::other("Audit lock poisoned"))?;
        check_parent(self.path.parent().expect("validated audit path"))?;
        let mut line = serde_json::to_vec(&record())?;
        line.push(b'\n');

        let mut file = open_log_file(&self.path, true)?;
        let bytes = file.metadata()?.len();
        if bytes > 0
            && (bytes.saturating_add(line.len() as u64) > self.max_file_bytes
                || !ends_in_newline(&mut file)?)
        {
            drop(file);
            self.rotate()?;
            file = open_log_file(&self.path, true)?;
        }
        file.write_all(&line)?;
        file.sync_all()?;
        crate::fs_secure::sync_parent_dir(&self.path)
    }

    /// Return newest first in append order, optionally restricted to an agent.
    pub fn read_recent(
        &self,
        limit: usize,
        agent_id: Option<&str>,
    ) -> io::Result<Vec<AuditRecord>> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| io::Error::other("Audit lock poisoned"))?;
        check_parent(self.path.parent().expect("validated audit path"))?;
        let agent_id = agent_id.map(mask_secrets);
        let mut recent = Vec::new();
        for index in 0..LOG_FILES {
            let remaining = limit - recent.len();
            if remaining == 0 {
                break;
            }
            let file = match open_log_file(&self.log_path(index), false) {
                Ok(file) => file,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
            let mut reader = BufReader::new(file);
            let mut rows = VecDeque::new();
            let mut line = Vec::new();
            while reader.read_until(b'\n', &mut line)? != 0 {
                // A crash can leave the last write incomplete. Do not treat it
                // as a record or merge it with a subsequent append.
                if !line.ends_with(b"\n") {
                    break;
                }
                let row: AuditRecord = serde_json::from_slice(&line)?;
                if agent_id.as_ref().is_none_or(|id| id == &row.agent_id) {
                    if rows.len() == remaining {
                        rows.pop_front();
                    }
                    rows.push_back(row);
                }
                line.clear();
            }
            recent.extend(rows.into_iter().rev());
        }
        Ok(recent)
    }

    fn log_path(&self, index: usize) -> PathBuf {
        if index == 0 {
            return self.path.clone();
        }
        let mut name = self
            .path
            .file_name()
            .expect("validated audit path")
            .to_os_string();
        name.push(format!(".{index}"));
        self.path.with_file_name(name)
    }

    fn rotate(&self) -> io::Result<()> {
        let paths = (0..LOG_FILES)
            .map(|index| self.log_path(index))
            .collect::<Vec<_>>();
        let mut present = [false; LOG_FILES];
        for (index, path) in paths.iter().enumerate() {
            match fs::symlink_metadata(path) {
                Ok(meta) => {
                    check_log_file(&meta)?;
                    present[index] = true;
                }
                Err(err) if err.kind() == io::ErrorKind::NotFound => (),
                Err(err) => return Err(err),
            }
        }
        for index in (0..LOG_FILES - 1).rev() {
            if present[index] {
                fs::rename(&paths[index], &paths[index + 1])?;
            }
        }
        crate::fs_secure::sync_parent_dir(&self.path)
    }
}

impl From<AuditEvent<'_>> for AuditRecord {
    fn from(event: AuditEvent<'_>) -> Self {
        let mut output_excerpt = event.output.map(mask_secrets);
        let mut output_excerpt_truncated = false;
        if let Some(output) = output_excerpt.as_mut() {
            output_excerpt_truncated = output.len() > OUTPUT_EXCERPT_BYTES;
            output.truncate(output.floor_char_boundary(OUTPUT_EXCERPT_BYTES));
        }
        Self {
            timestamp: Utc::now(),
            agent_id: mask_secrets(event.agent_id),
            agent_name: mask_secrets(event.agent_name),
            request_kind: mask_secrets(event.request_kind),
            profile_id: event.profile_id.map(mask_secrets),
            host_label: event.host_label.map(mask_secrets),
            // A leading env assignment can prefix a shell command; preserve
            // the remaining command rather than treating it as a dotenv value.
            command_or_path: event
                .command_or_path
                .map(|target| redact(target, event.request_kind != "run_command")),
            decision: event.decision,
            approver: event.approver,
            result: event.result,
            output_excerpt,
            output_excerpt_truncated,
        }
    }
}

fn prepare_parent(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    // Never chmod an existing parent: it may be shared with other app data.
    let mut missing = Vec::new();
    for directory in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match fs::symlink_metadata(directory) {
            Ok(_) => break,
            Err(err) if err.kind() == io::ErrorKind::NotFound => missing.push(directory),
            Err(err) => return Err(err),
        }
    }
    if !missing.is_empty() {
        builder.create(path)?;
        // Persist each new directory entry, not just the immediate parent.
        for directory in missing {
            crate::fs_secure::sync_parent_dir(directory)?;
        }
    }
    check_parent(path)
}

fn check_parent(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || !owner_only(&metadata, 0o700) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unsafe audit log directory",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn owner_only(metadata: &Metadata, mode: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    metadata.mode() & 0o7777 == mode && metadata.uid() == unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn owner_only(_: &Metadata, _: u32) -> bool {
    true
}

fn check_log_file(meta: &Metadata) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Audit log file has multiple links",
            ));
        }
    }
    if !meta.is_file() || !owner_only(meta, 0o600) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unsafe audit log file",
        ));
    }
    Ok(())
}

fn open_log_file(path: &Path, append: bool) -> io::Result<File> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => check_log_file(&metadata)?,
        Err(err) if append && err.kind() == io::ErrorKind::NotFound => (),
        Err(err) => return Err(err),
    }
    let mut options = OpenOptions::new();
    options.read(true).append(append).create(append);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    check_log_file(&file.metadata()?)?;
    Ok(file)
}

fn ends_in_newline(file: &mut File) -> io::Result<bool> {
    file.seek(SeekFrom::End(-1))?;
    let mut byte = [0];
    file.read_exact(&mut byte)?;
    Ok(byte[0] == b'\n')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write, thread};

    #[test]
    fn masks_common_secrets_without_rewriting_normal_text() {
        let cases = [
            ("password=hunter2", "password=***"),
            ("passwd: hunter2", "passwd: ***"),
            ("pwd=hunter2", "pwd=***"),
            ("TOKEN=very-secret", "TOKEN=***"),
            ("secret='two words'", "secret='***'"),
            ("secret=first,second", "secret=***"),
            ("-H 'Authorization: Bearer secret-value'", "-H 'Authorization: Bearer ***'"),
            ("Authorization: bearer abcd+/=", "Authorization: bearer ***"),
            ("authorization: Basic abc", "authorization: Basic abc"),
            (r#"{"Authorization":"Bearer hide-me","ok":true}"#, r#"{"Authorization":"Bearer ***","ok":true}"#),
            (r#"{"password":"top \"secret\"","ok":true}"#, r#"{"password":"***","ok":true}"#),
            (r#"{"pwd": "two words"}"#, r#"{"pwd": "***"}"#),
            (r#"{"api_key":12345,"enabled":true}"#, r#"{"api_key":***,"enabled":true}"#),
            ("query?api_key=hide&sort=asc", "query?api_key=***&sort=asc"),
            ("apikey=hide", "apikey=***"),
            ("--api-key hide --color auto", "--api-key *** --color auto"),
            ("mysql -phunter2 -e 'SHOW TABLES'", "mysql -p*** -e 'SHOW TABLES'"),
            ("sudo /usr/bin/mariadb -p'pass with spaces' database", "sudo /usr/bin/mariadb -p'***' database"),
            ("mysql -p --database demo", "mysql -p --database demo"),
            ("mysql -P3306", "mysql -P3306"),
            ("psql -p5432 --password", "psql -p5432 --password"),
            ("mysql --password 'two words' -e SELECT", "mysql --password '***' -e SELECT"),
            ("mysql --password=hunter2", "mysql --password=***"),
            ("mysql --password --batch", "mysql --password --batch"),
            ("mysql --password $'two words' demo", "mysql --password *** demo"),
            ("mysql --password=\"a\"'b'c demo", "mysql --password=*** demo"),
            ("mysql --password=one\\ two demo", "mysql --password=*** demo"),
            ("mysql -e 'SHOW'; ssh -p2222 host", "mysql -e 'SHOW'; ssh -p2222 host"),
            ("grep -pattern file", "grep -pattern file"),
            ("mkdir -p /tmp/work", "mkdir -p /tmp/work"),
            ("postgresql://alice:p%40ss@db:5432/app", "postgresql://alice:***@db:5432/app"),
            ("sftp://alice:p@server", "sftp://alice:***@server"),
            ("https://user:token=keep-out@example.test/path", "https://user:***@example.test/path"),
            ("https://alice@db:5432/app", "https://alice@db:5432/app"),
            ("https://localhost:8080/hello", "https://localhost:8080/hello"),
            ("id AKIAABCDEFGHIJKLMNOP body", "id *** body"),
            ("ASIA1234567890ABCDEF", "***"),
            ("AKIAshort is not an access key", "AKIAshort is not an access key"),
            ("AWS_SECRET_ACCESS_KEY=abcd/efg+hij=", "AWS_SECRET_ACCESS_KEY=***"),
            ("SecretAccessKey: abcdef/ghi+jkl", "SecretAccessKey: ***"),
            ("ghp_FakeToken123 gho_FakeToken456 github_pat_FakeToken789 glpat-Another123", "*** *** *** ***"),
            ("xoxa-111-abc xoxb-222-def xoxp-333-ghi xoxr-444-jkl", "*** *** *** ***"),
            ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ0ZXN0In0.dummy_signature", "***"),
            ("nxa1.00000000-0000-0000-0000-000000000000.fixture-key", "***"),
            ("v1.2.3 www.example.test", "v1.2.3 www.example.test"),
            ("certificate\n-----BEGIN CERTIFICATE-----\nPUBLIC\n-----END CERTIFICATE-----", "certificate\n-----BEGIN CERTIFICATE-----\nPUBLIC\n-----END CERTIFICATE-----"),
            ("prefix\n-----BEGIN OPENSSH PRIVATE KEY-----\nkey material\n-----END OPENSSH PRIVATE KEY-----\nsuffix", "prefix\n***\nsuffix"),
            ("-----BEGIN ENCRYPTED PRIVATE KEY-----\nhide incomplete material", "***"),
            ("-----BEGIN PRIVATE KEY-----\nkey material\n-----END PRIVATE KEY-----", "***"),
            ("private_key=-----BEGIN RSA PRIVATE KEY-----\nkey material\n-----END RSA PRIVATE KEY-----", "private_key=***"),
            ("hi-----BEGIN EC PRIVATE KEY-----\nkey material\n-----END EC PRIVATE KEY-----", "hi***"),
            ("export FOO_KEY=abc NODE_ENV=development", "export FOO_KEY=*** NODE_ENV=development"),
            ("  APP_CREDENTIAL=secret\nUSER=alice\nAPP_PASS=another", "  APP_CREDENTIAL=***\nUSER=alice\nAPP_PASS=***"),
            ("db_password=über geheim\nAPP_PORT=5432", "db_password=***\nAPP_PORT=5432"),
            ("password=secret with spaces\nAPP_PORT=5432", "password=***\nAPP_PORT=5432"),
            ("# PASSWORD=hide-in-comment\nAPP_PORT=5432", "# PASSWORD=***\nAPP_PORT=5432"),
            ("The password was changed; run passwd", "The password was changed; run passwd"),
            ("password= --verbose", "password= --verbose"),
            ("compass=west monkey=banana hotkey=Ctrl-X", "compass=west monkey=banana hotkey=Ctrl-X"),
            ("clé café — public text", "clé café — public text"),
        ];
        for (input, expected) in cases {
            assert_eq!(mask_secrets(input), expected, "input: {input:?}");
            assert_eq!(mask_secrets(expected), expected, "idempotence: {input:?}");
        }
    }

    fn event(agent_id: &str) -> AuditEvent<'_> {
        AuditEvent {
            agent_id,
            agent_name: "Test agent",
            request_kind: "run_command",
            profile_id: Some("profile-1"),
            host_label: Some("host-1"),
            command_or_path: Some("echo hello"),
            decision: Decision::Allowed,
            approver: Approver::AutoRule,
            result: Some(AuditResult {
                outcome: None,
                request_id: None,
                exit_code: Some(0),
                duration_ms: 12,
                stdout_bytes: 6,
                stderr_bytes: 4,
                stdout_truncated: true,
                stderr_truncated: false,
            }),
            output: Some("hello\nwarn"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn creates_private_directory_and_log() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("audit");
        let path = parent.join("events.jsonl");
        let log = AuditLog::with_max_file_bytes(&path, 1).unwrap();
        log.append(event("agent-a")).unwrap();
        log.append(event("agent-b")).unwrap();
        for name in ["events.jsonl", "events.jsonl.1"] {
            assert_eq!(
                fs::metadata(parent.join(name))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        assert_eq!(
            fs::metadata(parent).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_insecure_paths_without_touching_their_contents() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("audit");
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
        let path = parent.join("events.jsonl");
        assert_eq!(
            AuditLog::new(&path).err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert!(!path.exists());
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        let unrelated = dir.path().join("unrelated");
        fs::write(&unrelated, "unchanged").unwrap();
        symlink(&unrelated, &path).unwrap();
        let log = AuditLog::new(&path).unwrap();
        assert!(log.append(event("agent")).is_err());
        assert!(log.read_recent(1, None).is_err());
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "unchanged");
    }

    #[test]
    fn append_keeps_existing_bytes_and_persists_event_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit/events.jsonl");
        let log = AuditLog::new(&path).unwrap();
        assert!(log.read_recent(2, None).unwrap().is_empty());
        log.append(event("agent-a")).unwrap();
        let initial = fs::read(&path).unwrap();
        let mut denied = event("agent-b");
        denied.request_kind = "read_file";
        denied.command_or_path = Some("/etc/example");
        denied.decision = Decision::Denied;
        denied.approver = Approver::None;
        denied.result = None;
        denied.output = None;
        log.append(denied).unwrap();
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.as_bytes().starts_with(&initial));
        assert!(raw.ends_with('\n'));
        let rows: Vec<serde_json::Value> = raw
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        assert!(DateTime::parse_from_rfc3339(rows[0]["timestamp"].as_str().unwrap()).is_ok());
        assert_eq!(rows[0]["agent_id"], "agent-a");
        assert_eq!(rows[0]["agent_name"], "Test agent");
        assert_eq!(rows[0]["request_kind"], "run_command");
        assert_eq!(rows[0]["profile_id"], "profile-1");
        assert_eq!(rows[0]["host_label"], "host-1");
        assert_eq!(rows[0]["command_or_path"], "echo hello");
        assert_eq!(rows[0]["decision"], "allowed");
        assert_eq!(rows[0]["approver"], "auto-rule");
        assert_eq!(
            rows[0]["result"],
            serde_json::json!({"exit_code": 0, "duration_ms": 12, "stdout_bytes": 6, "stderr_bytes": 4, "stdout_truncated": true, "stderr_truncated": false})
        );
        assert_eq!(rows[0]["output_excerpt"], "hello\nwarn");
        assert_eq!(rows[0]["output_excerpt_truncated"], false);
        assert_eq!(rows[1]["request_kind"], "read_file");
        assert_eq!(rows[1]["command_or_path"], "/etc/example");
        assert_eq!(rows[1]["decision"], "denied");
        assert_eq!(rows[1]["approver"], "none");
        assert!(rows[1]["result"].is_null());
        assert!(rows[1]["output_excerpt"].is_null());
    }

    #[test]
    fn rotates_and_reads_newest_first_with_filter_and_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit/events.jsonl");
        let log = AuditLog::with_max_file_bytes(&path, 1).unwrap();
        for i in 0..8 {
            let mut row = event(if i % 2 == 0 { "even" } else { "odd" });
            let label = format!("host-{i}");
            row.host_label = Some(&label);
            log.append(row).unwrap();
        }
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 5);
        let reopened = AuditLog::new(path).unwrap();
        let labels = |limit, filter| {
            reopened
                .read_recent(limit, filter)
                .unwrap()
                .into_iter()
                .map(|r| r.host_label.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(100, None),
            ["host-7", "host-6", "host-5", "host-4", "host-3"]
        );
        assert_eq!(labels(2, None), ["host-7", "host-6"]);
        assert_eq!(labels(100, Some("even")), ["host-6", "host-4"]);
        assert!(labels(2, Some("other")).is_empty());
        assert!(labels(0, None).is_empty());
    }

    #[test]
    fn masks_all_fields_before_persistence_and_caps_excerpt_on_utf8_boundary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit/events.jsonl");
        let log = AuditLog::with_max_file_bytes(&path, 1).unwrap();
        let output = format!(
            "{}ghp_boundarysecret tail",
            "a".repeat(OUTPUT_EXCERPT_BYTES - 4) + "é "
        );
        let mut row = event("token=agent-id-marker");
        row.agent_name = "passwd=name-marker";
        row.request_kind = "pwd=kind-marker";
        row.profile_id = Some("secret=profile-marker");
        row.host_label = Some("https://user:host-marker@server");
        row.command_or_path = Some("mysql -pcommand-marker -e SELECT");
        row.output = Some(&output);
        log.append(row).unwrap();
        let unicode = "é".repeat(OUTPUT_EXCERPT_BYTES / 2 + 2);
        let multi = format!("x{unicode}");
        let mut next = event("agent-next");
        next.command_or_path = Some("DB_TOKEN=env-marker echo ok");
        next.output = Some(&multi);
        log.append(next).unwrap();
        for entry in fs::read_dir(path.parent().unwrap()).unwrap() {
            let raw = fs::read_to_string(entry.unwrap().path()).unwrap();
            for secret in [
                "agent-id-marker",
                "name-marker",
                "kind-marker",
                "profile-marker",
                "host-marker",
                "command-marker",
                "env-marker",
                "ghp_",
                "boundarysecret",
            ] {
                assert!(!raw.contains(secret), "found raw secret: {secret}");
            }
        }
        let rows = log.read_recent(2, None).unwrap();
        assert_eq!(
            rows[0].output_excerpt.as_ref().unwrap().len(),
            OUTPUT_EXCERPT_BYTES - 1
        );
        assert_eq!(
            rows[1].output_excerpt.as_ref().unwrap().len(),
            OUTPUT_EXCERPT_BYTES
        );
        assert!(rows[1].output_excerpt.as_ref().unwrap().ends_with(" *"));
        assert!(rows.iter().all(|r| r.output_excerpt_truncated));
        assert_eq!(
            rows[1].command_or_path.as_deref(),
            Some("mysql -p*** -e SELECT")
        );
        assert_eq!(
            rows[0].command_or_path.as_deref(),
            Some("DB_TOKEN=*** echo ok")
        );
    }

    #[test]
    fn preserves_complete_events_after_interrupted_append() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("audit/events.jsonl");
        let log = AuditLog::new(&path).unwrap();
        log.append(event("before")).unwrap();
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{\"torn\"")
            .unwrap();
        let records = log.read_recent(10, None).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].agent_id, "before");
        log.append(event("after")).unwrap();
        let records = log.read_recent(10, None).unwrap();
        assert_eq!(
            records.into_iter().map(|r| r.agent_id).collect::<Vec<_>>(),
            ["after", "before"]
        );
    }

    #[test]
    fn shared_log_serializes_concurrent_writes() {
        let dir = tempfile::tempdir().unwrap();
        let log = AuditLog::new(dir.path().join("audit/events.jsonl")).unwrap();
        thread::scope(|scope| {
            for i in 0..12 {
                let log = &log;
                scope.spawn(move || log.append(event(&format!("agent-{i}"))).unwrap());
            }
        });
        let mut ids: Vec<_> = log
            .read_recent(20, None)
            .unwrap()
            .into_iter()
            .map(|r| r.agent_id)
            .collect();
        ids.sort();
        let mut expected: Vec<_> = (0..12).map(|i| format!("agent-{i}")).collect();
        expected.sort();
        assert_eq!(ids, expected);
    }
}
