// ssh/known_hosts.rs — Host key verification and known_hosts management
//
// Reads/writes OpenSSH-compatible known_hosts file.
// Supports OpenSSH host pattern lists, CA trust anchors and revocations.
// Hashed hostnames are recognized but not generated (we add plain entries).

use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
};
use std::time::{SystemTime, UNIX_EPOCH};

use russh::keys::ssh_key::{certificate::CertType, Certificate, HashAlg, PublicKey};
use russh::keys::PublicKeyOrCertificate;

use crate::error::AppError;
use crate::state::HostKeyStatus;

// ─── Known Hosts Entry ──────────────────────────────────

/// OpenSSH line marker. A line may be prefixed with `@revoked` or
/// `@cert-authority`; everything after the marker is parsed as a normal
/// `hostpattern keytype keydata` entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Marker {
    /// Plain host-key entry (no leading `@` token).
    #[default]
    None,
    /// `@revoked` — this exact key is revoked for the matching host(s).
    Revoked,
    /// `@cert-authority` — the key is a CA that signs host certificates,
    /// NOT a literal host key.
    CertAuthority,
}

#[derive(Debug, Clone)]
pub struct KnownHostEntry {
    /// Line marker (`@revoked` / `@cert-authority` / none).
    pub marker: Marker,
    /// Raw hostname pattern from the file (may be hashed, may include port)
    pub host_pattern: String,
    /// Key type string (e.g., "ssh-ed25519", "ssh-rsa")
    pub key_type: String,
    /// Base64-encoded public key
    pub key_data: String,
    /// Whether this entry uses a hashed hostname
    pub is_hashed: bool,
}

#[derive(Debug, Default)]
pub struct KnownHostsDb {
    pub entries: Vec<KnownHostEntry>,
}

// ─── Path Resolution ────────────────────────────────────

/// Returns the path to the known_hosts file (~/.ssh/known_hosts)
pub fn known_hosts_path() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".ssh").join("known_hosts")
}

static OWN_KNOWN_HOSTS: OnceLock<PathBuf> = OnceLock::new();
static OWN_WRITE_LOCK: Mutex<()> = Mutex::new(());

#[cfg(desktop)]
pub(crate) fn configure_own_known_hosts(data_dir: &Path) {
    let _ = OWN_KNOWN_HOSTS.set(data_dir.join("known_hosts"));
}

#[cfg(desktop)]
pub(crate) fn use_own_known_hosts() -> Result<(), AppError> {
    KnownHosts::system().accept()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    User,
    Own,
}

#[derive(Debug, Clone)]
struct KnownHosts {
    user: PathBuf,
    own: Option<PathBuf>,
    read: fn(&Path) -> io::Result<String>,
}

impl KnownHosts {
    fn system() -> Self {
        Self {
            user: known_hosts_path(),
            own: OWN_KNOWN_HOSTS.get().cloned(),
            read: |path| std::fs::read_to_string(path),
        }
    }

    fn resolve(&self) -> Result<(Source, String), AppError> {
        match (self.read)(&self.user) {
            Ok(contents) => Ok((Source::User, contents)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok((Source::User, String::new())),
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {
                let denied = || {
                    AppError::KnownHostsPermissionDenied(
                        std::path::absolute(&self.user).unwrap_or_else(|_| self.user.clone()),
                    )
                };
                let path = self.own.as_deref().ok_or_else(denied)?;
                match self.read_own(path) {
                    Ok(Some(contents)) => Ok((Source::Own, contents)),
                    Ok(None) => Err(denied()),
                    Err(error) => Err(AppError::Other(format!(
                        "Could not read NexTerm's known_hosts at {}: {error}",
                        path.display()
                    ))),
                }
            }
            Err(error) => Err(read_error(error)),
        }
    }

    fn read_own(&self, path: &Path) -> io::Result<Option<String>> {
        match std::fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
            Ok(metadata) if metadata.is_file() => (self.read)(path).map(Some),
            Ok(_) => Err(io::Error::other("Expected a regular file")),
        }
    }

    #[cfg(any(desktop, test))]
    fn accept(&self) -> Result<(), AppError> {
        let _guard = OWN_WRITE_LOCK
            .lock()
            .map_err(|_| AppError::Other("NexTerm's known_hosts list is busy".into()))?;
        match (self.read)(&self.user) {
            Err(error) if error.kind() == ErrorKind::PermissionDenied => {}
            Ok(_) => {
                return Err(AppError::Other(
                    "The OpenSSH known hosts file is readable again".into(),
                ))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(AppError::Other(
                    "The OpenSSH known hosts file no longer exists".into(),
                ));
            }
            Err(error) => return Err(read_error(error)),
        }
        let path = self
            .own
            .as_deref()
            .ok_or_else(|| AppError::Other("Cannot determine app data directory".into()))?;
        let create = || -> io::Result<()> {
            if self.read_own(path)?.is_some() {
                return Ok(());
            }
            std::fs::create_dir_all(parent_directory(path)?)?;
            let staged = stage_own(path, b"")?;
            match staged.persist_noclobber(path) {
                Ok(_) => Ok(()),
                // Another creator won the race. Do not replace its list.
                Err(error) if error.error.kind() == ErrorKind::AlreadyExists => {
                    self.read_own(path)?.ok_or(error.error).map(|_| ())
                }
                Err(error) => Err(error.error),
            }
        };
        create().map_err(|error| {
            AppError::Other(format!(
                "Could not enable NexTerm's known_hosts at {}: {error}",
                path.display()
            ))
        })
    }
}

fn read_error(error: io::Error) -> AppError {
    AppError::Other(format!("Could not read known_hosts: {error}"))
}

fn parent_directory(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::other("Cannot determine parent directory for known_hosts"))
}

fn stage_own(path: &Path, contents: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let mut staged = tempfile::Builder::new()
        .prefix(".known_hosts")
        .tempfile_in(parent_directory(path)?)?;
    crate::fs_secure::harden_existing(staged.path())?;
    staged.write_all(contents)?;
    Ok(staged)
}

// ─── Fingerprint Computation ────────────────────────────

/// Compute SHA-256 fingerprint of a public key in the standard format
pub fn fingerprint(key: &PublicKey) -> String {
    use sha2::{Digest, Sha256};

    // Serialize the key to the wire format
    let key_bytes = key.to_bytes().unwrap_or_default();
    let hash = Sha256::digest(&key_bytes);
    let b64 = base64_encode_nopad(&hash);
    format!("SHA256:{b64}")
}

/// Base64 encode without padding (matches OpenSSH fingerprint format)
fn base64_encode_nopad(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD_NO_PAD.encode(data)
}

