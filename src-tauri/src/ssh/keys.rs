// ssh/keys.rs — Private key loading and management
//
// Supports OpenSSH, PEM, PKCS#8 formats for RSA, Ed25519, ECDSA.
// Handles encrypted keys with passphrase decryption.
// Uses the `ssh-key` crate for key parsing.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::str::Lines;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use russh::keys::ssh_key::sec1::pkcs8::{pkcs5::pbes2, EncryptedPrivateKeyInfo};
use russh::keys::{PrivateKey, PublicKey};
use zeroize::Zeroizing;

use crate::error::AppError;

// ─── Key Loading ────────────────────────────────────────

/// Load a private key from a file, optionally decrypting with a passphrase.
///
/// Supports:
/// - OpenSSH format (default output of ssh-keygen)
/// - PEM format (legacy RSA keys)
/// - PKCS#8 format
///
/// Key types: RSA, Ed25519, ECDSA
pub fn load_private_key(path: &Path, passphrase: Option<&str>) -> Result<PrivateKey, AppError> {
    let key_data = read_key_file(path)?;
    decode_private_key(&key_data, passphrase, &path.display().to_string())
}

fn read_key_file(path: &Path) -> Result<Zeroizing<String>, AppError> {
    std::fs::read_to_string(path)
        .map(Zeroizing::new)
        .map_err(|e| {
            AppError::KeyError(if e.kind() == ErrorKind::NotFound {
                format!("Key file not found: {}", path.display())
            } else {
                format!("Failed to read key file {}: {e}", path.display())
            })
        })
}

/// Load a private key that may need a passphrase the caller does not have yet.
///
/// Returns `Ok(None)` ONLY when the file really is an encrypted private key, so
/// the caller can prompt. Every other failure (missing file, no permission, a
/// `.pub` file, an unknown format) is returned as an error: asking for a
/// passphrase would hide the actual problem.
pub fn load_key_or_needs_passphrase(path: &Path) -> Result<Option<PrivateKey>, AppError> {
    let data = read_key_file(path)?;
    let err = match decode_private_key(&data, None, &path.display().to_string()) {
        Ok(key) => return Ok(Some(key)),
        Err(err) => err,
    };
    if is_encrypted_private_key(&data) {
        return Ok(None);
    }
    if PublicKey::from_openssh(data.trim()).is_ok()
        || path.extension().is_some_and(|ext| ext == "pub")
    {
        return Err(AppError::KeyError(format!(
            "{} is a public key — select the private key file (same name without .pub)",
            path.display()
        )));
    }
    Err(err)
}

/// Check the container without guessing a password or running a KDF. The
/// encrypted contents themselves can only be checked during decryption.
fn is_encrypted_private_key(data: &str) -> bool {
    if let Ok(key) = PrivateKey::from_openssh(data.as_bytes()) {
        return key
            .key_data()
            .encrypted()
            .is_some_and(|bytes| !bytes.is_empty());
    }
    let mut lines = pem_start(data).trim_end().lines();
    match lines.next() {
        Some("-----BEGIN ENCRYPTED PRIVATE KEY-----") => is_encrypted_pkcs8(lines),
        Some("-----BEGIN RSA PRIVATE KEY-----") => {
            encrypted_pem_cipher("RSA PRIVATE KEY", lines) == Some("AES-128-CBC")
        }
        Some(header) if header.starts_with("PuTTY-User-Key-File-") => {
            is_encrypted_ppk(header, lines).is_some()
        }
        _ => false,
    }
}

fn decode_pem_body(mut lines: Lines<'_>, footer: &str) -> Option<Zeroizing<Vec<u8>>> {
    if lines.next_back()? != footer {
        return None;
    }
    let body = Zeroizing::new(lines.collect::<String>());
    STANDARD.decode(body.as_bytes()).ok().map(Zeroizing::new)
}

