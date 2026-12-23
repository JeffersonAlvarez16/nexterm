use super::*;
use crate::profile::{AuthMethodConfig, ConnectionProfile, Environment, UserCredential};
use russh::{keys::PrivateKey, server};
use std::borrow::Cow;

fn profile() -> ConnectionProfile {
    ConnectionProfile {
        name: "Build box".into(),
        host: "build.example".into(),
        port: 22,
        users: vec![UserCredential {
            id: Uuid::new_v4(),
            username: "deploy".into(),
            auth_method: AuthMethodConfig::Password,
            is_default: true,
        }],
        ..Default::default()
    }
}

async fn set_profiles(desktop: &Desktop, next: Vec<ConnectionProfile>) {
    let mut profiles = desktop.app.profiles.lock().await;
    desktop.app.remote.sync_profiles(&next).await;
    *profiles = next;
}

async fn request(phone: &mut UnixStream, frame: Value) -> Value {
    send(phone, frame).await;
    read_control(phone).await
}

async fn list(phone: &mut UnixStream, rid: &str) -> Value {
    request(
        phone,
        json!({"type":"request","rid":rid,"op":"profiles.list"}),
    )
    .await
}

fn open(rid: &str, id: &Value) -> Value {
    json!({"type":"request","rid":rid,"op":"session.open","params":{"profile":id}})
}

fn error(rid: &str, code: &str) -> Value {
    json!({"type":"response","rid":rid,"error":{"code":code}})
}

#[tokio::test]
async fn profiles_list_contract_rows_and_alias_isolation() {
    let desktop = Desktop::new().await;
    let mut saved = profile();
    let mut second = saved.users[0].clone();
    second.id = Uuid::new_v4();
    second.username = "operator".into();
    saved.users.push(second);
    let mut staging = profile();
    staging.name = "a".repeat(129);
    staging.host = "🙂".repeat(129);
    staging.users[0].username = "é".repeat(129);
    staging.environment = Some(Environment::Staging);
    set_profiles(&desktop, vec![saved.clone(), staging]).await;
    let first = desktop.pair().await;
    let second = desktop.pair().await;
    let mut phone = authenticate(&desktop, &first).await;
    let listing = list(&mut phone, "p1").await;
    let rows = &listing["result"]["profiles"];
    let ids = [
        rows[0]["id"].clone(),
        rows[1]["id"].clone(),
        rows[2]["id"].clone(),
    ];
    assert_eq!(
        listing,
        json!({"type":"response","rid":"p1","result":{"locked":false,"next":null,"profiles":[
            {"id":ids[0],"profileLabel":"Build box","user":"deploy","host":"build.example","port":22,"production":false,"protected":true,"connected":false,"sessions":[]},
            {"id":ids[1],"profileLabel":"Build box","user":"operator","host":"build.example","port":22,"production":false,"protected":true,"connected":false,"sessions":[]},
            {"id":ids[2],"profileLabel":"a".repeat(128),"user":"é".repeat(128),"host":"🙂".repeat(128),"port":22,"production":false,"protected":false,"connected":false,"sessions":[]}
        ]}})
    );
    for id in &ids {
        assert_ne!(Uuid::parse_str(id.as_str().unwrap()).unwrap(), saved.id);
    }
    assert_eq!(list(&mut phone, "again").await["result"], listing["result"]);
    assert_eq!(request(&mut phone, json!({"type":"request","rid":"terminal","op":"terminal.open","params":{"session":ids[0],"cols":80,"rows":24}})).await, error("terminal", "FORBIDDEN"));
    send(
        &mut phone,
        json!({"type":"request","rid":"old","op":"sessions.list"}),
    )
    .await;
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"response","rid":"old","result":{"sessions":[]}})
    );
    let mut other = authenticate(&desktop, &second).await;
    assert_eq!(
        request(&mut other, open("foreign", &ids[0])).await,
        error("foreign", "FORBIDDEN")
    );
    assert_ne!(
        list(&mut other, "other").await["result"]["profiles"][0]["id"],
        ids[0]
    );
    assert!(desktop.app.sessions.lock().await.is_empty());
}

#[tokio::test]
async fn profiles_list_pages_and_invalidated_cursors() {
    let desktop = Desktop::new().await;
    let rows: Vec<_> = (0..51)
        .map(|i| ConnectionProfile {
            name: i.to_string(),
            display_order: i,
            ..profile()
        })
        .collect();
    set_profiles(&desktop, rows.clone()).await;
    let device = desktop.pair().await;
    let mut phone = authenticate(&desktop, &device).await;
    let first = list(&mut phone, "p1").await;
    let next = first["result"]["next"].as_str().expect("next page");
    assert!(!next.is_empty() && next.chars().count() <= 128);
    let rows = first["result"]["profiles"].as_array().unwrap();
    assert_eq!(rows.len(), 50);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["profileLabel"], index.to_string());
    }
    let page =
        |rid| json!({"type":"request","rid":rid,"op":"profiles.list","params":{"cursor":next}});
    let last = request(&mut phone, page("p2")).await;
    assert_eq!(last["result"]["profiles"].as_array().unwrap().len(), 1);
    assert_eq!(last["result"]["profiles"][0]["profileLabel"], "50");
    assert_eq!(last["result"]["next"], Value::Null);
    set_profiles(&desktop, vec![profile()]).await;
    assert_eq!(
        request(&mut phone, page("stale")).await,
        error("stale", "INVALID_PARAMS")
    );
    assert_eq!(
        request(&mut phone, open("gone", &rows[0]["id"])).await,
        error("gone", "PROFILE_GONE")
    );
}