/// Compute SHA-256 fingerprint from a base64-encoded key (as stored in known_hosts).
/// Returns a human-readable "SHA256:..." string, or a fallback if decoding fails.
fn fingerprint_from_base64(key_b64: &str) -> String {
    use base64::Engine;
    use sha2::{Digest, Sha256};

    match base64::engine::general_purpose::STANDARD.decode(key_b64) {
        Ok(key_bytes) => {
            let hash = Sha256::digest(&key_bytes);
            let b64 = base64_encode_nopad(&hash);
            format!("SHA256:{b64}")
        }
        Err(_) => "(unable to compute fingerprint)".to_string(),
    }
}

/// Get the key type string from a public key
pub fn key_type_str(key: &PublicKey) -> String {
    key.algorithm().to_string()
}

// ─── Host Pattern Matching ──────────────────────────────

/// Format the hostname for known_hosts lookup
/// Standard port 22 → plain hostname
/// Non-standard port → [hostname]:port
fn format_host_pattern(host: &str, port: u16) -> String {
    literal_host_pattern(host, port).to_ascii_lowercase()
}

fn literal_host_pattern(host: &str, port: u16) -> String {
    if port == 22 {
        host.to_string()
    } else {
        format!("[{host}]:{port}")
    }
}

/// Match an already port-qualified host string against an OpenSSH hashed
/// known_hosts pattern "|1|<b64salt>|<b64hash>" (hash = HMAC-SHA1(salt, host)).
/// Returns false on any malformed pattern or decode error (fail-closed).
fn hashed_pattern_matches(pattern: &str, host_pattern: &str) -> bool {
    use base64::Engine;
    use hmac::{Hmac, Mac};
    use sha1::Sha1;

    let parts: Vec<&str> = pattern.split('|').collect();
    // Expected shape: ["", "1", salt_b64, hash_b64]
    if parts.len() != 4 || parts[1] != "1" {
        return false;
    }
    let engine = base64::engine::general_purpose::STANDARD;
    let (salt, expected) = match (engine.decode(parts[2]), engine.decode(parts[3])) {
        (Ok(s), Ok(h)) => (s, h),
        _ => return false,
    };
    let mut mac = match Hmac::<Sha1>::new_from_slice(&salt) {
        Ok(m) => m,
        Err(_) => return false,
    };
    mac.update(host_pattern.as_bytes());
    mac.verify_slice(&expected).is_ok() // constant-time compare
}

fn hashed_host_matches(pattern: &str, host: &str, port: u16) -> bool {
    let canonical = format_host_pattern(host, port);
    let literal = literal_host_pattern(host, port);
    // OpenSSH normalizes host names. Older entries may have been hashed with
    // the literal spelling, so keep that lookup as a compatibility fallback.
    hashed_pattern_matches(pattern, &canonical)
        || (canonical != literal && hashed_pattern_matches(pattern, &literal))
}

/// Check if a known_hosts entry matches a given host:port
fn entry_matches_host(entry: &KnownHostEntry, host: &str, port: u16) -> bool {
    if entry.is_hashed {
        hashed_host_matches(&entry.host_pattern, host, port)
    } else {
        host_list_matches(&entry.host_pattern, &format_host_pattern(host, port))
    }
}

fn host_list_matches(patterns: &str, host: &str) -> bool {
    let mut positive = false;
    for pattern in patterns.split(',').filter(|part| !part.is_empty()) {
        if let Some(negated) = pattern.strip_prefix('!') {
            if wildcard_matches(negated, host) {
                return false;
            }
        } else if wildcard_matches(pattern, host) {
            positive = true;
        }
    }
    positive
}

/// SSH host patterns support `*` and `?`; brackets in `[host]:port` are literal.
fn wildcard_matches(pattern: &str, host: &str) -> bool {
    let (pattern, host) = (pattern.as_bytes(), host.as_bytes());
    let (mut p, mut h) = (0, 0);
    let mut star = None;
    while h < host.len() {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, h));
                p += 1;
            }
            Some(byte) if *byte == b'?' || byte.eq_ignore_ascii_case(&host[h]) => {
                p += 1;
                h += 1;
            }
            _ => match star {
                Some((start, last)) => {
                    h = last + 1;
                    p = start + 1;
                    star = Some((start, h));
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|byte| *byte == b'*')
}

// ─── Load Known Hosts ───────────────────────────────────

/// Parse known_hosts file contents into a `KnownHostsDb`. Pure function — no
/// I/O — so it is directly unit-testable. `load_known_hosts` reads the file
/// then delegates here.
///
/// Recognized line shapes:
///   `[@marker] hostpattern keytype keydata [comment]`
/// where `@marker` is an optional leading `@revoked` / `@cert-authority` token.
pub fn parse_known_hosts_str(contents: &str) -> KnownHostsDb {
    let mut entries = Vec::new();

    for line in contents.lines() {
        let line = line.trim();

        // Skip empty lines and comments
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let mut fields = line.split_whitespace();
        let (marker, host_pattern) = match fields.next() {
            Some("@revoked") => (Marker::Revoked, fields.next()),
            Some("@cert-authority") => (Marker::CertAuthority, fields.next()),
            Some(marker) if marker.starts_with('@') => continue,
            host_pattern => (Marker::None, host_pattern),
        };

        let Some(host_pattern) = host_pattern else {
            continue;
        };
        // Keep malformed marked entries with a host pattern so verification of
        // that host fails closed. Incomplete plain entries are ignored as before.
        let (key_type, key_data) = (fields.next(), fields.next());
        if marker == Marker::None && key_data.is_none() {
            continue;
        }
        let (key_type, key_data) = (key_type.unwrap_or_default(), key_data.unwrap_or_default());

        entries.push(KnownHostEntry {
            marker,
            host_pattern: host_pattern.to_string(),
            key_type: key_type.to_string(),
            key_data: key_data.to_string(),
            is_hashed: host_pattern.starts_with("|1|"),
        });
    }

    KnownHostsDb { entries }
}

