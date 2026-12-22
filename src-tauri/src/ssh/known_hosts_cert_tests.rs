use super::*;
use base64::Engine;
use hmac::{Hmac, Mac};
use russh::keys::ssh_key::{
    certificate::{Builder, CertType},
    Algorithm, Certificate, PrivateKey,
};
use sha1::Sha1;

const HOST: &str = "server.example.test";
const NOW: u64 = 1_800_000_000;
const PORT: u16 = 22;

struct Fixture {
    dir: tempfile::TempDir,
    subject: PrivateKey,
    ca: PrivateKey,
    other_ca: PrivateKey,
}

impl Fixture {
    fn new() -> Self {
        let key = || PrivateKey::random(&mut ssh_rand::rng(), Algorithm::Ed25519).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let fixture = Self {
            dir,
            subject: key(),
            ca: key(),
            other_ca: key(),
        };
        fixture
            .ca
            .public_key()
            .write_openssh_file(fixture.dir.path().join("ca.pub"))
            .unwrap();
        fixture
    }

    fn certificate(
        &self,
        signer: &PrivateKey,
        kind: CertType,
        principal: Option<&str>,
        (after, before): (u64, u64),
        critical: bool,
    ) -> PublicKeyOrCertificate {
        let mut builder = Builder::new_with_random_nonce(
            &mut ssh_rand::rng(),
            self.subject.public_key().key_data().clone(),
            after,
            before,
        )
        .unwrap();
        builder.cert_type(kind).unwrap();
        if let Some(principal) = principal {
            builder.valid_principal(principal).unwrap();
        } else {
            builder.all_principals_valid().unwrap();
        }
        if critical {
            builder.critical_option("unrecognized@test", "").unwrap();
        }
        let cert = builder.sign(signer).unwrap();
        let path = self.dir.path().join("host-cert.pub");
        std::fs::write(&path, cert.to_openssh().unwrap()).unwrap();
        Certificate::from_openssh(&std::fs::read_to_string(path).unwrap())
            .unwrap()
            .into()
    }

    fn valid(&self) -> PublicKeyOrCertificate {
        self.certificate(&self.ca, CertType::Host, Some(HOST), (NOW, NOW + 60), false)
    }

    fn anchor(&self, pattern: &str) -> String {
        format!(
            "@cert-authority {pattern} {}\n",
            self.ca.public_key().to_openssh().unwrap()
        )
    }

    fn verify(
        &self,
        contents: &str,
        port: u16,
        key: &PublicKeyOrCertificate,
    ) -> Result<HostKeyStatus, AppError> {
        let path = self.dir.path().join("known_hosts");
        std::fs::write(&path, contents).unwrap();
        let db = parse_known_hosts_str(&std::fs::read_to_string(path).unwrap());
        classify_presented_key(&db, HOST, port, key, NOW)
    }
}

fn hashed_host(host: &str) -> String {
    let salt = [17; 20];
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut mac = Hmac::<Sha1>::new_from_slice(&salt).unwrap();
    mac.update(host.as_bytes());
    format!(
        "|1|{}|{}",
        b64.encode(salt),
        b64.encode(mac.finalize().into_bytes())
    )
}

#[test]
fn hashed_revocation_matches_mixed_case_host() {
    let f = Fixture::new();
    let upper = HOST.to_ascii_uppercase();
    for port in [PORT, 2222] {
        let lookup = format_host_pattern(HOST, port);
        let line = format!(
            "{}@revoked {} {}\n",
            f.anchor(&lookup),
            hashed_host(&lookup),
            f.ca.public_key().to_openssh().unwrap()
        );
        assert!(matches!(
            classify_presented_key(&parse_known_hosts_str(&line), &upper, port, &f.valid(), NOW),
            Ok(HostKeyStatus::Revoked)
        ));
    }
}