#[tokio::test]
async fn profiles_list_locked_but_open_denied() {
    let desktop = Desktop::new().await;
    set_profiles(&desktop, vec![profile()]).await;
    let device = desktop.pair().await;
    lock_vault_at(&desktop.app).await;
    let mut phone = authenticate(&desktop, &device).await;
    let listing = list(&mut phone, "p1").await;
    assert_eq!(listing["result"]["locked"], true);
    assert_eq!(listing["result"]["profiles"][0]["connected"], false);
    assert_eq!(
        request(
            &mut phone,
            open("o1", &listing["result"]["profiles"][0]["id"])
        )
        .await,
        error("o1", "VAULT_LOCKED")
    );
    assert!(desktop.app.sessions.lock().await.is_empty());
}

struct Target {
    accepted: Option<oneshot::Sender<()>>,
    release: Option<oneshot::Receiver<()>>,
}

impl server::Handler for Target {
    type Error = russh::Error;

    async fn auth_password(
        &mut self,
        user: &str,
        value: &str,
    ) -> Result<server::Auth, Self::Error> {
        if let Some(accepted) = self.accepted.take() {
            let _ = accepted.send(());
        }
        if let Some(release) = self.release.take() {
            let _ = release.await;
        }
        Ok(if user == "deploy" && value == "synthetic login" {
            server::Auth::Accept
        } else {
            server::Auth::reject()
        })
    }

    async fn auth_keyboard_interactive(
        &mut self,
        _: &str,
        _: &str,
        _: Option<server::Response<'_>>,
    ) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Partial {
            name: Cow::Borrowed("synthetic server detail"),
            instructions: Cow::Borrowed("synthetic server instructions"),
            prompts: Cow::Owned(vec![(Cow::Borrowed("Password:"), false)]),
        })
    }
}

fn key() -> PrivateKey {
    PrivateKey::random(&mut ssh_rand::rng(), russh::keys::Algorithm::Ed25519).unwrap()
}

async fn target(
    desktop: &Desktop,
    environment: Option<Environment>,
    method: AuthMethodConfig,
    pin: &str,
    saved_password: Option<&str>,
    stalled: bool,
) -> (
    ConnectionProfile,
    oneshot::Receiver<()>,
    oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server_key = key();
    let trusted = match pin {
        "trusted" => server_key.clone(),
        "changed" => key(),
        _ => server_key.clone(),
    };
    let known_hosts = desktop.data.join("test-known-hosts");
    if pin != "unknown" {
        std::fs::write(
            &known_hosts,
            format!(
                "[{}]:{} {}\n",
                address.ip(),
                address.port(),
                trusted.public_key().to_openssh().unwrap()
            ),
        )
        .unwrap();
    }
    #[cfg(unix)]
    if pin == "denied" {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&known_hosts, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    let mut saved = profile();
    saved.host = address.ip().to_string();
    saved.port = address.port();
    saved.environment = environment;
    saved.users[0].auth_method = method;
    if let Some(value) = saved_password {
        let key =
            crate::commands::vault::vault_key(&saved.id, Some(&saved.users[0].id), "password");
        desktop
            .app
            .vault
            .lock()
            .await
            .as_mut()
            .unwrap()
            .store(&key, value)
            .unwrap();
    }
    set_profiles(desktop, vec![saved.clone()]).await;
    let (accepted, entered) = oneshot::channel();
    let (resume, release) = oneshot::channel();
    let worker = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let config = Arc::new(server::Config {
            keys: vec![server_key],
            auth_rejection_time: Duration::ZERO,
            ..Default::default()
        });
        if let Ok(running) = server::run_stream(
            config,
            socket,
            Target {
                accepted: Some(accepted),
                release: stalled.then_some(release),
            },
        )
        .await
        {
            let _ = running.await;
        }
    });
    (saved, entered, resume, worker)
}