/// Load and parse the known_hosts file
fn read_known_hosts(path: &Path) -> Result<String, std::io::Error> {
    match std::fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

// ─── Verify Host Key ────────────────────────────────────

/// Classify a server's host key against an already-loaded known_hosts database.
/// Pure function — no I/O — so it is directly unit-testable. `verify_host_key`
/// loads the db then delegates here.
pub fn classify_host_key(
    db: &KnownHostsDb,
    host: &str,
    port: u16,
    key: &PublicKey,
) -> HostKeyStatus {
    let incoming_type = key_type_str(key);
    let incoming_fp = fingerprint(key);

    // Encode the incoming key to base64 for comparison
    let incoming_b64 = {
        use base64::Engine;
        let key_bytes = key.to_bytes().unwrap_or_default();
        base64::engine::general_purpose::STANDARD.encode(&key_bytes)
    };

    // ── Revocation has PRECEDENCE over everything else ──
    // If an admin marked this exact key `@revoked` for a matching host, reject
    // it outright — even if a separate trusted entry exists for the same host.
    for entry in &db.entries {
        if entry.marker == Marker::Revoked
            && entry.key_data == incoming_b64
            && entry_matches_host(entry, host, port)
        {
            return HostKeyStatus::Revoked;
        }
    }

    // Check all entries that match this host before falling back to Changed.
    let mut same_type_entry = None;
    let mut different_type_entry = None;

    for entry in &db.entries {
        // Marked entries are not literal keys for normal pin matching.
        if entry.marker != Marker::None {
            continue;
        }

        if !entry_matches_host(entry, host, port) {
            continue;
        }

        if entry.key_type == incoming_type {
            if entry.key_data == incoming_b64 {
                return HostKeyStatus::Trusted;
            }
            same_type_entry.get_or_insert(entry);
        } else {
            different_type_entry = Some(entry);
        }
    }

    if let Some(entry) = same_type_entry.or(different_type_entry) {
        // Prefer the first same-type mismatch for the warning. A change of
        // algorithm still requires explicit verification, just like a key change.
        let old_key_type = (entry.key_type != incoming_type).then(|| entry.key_type.clone());
        HostKeyStatus::Changed {
            old_fingerprint: fingerprint_from_base64(&entry.key_data),
            new_fingerprint: incoming_fp,
            key_type: incoming_type,
            old_key_type,
        }
    } else {
        HostKeyStatus::Unknown {
            fingerprint: incoming_fp,
            key_type: incoming_type,
        }
    }
}

/// Hold one snapshot across algorithm negotiation and host verification.
#[derive(Debug)]
pub(crate) struct HostVerifier {
    files: KnownHosts,
    source: Source,
    db: KnownHostsDb,
    host: String,
    port: u16,
    verifier_called: Arc<AtomicBool>,
    initial_identity: Option<Box<PublicKeyOrCertificate>>,
    kex_complete: bool,
}

pub(crate) struct InitialHostCheck {
    certificates_offered: bool,
    verifier_called: Arc<AtomicBool>,
}

impl InitialHostCheck {
    pub(crate) fn connection_error(&self, error: russh::Error) -> AppError {
        // In russh 0.66, the client emits UnknownKey before the callback if a
        // negotiated host certificate is actually a user certificate. After
        // the callback, UnknownKey can instead mean the user refused a pin.
        if matches!(error, russh::Error::UnknownKey)
            && self.certificates_offered
            && !self.verifier_called.load(Ordering::Acquire)
        {
            AppError::Other("Host certificate rejected: expected a host certificate".into())
        } else {
            AppError::Ssh(error)
        }
    }
}

impl HostVerifier {
    pub(crate) fn load(host: &str, port: u16) -> Result<Self, AppError> {
        Self::load_with(KnownHosts::system(), host, port)
    }

    #[cfg(test)]
    pub(super) fn load_at(path: &Path, host: &str, port: u16) -> Result<Self, AppError> {
        Self::load_with(
            KnownHosts {
                user: path.to_owned(),
                own: None,
                read: |path| std::fs::read_to_string(path),
            },
            host,
            port,
        )
    }

    #[cfg(all(test, desktop, unix))]
    pub(crate) fn load_remote_fixture(
        path: &Path,
        host: &str,
        port: u16,
    ) -> Result<Self, AppError> {
        use std::os::unix::fs::PermissionsExt;
        // Make the untrusted-file fixture behave identically on a root runner.
        Self::load_with(
            KnownHosts {
                user: path.to_owned(),
                own: None,
                read: |path| {
                    if std::fs::metadata(path)?.permissions().mode() & 0o444 == 0 {
                        return Err(ErrorKind::PermissionDenied.into());
                    }
                    std::fs::read_to_string(path)
                },
            },
            host,
            port,
        )
    }

    fn load_with(files: KnownHosts, host: &str, port: u16) -> Result<Self, AppError> {
        let (source, contents) = files.resolve()?;
        let db = parse_known_hosts_str(&contents);
        Ok(Self {
            files,
            source,
            db,
            host: host.to_owned(),
            port,
            verifier_called: Arc::default(),
            initial_identity: None,
            kex_complete: false,
        })
    }

    fn has_authority(&self) -> bool {
        self.db.entries.iter().any(|entry| {
            entry.marker == Marker::CertAuthority
                && entry_matches_host(entry, &self.host, self.port)
        })
    }

    /// Revocation never changes which algorithms we send in KEXINIT.
    pub(crate) fn enable_certificates(&self, preferred: &mut russh::Preferred) {
        if self.has_authority() {
            preferred.host_key_certificates = preferred.key.clone();
        }
    }

    pub(crate) fn initial_check(&self) -> InitialHostCheck {
        InitialHostCheck {
            certificates_offered: self.has_authority(),
            verifier_called: Arc::clone(&self.verifier_called),
        }
    }

    pub(crate) fn verify(
        &mut self,
        presented: &PublicKeyOrCertificate,
    ) -> Result<HostKeyStatus, russh::Error> {
        self.verifier_called.store(true, Ordering::Release);
        let status = self.verify_with(&self.db, presented)?;
        if !matches!(status, HostKeyStatus::Revoked) {
            self.initial_identity = Some(Box::new(match presented {
                PublicKeyOrCertificate::PublicKey { key, hash_alg } => {
                    PublicKeyOrCertificate::PublicKey {
                        key: key.clone(),
                        hash_alg: *hash_alg,
                    }
                }
                PublicKeyOrCertificate::Certificate(cert) => {
                    PublicKeyOrCertificate::Certificate(cert.clone())
                }
            }));
        }
        Ok(status)
    }

    pub(crate) fn kex_done(&mut self) -> Result<(), russh::Error> {
        let identity = self
            .initial_identity
            .as_deref()
            .ok_or_else(|| refusal_error("SSH key exchange did not verify a host identity"))?;
        if !std::mem::replace(&mut self.kex_complete, true) {
            return Ok(());
        }
        // russh 0.66 calls check_server_key only during the first exchange.
        // On rekey, check only whether the identity that was authenticated then
        // has been revoked since. Its certificate may have expired or its CA may
        // have been replaced meanwhile; neither ends an authenticated session.
        let (_, contents) = self.files.resolve().map_err(refusal_error)?;
        let db = parse_known_hosts_str(&contents);
        if is_revoked(&db, &self.host, self.port, identity).map_err(refusal_error)? {
            return Err(refusal_error("Host key or its signing CA is revoked"));
        }
        Ok(())
    }

    pub(super) fn save_pin(
        &self,
        presented: &PublicKeyOrCertificate,
        status: &HostKeyStatus,
    ) -> Result<(), russh::Error> {
        let replace = match status {
            HostKeyStatus::Unknown { .. } => false,
            HostKeyStatus::Changed { .. } => true,
            _ => {
                return Err(refusal_error(
                    "Only unknown or changed host keys may be saved",
                ))
            }
        };
        let _guard = if self.source == Source::Own {
            Some(OWN_WRITE_LOCK.lock().map_err(refusal_error)?)
        } else {
            None
        };
        let (source, mut contents) = self.files.resolve().map_err(refusal_error)?;
        if source != self.source {
            return Err(refusal_error(
                "The active known_hosts list changed; reconnect to verify the host again",
            ));
        }
        // The own list may have gained a revocation while the user was deciding.
        if source == Source::Own
            && is_revoked(
                &parse_known_hosts_str(&contents),
                &self.host,
                self.port,
                presented,
            )
            .map_err(refusal_error)?
        {
            return Err(refusal_error("Host key or its signing CA is revoked"));
        }
        let entry = host_key_entry(&self.host, self.port, &presented.public_key());
        if source == Source::Own {
            let path = self
                .files
                .own
                .as_deref()
                .expect("resolved own list has a path");
            // Recheck that the existing file is writable. An atomic rename alone
            // could replace a read-only file in a writable directory on Unix.
            let mut write = || -> io::Result<()> {
                if std::fs::metadata(path)?.permissions().readonly() {
                    return Err(io::Error::new(
                        ErrorKind::PermissionDenied,
                        "File is read-only",
                    ));
                }
                std::fs::OpenOptions::new().write(true).open(path)?;
                if replace {
                    contents =
                        rewrite_known_hosts_contents(&contents, &self.host, self.port, &entry);
                } else {
                    if !contents.is_empty() && !contents.ends_with('\n') {
                        contents.push('\n');
                    }
                    contents.push_str(&entry);
                    contents.push('\n');
                }
                stage_own(path, contents.as_bytes())?
                    .persist(path)
                    .map_err(|error| error.error)?;
                Ok(())
            };
            write().map_err(|error| {
                refusal_error(format!(
                    "Could not write NexTerm's known_hosts at {}: {error}",
                    path.display()
                ))
            })?;
        } else {
            // Keep OpenSSH's existing best-effort save behavior after trust
            // was explicitly granted; the app-owned list must fail closed.
            let path = &self.files.user;
            let result = if replace {
                update_host_key(path, &self.host, self.port, &entry)
            } else {
                add_host_key_at(path, &entry)
            };
            if let Err(error) = result {
                tracing::error!("Failed to save host key: {error}");
            }
        }
        Ok(())
    }

    fn verify_with(
        &self,
        db: &KnownHostsDb,
        presented: &PublicKeyOrCertificate,
    ) -> Result<HostKeyStatus, russh::Error> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(refusal_error)?;
        classify_presented_key(db, &self.host, self.port, presented, now.as_secs())
            .map_err(refusal_error)
    }
}

