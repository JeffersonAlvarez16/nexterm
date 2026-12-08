// commands/keygen.rs — Tauri IPC command for SSH keypair generation
//
// Thin adapter between the Tauri async runtime and `ssh::keygen::generate_keypair`.
// RSA generation is moved to a blocking thread via `tokio::task::spawn_blocking`
// because RSA key generation is CPU-bound (1–5 s) and would stall the runtime.
//
// Security notes:
// - `passphrase` is immediately wrapped in `Zeroizing` to wipe it on drop.
// - Private key PEM returned from the pure function is `Zeroizing<String>`.
// - NEVER log or expose `private_pem` in error messages.
// - Both key files are published exclusively. If publishing the public key
//   fails, the newly created private key is removed.

use std::io::{self, Write};
use std::path::Path;

use tokio::task;
use zeroize::Zeroizing;

use crate::error::AppError;
use crate::fs_secure;
use crate::ssh::keygen::{generate_keypair, KeyAlgorithm};
use crate::ssh::keys::default_ssh_dir;

// ─── Result Type ─────────────────────────────────────────

/// Returned to the frontend after a successful key generation.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerateSshKeyResult {
    /// The one-line authorized_keys public key string.
    pub public_key_openssh: String,
    /// Absolute path to the private key file written to disk.
    pub private_key_path: String,
    /// Absolute path to the public key file written to disk.
    pub public_key_path: String,
}

fn validate_ssh_key_filename(filename: &str) -> Result<&str, AppError> {
    let name = filename.trim();
    if name.is_empty() {
        return Err(AppError::KeyError("Key filename is required".into()));
    }
    if name != filename {
        return Err(AppError::KeyError(
            "Key filename must not contain leading or trailing whitespace".into(),
        ));
    }
    if name == "." || name == ".." {
        return Err(AppError::KeyError(
            "Key filename must be a bare filename, not a path".into(),
        ));
    }
    let path = Path::new(name);
    if path.is_absolute() || path.components().count() != 1 {
        return Err(AppError::KeyError(
            "Key filename must be a bare filename, not a path".into(),
        ));
    }
    if !name
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
    {
        return Err(AppError::KeyError(
            "Key filename may only contain letters, numbers, '.', '_' and '-'".into(),
        ));
    }
    Ok(name)
}

// ─── Tauri Command ───────────────────────────────────────

/// Generate a new SSH keypair and write it to `~/.ssh/{filename}` (private)
/// and `~/.ssh/{filename}.pub` (public).
///
/// # Arguments
/// * `algorithm`  – key algorithm (Ed25519, Rsa2048, Rsa4096, EcdsaP256, EcdsaP384)
/// * `comment`    – comment embedded in the public key (e.g. "user@hostname")
/// * `passphrase` – optional passphrase for private key encryption
/// * `filename`   – bare filename only (e.g. "id_ed25519"), no path, no extension
///
/// # Errors
/// Returns `AppError::KeyError` if either target file already exists (refuse-overwrite
/// protection) or if generation or file I/O fails.
#[tauri::command]
pub async fn generate_ssh_key(
    algorithm: KeyAlgorithm,
    comment: String,
    passphrase: Option<String>,
    filename: String,
) -> Result<GenerateSshKeyResult, AppError> {
    // Zeroize the passphrase immediately so it is wiped when this scope ends.
    let passphrase_z = passphrase.map(Zeroizing::new);

    // Resolve output paths
    let filename = validate_ssh_key_filename(&filename)?;
    let ssh_dir = default_ssh_dir();
    let priv_path = ssh_dir.join(filename);
    let pub_path = ssh_dir.join(format!("{filename}.pub"));

    // Fast path to avoid generating an expensive key for an occupied name.
    // The exclusive writes enforce this even if a path appears after the check.
    if let Some(existing) = [&priv_path, &pub_path]
        .into_iter()
        .find(|path| path.exists())
    {
        return Err(key_exists_error(existing));
    }

    // Ensure ~/.ssh/ exists
    if !ssh_dir.exists() {
        std::fs::create_dir_all(&ssh_dir)
            .map_err(|e| AppError::KeyError(format!("Failed to create ~/.ssh/: {e}")))?;
    }

    // Move `passphrase_z` (Zeroizing<String>) into the blocking closure so the
    // passphrase never exists as a plain, non-zeroizing String copy on the heap.
    // We deref to &str only inside the closure, which is on the blocking thread.
    let passphrase_z_owned = passphrase_z;

    // ── Generate the keypair ─────────────────────────────────────────────
    // RSA generation is CPU-bound — always run in a blocking thread.
    let (private_pem, public_openssh) = task::spawn_blocking(move || {
        let pass_ref = passphrase_z_owned.as_deref().map(|s| s.as_str());
        let output = generate_keypair(algorithm, &comment, pass_ref)?;
        Ok::<_, AppError>((output.private_pem, output.public_openssh))
    })
    .await
    .map_err(|e| AppError::KeyError(format!("Key generation task panicked: {e}")))??;

    write_keypair(
        &priv_path,
        &pub_path,
        private_pem.as_bytes(),
        public_openssh.as_bytes(),
    )?;

    Ok(GenerateSshKeyResult {
        public_key_openssh: public_openssh,
        private_key_path: priv_path.display().to_string(),
        public_key_path: pub_path.display().to_string(),
    })
}