#[tokio::test]
async fn session_open_existing_and_new_share_the_legacy_row() {
    for environment in [Some(Environment::Production), None] {
        let desktop = Desktop::new().await;
        let (_, _, _, worker) = target(
            &desktop,
            environment,
            AuthMethodConfig::Password,
            "trusted",
            Some("synthetic login"),
            false,
        )
        .await;
        let device = desktop.pair().await;
        let mut phone = authenticate(&desktop, &device).await;
        let listing = list(&mut phone, "p1").await;
        let id = &listing["result"]["profiles"][0]["id"];
        let reply = request(&mut phone, open("o1", id)).await;
        let session = &reply["result"]["session"];
        Uuid::parse_str(session["id"].as_str().expect("session alias")).unwrap();
        assert_ne!(session["id"], *id);
        let expected = json!({"id":session["id"],"profileLabel":"Build box","host":"127.0.0.1","production":environment.is_some(),"protected":true,"sftpRead":true,"sftpWrite":true});
        assert_eq!(
            reply,
            json!({"type":"response","rid":"o1","result":{"session":expected}})
        );
        assert_eq!(
            request(&mut phone, open("reuse", id)).await,
            json!({"type":"response","rid":"reuse","result":{"session":expected}})
        );
        assert_eq!(
            request(
                &mut phone,
                json!({"type":"request","rid":"legacy","op":"sessions.list"})
            )
            .await,
            json!({"type":"response","rid":"legacy","result":{"sessions":[expected]}})
        );
        let connected = list(&mut phone, "connected").await;
        assert_eq!(connected["result"]["profiles"][0]["connected"], true);
        assert_eq!(
            connected["result"]["profiles"][0]["sessions"],
            json!([session["id"]])
        );
        worker.abort();
    }
}

#[tokio::test]
async fn session_open_never_answers_prompts_or_sends_server_details() {
    // The passphrase fixture belongs to this test, not the user's key directory.
    let key_dir = tempfile::tempdir().unwrap();
    let key_file = key_dir.path().join("fixture-key");
    let encrypted = key()
        .encrypt(&mut ssh_rand::rng(), "synthetic passphrase")
        .unwrap()
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .unwrap();
    std::fs::write(&key_file, encrypted.as_bytes()).unwrap();
    let encrypted_key = AuthMethodConfig::PublicKey {
        private_key_path: key_file.to_str().unwrap().to_owned(),
        passphrase_in_keychain: false,
    };
    for (pin, method, password, code, reason) in [
        (
            "unknown",
            AuthMethodConfig::Password,
            Some("synthetic login"),
            "NEEDS_DESKTOP",
            "host_key",
        ),
        (
            "changed",
            AuthMethodConfig::Password,
            Some("synthetic login"),
            "NEEDS_DESKTOP",
            "host_key",
        ),
        (
            "denied",
            AuthMethodConfig::Password,
            Some("synthetic login"),
            "NEEDS_DESKTOP",
            "known_hosts",
        ),
        (
            "trusted",
            AuthMethodConfig::Password,
            None,
            "NEEDS_DESKTOP",
            "credentials",
        ),
        (
            "trusted",
            encrypted_key,
            None,
            "NEEDS_DESKTOP",
            "credentials",
        ),
        (
            "trusted",
            AuthMethodConfig::KeyboardInteractive,
            Some("synthetic login"),
            "NEEDS_DESKTOP",
            "mfa",
        ),
        (
            "trusted",
            AuthMethodConfig::Password,
            Some("synthetic rejection"),
            "CONNECT_FAILED",
            "",
        ),
    ] {
        let desktop = Desktop::new().await;
        let (_, _, _, worker) = target(&desktop, None, method, pin, password, false).await;
        let device = desktop.pair().await;
        let trust = desktop.data.join("test-known-hosts");
        let vault = desktop.data.join("vault.json");
        let trust_before = std::fs::read(&trust).ok();
        let vault_before = std::fs::read(&vault).unwrap();
        let mut phone = authenticate(&desktop, &device).await;
        let listing = list(&mut phone, "p1").await;
        let id = &listing["result"]["profiles"][0]["id"];
        let expected = if reason.is_empty() {
            error("o1", code)
        } else {
            json!({"type":"response","rid":"o1","error":{"code":code,"reason":reason}})
        };
        assert_eq!(request(&mut phone, open("o1", id)).await, expected);
        assert_eq!(list(&mut phone, "after").await["result"], listing["result"]);
        assert!(desktop.app.sessions.lock().await.is_empty());
        assert_eq!(std::fs::read(&trust).ok(), trust_before);
        assert_eq!(std::fs::read(&vault).unwrap(), vault_before);
        worker.abort();
    }
}

#[tokio::test]
async fn session_open_cancel_is_responsive_and_closes_the_late_connection() {
    let desktop = Desktop::new().await;
    let (_, entered, resume, worker) = target(
        &desktop,
        None,
        AuthMethodConfig::Password,
        "trusted",
        Some("synthetic login"),
        true,
    )
    .await;
    let device = desktop.pair().await;
    let mut phone = authenticate(&desktop, &device).await;
    let listing = list(&mut phone, "p1").await;
    let id = &listing["result"]["profiles"][0]["id"];
    assert_ne!(*id, Value::Null, "profile must be available before dialing");
    send(&mut phone, open("o1", id)).await;
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        request(&mut phone, open("other", id)).await,
        error("other", "BACKPRESSURE")
    );
    assert_eq!(
        request(&mut phone, json!({"type":"ping"})).await,
        json!({"type":"pong"})
    );
    assert_eq!(
        request(&mut phone, json!({"type":"cancel","rid":"o1"})).await,
        error("o1", "CANCELED")
    );
    let _ = resume.send(());
    tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .expect("the late connection must close")
        .unwrap();
    assert_eq!(list(&mut phone, "after").await["result"], listing["result"]);
    assert!(desktop.app.sessions.lock().await.is_empty());
}

