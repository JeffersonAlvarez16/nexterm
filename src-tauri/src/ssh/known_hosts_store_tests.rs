use super::*;
use std::io::{self, ErrorKind};

// Inject only the read error; all consent, parsing, and writes use real files.
// App and OpenSSH paths live in this fixture on every platform, including Windows.
fn fixture_read(path: &Path) -> io::Result<String> {
    if path.with_extension("denied").try_exists()? {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "fixture denial",
        ));
    }
    std::fs::read_to_string(path)
}

fn store(dir: &Path) -> KnownHosts {
    KnownHosts {
        user: dir.join("user-known-hosts"),
        own: Some(dir.join("app-data").join("known_hosts")),
        read: fixture_read,
    }
}

fn key() -> PublicKeyOrCertificate {
    let private =
        russh::keys::PrivateKey::random(&mut ssh_rand::rng(), russh::keys::Algorithm::Ed25519)
            .unwrap();
    PublicKeyOrCertificate::PublicKey {
        key: private.public_key().clone(),
        hash_alg: None,
    }
}

fn load(files: &KnownHosts) -> Result<HostVerifier, AppError> {
    HostVerifier::load_with(files.clone(), "server", 22)
}

#[test]
fn denied_user_file_requires_explicit_consent() {
    let dir = tempfile::tempdir().unwrap();
    let files = store(dir.path());
    std::fs::write(&files.user, "# blocked list\n").unwrap();
    std::fs::write(files.user.with_extension("denied"), "").unwrap();
    let error = load(&files).unwrap_err();
    let display = format!(
        "Your user cannot read the OpenSSH known hosts file: {}",
        files.user.display()
    );
    assert_eq!(error.to_string(), display);
    assert_eq!(serde_json::to_value(&error).unwrap(), display);
    assert!(!files.own.unwrap().parent().unwrap().exists());
    assert_eq!(
        std::fs::read_to_string(&files.user).unwrap(),
        "# blocked list\n"
    );
}

#[test]
fn other_user_file_read_errors_keep_the_existing_error() {
    let dir = tempfile::tempdir().unwrap();
    let files = store(dir.path());
    std::fs::write(&files.user, [0xff]).unwrap();
    let error = load(&files).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Could not read known_hosts: stream did not contain valid UTF-8"
    );
    assert_eq!(files.accept().unwrap_err().to_string(), error.to_string());
    assert!(!files.own.unwrap().parent().unwrap().exists());
    assert_eq!(std::fs::read(&files.user).unwrap(), [0xff]);
}

#[test]
fn explicit_consent_persists_and_only_the_own_list_is_used_until_access_returns() {
    let dir = tempfile::tempdir().unwrap();
    let files = store(dir.path());
    let first = key();
    let second = key();
    let blocked = format!(
        "@revoked server {}\n",
        first.public_key().to_openssh().unwrap()
    );
    std::fs::write(&files.user, &blocked).unwrap();
    std::fs::write(files.user.with_extension("denied"), "").unwrap();
    files.accept().unwrap();
    let own = files.own.as_ref().unwrap();
    assert_eq!(std::fs::read_to_string(own).unwrap(), "");

    let restarted = store(dir.path());
    let mut verifier = load(&restarted).unwrap();
    let unknown = verifier.verify(&first).unwrap();
    assert!(matches!(unknown, HostKeyStatus::Unknown { .. }));
    verifier.save_pin(&first, &unknown).unwrap();
    let saved = std::fs::read_to_string(own).unwrap();
    restarted.accept().unwrap();
    assert_eq!(std::fs::read_to_string(own).unwrap(), saved);

    let mut verifier = load(&restarted).unwrap();
    assert!(matches!(
        verifier.verify(&first).unwrap(),
        HostKeyStatus::Trusted
    ));
    let changed = verifier.verify(&second).unwrap();
    assert!(matches!(changed, HostKeyStatus::Changed { .. }));
    verifier.save_pin(&second, &changed).unwrap();
    assert!(!std::fs::read_to_string(own)
        .unwrap()
        .contains(&first.public_key().to_openssh().unwrap()));

    let mut verifier = load(&restarted).unwrap();
    assert!(matches!(
        verifier.verify(&second).unwrap(),
        HostKeyStatus::Trusted
    ));
    verifier.kex_done().unwrap();
    let revoked = format!(
        "@revoked server {}\n",
        second.public_key().to_openssh().unwrap()
    );
    std::fs::write(own, &revoked).unwrap();
    assert!(verifier
        .kex_done()
        .unwrap_err()
        .to_string()
        .contains("revoked"));
    assert!(matches!(
        load(&restarted).unwrap().verify(&second).unwrap(),
        HostKeyStatus::Revoked
    ));
    assert_eq!(std::fs::read_to_string(&files.user).unwrap(), blocked);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(own).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
}