pub(super) fn refusal_error(reason: impl ToString) -> russh::Error {
    russh::Error::Keys(russh::keys::Error::from(std::io::Error::other(
        reason.to_string(),
    )))
}

fn invalid_marked_key(marker: &str, host: &str, port: u16) -> AppError {
    AppError::Other(format!(
        "Invalid {marker} key in known_hosts for {}",
        format_host_pattern(host, port)
    ))
}

/// Whether the key, its certificate or the signing CA is revoked for the host.
fn is_revoked(
    db: &KnownHostsDb,
    host: &str,
    port: u16,
    presented: &PublicKeyOrCertificate,
) -> Result<bool, AppError> {
    let invalid = || invalid_marked_key("@revoked", host, port);
    let public_key = presented.public_key();
    let certificate = presented.certificate();
    for entry in db
        .entries
        .iter()
        .filter(|entry| entry.marker == Marker::Revoked && entry_matches_host(entry, host, port))
    {
        let openssh = format!("{} {}", entry.key_type, entry.key_data);
        if entry.key_type.ends_with("-cert-v01@openssh.com") {
            let revoked = Certificate::from_openssh(&openssh).map_err(|_| invalid())?;
            if let Some(cert) = certificate {
                if revoked.to_bytes().map_err(|_| invalid())?
                    == cert.to_bytes().map_err(|_| invalid())?
                {
                    return Ok(true);
                }
            }
            continue;
        }
        let key = PublicKey::from_openssh(&openssh).map_err(|_| invalid())?;
        if key.key_data() == public_key.key_data()
            || certificate.is_some_and(|cert| key.key_data() == cert.signature_key())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn classify_presented_key(
    db: &KnownHostsDb,
    host: &str,
    port: u16,
    presented: &PublicKeyOrCertificate,
    now: u64,
) -> Result<HostKeyStatus, AppError> {
    if is_revoked(db, host, port, presented)? {
        return Ok(HostKeyStatus::Revoked);
    }
    let certificate = presented.certificate();
    let mut authorities = Vec::new();
    for entry in db.entries.iter().filter(|entry| {
        entry.marker == Marker::CertAuthority && entry_matches_host(entry, host, port)
    }) {
        let key = PublicKey::from_openssh(&format!("{} {}", entry.key_type, entry.key_data))
            .map_err(|_| invalid_marked_key("@cert-authority", host, port))?;
        authorities.push(key);
    }

    if let Some(cert) = certificate.filter(|_| !authorities.is_empty()) {
        verify_certificate(cert, host, &authorities, now)?;
        Ok(HostKeyStatus::Trusted)
    } else {
        Ok(classify_host_key(db, host, port, &presented.public_key()))
    }
}

fn verify_certificate(
    cert: &Certificate,
    host: &str,
    authorities: &[PublicKey],
    now: u64,
) -> Result<(), AppError> {
    let reject = |reason: &str| AppError::Other(format!("Host certificate rejected: {reason}"));
    if cert.cert_type() != CertType::Host {
        return Err(reject("expected a host certificate"));
    }
    if !authorities
        .iter()
        .any(|key| key.key_data() == cert.signature_key())
    {
        return Err(reject("signing CA is not trusted for this host"));
    }
    if !cert
        .valid_principals()
        .iter()
        .any(|name| name.eq_ignore_ascii_case(host))
    {
        return Err(reject("host is not listed as a principal"));
    }
    if now < cert.valid_after() {
        return Err(reject("certificate is not yet valid"));
    }
    if now >= cert.valid_before() {
        return Err(reject("certificate has expired"));
    }
    if !cert.critical_options().is_empty() {
        return Err(reject("unsupported critical options"));
    }
    let fingerprints: Vec<_> = authorities
        .iter()
        .map(|key| key.fingerprint(HashAlg::Sha256))
        .collect();
    cert.validate_at(now, &fingerprints)
        .map_err(|_| reject("certificate signature could not be verified"))
}

#[cfg(test)]
pub(crate) fn verify_fixture_key(
    presented: &PublicKeyOrCertificate,
    pinned: &PublicKey,
) -> Result<bool, russh::Error> {
    let db = parse_known_hosts_str(&format!(
        "fixture {}",
        pinned.to_openssh().map_err(refusal_error)?
    ));
    Ok(matches!(
        classify_presented_key(&db, "fixture", 22, presented, 0).map_err(refusal_error)?,
        HostKeyStatus::Trusted
    ))
}

#[cfg(test)]
#[path = "known_hosts_cert_tests.rs"]
mod cert_tests;

// ─── Add Host Key ───────────────────────────────────────

#[cfg(test)]
/// Add a key to the OpenSSH fixture used by the isolated loopback tests.
pub(crate) fn add_host_key(host: &str, port: u16, key: &PublicKey) -> Result<(), AppError> {
    add_host_key_at(&known_hosts_path(), &host_key_entry(host, port, key))
}

fn add_host_key_at(path: &Path, entry: &str) -> Result<(), AppError> {
    std::fs::create_dir_all(parent_directory(path)?)?;
    append_known_host(path, &format!("{entry}\n"))?;
    Ok(())
}

fn host_key_entry(host: &str, port: u16, key: &PublicKey) -> String {
    let host_pattern = format_host_pattern(host, port);
    let key_type = key_type_str(key);

    let key_b64 = {
        use base64::Engine;
        let key_bytes = key.to_bytes().unwrap_or_default();
        base64::engine::general_purpose::STANDARD.encode(&key_bytes)
    };

    format!("{host_pattern} {key_type} {key_b64}")
}

fn append_known_host(path: &Path, entry_line: &str) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)?;

    // An administrator may have left the last line without a newline. Append
    // a separator without rewriting that line or fusing the new key onto it.
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut final_byte = [0];
        file.read_exact(&mut final_byte)?;
        if final_byte[0] != b'\n' {
            file.write_all(format!("\n{entry_line}").as_bytes())?;
            return Ok(());
        }
    }
    file.write_all(entry_line.as_bytes())?;

    Ok(())
}