#[tokio::test]
async fn session_open_validates_parameters_and_profile_revisions() {
    let desktop = Desktop::new().await;
    let mut saved = profile();
    set_profiles(&desktop, vec![saved.clone()]).await;
    let device = desktop.pair().await;
    let mut phone = authenticate(&desktop, &device).await;
    let before = list(&mut phone, "p1").await;
    let id = before["result"]["profiles"][0]["id"].clone();
    assert_eq!(request(&mut phone, json!({"type":"request","rid":"secret","op":"session.open","params":{"profile":id,"password":"not an accepted input"}})).await, error("secret", "INVALID_PARAMS"));
    assert_eq!(
        request(&mut phone, open("missing", &json!(Uuid::new_v4()))).await,
        error("missing", "FORBIDDEN")
    );
    assert_eq!(
        request(&mut phone, open("malformed", &json!("not a UUID"))).await,
        error("malformed", "INVALID_PARAMS")
    );
    assert_eq!(request(&mut phone, json!({"type":"request","rid":"cursor","op":"profiles.list","params":{"cursor":"a".repeat(129)}})).await, error("cursor", "INVALID_PARAMS"));
    saved.name = "Updated label".into();
    set_profiles(&desktop, vec![saved.clone()]).await;
    assert_eq!(
        request(&mut phone, open("edited", &id)).await,
        error("edited", "PROFILE_GONE")
    );
    assert_eq!(
        list(&mut phone, "same-alias").await["result"]["profiles"][0]["id"],
        id
    );
    saved.environment = Some(Environment::Production);
    set_profiles(&desktop, vec![saved]).await;
    assert_eq!(
        request(&mut phone, open("classified", &id)).await,
        error("classified", "PROFILE_GONE")
    );
    assert_ne!(
        list(&mut phone, "new-alias").await["result"]["profiles"][0]["id"],
        id
    );
    assert!(desktop.app.sessions.lock().await.is_empty());
}

#[tokio::test]
async fn profiles_list_bounds_frames_with_escaped_unicode_scalars() {
    let desktop = Desktop::new().await;
    let rows = (0..50)
        .map(|_| {
            let mut row = profile();
            row.name = "\u{0001}".repeat(128);
            row.host = "\u{0002}".repeat(128);
            row.users[0].username = "\u{0003}".repeat(128);
            row
        })
        .collect();
    set_profiles(&desktop, rows).await;
    let device = desktop.pair().await;
    let mut phone = authenticate(&desktop, &device).await;
    let first = list(&mut phone, "p1").await;
    let count = first["result"]["profiles"].as_array().unwrap().len();
    assert!((1..50).contains(&count), "page split at the frame limit");
    let last = request(&mut phone, json!({"type":"request","rid":"p2","op":"profiles.list","params":{"cursor": first["result"]["next"]}})).await;
    assert_eq!(
        last["result"]["profiles"].as_array().unwrap().len() + count,
        50
    );
    assert_eq!(last["result"]["next"], Value::Null);
}