#[test]
fn hashed_authorities_and_rotation_support_canonical_and_literal_spelling() {
    let f = Fixture::new();
    let upper = HOST.to_ascii_uppercase();
    let port = 2222;
    let canonical = hashed_host(&format!("[{HOST}]:{port}"));
    let legacy = hashed_host(&format!("[{upper}]:{port}"));
    for pattern in [canonical, legacy] {
        let anchor = f.anchor(&pattern);
        assert!(matches!(
            classify_presented_key(
                &parse_known_hosts_str(&anchor),
                &upper,
                port,
                &f.valid(),
                NOW
            ),
            Ok(HostKeyStatus::Trusted)
        ));
        let old = format!(
            "{anchor}{pattern} {}\n",
            f.subject.public_key().to_openssh().unwrap()
        );
        let new = format!(
            "[{HOST}]:{port} {}",
            f.ca.public_key().to_openssh().unwrap()
        );
        assert_eq!(
            rewrite_known_hosts_contents(&old, &upper, port, &new),
            format!("{anchor}{new}\n")
        );
    }
}

#[test]
fn unrelated_revocation_preserves_plain_key_negotiation() {
    let f = Fixture::new();
    let path = f.dir.path().join("known_hosts");
    let pin = f.subject.public_key().to_openssh().unwrap();
    let revoked = f.ca.public_key().to_openssh().unwrap();
    std::fs::write(&path, format!("{HOST} {pin}\n@revoked {HOST} {revoked}\n")).unwrap();
    let mut verifier = HostVerifier::load_at(&path, HOST, PORT).unwrap();
    let mut preferred = russh::Preferred::DEFAULT;
    verifier.enable_certificates(&mut preferred);
    assert!(preferred.host_key_certificates.is_empty());
    assert!(matches!(
        verifier.verify(&f.subject.public_key().clone().into()),
        Ok(HostKeyStatus::Trusted)
    ));
    assert!(matches!(
        verifier.verify(&f.ca.public_key().clone().into()),
        Ok(HostKeyStatus::Revoked)
    ));
}

#[derive(Clone, Copy)]
struct Peer;
impl russh::server::Handler for Peer {
    type Error = russh::Error;
    async fn auth_none(&mut self, _: &str) -> Result<russh::server::Auth, Self::Error> {
        Ok(russh::server::Auth::Accept)
    }
}

#[tokio::test]
async fn already_authenticated_host_or_ca_revoked_before_rekey_disconnects() {
    for certificate in [false, true] {
        let f = Fixture::new();
        let path = f.dir.path().join("known_hosts");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (policy, revoked, certificates) = if certificate {
            let cert = f.certificate(
                &f.ca,
                CertType::Host,
                Some(HOST),
                (now - 1, now + 60),
                false,
            );
            (
                f.anchor(HOST),
                f.ca.public_key(),
                vec![cert.certificate().unwrap().clone()],
            )
        } else {
            (
                format!("{HOST} {}\n", f.subject.public_key().to_openssh().unwrap()),
                f.subject.public_key(),
                Vec::new(),
            )
        };
        std::fs::write(&path, &policy).unwrap();
        let (mut handler, _, _, _, disconnect) =
            crate::ssh::handler::SshClientHandler::new(HOST.into(), PORT);
        let verifier = HostVerifier::load_at(&path, HOST, PORT).unwrap();
        let mut config = crate::ssh::session::build_client_config();
        verifier.enable_certificates(&mut config.preferred);
        handler.host_verifier = Some(verifier);
        let (client, server) = tokio::io::duplex(64 * 1024);
        let server_config = russh::server::Config {
            keys: vec![f.subject.clone()],
            certificates,
            ..Default::default()
        };
        let (_server, client) = tokio::join!(
            russh::server::run_stream(std::sync::Arc::new(server_config), server, Peer),
            russh::client::connect_stream(std::sync::Arc::new(config), client, handler)
        );
        let mut client = client.unwrap();
        assert!(client.authenticate_none("test").await.unwrap().success());
        std::fs::write(
            &path,
            format!(
                "{policy}@revoked {HOST} {}\n",
                revoked.to_openssh().unwrap()
            ),
        )
        .unwrap();
        client.rekey_soon().await.unwrap();
        let reason = tokio::time::timeout(std::time::Duration::from_secs(2), disconnect)
            .await
            .expect("revoked identity survived rekey")
            .unwrap();
        assert!(reason.to_ascii_lowercase().contains("revoked"), "{reason}");
    }
}