fn key_exists_error(path: &Path) -> AppError {
    AppError::KeyError(format!(
        "Key already exists: {} — delete it first or choose a different filename",
        path.display()
    ))
}

fn write_keypair(
    private_path: &Path,
    public_path: &Path,
    private: &[u8],
    public: &[u8],
) -> Result<(), AppError> {
    write_key_exclusively(private_path, private, true)?;
    if let Err(error) = write_public_key(public_path, public) {
        if let Err(cleanup) = std::fs::remove_file(private_path) {
            if cleanup.kind() != io::ErrorKind::NotFound {
                return Err(AppError::KeyError(format!(
                    "{error}; failed to remove newly created private key {}: {cleanup}",
                    private_path.display()
                )));
            }
        }
        return Err(error);
    }
    Ok(())
}

/// Write a public key with 0644 permissions on Unix or inherited ACL elsewhere.
fn write_public_key(path: &Path, content: &[u8]) -> Result<(), AppError> {
    write_key_exclusively(path, content, false)
}

fn write_key_exclusively(path: &Path, content: &[u8], private: bool) -> Result<(), AppError> {
    let write_error =
        |e| AppError::KeyError(format!("Failed to write key {}: {e}", path.display()));
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or_else(|| Path::new(".")))
        .map_err(write_error)?;

    if private {
        fs_secure::harden_existing(temp.path()).map_err(write_error)?;
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let permissions = std::fs::Permissions::from_mode(0o644);
            temp.as_file()
                .set_permissions(permissions)
                .map_err(write_error)?;
        }
    }
    temp.write_all(content).map_err(write_error)?;
    temp.persist_noclobber(path).map_err(|e| {
        if e.error.kind() == io::ErrorKind::AlreadyExists {
            key_exists_error(path)
        } else {
            write_error(e.error)
        }
    })?;
    Ok(())
}