#[tokio::test]
async fn profiles_list_session_aliases_are_capped_and_match_the_legacy_list_even_locked() {
    let desktop = Desktop::new().await;
    let saved = profile();
    set_profiles(&desktop, vec![saved.clone()]).await;
    let (ssh, _, _) = make_test_ssh(false, false).await;
    let gate = desktop.app.remote.gate().await.unwrap();
    for _ in 0..9 {
        let id = Uuid::new_v4();
        let mut handle = crate::state::test_connected_session(id);
        handle.profile = saved.clone();
        handle.user_id = saved.users[0].id;
        handle.username = saved.users[0].username.clone();
        desktop.app.sessions.lock().await.insert(id, handle);
        gate.policy.fixture.lock().unwrap().insert(id, ssh.clone());
    }
    let device = desktop.pair().await;
    lock_vault_at(&desktop.app).await;
    let mut phone = authenticate(&desktop, &device).await;
    let legacy = request(
        &mut phone,
        json!({"type":"request","rid":"legacy","op":"sessions.list"}),
    )
    .await;
    let rows = legacy["result"]["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 9);
    let result = list(&mut phone, "p1").await;
    assert_eq!(result["result"]["locked"], true);
    let projection = &result["result"]["profiles"][0];
    assert_eq!(projection["connected"], true);
    let aliases = projection["sessions"].as_array().unwrap();
    assert_eq!(aliases.len(), 8);
    for alias in aliases {
        assert!(rows.iter().any(|row| row["id"] == *alias));
    }
}

#[tokio::test]
async fn session_open_cancels_on_each_ownership_loss_and_drops_late_success() {
    for cause in [
        "link", "revoke", "disable", "lock", "reset", "edit", "delete", "exit",
    ] {
        let desktop = Desktop::new().await;
        let (mut saved, entered, resume, worker) = target(
            &desktop,
            None,
            AuthMethodConfig::Password,
            "trusted",
            Some("synthetic login"),
            true,
        )
        .await;
        let device = desktop.pair().await;
        let mut phone = authenticate(&desktop, &device).await;
        let listing = list(&mut phone, "p1").await;
        let id = &listing["result"]["profiles"][0]["id"];
        assert_ne!(*id, Value::Null, "{cause}");
        send(&mut phone, open("o1", id)).await;
        tokio::time::timeout(Duration::from_secs(5), entered)
            .await
            .unwrap()
            .unwrap();
        assert!(
            desktop.app.work.review(|_| true).1,
            "{cause} must count as native exit work"
        );
        match cause {
            "link" => {
                phone.shutdown().await.unwrap();
                eof(&mut phone).await;
            }
            "revoke" => {
                desktop.app.remote.revoke(device.id).await.unwrap();
                eof(&mut phone).await;
            }
            "disable" => {
                desktop.app.remote.disable(&desktop.data).await.unwrap();
                eof(&mut phone).await;
            }
            "lock" => {
                lock_vault_at(&desktop.app).await;
                assert_eq!(read_control(&mut phone).await, error("o1", "VAULT_LOCKED"));
            }
            "reset" => {
                reset_vault_at(&desktop.app, &desktop.data).await.unwrap();
                eof(&mut phone).await;
            }
            "edit" => {
                saved.name = "Edited during authentication".into();
                set_profiles(&desktop, vec![saved]).await;
                assert_eq!(read_control(&mut phone).await, error("o1", "PROFILE_GONE"));
            }
            "delete" => {
                set_profiles(&desktop, Vec::new()).await;
                assert_eq!(read_control(&mut phone).await, error("o1", "PROFILE_GONE"));
            }
            "exit" => {
                desktop.app.work.drain().await;
                assert_eq!(read_control(&mut phone).await, error("o1", "CANCELED"));
            }
            _ => unreachable!(),
        }
        let _ = resume.send(());
        tokio::time::timeout(Duration::from_secs(5), worker)
            .await
            .expect("late connection closed")
            .unwrap();
        assert!(desktop.app.sessions.lock().await.is_empty(), "{cause}");
        assert!(
            !desktop.app.work.review(|_| true).1,
            "{cause} left native work registered"
        );
    }
}

#[tokio::test]
async fn session_open_reuses_the_desktop_winner_without_adopting_the_phone_transport() {
    let desktop = Desktop::new().await;
    let (saved, entered, resume, worker) = target(
        &desktop,
        None,
        AuthMethodConfig::Password,
        "trusted",
        Some("synthetic login"),
        true,
    )
    .await;
    let device = desktop.pair().await;
    let mut phone = authenticate(&desktop, &device).await;
    let listed = list(&mut phone, "p1").await;
    let id = &listed["result"]["profiles"][0]["id"];
    send(&mut phone, open("o1", id)).await;
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    let desktop_attempt = desktop
        .app
        .desktop_attempts
        .begin((saved.id, saved.users[0].id));
    let (ssh, _events, _release) = make_test_ssh(false, false).await;
    let local = Uuid::new_v4();
    let mut desktop_session = crate::state::test_connected_session(local);
    desktop_session.profile = saved.clone();
    desktop_session.user_id = saved.users[0].id;
    desktop_session.username = saved.users[0].username.clone();
    desktop
        .app
        .remote
        .gate()
        .await
        .unwrap()
        .policy
        .fixture
        .lock()
        .unwrap()
        .insert(local, ssh);
    desktop
        .app
        .sessions
        .lock()
        .await
        .insert(local, desktop_session);
    drop(desktop_attempt);
    let _ = resume.send(());
    let reply = read_control(&mut phone).await;
    let legacy = request(
        &mut phone,
        json!({"type":"request","rid":"legacy","op":"sessions.list"}),
    )
    .await;
    let expected = &legacy["result"]["sessions"][0];
    assert_eq!(
        reply,
        json!({"type":"response","rid":"o1","result":{"session":expected}})
    );
    tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .expect("redundant phone connection closed")
        .unwrap();
    assert_eq!(desktop.app.sessions.lock().await.len(), 1);
}

struct KeyboardOnly(Arc<std::sync::atomic::AtomicUsize>);

impl server::Handler for KeyboardOnly {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Reject {
            proceed_with_methods: Some(russh::MethodSet::from(
                &[russh::MethodKind::KeyboardInteractive][..],
            )),
            partial_success: false,
        })
    }

    async fn auth_keyboard_interactive(
        &mut self,
        _: &str,
        _: &str,
        response: Option<server::Response<'_>>,
    ) -> Result<server::Auth, Self::Error> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(if response.is_some() {
            server::Auth::Accept
        } else {
            server::Auth::Partial {
                name: Cow::Borrowed(""),
                instructions: Cow::Borrowed(""),
                prompts: Cow::Borrowed(&[]),
            }
        })
    }
}