#[test]
fn readable_or_missing_user_file_wins_over_an_existing_own_list() {
    let dir = tempfile::tempdir().unwrap();
    let files = store(dir.path());
    let own = files.own.as_ref().unwrap();
    let first = key();
    let second = key();
    let user_pin = format!("server {}\n", first.public_key().to_openssh().unwrap());
    let own_pin = format!("server {}\n", second.public_key().to_openssh().unwrap());
    std::fs::write(&files.user, &user_pin).unwrap();
    std::fs::write(files.user.with_extension("denied"), "").unwrap();
    files.accept().unwrap();
    std::fs::write(own, &own_pin).unwrap();
    assert!(matches!(
        load(&files).unwrap().verify(&second).unwrap(),
        HostKeyStatus::Trusted
    ));

    std::fs::remove_file(files.user.with_extension("denied")).unwrap();
    assert!(matches!(
        load(&files).unwrap().verify(&first).unwrap(),
        HostKeyStatus::Trusted
    ));
    assert!(matches!(
        load(&files).unwrap().verify(&second).unwrap(),
        HostKeyStatus::Changed { .. }
    ));
    assert!(files.accept().is_err());
    assert_eq!(std::fs::read_to_string(own).unwrap(), own_pin);
    assert_eq!(std::fs::read_to_string(&files.user).unwrap(), user_pin);

    std::fs::remove_file(&files.user).unwrap();
    let mut verifier = load(&files).unwrap();
    let unknown = verifier.verify(&second).unwrap();
    assert!(matches!(unknown, HostKeyStatus::Unknown { .. }));
    verifier.save_pin(&second, &unknown).unwrap();
    assert_eq!(std::fs::read_to_string(&files.user).unwrap(), own_pin);
    assert_eq!(std::fs::read_to_string(own).unwrap(), own_pin);
}

#[test]
fn unreadable_or_unwritable_own_list_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let files = store(dir.path());
    let own = files.own.as_ref().unwrap();
    let first = key();
    std::fs::write(&files.user, "# blocked list\n").unwrap();
    std::fs::write(files.user.with_extension("denied"), "").unwrap();
    files.accept().unwrap();
    let mut verifier = load(&files).unwrap();
    let unknown = verifier.verify(&first).unwrap();
    std::fs::write(own.with_extension("denied"), "").unwrap();
    let error = load(&files).unwrap_err();
    assert_eq!(
        error.to_string(),
        format!(
            "Could not read NexTerm's known_hosts at {}: fixture denial",
            own.display()
        )
    );
    assert!(files.accept().is_err());
    assert!(verifier.save_pin(&first, &unknown).is_err());
    std::fs::remove_file(own.with_extension("denied")).unwrap();

    let permissions = std::fs::metadata(own).unwrap().permissions();
    let mut readonly = permissions.clone();
    readonly.set_readonly(true);
    std::fs::set_permissions(own, readonly).unwrap();
    let result = verifier.save_pin(&first, &unknown);
    std::fs::set_permissions(own, permissions).unwrap();
    assert!(result.unwrap_err().to_string().contains("read-only"));
    assert_eq!(std::fs::read_to_string(own).unwrap(), "");
    assert_eq!(
        std::fs::read_to_string(&files.user).unwrap(),
        "# blocked list\n"
    );
}

#[test]
fn revocation_added_during_confirmation_prevents_saving() {
    let dir = tempfile::tempdir().unwrap();
    let files = store(dir.path());
    std::fs::write(files.user.with_extension("denied"), "").unwrap();
    files.accept().unwrap();
    let own = files.own.clone().unwrap();
    let presented = key();
    let mut verifier = load(&files).unwrap();
    let status = verifier.verify(&presented).unwrap();
    let revoked = format!(
        "@revoked server {}\n",
        presented.public_key().to_openssh().unwrap()
    );
    std::fs::write(&own, &revoked).unwrap();
    assert!(verifier.save_pin(&presented, &status).is_err());
    assert_eq!(std::fs::read_to_string(&own).unwrap(), revoked);
}