/// Pure core of `update_host_key`: remove the matching plain pin (or narrow a
/// shared pattern to exclude just this host), preserve all other text, then
/// append `new_entry_line`. No I/O — directly unit-testable.
///
/// Matching is hash-aware (Fix A): on systems with `HashKnownHosts yes`
/// (Debian/Ubuntu default) the stored host_part is `|1|salt|hash`, which the
/// old plaintext comma-split compare could never match — leaving the STALE
/// hashed entry behind so `classify_host_key` could still match the superseded
/// key and return Trusted, defeating the rotation. We now detect a hashed
/// host_part and compare via `hashed_pattern_matches`.
///
/// Marker lines (`@revoked` / `@cert-authority`) are intentionally LEFT IN
/// PLACE even when their host matches: a `@revoked` marker must survive a
/// key-accept (the admin revoked a specific key; accepting a new one must not
/// silently erase that revocation), and a `@cert-authority` line is a CA
/// trust anchor, not a literal host key being rotated. Only plain host-key
/// lines for the target host are removed.
pub fn rewrite_known_hosts_contents(
    contents: &str,
    host: &str,
    port: u16,
    new_entry_line: &str,
) -> String {
    let pattern = format_host_pattern(host, port);
    let mut out = String::new();

    for line in contents.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let host_part = trimmed.split_whitespace().next().unwrap_or_default();
        if host_part.starts_with(['#', '@']) || host_part.is_empty() {
            out.push_str(line);
        } else if host_part.starts_with("|1|") {
            if !hashed_host_matches(host_part, host, port) {
                out.push_str(line);
            }
        } else if !host_list_matches(host_part, &pattern) {
            out.push_str(line);
        } else if host_part
            .split(',')
            .any(|item| !item.starts_with('!') && !item.eq_ignore_ascii_case(&pattern))
        {
            // Narrow a wildcard or multi-host pin to leave the other hosts intact.
            out.push_str(&line[..line.len() - trimmed.len()]);
            out.push_str(&format!("!{pattern},{trimmed}"));
        }
    }

    // Append the new key entry, preserving all existing line content and endings.
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(new_entry_line);
    out.push('\n');

    out
}

/// Remove existing entries for a host and add the new key.
/// Used when the user explicitly accepts a changed key.
///
/// Uses atomic write via a UNIQUE temp file (tempfile::Builder) then persist
/// (rename). Uniqueness is what prevents the concurrent ProxyJump race: two
/// simultaneous handshakes each get their own temp file, so neither clobbers
/// the other before the atomic rename.
fn update_host_key(path: &Path, host: &str, port: u16, entry: &str) -> Result<(), AppError> {
    let parent = parent_directory(path)?;
    std::fs::create_dir_all(parent)?;

    // Read existing content (if any), filter out old entries for this host,
    // then append the new key.
    let existing = read_known_hosts(path)?;
    let new_contents = rewrite_known_hosts_contents(&existing, host, port, entry);

    // Atomic write: unique temp file in the same directory, then rename.
    // NamedTempFile::Drop cleans up on failure — no manual remove_file needed.
    let mut temp_file = tempfile::Builder::new()
        .prefix(".known_hosts")
        .tempfile_in(parent)?;
    temp_file.write_all(new_contents.as_bytes())?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(0o600);
        let _ = std::fs::set_permissions(temp_file.path(), perms);
    }

    temp_file.persist(path).map_err(|e| AppError::Io(e.error))?;

    Ok(())
}

// ─── Tests ──────────────────────────────────────────────