async fn assert_keyboard_interactive_refused(hop: &str) {
    let desktop = Desktop::new().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server_key = key();
    std::fs::write(
        desktop.data.join("test-known-hosts"),
        format!(
            "[{ip}]:{port} {key}\n",
            ip = address.ip(),
            port = address.port(),
            key = server_key.public_key().to_openssh().unwrap()
        ),
    )
    .unwrap();
    let mut saved = profile();
    if hop == "target" {
        saved.host = address.ip().to_string();
        saved.port = address.port();
        saved.users[0].auth_method = AuthMethodConfig::KeyboardInteractive;
    } else {
        let jump = crate::profile::ProxyJumpConfig {
            id: Uuid::new_v4(),
            host: address.ip().to_string(),
            port: address.port(),
            user: "deploy".into(),
            auth_method: crate::profile::JumpAuthConfig::Password,
        };
        let vault_key = crate::commands::vault::vault_key(&jump.id, None, "password");
        desktop
            .app
            .vault
            .lock()
            .await
            .as_mut()
            .unwrap()
            .store(&vault_key, "synthetic login")
            .unwrap();
        saved.jump_host = Some(jump);
    }
    set_profiles(&desktop, vec![saved]).await;
    let exchanges = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let server = KeyboardOnly(exchanges.clone());
    let worker = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let config = Arc::new(server::Config {
            keys: vec![server_key],
            auth_rejection_time: Duration::ZERO,
            ..Default::default()
        });
        if let Ok(running) = server::run_stream(config, socket, server).await {
            let _ = running.await;
        }
    });
    let device = desktop.pair().await;
    let mut phone = authenticate(&desktop, &device).await;
    let listed = list(&mut phone, "p1").await;
    let id = &listed["result"]["profiles"][0]["id"];
    let reply = request(&mut phone, open("o1", id)).await;
    assert_eq!(
        reply,
        json!({"type":"response","rid":"o1","error":{"code":"NEEDS_DESKTOP","reason":"mfa"}}),
        "{hop}"
    );
    assert_eq!(exchanges.load(Ordering::Relaxed), 0, "{hop}");
    assert_eq!(list(&mut phone, "after").await["result"], listed["result"]);
    assert!(desktop.app.sessions.lock().await.is_empty());
    worker.abort();
}

#[tokio::test]
async fn session_open_refuses_keyboard_interactive_before_any_target_exchange() {
    assert_keyboard_interactive_refused("target").await;
}

#[tokio::test]
async fn session_open_refuses_keyboard_interactive_before_any_bastion_exchange() {
    assert_keyboard_interactive_refused("bastion").await;
}

#[tokio::test]
async fn profiles_list_and_open_match_the_effective_host_port_and_username() {
    let (ssh, _events, _release) = make_test_ssh(false, false).await;
    for change in ["host", "port", "username"] {
        let desktop = Desktop::new().await;
        // Port zero is legal to list; attempts to dial it do not contact a real target.
        let saved = ConnectionProfile {
            host: "127.0.0.1".into(),
            port: if change == "port" { 22 } else { 0 },
            ..profile()
        };
        set_profiles(&desktop, vec![saved.clone()]).await;
        let device = desktop.pair().await;
        let mut phone = authenticate(&desktop, &device).await;
        let local = Uuid::new_v4();
        let mut session = crate::state::test_connected_session(local);
        session.profile = saved.clone();
        session.user_id = saved.users[0].id;
        session.username = saved.users[0].username.clone();
        let gate = desktop.app.remote.gate().await.unwrap();
        gate.policy
            .fixture
            .lock()
            .unwrap()
            .insert(local, ssh.clone());
        desktop.app.sessions.lock().await.insert(local, session);
        let legacy_before = request(
            &mut phone,
            json!({"type":"request","rid":"legacy","op":"sessions.list"}),
        )
        .await;
        let prior = list(&mut phone, "prior").await;
        let aliases = json!([legacy_before["result"]["sessions"][0]["id"]]);
        assert_eq!(prior["result"]["profiles"][0]["connected"], true);
        assert_eq!(prior["result"]["profiles"][0]["sessions"], aliases);

        let mut edited = saved;
        match change {
            "host" => edited.host = "127.0.0.2".into(),
            "port" => edited.port = 0,
            "username" => edited.users[0].username = "operator".into(),
            _ => unreachable!(),
        }
        set_profiles(&desktop, vec![edited.clone()]).await;
        let listed = list(&mut phone, "edited").await;
        let row = &listed["result"]["profiles"][0];
        assert_eq!(
            listed,
            json!({"type":"response","rid":"edited","result":{"locked":false,"next":null,"profiles":[{
                "id":row["id"],"profileLabel":"Build box","host":edited.host,"port":edited.port,"user":edited.users[0].username,
                "connected":false,"sessions":[],"production":false,"protected":true
            }]}}),
            "{change}"
        );
        assert_eq!(
            request(&mut phone, open("new", &row["id"])).await,
            error("new", "CONNECT_FAILED"),
            "{change}"
        );
        let legacy = request(
            &mut phone,
            json!({"type":"request","rid":"legacy-after","op":"sessions.list"}),
        )
        .await;
        assert_eq!(legacy["result"], legacy_before["result"]);
        assert_eq!(desktop.app.sessions.lock().await.len(), 1);
    }
}

