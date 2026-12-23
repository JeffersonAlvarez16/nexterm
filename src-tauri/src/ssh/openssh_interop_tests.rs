//! Opt-in, local OpenSSH interoperability check. No system configuration or
//! authentication data is used or changed by the fixture.

use std::io::{Read, Write};
use std::os::unix::fs::{symlink, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use russh::keys::ssh_key::{
    certificate::{Builder, CertType},
    Algorithm, EcdsaCurve, LineEnding, PrivateKey,
};
use tokio::sync::mpsc;

use crate::profile::{ConnectionProfile, JumpAuthConfig, ProxyJumpConfig};
use crate::ssh::sftp::safe_replace::{replace, Confirmations, Outcome, Replacement};
use crate::ssh::{exec, keys, known_hosts, session, sftp, terminal};
use crate::state::SessionHandle;

const CHILD_HOME: &str = "NEXTERM_OPENSSH_TEST_HOME";
const HOST: &str = "127.0.0.1";

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private_key(home: &Path, name: &str, key: &PrivateKey) -> PathBuf {
    let path = home.join(name);
    std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap()
        .write_all(key.to_openssh(LineEnding::LF).unwrap().as_bytes())
        .unwrap();
    path
}

fn command(program: &str, home: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin:/usr/sbin")
        .stdin(Stdio::null());
    command
}

fn host_ca(home: &Path) -> PrivateKey {
    let mut rng = ssh_rand::rng();
    let ca = PrivateKey::random(&mut rng, Algorithm::Ed25519).unwrap();
    let key = PrivateKey::random(&mut rng, Algorithm::Ed25519).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut certificate = Builder::new_with_random_nonce(
        &mut rng,
        key.public_key().key_data().clone(),
        now - 60,
        now + 600,
    )
    .unwrap();
    certificate
        .cert_type(CertType::Host)
        .unwrap()
        .valid_principal(HOST)
        .unwrap();
    std::fs::write(
        home.join("host-cert.pub"),
        certificate.sign(&ca).unwrap().to_openssh().unwrap(),
    )
    .unwrap();
    private_key(home, "host", &key);
    ca
}

async fn daemon(home: &Path, permit_port: Option<u16>) -> (u16, Process) {
    let port = std::net::TcpListener::bind((HOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let config = home.join(format!("sshd-{port}.conf"));
    let log = home.join(format!("sshd-{port}.log"));
    let dir = home.display();
    let permit_open =
        permit_port.map_or_else(|| "none".to_string(), |port| format!("{HOST}:{port}"));
    std::fs::write(
        &config,
        format!(
            "\
        Port {port}\nListenAddress {HOST}\nPidFile {dir}/sshd-{port}.pid\n\
        HostKey {dir}/host\nHostCertificate {dir}/host-cert.pub\n\
        AuthorizedKeysFile {dir}/authorized_keys\nStrictModes no\n\
        PubkeyAuthentication yes\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
        UsePAM no\nPermitUserRC no\nPermitUserEnvironment no\n\
        PermitOpen {permit_open}\nAllowTcpForwarding local\n\
        SetEnv HOME={dir} ZDOTDIR={dir} TMPDIR={dir}\nSubsystem sftp internal-sftp\n"
        ),
    )
    .unwrap();
    let mut daemon = Process(
        command("/usr/sbin/sshd", home)
            .arg("-D")
            .arg("-f")
            .arg(&config)
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    for _ in 0..80 {
        if tokio::net::TcpStream::connect((HOST, port)).await.is_ok() {
            return (port, daemon);
        }
        if daemon.0.try_wait().unwrap().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let error = std::fs::read_to_string(log)
        .unwrap_or_default()
        .replace(&dir.to_string(), "<fixture>");
    panic!("local sshd did not listen: {error}");
}

async fn connect(port: u16, bastion: Option<session::BastionConnection>) -> SessionHandle {
    let profile = ConnectionProfile {
        host: HOST.to_string(),
        port,
        ..Default::default()
    };
    let (_, handshake, mut channels) = session::prepare_connection(&profile);
    let result = tokio::select! {
        result = session::do_handshake(handshake, &profile, bastion) => result,
        Ok(_) = &mut channels.hk_request_rx => panic!("a known CA unexpectedly prompted to trust"),
    };
    result.expect("OpenSSH certificate handshake")
}

#[tokio::test]
#[ignore = "opt-in local OpenSSH interoperability, requires sshd and ssh-agent"]
async fn openssh_loopback_interop() {
    let Some(home) = std::env::var_os(CHILD_HOME).map(PathBuf::from) else {
        let home = tempfile::Builder::new()
            .prefix("nx-sshd-")
            .tempdir_in("/tmp")
            .unwrap();
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ssh::openssh_interop_tests::openssh_loopback_interop",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD_HOME, home.path())
            .env("HOME", home.path())
            .env("SSH_AUTH_SOCK", home.path().join("agent.sock"))
            .output()
            .unwrap();
        // Forward only diagnostics from the isolated fixture.
        print!("{}", String::from_utf8_lossy(&result.stdout));
        let stderr = String::from_utf8_lossy(&result.stderr);
        let stderr = std::env::var("USER")
            .ok()
            .filter(|name| !name.is_empty())
            .map_or_else(
                || stderr.to_string(),
                |name| stderr.replace(&name, "<user>"),
            );
        assert!(result.status.success(), "{stderr}");
        return;
    };
    assert_eq!(std::env::var_os("HOME").as_deref(), Some(home.as_os_str()));
    let home = home.as_path();
    let ca = host_ca(home);
    let mut rng = ssh_rand::rng();
    let ed = PrivateKey::random(&mut rng, Algorithm::Ed25519).unwrap();
    let rsa = keys::load_private_key(
        &private_key(
            home,
            "rsa",
            &PrivateKey::random(&mut rng, Algorithm::Rsa { hash: None }).unwrap(),
        ),
        None,
    )
    .unwrap();
    let ecdsa = PrivateKey::random(
        &mut rng,
        Algorithm::Ecdsa {
            curve: EcdsaCurve::NistP256,
        },
    )
    .unwrap();
    let authorized = [&ed, &rsa, &ecdsa]
        .map(|key| key.public_key().to_openssh().unwrap())
        .join("\n");
    std::fs::write(home.join("authorized_keys"), format!("{authorized}\n")).unwrap();
    let encrypted = private_key(
        home,
        "encrypted-user",
        &ed.encrypt(&mut rng, "fixture-passphrase").unwrap(),
    );
    let encrypted = keys::load_private_key(&encrypted, Some("fixture-passphrase")).unwrap();
    let agent_key = private_key(home, "agent-key", &ed);
    drop(rng);

    let (port, _server) = daemon(home, None).await;
    let (jump_port, _jump) = daemon(home, Some(port)).await;
    let known_hosts = known_hosts::known_hosts_path();
    assert_eq!(known_hosts, home.join(".ssh/known_hosts"));
    std::fs::create_dir(known_hosts.parent().unwrap()).unwrap();
    let ca_line = ca.public_key().to_openssh().unwrap();
    let policy = format!("@cert-authority [{HOST}]:{port},[{HOST}]:{jump_port} {ca_line}\n");
    std::fs::write(&known_hosts, &policy).unwrap();
    let username = std::env::var("USER").expect("test requires the invoking local user");

    for (label, key) in [
        ("Ed25519", ed.clone()),
        ("RSA", rsa),
        ("ECDSA", ecdsa),
        ("encrypted key", encrypted),
    ] {
        let mut handle = connect(port, None).await;
        session::authenticate(
            &mut handle,
            session::AuthMethod::PublicKey { key: Box::new(key) },
            &username,
            None,
        )
        .await
        .unwrap();
        println!("OpenSSH: {label} + host certificate OK");
    }

    let socket = home.join("agent.sock");
    let _agent = Process(
        command("/usr/bin/ssh-agent", home)
            .arg("-D")
            .arg("-a")
            .arg(&socket)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    for _ in 0..80 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(command("/usr/bin/ssh-add", home)
        .env("SSH_AUTH_SOCK", &socket)
        .arg("-q")
        .arg(agent_key)
        .status()
        .unwrap()
        .success());
    let key_path = private_key(home, "connection-test-key", &ed);
    let tested = crate::commands::connection::test_connection(
        HOST.into(),
        port,
        username.clone(),
        "publicKey".into(),
        None,
        Some(key_path.to_string_lossy().into_owned()),
    )
    .await
    .unwrap();
    assert!(tested.authenticated && tested.host_key == "trusted");
    println!("OpenSSH: test_connection trusts the certificate before authenticating");

    let mut handle = connect(port, None).await;
    session::authenticate(
        &mut handle,
        session::AuthMethod::Agent {
            key_id: Some(known_hosts::fingerprint(ed.public_key())),
        },
        &username,
        None,
    )
    .await
    .unwrap();
    println!("OpenSSH: pinned agent key OK");

    let jump_key = private_key(home, "bastion-key", &ed);
    let jump = ProxyJumpConfig {
        id: uuid::Uuid::new_v4(),
        host: HOST.into(),
        port: jump_port,
        user: username.clone(),
        auth_method: JumpAuthConfig::PublicKey {
            private_key_path: jump_key.to_string_lossy().into_owned(),
            passphrase_in_keychain: false,
        },
    };
    let (bastion, _) = session::authenticate_bastion(&jump, None, Ok(None))
        .await
        .unwrap();
    let tunnel = session::prepare_bastion_channel(bastion, &jump, HOST, port)
        .await
        .unwrap();
    let mut handle = connect(port, Some(tunnel)).await;
    session::authenticate(
        &mut handle,
        session::AuthMethod::PublicKey { key: Box::new(ed) },
        &username,
        None,
    )
    .await
    .unwrap();
    let ssh = handle.ssh_handle.as_ref().unwrap();
    let channel = session::open_ssh_channel(ssh, &handle.cancel_token)
        .await
        .unwrap();
    let output = exec::run_on_channel(
        channel,
        "printf fixture-output; exit 7",
        exec::ExecOptions::default(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            output.stdout.as_str(),
            output.stderr.as_str(),
            output.exit_code
        ),
        ("fixture-output", "", Some(7))
    );
    println!("OpenSSH: host-certified bastion/direct-tcpip and exec exit 7 OK");

    let files = sftp::open_sftp(ssh, &handle.cancel_token).await.unwrap();
    let path = home.join("sftp-probe");
    let path = path.to_str().unwrap();
    files.write(path, b"SFTP fixture").await.unwrap();
    assert_eq!(files.read(path).await.unwrap(), b"SFTP fixture");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let mut running_reader = std::fs::File::open(path).unwrap();
    let link = home.join("sftp-link");
    symlink("sftp-probe", &link).unwrap();
    let opened_canonical = files.canonicalize(path).await.unwrap();
    let stream = sftp::open_sftp_stream(ssh, &handle.cancel_token)
        .await
        .unwrap();
    let outcome = replace(
        stream,
        Replacement {
            path: link.to_str().unwrap(),
            opened_canonical_path: Some(std::str::from_utf8(opened_canonical.as_bytes()).unwrap()),
            opened: b"SFTP fixture",
            new: b"updated fixture",
            confirmations: Confirmations::default(),
        },
        |_| {},
        &handle.cancel_token,
    )
    .await;
    let Outcome::Saved { backup_path } = outcome else {
        panic!("OpenSSH safe replacement: {outcome:?}")
    };
    assert_eq!(files.read(path).await.unwrap(), b"updated fixture");
    assert_eq!(files.read(&backup_path).await.unwrap(), b"SFTP fixture");
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("sftp-probe"));
    for saved_path in [path, backup_path.as_str()] {
        assert_eq!(
            std::fs::metadata(saved_path).unwrap().permissions().mode() & 0o7777,
            0o640
        );
    }
    let mut old_contents = Vec::new();
    running_reader.read_to_end(&mut old_contents).unwrap();
    assert_eq!(old_contents, b"SFTP fixture");
    files.remove_file(path).await.unwrap();
    files.close().await.unwrap();
    println!("OpenSSH: SFTP round trip and atomic save through a symlink OK");

    let (tx, mut rx) = mpsc::unbounded_channel();
    let ipc = tauri::ipc::Channel::new(move |body: tauri::ipc::InvokeResponseBody| {
        let _ = tx.send(body.deserialize::<serde_json::Value>().unwrap());
        Ok(())
    });
    let pty = terminal::open_pty(ssh, &handle.cancel_token, 80, 24, ipc)
        .await
        .unwrap();
    terminal::write_data(&pty.command_tx, b"printf '%s%s\\n' pty- fixture; exit 7\n")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(8), async {
        let mut bytes = Vec::new();
        while let Some(event) = rx.recv().await {
            match event["event"].as_str() {
                Some("output") => bytes.extend(
                    serde_json::from_value::<Vec<u8>>(event["data"]["data"].clone()).unwrap(),
                ),
                Some("closed") => {
                    assert!(bytes
                        .windows(b"pty-fixture".len())
                        .any(|bytes| bytes == b"pty-fixture"));
                    assert_eq!(event["data"]["reason"], "Process exited with code 7");
                    return;
                }
                _ => panic!("unexpected terminal event"),
            }
        }
        panic!("no terminal exit event");
    })
    .await
    .unwrap();
    println!("OpenSSH: interactive PTY exit 7 OK");
    crate::commands::archive::tests::real_sshd_round_trip(home, handle).await;

    std::fs::write(
        &known_hosts,
        format!("{policy}@revoked [{HOST}]:{port},[{HOST}]:{jump_port} {ca_line}\n"),
    )
    .unwrap();
    let tested = crate::commands::connection::test_connection(
        HOST.into(),
        port,
        username,
        "publicKey".into(),
        None,
        Some(key_path.to_string_lossy().into_owned()),
    )
    .await
    .unwrap();
    assert!(!tested.authenticated && tested.host_key == "revoked");
    assert!(
        matches!(session::authenticate_bastion(&jump, None, Ok(None)).await, Err(ref err) if err.to_string().contains("REVOKED"))
    );
    println!("OpenSSH: revoked signing CA refused on target and bastion");
}