fn is_encrypted_pkcs8(lines: Lines<'_>) -> bool {
    let Some(der) = decode_pem_body(lines, "-----END ENCRYPTED PRIVATE KEY-----") else {
        return false;
    };
    let Ok(key) = EncryptedPrivateKeyInfo::try_from(der.as_slice()) else {
        return false;
    };
    let Some(parameters) = key.encryption_algorithm.pbes2() else {
        return false;
    };
    matches!(
        parameters.encryption,
        pbes2::EncryptionScheme::Aes128Cbc { .. }
            | pbes2::EncryptionScheme::Aes192Cbc { .. }
            | pbes2::EncryptionScheme::Aes256Cbc { .. }
    ) && is_aes_ciphertext(key.encrypted_data)
}

fn is_aes_ciphertext(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.len().is_multiple_of(16)
}

fn is_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

// OpenSSL can prefix PEM files with blank lines and metadata such as Bag Attributes.
// Keep the original input for OpenSSH and PuTTY rather than normalizing their formats.
fn pem_start(data: &str) -> &str {
    let mut rest = data;
    while let Some(line) = rest.lines().next() {
        match line {
            "-----BEGIN ENCRYPTED PRIVATE KEY-----"
            | "-----BEGIN RSA PRIVATE KEY-----"
            | "-----BEGIN EC PRIVATE KEY-----"
            | "-----BEGIN DSA PRIVATE KEY-----"
            | "-----BEGIN PRIVATE KEY-----" => return rest,
            header
                if header.starts_with("-----BEGIN ")
                    || header.starts_with("PuTTY-User-Key-File-") =>
            {
                break
            }
            _ => match rest.split_once('\n') {
                Some((_, tail)) => rest = tail,
                None => break,
            },
        }
    }
    data
}

fn encrypted_pem_cipher<'a>(kind: &str, mut lines: Lines<'a>) -> Option<&'a str> {
    if lines.next()? != "Proc-Type: 4,ENCRYPTED" {
        return None;
    }
    let (cipher, iv) = lines.next()?.strip_prefix("DEK-Info: ")?.split_once(',')?;
    // Only report a cipher-shaped token, not arbitrary key-file text.
    if cipher.is_empty()
        || cipher.len() > 32
        || !cipher
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-')
        || iv.is_empty()
        || !iv.len().is_multiple_of(2)
        || !is_hex(iv, iv.len())
        || !lines.next()?.is_empty()
    {
        return None;
    }
    let bytes = decode_pem_body(lines, &format!("-----END {kind}-----"))?;
    if bytes.is_empty()
        || (cipher == "AES-128-CBC" && (iv.len() != 32 || !is_aes_ciphertext(&bytes)))
    {
        return None;
    }
    Some(cipher)
}

fn ppk_field<'a>(lines: &mut Lines<'a>, prefix: &str) -> Option<&'a str> {
    lines.next()?.strip_prefix(prefix)
}

fn ppk_blob(lines: &mut Lines<'_>, prefix: &str) -> Option<Zeroizing<Vec<u8>>> {
    let count: usize = ppk_field(lines, prefix)?.parse().ok()?;
    let mut data = Zeroizing::new(String::new());
    for _ in 0..count {
        let line = lines.next()?;
        if line.is_empty() {
            return None;
        }
        data.push_str(line);
    }
    STANDARD.decode(data.as_bytes()).ok().map(Zeroizing::new)
}

fn is_encrypted_ppk(header: &str, mut lines: Lines<'_>) -> Option<()> {
    // ssh-key's no-passphrase path returns early for encrypted PPKs,
    // before checking for a usable public key, KDF fields, or MAC.
    let (version, algorithm) = header
        .strip_prefix("PuTTY-User-Key-File-")?
        .split_once(": ")?;
    if !matches!(version, "2" | "3") || lines.next()? != "Encryption: aes256-cbc" {
        return None;
    }
    ppk_field(&mut lines, "Comment: ")?;
    let public = PublicKey::from_bytes(&ppk_blob(&mut lines, "Public-Lines: ")?).ok()?;
    if public.algorithm() != algorithm.parse().ok()? {
        return None;
    }
    if version == "3" {
        let kdf = ppk_field(&mut lines, "Key-Derivation: ")?;
        if !matches!(kdf, "Argon2d" | "Argon2i" | "Argon2id") {
            return None;
        }
        let memory = ppk_field(&mut lines, "Argon2-Memory: ")?.parse().ok()?;
        let passes = ppk_field(&mut lines, "Argon2-Passes: ")?.parse().ok()?;
        let parallelism = ppk_field(&mut lines, "Argon2-Parallelism: ")?
            .parse()
            .ok()?;
        argon2::Params::new(memory, passes, parallelism, None).ok()?;
        let salt = ppk_field(&mut lines, "Argon2-Salt: ")?;
        if salt.len() < 16 || !salt.len().is_multiple_of(2) || !is_hex(salt, salt.len()) {
            return None;
        }
    }
    let private = ppk_blob(&mut lines, "Private-Lines: ")?;
    let mac = ppk_field(&mut lines, "Private-MAC: ")?;
    let mac_len = if version == "3" { 64 } else { 40 };
    (is_aes_ciphertext(&private) && is_hex(mac, mac_len) && lines.next().is_none()).then_some(())
}

