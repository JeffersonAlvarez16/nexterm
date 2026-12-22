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