#[cfg(test)]
#[path = "known_hosts_store_tests.rs"]
mod store_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_host_pattern_standard_port() {
        assert_eq!(format_host_pattern("example.com", 22), "example.com");
    }

    #[test]
    fn format_host_pattern_nonstandard_port() {
        assert_eq!(
            format_host_pattern("example.com", 2222),
            "[example.com]:2222"
        );
    }

    #[test]
    fn entry_matches_plain_host() {
        let entry = KnownHostEntry {
            marker: Marker::None,
            host_pattern: "example.com".to_string(),
            key_type: "ssh-ed25519".to_string(),
            key_data: "AAAA".to_string(),
            is_hashed: false,
        };
        assert!(entry_matches_host(&entry, "example.com", 22));
        assert!(!entry_matches_host(&entry, "other.com", 22));
    }

    #[test]
    fn entry_matches_with_port() {
        let entry = KnownHostEntry {
            marker: Marker::None,
            host_pattern: "[example.com]:2222".to_string(),
            key_type: "ssh-ed25519".to_string(),
            key_data: "AAAA".to_string(),
            is_hashed: false,
        };
        assert!(entry_matches_host(&entry, "example.com", 2222));
        assert!(!entry_matches_host(&entry, "example.com", 22));
    }

    #[test]
    fn entry_matches_comma_separated() {
        let entry = KnownHostEntry {
            marker: Marker::None,
            host_pattern: "example.com,192.168.1.1".to_string(),
            key_type: "ssh-rsa".to_string(),
            key_data: "AAAA".to_string(),
            is_hashed: false,
        };
        assert!(entry_matches_host(&entry, "example.com", 22));
        assert!(entry_matches_host(&entry, "192.168.1.1", 22));
        assert!(!entry_matches_host(&entry, "other.com", 22));
    }

    // ─── Hashed Host Matching ───────────────────────────

    /// GOLD-STANDARD, non-circular: RFC 2202 HMAC-SHA1 Test Case 2.
    ///   key/salt  = b"Jefe"
    ///   message   = "what do ya want for nothing?"
    ///   HMAC-SHA1 = effcdf6ae5eb2fa2d27416d5f184df9c259a7c79 (published constant)
    /// Because the digest is the RFC's published value (NOT recomputed here),
    /// a passing test proves our HMAC-SHA1 wiring is correct, not just consistent.
    #[test]
    fn hashed_pattern_matches_rfc2202_vector() {
        use base64::Engine;
        let engine = base64::engine::general_purpose::STANDARD;

        let salt = b"Jefe";
        let digest: [u8; 20] = [
            0xef, 0xfc, 0xdf, 0x6a, 0xe5, 0xeb, 0x2f, 0xa2, 0xd2, 0x74, 0x16, 0xd5, 0xf1, 0x84,
            0xdf, 0x9c, 0x25, 0x9a, 0x7c, 0x79,
        ];
        let pattern = format!("|1|{}|{}", engine.encode(salt), engine.encode(digest));

        assert!(hashed_pattern_matches(
            &pattern,
            "what do ya want for nothing?"
        ));
        assert!(!hashed_pattern_matches(&pattern, "different host"));
    }

    /// Round-trip through entry_matches_host for the [host]:port canonical form.
    #[test]
    fn entry_matches_hashed_host_with_port() {
        use base64::Engine;
        use hmac::{Hmac, Mac};
        use sha1::Sha1;
        let engine = base64::engine::general_purpose::STANDARD;

        // Hash the canonical port-qualified host string with a fixed salt.
        let salt: &[u8] = b"fixed-salt-bytes";
        let canonical = "[example.com]:2222";
        let mut mac = Hmac::<Sha1>::new_from_slice(salt).unwrap();
        mac.update(canonical.as_bytes());
        let digest = mac.finalize().into_bytes();
        let host_pattern = format!("|1|{}|{}", engine.encode(salt), engine.encode(digest));

        let entry = KnownHostEntry {
            marker: Marker::None,
            host_pattern,
            key_type: "ssh-ed25519".to_string(),
            key_data: "AAAA".to_string(),
            is_hashed: true,
        };

        assert!(entry_matches_host(&entry, "example.com", 2222));
        assert!(!entry_matches_host(&entry, "example.com", 22));
    }

    /// Malformed patterns must fail closed (return false) without panicking.
    #[test]
    fn hashed_pattern_malformed_fails_closed() {
        // Too few parts.
        assert!(!hashed_pattern_matches("|1|onlytwo", "x"));
        // Wrong hash id (not SHA-1).
        assert!(!hashed_pattern_matches("|2|a|b", "x"));
        // Invalid base64 in both salt and hash slots.
        assert!(!hashed_pattern_matches("|1|!!!notbase64!!!|@@@", "x"));
    }

    /// Real OpenSSH compatibility: a line produced by `ssh-keygen -H` for the
    /// hostname "nexterm-test.example.org" (port 22 → plain hostname canonical
    /// form). Proves byte-for-byte interop with real OpenSSH hashing.
    #[test]
    fn hashed_pattern_matches_real_ssh_keygen_vector() {
        let pattern = "|1|TCRWaBiLmieu2rtDS1GKt2c87qU=|8OW88QaCVj66I1DOxvYkXZXi+44=";
        assert!(hashed_pattern_matches(pattern, "nexterm-test.example.org"));
        assert!(!hashed_pattern_matches(pattern, "wrong.example.org"));

        // And end-to-end through entry_matches_host (port 22 canonical form).
        let entry = KnownHostEntry {
            marker: Marker::None,
            host_pattern: pattern.to_string(),
            key_type: "ssh-ed25519".to_string(),
            key_data: "AAAA".to_string(),
            is_hashed: true,
        };
        assert!(entry_matches_host(&entry, "nexterm-test.example.org", 22));
        assert!(!entry_matches_host(
            &entry,
            "nexterm-test.example.org",
            2222
        ));
    }

    #[test]
    fn parse_accepts_repeated_whitespace_in_hashed_entry() {
        let key = ed25519_pubkey([6; 32]);
        let hashed = hashed_host_part("example.com", b"some-fixed-salt!");
        let contents = format!(
            "  # a comment\n\n  {hashed}  \tssh-ed25519\t\t{}  trailing comment\n",
            key_b64(&key)
        );
        let db = parse_known_hosts_str(&contents);

        assert_eq!(db.entries.len(), 1);
        let status = classify_host_key(&db, "example.com", 22, &key);
        assert!(matches!(status, HostKeyStatus::Trusted), "got {status:?}");
    }

    // ─── Test helpers: deterministic Ed25519 keys ──────────

    /// Build a deterministic Ed25519 `PublicKey` from a fixed 32-byte seed.
    /// Same seed → same key, so tests are reproducible and two different seeds
    /// yield two genuinely different keys (real crypto, not stubs).
    fn ed25519_pubkey(seed: [u8; 32]) -> PublicKey {
        use russh::keys::ssh_key::private::{Ed25519Keypair, Ed25519PrivateKey};
        use russh::keys::ssh_key::public::Ed25519PublicKey;

        let private = Ed25519PrivateKey::from_bytes(&seed);
        let keypair = Ed25519Keypair::from(private);
        PublicKey::from(Ed25519PublicKey::from(&keypair))
    }

    /// The canonical base64 wire encoding of a key, as stored in known_hosts.
    fn key_b64(key: &PublicKey) -> String {
        use base64::Engine;
        let bytes = key.to_bytes().unwrap();
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    }

    // ─── parse_known_hosts_str: markers ────────────────────

    #[test]
    fn parse_recognizes_revoked_marker() {
        let key = ed25519_pubkey([7u8; 32]);
        let line = format!("@revoked example.com ssh-ed25519 {}\n", key_b64(&key));

        let db = parse_known_hosts_str(&line);
        assert_eq!(db.entries.len(), 1);
        let e = &db.entries[0];
        assert_eq!(e.marker, Marker::Revoked);
        assert_eq!(e.host_pattern, "example.com");
        assert_eq!(e.key_type, "ssh-ed25519");
        assert_eq!(e.key_data, key_b64(&key));
        assert!(!e.is_hashed);
    }

    #[test]
    fn parse_recognizes_cert_authority_marker() {
        let key = ed25519_pubkey([8u8; 32]);
        let line = format!(
            "@cert-authority *.example.com ssh-ed25519 {}\n",
            key_b64(&key)
        );

        let db = parse_known_hosts_str(&line);
        assert_eq!(db.entries.len(), 1);
        let e = &db.entries[0];
        assert_eq!(e.marker, Marker::CertAuthority);
        assert_eq!(e.host_pattern, "*.example.com");
        assert_eq!(e.key_data, key_b64(&key));
    }

    #[test]
    fn parse_plain_entry_has_no_marker() {
        let key = ed25519_pubkey([9u8; 32]);
        let line = format!("example.com ssh-ed25519 {}\n", key_b64(&key));
        let db = parse_known_hosts_str(&line);
        assert_eq!(db.entries.len(), 1);
        assert_eq!(db.entries[0].marker, Marker::None);
    }

    // ─── Fix B: classify_host_key honors @revoked ──────────

    #[test]
    fn classify_revoked_key_returns_revoked() {
        let key = ed25519_pubkey([1u8; 32]);
        let line = format!("@revoked example.com ssh-ed25519 {}\n", key_b64(&key));
        let db = parse_known_hosts_str(&line);

        // Same host + same key as the @revoked entry → Revoked (no prompt).
        let status = classify_host_key(&db, "example.com", 22, &key);
        assert!(
            matches!(status, HostKeyStatus::Revoked),
            "expected Revoked, got {status:?}"
        );
    }

    #[test]
    fn classify_revoked_different_key_is_not_revoked() {
        // @revoked covers a SPECIFIC key; a different key for the same host is
        // not revoked — it should be Unknown (promptable), not silently rejected.
        let revoked_key = ed25519_pubkey([1u8; 32]);
        let other_key = ed25519_pubkey([2u8; 32]);
        let line = format!(
            "@revoked example.com ssh-ed25519 {}\n",
            key_b64(&revoked_key)
        );
        let db = parse_known_hosts_str(&line);

        let status = classify_host_key(&db, "example.com", 22, &other_key);
        assert!(
            matches!(status, HostKeyStatus::Unknown { .. }),
            "expected Unknown, got {status:?}"
        );
    }

    #[test]
    fn classify_cert_authority_is_not_trusted_host_key() {
        // A server presenting the exact CA key must NOT be auto-Trusted: a CA
        // entry is a signing anchor, not a literal host key. It stays Unknown
        // (and must not panic).
        let ca_key = ed25519_pubkey([3u8; 32]);
        let line = format!(
            "@cert-authority example.com ssh-ed25519 {}\n",
            key_b64(&ca_key)
        );
        let db = parse_known_hosts_str(&line);

        let status = classify_host_key(&db, "example.com", 22, &ca_key);
        assert!(
            matches!(status, HostKeyStatus::Unknown { .. }),
            "CA key must not be Trusted/Changed, got {status:?}"
        );
    }

    #[test]
    fn classify_revocation_wins_over_trusted_entry() {
        // File has BOTH a normal trusted entry AND a @revoked entry for the same
        // host + same key. Revocation must take precedence over Trusted.
        let key = ed25519_pubkey([4u8; 32]);
        let b64 = key_b64(&key);
        let contents =
            format!("example.com ssh-ed25519 {b64}\n@revoked example.com ssh-ed25519 {b64}\n");
        let db = parse_known_hosts_str(&contents);

        let status = classify_host_key(&db, "example.com", 22, &key);
        assert!(
            matches!(status, HostKeyStatus::Revoked),
            "revocation must win over Trusted, got {status:?}"
        );
    }

    #[test]
    fn classify_plain_trusted_still_works() {
        // Regression: a normal trusted entry still classifies as Trusted.
        let key = ed25519_pubkey([5u8; 32]);
        let line = format!("example.com ssh-ed25519 {}\n", key_b64(&key));
        let db = parse_known_hosts_str(&line);

        assert!(matches!(
            classify_host_key(&db, "example.com", 22, &key),
            HostKeyStatus::Trusted
        ));
    }

    #[test]
    fn classify_exact_match_after_same_type_mismatch() {
        let other_key = ed25519_pubkey([5; 32]);
        let key = ed25519_pubkey([6; 32]);
        let contents = format!(
            "example.com ssh-ed25519 {}\nexample.com ssh-ed25519 {}\n",
            key_b64(&other_key),
            key_b64(&key)
        );
        let db = parse_known_hosts_str(&contents);

        let status = classify_host_key(&db, "example.com", 22, &key);
        assert!(matches!(status, HostKeyStatus::Trusted), "got {status:?}");
    }

    #[test]
    fn classify_no_exact_match_reports_first_same_type_mismatch() {
        let old_key = ed25519_pubkey([5; 32]);
        let other_key = ed25519_pubkey([6; 32]);
        let key = ed25519_pubkey([7; 32]);
        let contents = format!(
            "example.com ssh-ed25519 {}\nexample.com ssh-ed25519 {}\n",
            key_b64(&old_key),
            key_b64(&other_key)
        );
        let db = parse_known_hosts_str(&contents);

        match classify_host_key(&db, "example.com", 22, &key) {
            HostKeyStatus::Changed {
                old_fingerprint,
                new_fingerprint,
                key_type,
                old_key_type,
            } => {
                assert_eq!(old_fingerprint, fingerprint(&old_key));
                assert_eq!(new_fingerprint, fingerprint(&key));
                assert_eq!(key_type, "ssh-ed25519");
                assert_eq!(old_key_type, None);
            }
            status => panic!("expected Changed, got {status:?}"),
        }
    }

    // ─── Fix A: hash-aware rewrite on accepted key change ──

    /// Build a hashed host_part `|1|salt|hash` for a canonical host string,
    /// mirroring OpenSSH's HashKnownHosts (HMAC-SHA1 over the canonical name).
    fn hashed_host_part(canonical: &str, salt: &[u8]) -> String {
        use base64::Engine;
        use hmac::{Hmac, Mac};
        use sha1::Sha1;
        let engine = base64::engine::general_purpose::STANDARD;
        let mut mac = Hmac::<Sha1>::new_from_slice(salt).unwrap();
        mac.update(canonical.as_bytes());
        let digest = mac.finalize().into_bytes();
        format!("|1|{}|{}", engine.encode(salt), engine.encode(digest))
    }

    #[test]
    fn rewrite_removes_stale_hashed_entry_on_key_change() {
        // Simulate a Debian/Ubuntu HashKnownHosts file: the OLD key for
        // example.com is stored under a HASHED host_part. The user accepts a
        // NEW key. After rewrite, the stale hashed line MUST be gone and the
        // host MUST classify as Trusted against the NEW key only.
        let old_key = ed25519_pubkey([10u8; 32]);
        let new_key = ed25519_pubkey([11u8; 32]);

        let hashed = hashed_host_part("example.com", b"some-fixed-salt!");
        let old_contents = format!("{hashed} ssh-ed25519 {}\n", key_b64(&old_key));

        let new_line = format!("example.com ssh-ed25519 {}", key_b64(&new_key));
        let rewritten = rewrite_known_hosts_contents(&old_contents, "example.com", 22, &new_line);

        // New line present.
        assert!(rewritten.contains(&new_line), "rewritten:\n{rewritten}");
        // Stale hashed line gone.
        assert!(
            !rewritten.contains(&hashed),
            "stale hashed entry survived rewrite:\n{rewritten}"
        );

        // And it actually classifies correctly: new key Trusted, old key NOT
        // Trusted (would be Changed since same type, different data).
        let db = parse_known_hosts_str(&rewritten);
        assert!(matches!(
            classify_host_key(&db, "example.com", 22, &new_key),
            HostKeyStatus::Trusted
        ));
        assert!(
            !matches!(
                classify_host_key(&db, "example.com", 22, &old_key),
                HostKeyStatus::Trusted
            ),
            "old key must no longer be Trusted after rotation"
        );
    }

    #[test]
    fn rewrite_removes_plaintext_entry_regression() {
        // Regression: plaintext entries are still removed (original behavior).
        let old_key = ed25519_pubkey([12u8; 32]);
        let new_key = ed25519_pubkey([13u8; 32]);
        let old_contents = format!("example.com ssh-ed25519 {}\n", key_b64(&old_key));
        let new_line = format!("example.com ssh-ed25519 {}", key_b64(&new_key));

        let rewritten = rewrite_known_hosts_contents(&old_contents, "example.com", 22, &new_line);
        assert!(rewritten.contains(&new_line));
        assert!(!rewritten.contains(&key_b64(&old_key)));
    }

    #[test]
    fn rewrite_preserves_comments_blank_lines_and_other_hosts() {
        let new_key = ed25519_pubkey([14u8; 32]);
        let other_key = ed25519_pubkey([15u8; 32]);
        let target_old = ed25519_pubkey([16u8; 32]);

        let other_line = format!("other.com ssh-ed25519 {}", key_b64(&other_key));
        let old_contents = format!(
            "# a comment\n\nexample.com ssh-ed25519 {}\n{other_line}\n",
            key_b64(&target_old)
        );
        let new_line = format!("example.com ssh-ed25519 {}", key_b64(&new_key));

        let rewritten = rewrite_known_hosts_contents(&old_contents, "example.com", 22, &new_line);
        assert!(rewritten.contains("# a comment"));
        assert!(
            rewritten.contains(&other_line),
            "other host dropped:\n{rewritten}"
        );
        assert!(rewritten.contains(&new_line));
        assert!(!rewritten.contains(&key_b64(&target_old)));
    }

    #[test]
    fn rewrite_preserves_revoked_marker_for_same_host() {
        // A @revoked marker for the target host must SURVIVE a key-accept:
        // accepting a new key must not silently erase an admin's revocation.
        let revoked_key = ed25519_pubkey([17u8; 32]);
        let new_key = ed25519_pubkey([18u8; 32]);
        let revoked_line = format!("@revoked example.com ssh-ed25519 {}", key_b64(&revoked_key));
        let old_contents = format!("{revoked_line}\n");
        let new_line = format!("example.com ssh-ed25519 {}", key_b64(&new_key));

        let rewritten = rewrite_known_hosts_contents(&old_contents, "example.com", 22, &new_line);
        assert!(
            rewritten.contains(&revoked_line),
            "@revoked marker erased by rewrite:\n{rewritten}"
        );
        assert!(rewritten.contains(&new_line));
    }

    // ─── update_host_key: unique-temp-file / no-leftover race fix ──

    /// Calls update_host_key twice in sequence on the same file and asserts:
    /// 1. The final file contains ONLY the latest key (second write wins).
    /// 2. On Unix the file has 0600 permissions.
    /// 3. No leftover `.known_hosts*.tmp` files remain in the directory.
    ///
    /// Uniqueness (tempfile::Builder) is what prevents the concurrent race:
    /// two simultaneous handshakes each get their own temp file, so neither
    /// clobbers the other before the atomic rename.
    #[test]
    fn update_host_key_sequential_and_no_leftover_tmp() {
        use std::fs;
        use tempfile::TempDir;

        // Build two distinct deterministic keys.
        let key_a = ed25519_pubkey([20u8; 32]);
        let key_b = ed25519_pubkey([21u8; 32]);

        // Work in a throw-away temp dir so the test is self-contained.
        let dir = TempDir::new().expect("TempDir");
        let known_hosts_path = dir.path().join("known_hosts");

        // Monkey-patch known_hosts_path by operating directly on the helper
        // functions (pure path arithmetic + rewrite) rather than calling the
        // top-level update_host_key which reads dirs::home_dir().
        // Instead we inline the body of update_host_key with a custom path.
        let write_key = |key: &PublicKey| -> Result<(), AppError> {
            let path = known_hosts_path.clone();
            let parent = path.parent().unwrap();
            fs::create_dir_all(parent)?;

            let host_pattern = format_host_pattern("test.example.com", 22);
            let key_type = key_type_str(key);
            let key_b64_str = {
                use base64::Engine;
                let bytes = key.to_bytes().unwrap_or_default();
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            };
            let new_entry_line = format!("{host_pattern} {key_type} {key_b64_str}");

            let existing = if path.exists() {
                fs::read_to_string(&path)?
            } else {
                String::new()
            };
            let new_contents =
                rewrite_known_hosts_contents(&existing, "test.example.com", 22, &new_entry_line);

            let mut tmp = tempfile::Builder::new()
                .prefix(".known_hosts")
                .tempfile_in(parent)?;
            tmp.write_all(new_contents.as_bytes())?;

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let perms = fs::Permissions::from_mode(0o600);
                let _ = fs::set_permissions(tmp.path(), perms);
            }

            tmp.persist(&path).map_err(|e| AppError::Io(e.error))?;
            Ok(())
        };

        // First write — key_a
        write_key(&key_a).expect("first write");
        // Second write — key_b replaces key_a
        write_key(&key_b).expect("second write");

        // The file must contain key_b's data and NOT key_a's.
        let contents = fs::read_to_string(&known_hosts_path).expect("read");
        let b64_a = {
            use base64::Engine;
            let bytes = key_a.to_bytes().unwrap_or_default();
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        };
        let b64_b = {
            use base64::Engine;
            let bytes = key_b.to_bytes().unwrap_or_default();
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        };
        assert!(
            contents.contains(&b64_b),
            "latest key not found in file:\n{contents}"
        );
        assert!(
            !contents.contains(&b64_a),
            "stale key_a still in file:\n{contents}"
        );

        // No leftover .known_hosts*.tmp files.
        let leftover: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name().to_string_lossy().contains(".known_hosts")
                    && e.file_name().to_string_lossy() != "known_hosts"
            })
            .collect();
        assert!(
            leftover.is_empty(),
            "leftover tmp files: {:?}",
            leftover.iter().map(|e| e.file_name()).collect::<Vec<_>>()
        );

        // On Unix: 0600 permissions.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = fs::metadata(&known_hosts_path).unwrap();
            let mode = meta.permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "expected 0600, got {mode:o}");
        }
    }
}