/// Decode a private key from its textual contents, trying every format we
/// support, with optional passphrase decryption.
///
/// Pure (no filesystem access) so it can be unit-tested directly.
///
/// Format coverage:
/// - OpenSSH (`BEGIN OPENSSH PRIVATE KEY`) — the modern `ssh-keygen` default.
/// - PEM / PKCS#1 (`BEGIN RSA PRIVATE KEY`) — legacy RSA keys.
/// - PKCS#8 (`BEGIN PRIVATE KEY`) and SEC1 (`BEGIN EC PRIVATE KEY`).
///
/// OpenSSH parsing is tried first so its behaviour is unchanged; everything
/// else is delegated to `russh-keys`' format-detecting decoder, which also
/// handles the encrypted variants of each format.
fn decode_private_key(
    data: &str,
    passphrase: Option<&str>,
    label: &str,
) -> Result<PrivateKey, AppError> {
    // OpenSSH format: handle encryption explicitly so the error for an
    // encrypted key without a passphrase is precise (callers prompt on it).
    if let Ok(key) = PrivateKey::from_openssh(data.as_bytes()) {
        if !key.is_encrypted() {
            return Ok(key);
        }
        return match passphrase {
            Some(pp) => key
                .decrypt(pp)
                .map_err(|e| AppError::KeyError(format!("Failed to decrypt key {label}: {e}"))),
            None => Err(AppError::KeyError(format!(
                "Key {label} is encrypted — passphrase required"
            ))),
        };
    }

    // PEM / PKCS#1 / PKCS#8 / SEC1 (and their encrypted variants) via
    // russh-keys. Returns the same `ssh_key::PrivateKey` type.
    let data = pem_start(data);
    let mut lines = data.trim_end().lines();
    if let Some(kind @ ("RSA PRIVATE KEY" | "EC PRIVATE KEY" | "DSA PRIVATE KEY")) = lines
        .next()
        .and_then(|line| line.strip_prefix("-----BEGIN "))
        .and_then(|line| line.strip_suffix("-----"))
    {
        if let Some(cipher) = encrypted_pem_cipher(kind, lines).filter(|c| *c != "AES-128-CBC") {
            return Err(AppError::KeyError(format!(
                "Unsupported PEM cipher {cipher} for key {label}; convert the key with ssh-keygen -p"
            )));
        }
    }
    russh::keys::decode_secret_key(data, passphrase).map_err(|e| {
        use russh::keys::{ssh_key, Error};
        let reason = match e {
            // These parser errors can contain verbatim key-file contents.
            Error::SshKey(ssh_key::Error::Ppk(_)) => "Invalid PuTTY key or passphrase".to_owned(),
            Error::UnsupportedKeyType { .. } | Error::UnknownSignatureType { .. } => {
                "Unsupported key type".to_owned()
            }
            _ => e.to_string(),
        };
        AppError::KeyError(format!("Failed to load key {label}: {reason}"))
    })
}

// ─── Key Discovery ──────────────────────────────────────

/// Information about an available SSH key
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyInfo {
    pub path: String,
    pub key_type: String,
    pub is_encrypted: bool,
    pub comment: Option<String>,
}

/// List available private key files in ~/.ssh/
pub fn list_available_keys() -> Result<Vec<KeyInfo>, AppError> {
    list_keys_in(&default_ssh_dir())
}