#[tokio::test]
async fn contended_open_can_be_cancelled_while_a_profile_list_waits() {
    let desktop = Desktop::new().await;
    set_profiles(&desktop, vec![profile()]).await;
    let device = desktop.pair().await;
    let mut phone = authenticate(&desktop, &device).await;
    let listed = list(&mut phone, "p1").await;
    let id = &listed["result"]["profiles"][0]["id"];
    let gate = desktop.app.remote.gate().await.unwrap();
    let sessions = desktop.app.sessions.lock().await;
    let (notify, waiting) = oneshot::channel();
    *gate.policy.open_session_wait.lock().unwrap() = Some(notify);
    send(&mut phone, open("o1", id)).await;
    tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .expect("open reached contended sessions lock")
        .unwrap();
    let vault_available = desktop.app.vault.try_lock().is_ok();
    assert!(desktop.app.work.review(|_| true).1);
    send(
        &mut phone,
        json!({"type":"request","rid":"p2","op":"profiles.list"}),
    )
    .await;
    send(&mut phone, json!({"type":"cancel","rid":"o1"})).await;
    send(&mut phone, json!({"type":"ping"})).await;
    let replies = [
        read_control(&mut phone).await,
        read_control(&mut phone).await,
    ];
    assert!(replies.contains(&error("o1", "CANCELED")));
    assert!(replies.contains(&json!({"type":"pong"})));
    assert!(
        vault_available,
        "the open must not hold the vault while waiting for sessions"
    );
    assert!(!desktop.app.work.review(|_| true).1);
    drop(sessions);
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"response","rid":"p2","result":listed["result"]})
    );

    let sessions = desktop.app.sessions.lock().await;
    let (notify, waiting) = oneshot::channel();
    *gate.policy.open_session_wait.lock().unwrap() = Some(notify);
    send(&mut phone, open("unknown", &json!(Uuid::new_v4()))).await;
    tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap();
    send(
        &mut phone,
        json!({"type":"request","rid":"p3","op":"profiles.list"}),
    )
    .await;
    assert_eq!(
        request(&mut phone, json!({"type":"ping"})).await,
        json!({"type":"pong"})
    );
    drop(sessions);
    let replies = [
        read_control(&mut phone).await,
        read_control(&mut phone).await,
    ];
    assert!(replies.contains(&error("unknown", "FORBIDDEN")));
    assert!(replies.contains(&json!({"type":"response","rid":"p3","result":listed["result"]})));
    assert!(!desktop.app.work.review(|_| true).1);
    assert!(desktop.app.sessions.lock().await.is_empty());
}

fn observe_sessions_wait(
    policy: &policy::Policy,
    caller: &'static str,
) -> (oneshot::Receiver<()>, oneshot::Receiver<()>) {
    let (queued, pending) = oneshot::channel();
    let (lifetime, stopped) = oneshot::channel();
    policy
        .session_wait_probes
        .lock()
        .unwrap()
        .insert(caller, policy::SessionWaitProbe { queued, lifetime });
    (pending, stopped)
}

async fn sessions_list_and_alias_lookup_share_a_contended_inventory(op: &str, params: Value) {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let mut phone = authenticate(&desktop, &device).await;
    let gate = desktop.app.remote.gate().await.unwrap();
    let sessions = desktop.app.sessions.lock().await;
    let (listing_waiting, _) = observe_sessions_wait(&gate.policy, "list");
    let (lookup_waiting, _) = observe_sessions_wait(&gate.policy, "resolve");

    send(
        &mut phone,
        json!({"type":"request","rid":"inventory","op":"sessions.list"}),
    )
    .await;
    timeout(Duration::from_secs(2), listing_waiting)
        .await
        .expect("list behind sessions mutex")
        .unwrap();
    assert_eq!(
        request(&mut phone, json!({"type":"ping"})).await,
        json!({"type":"pong"})
    );
    send(
        &mut phone,
        json!({"type":"request","rid":"missing","op":op,"params":params}),
    )
    .await;
    timeout(Duration::from_secs(2), lookup_waiting)
        .await
        .expect("lookup queued behind list")
        .unwrap();
    drop(sessions);

    let replies = [
        read_control(&mut phone).await,
        read_control(&mut phone).await,
    ];
    assert!(
        replies.contains(&json!({"type":"response","rid":"inventory","result":{"sessions":[]}}))
    );
    assert!(replies.contains(&error("missing", "FORBIDDEN")));
    assert_eq!(
        request(&mut phone, json!({"type":"ping"})).await,
        json!({"type":"pong"})
    );
    assert!(desktop.app.sessions.lock().await.is_empty());
    assert!(!desktop.app.work.review(|_| true).1);
}

#[tokio::test]
async fn queued_sessions_list_does_not_block_terminal_alias_lookup() {
    sessions_list_and_alias_lookup_share_a_contended_inventory(
        "terminal.open",
        json!({"session":Uuid::new_v4(),"cols":80,"rows":24}),
    )
    .await;
}