// ─── Tests ───────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// Helper: redirect `default_ssh_dir()` by temporarily manipulating state
    /// isn't possible without full Tauri context, so we test the sub-functions
    /// and path logic directly.

    #[test]
    fn validate_ssh_key_filename_allows_bare_safe_names() {
        for name in ["id_ed25519", "id-rsa.backup", "work_key.2026"] {
            assert_eq!(validate_ssh_key_filename(name).unwrap(), name);
        }
    }

    #[test]
    fn validate_ssh_key_filename_rejects_paths_and_unsafe_names() {
        for name in [
            "",
            " id_ed25519",
            "id_ed25519 ",
            ".",
            "..",
            "../id_ed25519",
            "nested/id_ed25519",
            "/tmp/id_ed25519",
            "id ed25519",
            "id_ed25519;rm",
            "id_ed25519.pub/key",
        ] {
            assert!(
                validate_ssh_key_filename(name).is_err(),
                "expected invalid key filename: {name:?}"
            );
        }
    }

    #[test]
    fn write_public_key_creates_file_with_correct_perms() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("id_test.pub");
        write_public_key(&path, b"ssh-ed25519 AAAA test@host").unwrap();

        assert!(path.exists(), "Public key file must be created");

        let contents = fs::read_to_string(&path).unwrap();
        assert_eq!(contents, "ssh-ed25519 AAAA test@host");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = fs::metadata(&path).unwrap();
            let mode = meta.permissions().mode() & 0o777;
            assert_eq!(mode, 0o644, "Public key must be 0644, got {:?}", mode);
        }
    }

    #[test]
    fn audit_write_refuses_late_private_key_collision() {
        let tmp = TempDir::new().unwrap();
        let private = tmp.path().join("id_key");
        let public = tmp.path().join("id_key.pub");
        assert!(!private.exists());
        fs::write(&private, "existing private key").unwrap();

        assert!(
            matches!(write_keypair(&private, &public, b"new private", b"new public"), Err(AppError::KeyError(ref msg)) if msg.starts_with("Key already exists: "))
        );
        assert_eq!(fs::read(private).unwrap(), b"existing private key");
        assert!(!public.exists());
    }

    #[test]
    fn audit_write_refuses_late_public_key_collision_and_rolls_back_private() {
        let tmp = TempDir::new().unwrap();
        let private = tmp.path().join("id_key");
        let public = tmp.path().join("id_key.pub");
        assert!(!public.exists());
        fs::write(&public, "existing public key").unwrap();

        assert!(
            matches!(write_keypair(&private, &public, b"new private", b"new public"), Err(AppError::KeyError(ref msg)) if msg.starts_with("Key already exists: "))
        );
        assert!(!private.exists());
        assert_eq!(fs::read(public).unwrap(), b"existing public key");
    }

    #[test]
    fn audit_other_public_write_failure_rolls_back_private() {
        let tmp = TempDir::new().unwrap();
        let private = tmp.path().join("id_key");
        let public = tmp.path().join("missing").join("id_key.pub");

        assert!(write_keypair(&private, &public, b"new private", b"new public").is_err());
        assert!(!private.exists());
        assert!(!public.exists());
    }

    #[test]
    fn refuse_overwrite_when_private_key_exists() {
        // We test the logic directly since we can't call the async Tauri command
        // in a unit test without a Tauri context.
        // The logic is: if priv_path.exists() || pub_path.exists() → error.
        let tmp = TempDir::new().unwrap();
        let priv_path = tmp.path().join("id_ed25519");
        let pub_path = tmp.path().join("id_ed25519.pub");

        // Pre-create private key
        fs::write(&priv_path, "fake private key").unwrap();

        let private_exists = priv_path.exists();
        let public_exists = pub_path.exists();

        assert!(private_exists || public_exists);

        // Confirm the guard condition
        let should_refuse = priv_path.exists() || pub_path.exists();
        assert!(should_refuse, "Must refuse when private key exists");
    }

    #[test]
    fn refuse_overwrite_when_public_key_exists() {
        let tmp = TempDir::new().unwrap();
        let priv_path = tmp.path().join("id_ed25519");
        let pub_path = tmp.path().join("id_ed25519.pub");

        // Pre-create only the public key
        fs::write(&pub_path, "fake public key").unwrap();

        let should_refuse = priv_path.exists() || pub_path.exists();
        assert!(should_refuse, "Must refuse when public key exists");
    }

    /// Async integration test: generate + write + verify perms end-to-end.
    /// Uses a real temp directory but bypasses the Tauri command layer.
    #[tokio::test]
    async fn generate_and_write_ed25519_files() {
        let tmp = TempDir::new().unwrap();
        let priv_path = tmp.path().join("id_ed25519_test");
        let pub_path = tmp.path().join("id_ed25519_test.pub");

        // Generate via pure function
        let output = generate_keypair(KeyAlgorithm::Ed25519, "test@machine", None)
            .expect("Generation must succeed");

        write_keypair(
            &priv_path,
            &pub_path,
            output.private_pem.as_bytes(),
            output.public_openssh.as_bytes(),
        )
        .expect("Keypair write must succeed");

        assert!(priv_path.exists(), "Private key must exist");
        assert!(pub_path.exists(), "Public key must exist");

        // Verify private key is parseable
        let key_data = Zeroizing::new(fs::read_to_string(&priv_path).unwrap());
        let parsed = russh::keys::ssh_key::PrivateKey::from_openssh(key_data.as_bytes())
            .expect("Written private key must be parseable");
        assert!(matches!(
            parsed.algorithm(),
            russh::keys::ssh_key::Algorithm::Ed25519
        ));

        // Verify public key content
        let pub_content = fs::read_to_string(&pub_path).unwrap();
        assert!(pub_content.starts_with("ssh-ed25519 "));
        assert!(pub_content.contains("test@machine"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let priv_mode = fs::metadata(&priv_path).unwrap().permissions().mode() & 0o777;
            let pub_mode = fs::metadata(&pub_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(priv_mode, 0o600, "Private key must be 0600");
            assert_eq!(pub_mode, 0o644, "Public key must be 0644");
        }
    }
}