fn list_keys_in(ssh_dir: &Path) -> Result<Vec<KeyInfo>, AppError> {
    if !ssh_dir.exists() {
        return Ok(Vec::new());
    }

    let mut keys = Vec::new();

    let entries = std::fs::read_dir(ssh_dir)
        .map_err(|e| AppError::KeyError(format!("Failed to read ~/.ssh/ directory: {e}")))?;

    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };

        let path = entry.path();

        // Only look at files named id_* (excluding .pub files)
        let file_name = match path.file_name().and_then(|n| n.to_str()) {
            Some(name) => name.to_string(),
            None => continue,
        };

        if !file_name.starts_with("id_") || file_name.ends_with(".pub") {
            continue;
        }

        // Try to read and identify the key
        if let Ok(contents) = std::fs::read_to_string(&path) {
            let key_info = identify_key(&contents, &path);
            if let Some(info) = key_info {
                keys.push(info);
            }
        }
    }

    Ok(keys)
}

/// Try to identify a key file's type and encryption status
fn identify_key(contents: &str, path: &Path) -> Option<KeyInfo> {
    // Try parsing as OpenSSH format
    match PrivateKey::from_openssh(contents.as_bytes()) {
        Ok(key) => {
            let key_type = match key.algorithm() {
                russh::keys::ssh_key::Algorithm::Rsa { .. } => "RSA",
                russh::keys::ssh_key::Algorithm::Ed25519 => "Ed25519",
                russh::keys::ssh_key::Algorithm::Ecdsa { curve } => match curve {
                    russh::keys::ssh_key::EcdsaCurve::NistP256 => "ECDSA-256",
                    russh::keys::ssh_key::EcdsaCurve::NistP384 => "ECDSA-384",
                    russh::keys::ssh_key::EcdsaCurve::NistP521 => "ECDSA-521",
                },
                _ => "Unknown",
            };

            Some(KeyInfo {
                path: path.display().to_string(),
                key_type: key_type.to_string(),
                is_encrypted: false,
                comment: key.comment().to_string().into(),
            })
        }
        Err(_) => {
            // Could be encrypted — check for the marker
            if contents.contains("ENCRYPTED")
                || contents.contains("aes256-ctr")
                || contents.contains("bcrypt")
            {
                // Encrypted key — we can tell the type from the header sometimes
                let key_type = if contents.contains("RSA") {
                    "RSA"
                } else if contents.contains("OPENSSH") {
                    "OpenSSH (encrypted)"
                } else {
                    "Unknown (encrypted)"
                };

                Some(KeyInfo {
                    path: path.display().to_string(),
                    key_type: key_type.to_string(),
                    is_encrypted: true,
                    comment: None,
                })
            } else {
                None // Not a recognizable key file
            }
        }
    }
}

/// Get the default SSH directory (~/.ssh/)
pub fn default_ssh_dir() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".ssh")
}