#[tokio::test]
async fn queued_sessions_list_does_not_block_sftp_alias_lookup() {
    sessions_list_and_alias_lookup_share_a_contended_inventory(
        "sftp.list",
        json!({"session":Uuid::new_v4(),"path":"/"}),
    )
    .await;
}

#[tokio::test]
async fn queued_sessions_list_does_not_block_upload_alias_lookup() {
    sessions_list_and_alias_lookup_share_a_contended_inventory(
        "sftp.upload",
        json!({"session":Uuid::new_v4(),"path":"/fixture.txt","size":0}),
    )
    .await;
}

#[tokio::test]
async fn pending_lists_keep_fifo_order_and_the_per_link_bound() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let mut phone = authenticate(&desktop, &device).await;
    let gate = desktop.app.remote.gate().await.unwrap();
    let sessions = desktop.app.sessions.lock().await;
    let (waiting, _) = observe_sessions_wait(&gate.policy, "list");
    for index in 0..16 {
        let op = if index % 2 == 0 {
            "sessions.list"
        } else {
            "profiles.list"
        };
        send(
            &mut phone,
            json!({"type":"request","rid":format!("list-{index}"),"op":op}),
        )
        .await;
    }
    timeout(Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        list(&mut phone, "extra").await,
        error("extra", "BACKPRESSURE")
    );
    drop(sessions);
    for index in 0..16 {
        let result = if index % 2 == 0 {
            json!({"sessions":[]})
        } else {
            json!({"locked":false,"next":null,"profiles":[]})
        };
        assert_eq!(
            read_control(&mut phone).await,
            json!({"type":"response","rid":format!("list-{index}"),"result":result})
        );
    }
    assert_eq!(
        list(&mut phone, "released").await,
        json!({"type":"response","rid":"released","result":{"locked":false,"next":null,"profiles":[]}})
    );
}

#[tokio::test]
async fn revoke_and_link_loss_drop_the_waiting_listing_before_unlock() {
    for (caller, op, revoke) in [
        ("list", "sessions.list", true),
        ("profiles", "profiles.list", false),
    ] {
        let desktop = Desktop::new().await;
        let device = desktop.pair().await;
        let mut phone = authenticate(&desktop, &device).await;
        let gate = desktop.app.remote.gate().await.unwrap();
        let sessions = desktop.app.sessions.lock().await;
        let (waiting, stopped) = observe_sessions_wait(&gate.policy, caller);
        send(
            &mut phone,
            json!({"type":"request","rid":"waiting","op":op}),
        )
        .await;
        timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            request(&mut phone, json!({"type":"ping"})).await,
            json!({"type":"pong"})
        );
        if revoke {
            desktop.app.remote.revoke(device.id).await.unwrap();
        } else {
            phone.shutdown().await.unwrap();
        }
        eof(&mut phone).await;
        assert!(timeout(Duration::from_secs(2), stopped)
            .await
            .expect("listing dropped with link")
            .is_err());
        // Drop was observed while the session lock was still held, so the
        // listing cannot have made progress by producing a snapshot.
        assert!(sessions.is_empty());
        assert!(!desktop.app.work.review(|_| true).1);
    }
}

#[tokio::test]
async fn session_open_times_out_at_sixty_seconds_without_timing_out_the_phone() {
    let desktop = Desktop::new().await;
    let (_, entered, resume, worker) = target(
        &desktop,
        None,
        AuthMethodConfig::Password,
        "trusted",
        Some("synthetic login"),
        true,
    )
    .await;
    let device = desktop.pair().await;
    let mut phone = authenticate(&desktop, &device).await;
    let listing = list(&mut phone, "p1").await;
    let id = &listing["result"]["profiles"][0]["id"];
    assert_ne!(*id, Value::Null);
    let start = tokio::time::Instant::now();
    send(&mut phone, open("o1", id)).await;
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    let sessions = desktop.app.sessions.lock().await;
    send(
        &mut phone,
        json!({"type":"request","rid":"p2","op":"profiles.list"}),
    )
    .await;
    for second in [15, 30, 45, 55] {
        tokio::time::sleep_until(start + Duration::from_secs(second)).await;
        assert_eq!(
            request(&mut phone, json!({"type":"ping"})).await,
            json!({"type":"pong"})
        );
    }
    // Socket readiness can be stale after the last pong. Wait for an actual
    // header before using the fixture reader's one-second framing deadline.
    let mut header = [0; 4];
    tokio::time::timeout_at(
        start + Duration::from_secs(65),
        phone.read_exact(&mut header),
    )
    .await
    .unwrap()
    .unwrap();
    let mut frame = std::io::Cursor::new(header).chain(&mut phone);
    assert_eq!(read_control(&mut frame).await, error("o1", "TIMEOUT"));
    assert!(start.elapsed() >= Duration::from_secs(60));
    assert!(!desktop.app.work.review(|_| true).1);
    drop(sessions);
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"response","rid":"p2","result":listing["result"]})
    );
    let _ = resume.send(());
    tokio::time::timeout(Duration::from_secs(5), worker)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        list(&mut phone, "still-connected").await["result"],
        listing["result"]
    );
}