#[cfg(unix)] // The isolated child selects a temporary home via HOME.
#[tokio::test]
async fn user_certificate_handshake_explains_rejection_without_trust_prompt() {
    const FIXTURE_HOME: &str = "NEXTERM_USER_CERT_TEST_HOME";
    const TEST_NAME: &str = "ssh::known_hosts::cert_tests::user_certificate_handshake_explains_rejection_without_trust_prompt";
    let Some(home) = std::env::var_os(FIXTURE_HOME).map(PathBuf::from) else {
        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST_NAME, "--nocapture"])
            .env("HOME", home.path())
            .env(FIXTURE_HOME, home.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let f = Fixture::new();
    let host = "127.0.0.1";
    assert_eq!(known_hosts_path(), home.join(".ssh/known_hosts"));
    std::fs::create_dir(home.join(".ssh")).unwrap();
    let cert = f.certificate(&f.ca, CertType::User, Some(host), (NOW, NOW + 1), false);
    for with_cert in [true, false] {
        let listener = tokio::net::TcpListener::bind((host, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(known_hosts_path(), f.anchor(&format!("[{host}]:{port}"))).unwrap();
        let config = russh::server::Config {
            keys: vec![f.subject.clone()],
            certificates: if with_cert {
                vec![cert.certificate().unwrap().clone()]
            } else {
                Vec::new()
            },
            ..Default::default()
        };
        let server = async {
            let (socket, _) = listener.accept().await.unwrap();
            let session = russh::server::run_stream(std::sync::Arc::new(config), socket, Peer)
                .await
                .unwrap();
            // Both client cases refuse the peer during the handshake.
            let _ = session.await;
        };
        let profile = crate::profile::ConnectionProfile {
            host: host.into(),
            port,
            ..Default::default()
        };
        let (_, handshake, mut channels) = crate::ssh::session::prepare_connection(&profile);
        let result = async {
            let client = crate::ssh::session::do_handshake(handshake, &profile, None);
            tokio::pin!(client);
            tokio::select! {
                result = &mut client => {
                    assert!(with_cert, "bare key failed before the trust decision");
                    result
                }
                Ok(request) = &mut channels.hk_request_rx => {
                    assert!(!with_cert, "a user certificate opened a trust prompt");
                    assert!(matches!(request.status, HostKeyStatus::Unknown { .. }));
                    channels.hk_response_tx.send(crate::state::HostKeyVerificationResponse::Reject).unwrap();
                    client.await
                }
            }
        };
        let (_server, result) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(server, result)
        })
        .await
        .unwrap();
        let Err(error) = result else {
            panic!("an untrusted identity was accepted");
        };
        let expected = if with_cert {
            "Host certificate rejected: expected a host certificate"
        } else {
            "SSH error: Unknown server key"
        };
        assert_eq!(error.to_string(), expected);
    }
}

#[test]
fn accepts_valid_certificate_from_one_of_several_host_cas() {
    let f = Fixture::new();
    let file = format!(
        "@cert-authority {HOST} {}\n{}",
        f.other_ca.public_key().to_openssh().unwrap(),
        f.anchor(HOST)
    );
    assert!(matches!(
        f.verify(&file, PORT, &f.valid()),
        Ok(HostKeyStatus::Trusted)
    ));
}

#[test]
fn wrong_ca_cannot_fall_back_to_matching_plain_pin() {
    let f = Fixture::new();
    let file = format!(
        "{HOST} {}\n{}",
        f.subject.public_key().to_openssh().unwrap(),
        f.anchor(HOST)
    );
    let cert = f.certificate(
        &f.other_ca,
        CertType::Host,
        Some(HOST),
        (NOW, NOW + 60),
        false,
    );
    let err = f.verify(&file, PORT, &cert).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Host certificate rejected: signing CA is not trusted for this host"
    );
    assert!(matches!(
        f.verify(&file, PORT, &f.valid()),
        Ok(HostKeyStatus::Trusted)
    ));
}