// ─── Tests ──────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonexistent_key_returns_error() {
        let result = load_private_key(Path::new("/nonexistent/key"), None);
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::KeyError(msg) => assert!(msg.contains("not found")),
            other => panic!("Expected KeyError, got: {:?}", other),
        }
    }

    #[test]
    fn invalid_key_file_returns_error() {
        let dir = std::env::temp_dir().join("key_test");
        std::fs::create_dir_all(&dir).unwrap();
        let key_path = dir.join("not_a_key");
        std::fs::write(&key_path, "this is not a key file").unwrap();

        let result = load_private_key(&key_path, None);
        assert!(result.is_err());
        match result.unwrap_err() {
            AppError::KeyError(msg) => {
                assert!(msg.contains("Failed to load key"));
            }
            other => panic!("Expected KeyError, got: {:?}", other),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    // Unencrypted PEM / PKCS#1 RSA key (`BEGIN RSA PRIVATE KEY`) — the legacy
    // format `from_openssh` cannot parse. Throwaway 2048-bit key, test-only.
    const PKCS1_RSA_KEY: &str = "-----BEGIN RSA PRIVATE KEY-----
MIIEpAIBAAKCAQEArPf9elp90aF5hLNv2DWagXUV4JNU6rwTaDylSsj1aXfo/gPZ
mT9GsRier0JrJXTIpTSf7X9ZzvH+553WIg/F+k0h6X6Op2olvdLsdNw+caAE0mLW
bo4QVNT+gHW4lZ2+5ayIsTRzFjVaS7kUpKInxyoWO9OvDoBdx7IahXngAj2BP7DM
PhsioPsWt/95g1pbr8RQOEaI4XvJ73zoYxe/qwwSZe235wMUSdlSxJfiTw7UTwDX
RzmYxlaz9zzhJr1ED76B02qcGz+3ZAbMGmP+7+yPMI6938Z2hjKml+CXxeIgF+KJ
WZBOvozUdM84KqZEd4hdsaTx/2YKXjeER8fwrQIDAQABAoIBAAFGadTTvCqX4iJU
SvZUnQy9enCyQcka+O78OMu1qxXn8wyhpjCMWDJlHy1zkFW/rxWhkpGRoBhNG+/v
YXtjPe9C3droj+ylylXgx7kBQUuydyv3ov+yFGaElFLQxDsgyMjNFwTegTjnWuRh
V4/WPNd/AwoOwIh+1U6WqRNjs/DQRl8w09ksJ5QTX2Si68vKi6lncpZcnAEnPMS/
sdHRP1Mb25HpBw5Daq0iRsR2c4M0zfhkabXqf1AtYvOY5PYKB5pooxy4B6B9sMct
+kTw8BdIoNi4Xrx1aV8FNtygMhqXnuwapH5q//iKM1/LNTvqtfzkksgkL3dmA42s
jh3dSgECgYEA3KXV9BGULPFZrJJwpcC2yDf5JLT1QmfZw6GlGcpvLygmQZueZnQ4
Yb5shmkmaGcuWHp1/a/mBO7ITadbldMeXgH8oOEzQnWFiUrKPgYal+V8N3YJO5m5
9eS42yJdUdPUpOovdxj0/uC1DgKc5bBgkhhR2zLKYjIhcO4o20GZoiECgYEAyK6I
dDMes57+fL9MLx0/TYxIs58P9mjXpQunlFSeifa7LodX/b8zPLuru1yufI9kc+Ut
pqoOoMp3x/+nEBJyscYI50r8wqUHdiy8nIwcWBYRmTFH25BkUgGbat3fUxHf7n0t
7S+uxWUNhGNneVRiXJ7bTdVcxXu0FIokM97uFQ0CgYEArgqpHuGWzXR6VWMVM8k0
4+0yuj96jay42lTwk81XsgyrUGjdotbdekvn8oWSZBuvNN8znq1WdGGc4ZO27BEh
DOnoSUYZVry4Xjj+Gbpa06GSP3T9h2OUiV6maUNL9LVwL70BP6IR7dF1Pt3UwGBF
bDd+qbYAaUA9nIRe+cNe2cECgYA+LeXVqykuGmtbl6IxTuyYSIkWLoixnpaCavQH
f5iHws0Ig6L92koz3So+qV7e9Ub4qd/VLgfORi2K6GmJD04+Ss/jalaasKt5MC9Y
igkWOfBF+QD8xOZwilLvb8OMZ5Nsv5iFTyrluoPPq0UaUM0RSZ9FpIBUKBoJ6yuA
buhx2QKBgQCckk9F6K/xuUX5bLEi/TWM4J67NfBJf8By5GlNUyDJD+3d/bH/WVvb
vvbl+9+2kUiXYYgdHc523CNVACf1hg6BfH9Mm5qI8cghRyvhzjbVhJyIQUVs4ZGc
mr0wgcTcPXfyIfsFi3SUAq3beD6lLzcj5sAYNM2HBXirQN9XhBDitw==
-----END RSA PRIVATE KEY-----
";

    #[test]
    fn decodes_unencrypted_pkcs1_rsa_key() {
        // Regression: `from_openssh` cannot parse PKCS#1 PEM, so this key used
        // to be misreported as "passphrase required" and never authenticated.
        let key = decode_private_key(PKCS1_RSA_KEY, None, "test.pem")
            .expect("PKCS#1 RSA key should load without a passphrase");
        assert!(matches!(
            key.algorithm(),
            russh::keys::ssh_key::Algorithm::Rsa { .. }
        ));
    }

    #[test]
    fn loads_pkcs1_rsa_key_from_file() {
        let dir = std::env::temp_dir().join("key_test_pkcs1");
        std::fs::create_dir_all(&dir).unwrap();
        let key_path = dir.join("id_rsa_pem");
        std::fs::write(&key_path, PKCS1_RSA_KEY).unwrap();

        let result = load_private_key(&key_path, None);
        assert!(result.is_ok(), "PKCS#1 RSA file should load: {result:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_key(name: &str, contents: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, contents).unwrap();
        (dir, path)
    }

    fn needs_passphrase_error(path: &Path) -> String {
        match load_key_or_needs_passphrase(path) {
            Err(AppError::KeyError(msg)) => msg,
            other => panic!("expected KeyError, got {other:?}"),
        }
    }

    #[test]
    fn missing_key_is_reported_instead_of_asking_for_a_passphrase() {
        assert!(needs_passphrase_error(Path::new("/nonexistent/key")).contains("not found"));
    }

    #[test]
    fn public_key_file_is_reported_instead_of_asking_for_a_passphrase() {
        let (_dir, path) = write_key("id_ed25519.pub", "ssh-ed25519 AAAAC3Nza user@host\n");
        assert!(needs_passphrase_error(&path).contains("is a public key"));
    }

    #[test]
    fn unknown_format_is_reported_instead_of_asking_for_a_passphrase() {
        let (_dir, path) = write_key("id_other", "this is not a key file");
        assert!(needs_passphrase_error(&path).contains("Failed to load key"));
    }

    #[test]
    fn rejects_truncated_encrypted_key_containers() {
        for (name, contents) in [
            ("pkcs8", "-----BEGIN ENCRYPTED PRIVATE KEY-----\n"),
            (
                "pem",
                "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n",
            ),
            ("ppk", "PuTTY-User-Key-File-3: ssh-ed25519\n"),
        ] {
            let (_dir, path) = write_key(name, contents);
            assert!(
                matches!(
                    load_key_or_needs_passphrase(&path),
                    Err(AppError::KeyError(_))
                ),
                "truncated {name} must return KeyError, not prompt"
            );
        }
    }

    #[test]
    fn rejects_invalid_payloads_even_when_they_look_encrypted() {
        for (name, contents) in [
            ("pkcs8", "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMAMCAQA=\n-----END ENCRYPTED PRIVATE KEY-----\n"),
            ("pem", "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00000000000000000000000000000000\n\nAA==\n-----END RSA PRIVATE KEY-----\n"),
            ("ppk", "PuTTY-User-Key-File-3: ssh-ed25519\nEncryption: aes256-cbc\nComment: fixture\n"),
        ] {
            let (_dir, path) = write_key(name, contents);
            assert!(
                matches!(load_key_or_needs_passphrase(&path), Err(AppError::KeyError(_))),
                "incomplete {name} payload must return KeyError, not prompt"
            );
        }
    }

    #[test]
    fn reports_read_error_when_a_parent_component_is_not_a_directory() {
        let (_dir, parent) = write_key("file", "not a directory");
        let path = parent.join("key");
        let read_error = std::fs::read_to_string(&path).unwrap_err();
        assert_ne!(read_error.kind(), std::io::ErrorKind::NotFound);
        let expected = format!("Failed to read key file {}: {read_error}", path.display());
        assert!(
            matches!(load_private_key(&path, None), Err(AppError::KeyError(message)) if message == expected)
        );
        assert_eq!(needs_passphrase_error(&path), expected);
    }

    // Public throwaway fixtures from russh's test_o01eg and the bundled
    // ssh-key fork's tests/examples/id_ed25519_enc.ppk, respectively.
    const AES128_PEM_FIXTURE: &str = "-----BEGIN RSA PRIVATE KEY-----
Proc-Type: 4,ENCRYPTED
DEK-Info: AES-128-CBC,EA77308AAF46981303D8C44D548D097E

QR18hXmAgGehm1QMMYGF34PAtBpTj+8/ZPFx2zZxir7pzDpfYoNAIf/fzLsW1ruG
0xo/ZK/T3/TpMgjmLsCR6q+KU4jmCcCqWQIGWYJt9ljFI5y/CXr5uqP3DKcqtdxQ
fbBAfXJ8ITF+Tj0Cljm2S1KYHor+mkil5Lf/ZNiHxcLfoI3xRnpd+2cemN9Ly9eY
HNTbeWbLosfjwdfPJNWFNV5flm/j49klx/UhXhr5HNFNgp/MlTrvkH4rBt4wYPpE
cZBykt4Fo1KGl95pT22inGxQEXVHF1Cfzrf5doYWxjiRTmfhpPSz/Tt0ev3+jIb8
Htx6N8tNBoVxwCiQb7jj3XNim2OGohIp5vgW9sh6RDfIvr1jphVOgCTFKSo37xk0
156EoCVo3VcLf+p0/QitbUHR+RGW/PvUJV/wFR5ShYqjI+N2iPhkD24kftJ/MjPt
AAwCm/GYoYjGDhIzQMB+FETZKU5kz23MQtZFbYjzkcI/RE87c4fkToekNCdQrsoZ
wG0Ne2CxrwwEnipHCqT4qY+lZB9EbqQgbWOXJgxA7lfznBFjdSX7uDc/mnIt9Y6B
MZRXH3PTfotHlHMe+Ypt5lfPBi/nruOl5wLo3L4kY5pUyqR0cXKNycIJZb/pJAnE
ryIb59pZP7njvoHzRqnC9dycnTFW3geK5LU+4+JMUS32F636aorunRCl6IBmVQHL
uZ+ue714fn/Sn6H4dw6IH1HMDG1hr8ozP4sNUCiAQ05LsjDMGTdrUsr2iBBpkQhu
VhUDZy9g/5XF1EgiMbZahmqi5WaJ5K75ToINHb7RjOE7MEiuZ+RPpmYLE0HXyn9X
HTx0ZGr022dDI6nkvUm6OvEwLUUmmGKRHKe0y1EdICGNV+HWqnlhGDbLWeMyUcIY
M6Zh9Dw3WXD3kROf5MrJ6n9MDIXx9jy7nmBh7m6zKjBVIw94TE0dsRcWb0O1IoqS
zLQ6ihno+KsQHDyMVLEUz1TuE52rIpBmqexDm3PdDfCgsNdBKP6QSTcoqcfHKeex
K93FWgSlvFFQQAkJumJJ+B7ZWnK+2pdjdtWwTpflAKNqc8t//WmjWZzCtbhTHCXV
1dnMk7azWltBAuXnjW+OqmuAzyh3ayKgqfW66mzSuyQNa1KqFhqpJxOG7IHvxVfQ
kYeSpqODnL87Zd/dU8s0lOxz3/ymtjPMHlOZ/nHNqW90IIeUwWJKJ46Kv6zXqM1t
MeD1lvysBbU9rmcUdop0D3MOgGpKkinR5gy4pUsARBiz4WhIm8muZFIObWes/GDS
zmmkQRO1IcfXKAHbq/OdwbLBm4vM9nk8vPfszoEQCnfOSd7aWrLRjDR+q2RnzNzh
K+fodaJ864JFIfB/A+aVviVWvBSt0eEbEawhTmNPerMrAQ8tRRhmNxqlDP4gOczi
iKUmK5recsXk5us5Ik7peIR/f9GAghpoJkF0HrHio47SfABuK30pzcj62uNWGljS
3d9UQLCepT6RiPFhks/lgimbtSoiJHql1H9Q/3q4MuO2PuG7FXzlTnui3zGw/Vvy
br8gXU8KyiY9sZVbmplRPF+ar462zcI2kt0a18mr0vbrdqp2eMjb37QDbVBJ+rPE
-----END RSA PRIVATE KEY-----
";
    const PUTTY_FIXTURE: &str = "PuTTY-User-Key-File-3: ssh-ed25519
Encryption: aes256-cbc
Comment: user@example.com
Public-Lines: 2
AAAAC3NzaC1lZDI1NTE5AAAAILM+rvN+ot98qgEN796jTiQfZfG1KaT0PtFDJ/XF
Sqti
Key-Derivation: Argon2id
Argon2-Memory: 8192
Argon2-Passes: 34
Argon2-Parallelism: 1
Argon2-Salt: 63d1d43f7bf7700720496646a2f5ec17
Private-Lines: 1
DyWtExZ3dxFutnb12tIwXBC6kWdozrvP+r6faHKBGDb4+qEar9XBiC0BmGySMHUi
Private-MAC: 52fd00d4ef47ebc506e4e709486c0c6bc0606e24fe2c6cb1b3d168f4da238a66
";

    #[test]
    fn encrypted_legacy_keys_prompt_and_load_with_the_passphrase() {
        for (name, contents, passphrase) in [
            ("pem", AES128_PEM_FIXTURE, "12345"),
            ("ppk", PUTTY_FIXTURE, "123"),
        ] {
            let (_dir, path) = write_key(name, contents);
            assert!(
                matches!(load_key_or_needs_passphrase(&path), Ok(None)),
                "{name} did not prompt"
            );
            assert!(
                load_private_key(&path, Some(passphrase)).is_ok(),
                "{name} failed to load"
            );
        }
    }

    #[test]
    fn encrypted_keys_still_ask_for_a_passphrase() {
        let key = PrivateKey::random(
            &mut russh::keys::ssh_key::rand_core::OsRng,
            russh::keys::ssh_key::Algorithm::Ed25519,
        )
        .unwrap();
        let openssh = key
            .encrypt(&mut russh::keys::ssh_key::rand_core::OsRng, "secret")
            .unwrap()
            .to_openssh(russh::keys::ssh_key::LineEnding::LF)
            .unwrap();
        let mut pkcs8 = Vec::new();
        russh::keys::encode_pkcs8_pem_encrypted(&key, b"secret", 10, &mut pkcs8).unwrap();

        for contents in [openssh.as_str(), std::str::from_utf8(&pkcs8).unwrap()] {
            let (_dir, path) = write_key("id_encrypted", contents);
            assert!(load_key_or_needs_passphrase(&path).unwrap().is_none());
        }
    }

    #[test]
    fn encrypted_pem_and_pkcs8_with_preambles_still_prompt() {
        let key = PrivateKey::random(
            &mut russh::keys::ssh_key::rand_core::OsRng,
            russh::keys::ssh_key::Algorithm::Ed25519,
        )
        .unwrap();
        let mut pkcs8 = Vec::new();
        russh::keys::encode_pkcs8_pem_encrypted(&key, b"fixture", 10, &mut pkcs8).unwrap();

        for (format, contents, password) in [
            ("pem", AES128_PEM_FIXTURE, "12345"),
            ("pkcs8", std::str::from_utf8(&pkcs8).unwrap(), "fixture"),
        ] {
            for prefix in [
                "\n\n",
                "Bag Attributes\n    localKeyID: 01\nKey Attributes: <No Attributes>\n",
            ] {
                let (_dir, path) = write_key(format, &format!("{prefix}{contents}"));
                assert!(
                    matches!(load_key_or_needs_passphrase(&path), Ok(None)),
                    "{format} did not prompt with prefix {prefix:?}"
                );
                assert!(
                    load_private_key(&path, Some(password)).is_ok(),
                    "{format} failed to load with prefix {prefix:?}"
                );
            }
        }
    }

    #[test]
    fn unsupported_encrypted_pem_cipher_reports_conversion_instead_of_prompting() {
        let contents = AES128_PEM_FIXTURE.replacen("AES-128-CBC", "AES-256-CBC", 1);
        let (_dir, path) = write_key("unsupported-pem", &contents);
        for result in [
            load_key_or_needs_passphrase(&path),
            load_private_key(&path, Some("fixture")).map(Some),
        ] {
            assert!(matches!(result, Err(AppError::KeyError(message))
                if message.contains("AES-256-CBC") && message.contains("ssh-keygen -p")));
        }
    }

    #[test]
    fn unencrypted_key_loads_without_a_passphrase() {
        let (_dir, path) = write_key("id_rsa", PKCS1_RSA_KEY);
        assert!(load_key_or_needs_passphrase(&path).unwrap().is_some());
    }

    #[test]
    fn list_keys_handles_missing_ssh_dir() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list_keys_in(&dir.path().join(".ssh")).unwrap().is_empty());
    }

    #[test]
    fn default_ssh_dir_is_under_home() {
        let dir = default_ssh_dir();
        assert!(dir.to_string_lossy().contains(".ssh"));
    }
}