macro_rules! refused {
    ($name:ident, $kind:expr, $principal:expr, $validity:expr, $critical:expr, $reason:literal) => {
        #[test]
        fn $name() {
            let f = Fixture::new();
            let cert = f.certificate(&f.ca, $kind, $principal, $validity, $critical);
            let err = f.verify(&f.anchor(HOST), PORT, &cert).unwrap_err();
            assert_eq!(
                err.to_string(),
                concat!("Host certificate rejected: ", $reason)
            );
        }
    };
}

refused!(
    rejects_user_certificate,
    CertType::User,
    Some(HOST),
    (NOW, NOW + 1),
    false,
    "expected a host certificate"
);
refused!(
    rejects_another_principal,
    CertType::Host,
    Some("other.example.test"),
    (NOW, NOW + 1),
    false,
    "host is not listed as a principal"
);
refused!(
    rejects_empty_principal_list,
    CertType::Host,
    None,
    (NOW, NOW + 1),
    false,
    "host is not listed as a principal"
);
refused!(
    rejects_expired_certificate_at_exclusive_boundary,
    CertType::Host,
    Some(HOST),
    (NOW - 60, NOW),
    false,
    "certificate has expired"
);
refused!(
    rejects_not_yet_valid_certificate,
    CertType::Host,
    Some(HOST),
    (NOW + 1, NOW + 60),
    false,
    "certificate is not yet valid"
);
refused!(
    rejects_unknown_critical_option,
    CertType::Host,
    Some(HOST),
    (NOW, NOW + 1),
    true,
    "unsupported critical options"
);

#[test]
fn rejects_revoked_subject_and_signing_ca() {
    let f = Fixture::new();
    for key in [f.subject.public_key(), f.ca.public_key()] {
        let file = format!(
            "{}@revoked *.example.test {}\n",
            f.anchor(HOST),
            key.to_openssh().unwrap()
        );
        assert!(matches!(
            f.verify(&file, PORT, &f.valid()),
            Ok(HostKeyStatus::Revoked)
        ));
    }
}

#[test]
fn wildcard_port_hashed_and_negated_authorities_are_host_scoped() {
    let f = Fixture::new();
    let salt = [23; 20];
    let b64 = base64::engine::general_purpose::STANDARD;
    let mut mac = Hmac::<Sha1>::new_from_slice(&salt).unwrap();
    mac.update(format!("[{HOST}]:2222").as_bytes());
    let hashed = format!(
        "|1|{}|{}",
        b64.encode(salt),
        b64.encode(mac.finalize().into_bytes())
    );
    for (pattern, port) in [
        ("ser?er.*", PORT),
        ("[*.example.test]:2222", 2222),
        (&hashed, 2222),
    ] {
        assert!(
            matches!(
                f.verify(&f.anchor(pattern), port, &f.valid()),
                Ok(HostKeyStatus::Trusted)
            ),
            "{pattern}"
        );
    }
    for (pattern, port) in [
        ("!server.example.test,*.example.test", PORT),
        ("*.example.test,!server.example.test", PORT),
        ("[*.example.test]:2222", PORT),
        (&hashed, PORT),
        ("other.example.test", PORT),
    ] {
        assert!(
            matches!(
                f.verify(&f.anchor(pattern), port, &f.valid()),
                Ok(HostKeyStatus::Unknown { .. })
            ),
            "{pattern}"
        );
    }
}

#[test]
fn certificate_without_host_ca_uses_plain_key_rules() {
    let f = Fixture::new();
    let cert = f.valid();
    assert!(matches!(
        f.verify("", PORT, &cert),
        Ok(HostKeyStatus::Unknown { .. })
    ));
    let plain = format!("{HOST} {}\n", f.subject.public_key().to_openssh().unwrap());
    assert!(matches!(
        f.verify(&plain, PORT, &cert),
        Ok(HostKeyStatus::Trusted)
    ));
}

#[test]
fn malformed_matching_markers_fail_closed_but_unrelated_lines_do_not() {
    let f = Fixture::new();
    let other = "@cert-authority other.example.test ssh-ed25519 not-base64\n@unknown x y z\n";
    assert!(matches!(
        f.verify(&format!("{other}{}", f.anchor(HOST)), PORT, &f.valid()),
        Ok(HostKeyStatus::Trusted)
    ));
    for marker in ["@cert-authority", "@revoked"] {
        for fields in ["", " ssh-ed25519 invalid"] {
            let file = format!("{}{marker} {HOST}{fields}\n", f.anchor(HOST));
            assert_eq!(
                f.verify(&file, PORT, &f.valid()).unwrap_err().to_string(),
                format!("Invalid {marker} key in known_hosts for {HOST}")
            );
        }
    }
}

#[test]
fn replacing_plain_key_never_reformats_marker_lines() {
    let f = Fixture::new();
    let ca = f.anchor(HOST).replace('\n', "\r\n");
    let revoked = format!(
        "\t@revoked {HOST} {}   \r\n",
        f.other_ca.public_key().to_openssh().unwrap()
    );
    let old = format!("{ca}{HOST} old key\n{revoked}");
    let new = format!("{HOST} new key");
    assert_eq!(
        rewrite_known_hosts_contents(&old, HOST, PORT, &new),
        format!("{ca}{revoked}{new}\n")
    );
}

#[test]
fn appending_separates_an_unterminated_marker_without_changing_its_policy() {
    let f = Fixture::new();
    let path = f.dir.path().join("known_hosts");
    let ca = f.anchor(HOST).trim_end().to_owned();
    let plain = format!("{HOST} {}\n", f.subject.public_key().to_openssh().unwrap());
    std::fs::write(&path, &ca).unwrap();
    append_known_host(&path, &plain).unwrap();
    let bytes = std::fs::read_to_string(&path).unwrap();
    assert_eq!(bytes, format!("{ca}\n{plain}"));
    assert!(matches!(
        f.verify(&bytes, PORT, &f.valid()),
        Ok(HostKeyStatus::Trusted)
    ));
}

#[test]
fn rotating_a_wildcard_pin_keeps_the_other_hosts() {
    let f = Fixture::new();
    let old = format!(
        "\t*.example.test {}\n",
        f.subject.public_key().to_openssh().unwrap()
    );
    let new = format!("{HOST} {}", f.ca.public_key().to_openssh().unwrap());
    let updated = parse_known_hosts_str(&rewrite_known_hosts_contents(&old, HOST, PORT, &new));
    assert!(matches!(
        classify_host_key(&updated, HOST, PORT, f.ca.public_key()),
        HostKeyStatus::Trusted
    ));
    assert!(matches!(
        classify_host_key(&updated, HOST, PORT, f.subject.public_key()),
        HostKeyStatus::Changed { .. }
    ));
    assert!(matches!(
        classify_host_key(&updated, "other.example.test", PORT, f.subject.public_key()),
        HostKeyStatus::Trusted
    ));
}

#[test]
fn rekey_checks_revocation_without_expiring_the_original_certificate() {
    let f = Fixture::new();
    let path = f.dir.path().join("hosts");
    std::fs::write(&path, f.anchor(HOST)).unwrap();
    // The first exchange happened at time 2, inside the validity period.
    let cert = f.certificate(&f.ca, CertType::Host, Some(HOST), (1, 3), false);
    let mut verifier = HostVerifier::load_at(&path, HOST, PORT).unwrap();
    assert!(matches!(
        classify_presented_key(&verifier.db, HOST, PORT, &cert, 2),
        Ok(HostKeyStatus::Trusted)
    ));
    verifier.initial_identity = Some(Box::new(cert));
    verifier.kex_done().unwrap();
    verifier.kex_done().unwrap();

    // Replacing the CA without revoking the old one is not a revocation.
    let other = f.other_ca.public_key().to_openssh().unwrap();
    std::fs::write(&path, format!("@cert-authority {HOST} {other}\n")).unwrap();
    verifier.kex_done().unwrap();

    let revoked = f.ca.public_key().to_openssh().unwrap();
    std::fs::write(&path, format!("@revoked {HOST} {revoked}\n")).unwrap();
    assert!(verifier.kex_done().is_err());
}
