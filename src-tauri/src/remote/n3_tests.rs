//! Fake phone implementing the published transcript independently of the desktop.
#[path = "n5_tests.rs"]
mod n5_tests;
#[path = "n6_tests.rs"]
mod n6_tests;
#[path = "profiles_tests.rs"]
mod profiles_tests;

use super::{
    protocol_tests::{control, read_control},
    tests::{data, test_vault},
    *,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::Sha256;
use std::sync::atomic::Ordering;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    commands::vault::{lock_vault_at, reset_vault_at, unlock_vault_at},
    state::AppState,
};

struct Desktop {
    _dir: tempfile::TempDir,
    data: PathBuf,
    app: AppState,
    pairing_changed: Arc<tokio::sync::Notify>,
    store: Arc<device_store::MemoryStore>,
}

impl Desktop {
    async fn new() -> Self {
        let (_dir, data) = data();
        let store = Arc::new(device_store::MemoryStore::default());
        let app = AppState::default();
        let app = AppState {
            remote: Arc::new(RemoteAccess {
                work: app.work.clone(),
                ..RemoteAccess::with_store(store.clone())
            }),
            ..app
        };
        assert!(matches!(
            app.remote
                .enable(&data, app.vault.clone(), app.sessions.clone())
                .await,
            Err(AppError::VaultLocked)
        ));
        assert!(UnixStream::connect(data.join("remote/control.sock"))
            .await
            .is_err());
        let app = AppState {
            vault: test_vault(&data),
            ..app
        };
        let this = Self {
            _dir,
            data,
            app,
            pairing_changed: Arc::default(),
            store,
        };
        let mut connector = crate::commands::connection::RemoteConnector::new(&this.app, |_, _| {});
        connector.known_hosts = this.data.join("test-known-hosts");
        this.app.remote.configure_connector(connector);
        this.enable().await;
        this
    }

    async fn enable(&self) {
        let pairing = self.pairing_changed.clone();
        let profiles = self.app.profiles.lock().await;
        self.app
            .remote
            .enable_with_notifications(
                &self.data,
                self.app.vault.clone(),
                self.app.sessions.clone(),
                &profiles,
                move || pairing.notify_one(),
            )
            .await
            .unwrap();
    }

    async fn assert_audit(&self, event: &str, device: Uuid, session: Value, results: &[&str]) {
        self.app.remote.audit.get().unwrap().drain().await;
        let bytes = fs::read_to_string(self.data.join("remote/phone-audit.jsonl")).unwrap();
        let found: Vec<_> = bytes
            .lines()
            .filter_map(|line| {
                let mut record: Value = serde_json::from_str(line).unwrap();
                let row = record.as_object_mut().unwrap();
                assert!(row.remove("timestamp").unwrap().is_string());
                assert_eq!(row.len(), 4, "unexpected (possibly private) audit field");
                (record["event"] == event
                    && record["device"] == json!(device)
                    && record["session"] == session)
                    .then_some(record)
            })
            .collect();
        assert_eq!(found, results.iter().map(|result| json!({"event":event,"device":device,"session":session,"result":result})).collect::<Vec<_>>());
    }

    async fn status(&self) -> Value {
        serde_json::to_value(self.app.remote.status(&self.app.vault).await).unwrap()
    }

    async fn peer(&self) -> UnixStream {
        let mut stream = UnixStream::connect(self.data.join("remote/control.sock"))
            .await
            .unwrap();
        send(&mut stream, json!({"type":"hello","versions":[1]})).await;
        assert_eq!(
            read_control(&mut stream).await,
            json!({"type":"hello.ok","version":1})
        );
        stream
    }

    async fn invite(&self) -> Invitation {
        let view = self.app.remote.invite(&self.app.vault).await.unwrap();
        assert!(
            view.svg.contains("<svg")
                && view.svg.contains("viewBox=")
                && view.svg.contains("<path")
        );
        let parts: Vec<_> = view.payload.split(':').collect();
        assert_eq!(&parts[..2], &["nexterm-pair", "1"]);
        let desktop = Uuid::parse_str(parts[2]).unwrap();
        let id = Uuid::parse_str(parts[3]).unwrap();
        let seed: [u8; 32] = B64.decode(parts[4]).unwrap().try_into().unwrap();
        assert_eq!(view.id, id);
        assert_eq!(
            &*view.payload,
            &format!("nexterm-pair:1:{desktop}:{id}:{}", B64.encode(seed))
        );
        Invitation { desktop, id, seed }
    }

    async fn decide_pairing(&self, id: Uuid, approve: bool) -> Result<(), AppError> {
        self.app.remote.decide(&self.app.vault, id, approve).await
    }

    async fn pair(&self) -> Device {
        let invite = self.invite().await;
        let mut stream = self.peer().await;
        let device = Uuid::new_v4();
        let (proof, transcript) = invite.challenge(&mut stream, device).await;
        send(&mut stream, proof).await;
        assert_eq!(
            read_control(&mut stream).await,
            json!({"type":"pair.pending"})
        );
        let code = compare(&invite, &transcript);
        assert_eq!(
            self.status().await["pending"],
            json!({"id":invite.id,"name":"Phone","code":code})
        );
        self.decide_pairing(invite.id, true).await.unwrap();
        let key = mac(
            &mac(&[0; 32], &[&invite.seed]),
            &[b"nexterm-v1/pair/key\0", &transcript, &[1]],
        );
        assert_eq!(
            read_control(&mut stream).await,
            json!({"type":"pair.ok","proof":tag(&key, "pair/accept", &transcript)})
        );
        eof(&mut stream).await;
        assert_eq!(self.status().await["pending"], Value::Null);
        Device {
            desktop: invite.desktop,
            id: device,
            key,
        }
    }
}

struct Invitation {
    desktop: Uuid,
    id: Uuid,
    seed: [u8; 32],
}
struct Device {
    desktop: Uuid,
    id: Uuid,
    key: [u8; 32],
}

impl Invitation {
    async fn challenge(&self, stream: &mut UnixStream, device: Uuid) -> (Value, Vec<u8>) {
        let nonce = [55; 32];
        send(stream, json!({"type":"pair.start","desktopId":self.desktop,"inviteId":self.id,"deviceId":device,"name":"Phone","clientNonce":B64.encode(nonce)})).await;
        let frame = read_control(stream).await;
        let mut transcript = transcript(self.desktop, self.id, device, nonce, &frame);
        transcript.extend([0, 5]);
        transcript.extend(b"Phone");
        assert_eq!(frame["type"], "pair.challenge");
        assert_eq!(frame["proof"], tag(&self.seed, "pair/server", &transcript));
        (
            json!({"type":"pair.proof","proof":tag(&self.seed, "pair/client", &transcript)}),
            transcript,
        )
    }
}

impl Device {
    fn start(&self) -> Value {
        json!({"type":"auth.start","desktopId":self.desktop,"deviceId":self.id,"clientNonce":B64.encode([81; 32])})
    }

    async fn challenge(&self, stream: &mut UnixStream) -> Value {
        send(stream, self.start()).await;
        let frame = read_control(stream).await;
        assert_eq!(frame["type"], "auth.challenge");
        let epoch = Uuid::parse_str(frame["epoch"].as_str().unwrap()).unwrap();
        let transcript = transcript(self.desktop, epoch, self.id, [81; 32], &frame);
        assert_eq!(frame["proof"], tag(&self.key, "auth/server", &transcript));
        json!({"type":"auth.proof","proof":tag(&self.key, "auth/client", &transcript)})
    }
}

fn transcript(
    desktop: Uuid,
    context: Uuid,
    device: Uuid,
    nonce: [u8; 32],
    frame: &Value,
) -> Vec<u8> {
    let server = B64.decode(frame["serverNonce"].as_str().unwrap()).unwrap();
    assert_eq!(server.len(), 32);
    [
        b"\0\0\0\x01".as_slice(),
        desktop.as_bytes(),
        context.as_bytes(),
        device.as_bytes(),
        &nonce,
        &server,
    ]
    .concat()
}

fn mac(key: &[u8], chunks: &[&[u8]]) -> [u8; 32] {
    let mut h = Hmac::<Sha256>::new_from_slice(key).unwrap();
    for chunk in chunks {
        h.update(chunk);
    }
    h.finalize().into_bytes().into()
}

fn tag(key: &[u8], role: &str, transcript: &[u8]) -> String {
    B64.encode(mac(
        key,
        &[b"nexterm-v1/", role.as_bytes(), &[0], transcript],
    ))
}

fn compare(invite: &Invitation, transcript: &[u8]) -> String {
    let tag = mac(&invite.seed, &[b"nexterm-v1/pair/code\0", transcript]);
    format!(
        "{:06}",
        u32::from_be_bytes(tag[..4].try_into().unwrap()) % 1_000_000
    )
}

async fn send(stream: &mut UnixStream, frame: Value) {
    stream.write_all(&control(frame)).await.unwrap();
}

async fn eof(stream: &mut UnixStream) {
    assert_eq!(
        timeout(Duration::from_secs(1), stream.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
}

async fn fatal(stream: &mut UnixStream, code: &str) {
    assert_eq!(
        read_control(stream).await,
        json!({"type":"error","code":code})
    );
    eof(stream).await;
}

#[tokio::test]
async fn n8_pairing_approves_without_entering_code() {
    let desktop = Desktop::new().await;
    let invite = desktop.invite().await;
    let mut phone = desktop.peer().await;
    let device = Uuid::new_v4();
    let (mut proof, transcript) = invite.challenge(&mut phone, device).await;
    let proof_code = compare(&invite, &transcript);
    proof["code"] = json!(proof_code);
    send(&mut phone, proof).await;
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"pair.pending"})
    );
    timeout(Duration::from_secs(2), desktop.pairing_changed.notified())
        .await
        .unwrap();
    assert_eq!(
        desktop.status().await["pending"],
        json!({"id":invite.id,"name":"Phone","code":proof_code})
    );
    assert_eq!(desktop.status().await["devices"], json!([]));
    desktop.decide_pairing(invite.id, true).await.unwrap();
    let key = mac(
        &mac(&[0; 32], &[&invite.seed]),
        &[b"nexterm-v1/pair/key\0", &transcript, &[1]],
    );
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"pair.ok","proof":tag(&key, "pair/accept", &transcript)})
    );
    eof(&mut phone).await;
    timeout(Duration::from_secs(2), desktop.pairing_changed.notified())
        .await
        .unwrap();
    let status = desktop.status().await;
    assert_eq!(
        status["devices"],
        json!([{"id":device,"name":"Phone","connected":false}])
    );
    assert_eq!(status["pending"], Value::Null);
    assert_eq!(
        desktop
            .decide_pairing(invite.id, true)
            .await
            .unwrap_err()
            .to_string(),
        "The pairing invitation expired or is no longer pending"
    );
    assert_eq!(desktop.status().await, status);
}

#[tokio::test]
async fn n3_invitation_qr_double_redemption_and_denial() {
    let desktop = Desktop::new().await;
    let invite = desktop.invite().await;
    let mut a = desktop.peer().await;
    let mut b = desktop.peer().await;
    let denied = Uuid::new_v4();
    let (proof_a, _) = invite.challenge(&mut a, denied).await;
    let (proof_b, _) = invite.challenge(&mut b, Uuid::new_v4()).await;
    send(&mut a, proof_a).await;
    assert_eq!(read_control(&mut a).await, json!({"type":"pair.pending"}));
    send(&mut b, proof_b).await;
    fatal(&mut b, "PAIRING_EXPIRED").await;
    desktop.decide_pairing(invite.id, false).await.unwrap();
    fatal(&mut a, "PAIRING_DENIED").await;
    desktop
        .assert_audit("pairing", denied, Value::Null, &["denied"])
        .await;
    let mut later = desktop.peer().await;
    send(&mut later, json!({"type":"pair.start","desktopId":invite.desktop,"inviteId":invite.id,"deviceId":Uuid::new_v4(),"name":"Phone","clientNonce":B64.encode([0; 32])})).await;
    fatal(&mut later, "PAIRING_EXPIRED").await;
    assert_eq!(desktop.status().await["devices"], json!([]));
    assert_eq!(desktop.status().await["pending"], Value::Null);
}

#[tokio::test]
async fn rejected_approval_leaves_encrypted_vault_byte_identical() {
    let desktop = Desktop::new().await;
    let path = desktop.data.join("vault.json");
    let before = std::fs::read(&path).unwrap();
    let invite = desktop.invite().await;
    let mut phone = desktop.peer().await;
    let (proof, _) = invite.challenge(&mut phone, Uuid::new_v4()).await;
    send(&mut phone, proof).await;
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"pair.pending"})
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    desktop.decide_pairing(invite.id, false).await.unwrap();
    fatal(&mut phone, "PAIRING_DENIED").await;
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[tokio::test]
async fn failed_device_store_commit_denies_approval_without_enrolling() {
    let desktop = Desktop::new().await;
    let path = desktop.data.join("vault.json");
    let before = std::fs::read(&path).unwrap();
    let invite = desktop.invite().await;
    let mut phone = desktop.peer().await;
    let (proof, _) = invite.challenge(&mut phone, Uuid::new_v4()).await;
    send(&mut phone, proof).await;
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"pair.pending"})
    );

    desktop.store.fail_write.store(true, Ordering::Relaxed);
    let error = desktop.decide_pairing(invite.id, true).await.unwrap_err();
    assert_eq!(error.to_string(), "Injected device store write failure");
    fatal(&mut phone, "PAIRING_DENIED").await;
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(desktop.status().await["devices"], json!([]));
    assert_eq!(desktop.status().await["pending"], Value::Null);
}

#[tokio::test]
async fn n3_expired_invitation_proof_and_pending_approval_store_nothing() {
    let desktop = Desktop::new().await;
    let gate = desktop.app.remote.gate().await.unwrap();
    for pending in [false, true] {
        let invite = desktop.invite().await;
        let mut phone = desktop.peer().await;
        let (proof, _) = invite.challenge(&mut phone, Uuid::new_v4()).await;
        if pending {
            send(&mut phone, proof.clone()).await;
            assert_eq!(
                read_control(&mut phone).await,
                json!({"type":"pair.pending"})
            );
        }
        gate.elapsed_for_test.fetch_add(91, Ordering::Relaxed);
        if pending {
            assert_eq!(
                desktop
                    .decide_pairing(invite.id, true)
                    .await
                    .unwrap_err()
                    .to_string(),
                "The pairing invitation expired or is no longer pending"
            );
        } else {
            send(&mut phone, proof).await;
        }
        fatal(&mut phone, "PAIRING_EXPIRED").await;
        assert_eq!(desktop.status().await["devices"], json!([]));
        assert_eq!(desktop.status().await["pending"], Value::Null);
    }
}

#[tokio::test]
async fn n7_paired_device_authenticates_after_restart_without_vault_unlock() {
    let mut desktop = Desktop::new().await;
    let before = fs::read(desktop.data.join("vault.json")).unwrap();
    let device = desktop.pair().await;
    assert_eq!(fs::read(desktop.data.join("vault.json")).unwrap(), before);
    desktop.app.remote.shutdown().await;
    desktop.app = AppState {
        remote: Arc::new(RemoteAccess::with_store(desktop.store.clone())),
        ..AppState::default()
    };
    desktop
        .app
        .remote
        .restore_with_notifications(
            &desktop.data,
            desktop.app.vault.clone(),
            desktop.app.sessions.clone(),
            &[],
            || {},
        )
        .await
        .unwrap();
    assert_eq!(
        desktop.status().await,
        json!({"enabled":true,"unlocked":false,"invite":null,"pending":null,"devices":[{"id":device.id,"name":"Phone","connected":false}],"terminals":[]})
    );
    let mut phone = desktop.peer().await;
    let proof = device.challenge(&mut phone).await;
    send(&mut phone, proof.clone()).await;
    assert_eq!(read_control(&mut phone).await, json!({"type":"auth.ok"}));
    send(
        &mut phone,
        json!({"type":"request","rid":"r1","op":"not.implemented"}),
    )
    .await;
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"response","rid":"r1","error":{"code":"UNSUPPORTED"}})
    );
    let mut other = desktop.peer().await;
    send(&mut other, device.start()).await;
    fatal(&mut other, "DEVICE_BUSY").await;
    send(&mut phone, proof.clone()).await;
    fatal(&mut phone, "UNAUTHENTICATED").await;
    let mut next = desktop.peer().await;
    assert_ne!(device.challenge(&mut next).await, proof);
    send(&mut next, proof).await;
    fatal(&mut next, "UNAUTHENTICATED").await;
    assert_eq!(
        desktop.status().await["devices"],
        json!([{"id":device.id,"name":"Phone","connected":false}])
    );
}

#[tokio::test]
async fn n7_vault_lock_preserves_authenticated_link_and_allows_new_auth_without_activity() {
    let desktop = Desktop::new().await;
    let existing = desktop.pair().await;
    let reconnecting = desktop.pair().await;
    let fresh = desktop.pair().await;
    let mut link = authenticate(&desktop, &existing).await;
    let mut challenge = desktop.peer().await;
    let proof = reconnecting.challenge(&mut challenge).await;

    lock_vault_at(&desktop.app).await;
    let idle = tokio::time::Instant::now().into_std();
    let elapsed = desktop.app.auto_lock.idle_elapsed_since(idle);
    assert_eq!(desktop.status().await["unlocked"], false);
    assert_eq!(desktop.status().await["enabled"], true);
    send(&mut link, json!({"type":"ping"})).await;
    assert_eq!(read_control(&mut link).await, json!({"type":"pong"}));
    send(&mut challenge, proof).await;
    assert_eq!(
        read_control(&mut challenge).await,
        json!({"type":"auth.ok"})
    );
    let _new = authenticate(&desktop, &fresh).await;
    assert_eq!(desktop.app.auto_lock.idle_elapsed_since(idle), elapsed);
    assert!(matches!(
        desktop.app.remote.invite(&desktop.app.vault).await,
        Err(AppError::VaultLocked)
    ));
}

#[tokio::test]
async fn n7_suspend_preserves_authenticated_link_and_allows_new_auth() {
    let desktop = Desktop::new().await;
    let existing = desktop.pair().await;
    let reconnecting = desktop.pair().await;
    let mut link = authenticate(&desktop, &existing).await;

    assert!(
        crate::handle_suspend(
            Duration::from_secs(120),
            &desktop.app.passwords,
            &desktop.app.pw_reveal_grant,
        )
        .await
    );

    assert_eq!(desktop.status().await["enabled"], true);
    send(&mut link, json!({"type":"ping"})).await;
    assert_eq!(read_control(&mut link).await, json!({"type":"pong"}));
    let _new = authenticate(&desktop, &reconnecting).await;
}

#[tokio::test]
async fn n7_first_unlock_migrates_legacy_devices_and_revocations_once() {
    let (_scratch, data) = data();
    let mut vault = Vault::create(&data, "remote fixture").unwrap();
    let enrolled = Uuid::new_v4();
    let revoked = Uuid::new_v4();
    let desktop = Uuid::new_v4();
    let legacy = "nexterm.remote.devices.v1";
    vault
        .store(
            legacy,
            &json!({
                "desktop":desktop,
                "devices":{(enrolled.to_string()):{"name":"Legacy phone","key":vec![12; 32]}},
                "revoked":[revoked]
            })
            .to_string(),
        )
        .unwrap();
    drop(vault);
    let store = Arc::new(device_store::MemoryStore::default());
    let app = AppState {
        remote: Arc::new(RemoteAccess::with_store(store.clone())),
        ..AppState::default()
    };
    let before = fs::read(data.join("vault.json")).unwrap();
    store.fail_write.store(true, Ordering::Relaxed);
    unlock_vault_at(&app, &data, "remote fixture")
        .await
        .unwrap();
    assert_eq!(fs::read(data.join("vault.json")).unwrap(), before);
    assert_eq!(store.writes.load(Ordering::Relaxed), 0);
    lock_vault_at(&app).await;

    // Fail the vault removal after the device registry commit, then retry.
    store.fail_write.store(false, Ordering::Relaxed);
    let blocked = data.join("vault.json.tmp");
    fs::create_dir(&blocked).unwrap();
    unlock_vault_at(&app, &data, "remote fixture")
        .await
        .unwrap();
    assert_eq!(fs::read(data.join("vault.json")).unwrap(), before);
    assert_eq!(store.writes.load(Ordering::Relaxed), 1);
    fs::remove_dir(blocked).unwrap();
    lock_vault_at(&app).await;
    // Once the deletion is visible, losing the parent fsync must not cause
    // another registry write or restore the legacy entry in memory.
    crate::fs_secure::fail_next_parent_sync_for_test();
    unlock_vault_at(&app, &data, "remote fixture")
        .await
        .unwrap();
    assert!(!app.vault.lock().await.as_ref().unwrap().has(legacy));
    assert!(!Vault::unlock(&data, "remote fixture").unwrap().has(legacy));
    let migrated = fs::read(data.join("vault.json")).unwrap();
    lock_vault_at(&app).await;
    unlock_vault_at(&app, &data, "remote fixture")
        .await
        .unwrap();
    assert_eq!(fs::read(data.join("vault.json")).unwrap(), migrated);
    assert_eq!(store.writes.load(Ordering::Relaxed), 1);
    let status = serde_json::to_value(app.remote.status(&app.vault).await).unwrap();
    assert_eq!(
        status["devices"],
        json!([{"id":enrolled,"name":"Legacy phone","connected":false}])
    );

    let fixture = Desktop {
        _dir: _scratch,
        data,
        app,
        pairing_changed: Arc::default(),
        store,
    };
    fixture.enable().await;
    let mut stranger = fixture.peer().await;
    let mut device = Device {
        desktop,
        id: revoked,
        key: [12; 32],
    };
    send(&mut stranger, device.start()).await;
    fatal(&mut stranger, "DEVICE_REVOKED").await;
    device.id = enrolled;
    let _link = authenticate(&fixture, &device).await;
}

#[tokio::test]
async fn n7_reset_closes_links_clears_devices_and_prevents_restart() {
    let desktop = Desktop::new().await;
    let enrolled = desktop.pair().await;
    let challenged = desktop.pair().await;
    let revoked = desktop.pair().await;
    desktop.app.remote.revoke(revoked.id).await.unwrap();
    let mut link = authenticate(&desktop, &enrolled).await;
    let mut challenge = desktop.peer().await;
    let _proof = challenged.challenge(&mut challenge).await;

    lock_vault_at(&desktop.app).await;
    reset_vault_at(&desktop.app, &desktop.data).await.unwrap();
    eof(&mut link).await;
    eof(&mut challenge).await;
    assert_eq!(
        desktop.status().await,
        json!({"enabled":false,"unlocked":false,"invite":null,"pending":null,"devices":[],"terminals":[]})
    );
    assert!(desktop.store.read().unwrap().is_none());
    desktop
        .app
        .remote
        .restore_with_notifications(
            &desktop.data,
            desktop.app.vault.clone(),
            desktop.app.sessions.clone(),
            &[],
            || {},
        )
        .await
        .unwrap();
    assert!(
        UnixStream::connect(desktop.data.join("remote/control.sock"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn n3_auth_timeout_and_revocation_terminate_peers_and_persist() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let mut old = desktop.peer().await;
    let proof = device.challenge(&mut old).await;
    desktop
        .app
        .remote
        .gate()
        .await
        .unwrap()
        .elapsed_for_test
        .fetch_add(6, Ordering::Relaxed);
    send(&mut old, proof).await;
    fatal(&mut old, "TIMEOUT").await;
    let mut live = desktop.peer().await;
    let proof = device.challenge(&mut live).await;
    send(&mut live, proof).await;
    assert_eq!(read_control(&mut live).await, json!({"type":"auth.ok"}));
    let other = desktop.pair().await;
    let mut racing = desktop.peer().await;
    let _proof = other.challenge(&mut racing).await;
    lock_vault_at(&desktop.app).await;
    desktop.app.remote.revoke(other.id).await.unwrap();
    eof(&mut racing).await;
    send(&mut live, json!({"type":"ping"})).await;
    assert_eq!(read_control(&mut live).await, json!({"type":"pong"}));
    desktop.app.remote.revoke(device.id).await.unwrap();
    eof(&mut live).await;
    assert_eq!(desktop.status().await["devices"], json!([]));
    desktop.app.remote.shutdown().await;
    *desktop.app.vault.lock().await = Some(Vault::unlock(&desktop.data, "remote fixture").unwrap());
    desktop.enable().await;
    let mut later = desktop.peer().await;
    send(&mut later, device.start()).await;
    fatal(&mut later, "DEVICE_REVOKED").await;
    desktop
        .assert_audit("pairing", device.id, Value::Null, &["allowed"])
        .await;
    desktop
        .assert_audit(
            "authenticate",
            device.id,
            Value::Null,
            &["TIMEOUT", "ok", "DEVICE_REVOKED"],
        )
        .await;
    desktop
        .assert_audit("revoke", device.id, Value::Null, &["ok"])
        .await;
}

#[tokio::test]
async fn n4_unknown_device_does_not_affect_known_device() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let before = desktop.status().await;
    let mut stranger = desktop.peer().await;
    let mut start = device.start();
    start["deviceId"] = json!(Uuid::new_v4());
    send(&mut stranger, start).await;
    fatal(&mut stranger, "DEVICE_UNKNOWN").await;
    assert_eq!(desktop.status().await, before);
}

#[tokio::test]
async fn n4_sessions_without_a_live_target_are_not_exposed_or_opened() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let mut phone = desktop.peer().await;
    let proof = device.challenge(&mut phone).await;
    send(&mut phone, proof).await;
    assert_eq!(read_control(&mut phone).await, json!({"type":"auth.ok"}));
    let id = Uuid::new_v4();
    desktop
        .app
        .sessions
        .lock()
        .await
        .insert(id, crate::state::test_connected_session(id));

    send(
        &mut phone,
        json!({"type":"request","rid":"list","op":"sessions.list"}),
    )
    .await;
    let list = read_control(&mut phone).await;
    send(&mut phone, json!({"type":"request","rid":"open","op":"terminal.open","params":{"session":id,"cols":80,"rows":24}})).await;
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"response","rid":"open","error":{"code":"FORBIDDEN"}})
    );
    assert_eq!(
        list,
        json!({"type":"response","rid":"list","result":{"sessions":[]}})
    );
}

#[tokio::test]
async fn n8_existing_device_lists_current_and_new_sessions_without_grants() {
    use crate::profile::Environment;
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    desktop.app.remote.shutdown().await;
    desktop.enable().await;
    let (local, _, _) = fixture(&desktop, Some(Environment::Production), false).await;
    let mut phone = authenticate(&desktop, &device).await;
    let list = |rid| json!({"type":"request","rid":rid,"op":"sessions.list"});
    send(&mut phone, list("initial")).await;
    let first = read_control(&mut phone).await;
    let alias = first["result"]["sessions"][0]["id"].clone();
    assert_ne!(alias, json!(local));
    assert_eq!(
        first,
        json!({"type":"response","rid":"initial","result":{"sessions":[
            {"id":alias,"profileLabel":"Fixture","host":"target.invalid","production":true,
             "protected":true,"sftpRead":true,"sftpWrite":true}
        ]}})
    );
    let (new_local, _, _) = fixture(&desktop, Some(Environment::Development), false).await;
    send(&mut phone, list("updated")).await;
    let updated = read_control(&mut phone).await;
    let rows = updated["result"]["sessions"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.contains(&first["result"]["sessions"][0]));
    let new = rows.iter().find(|row| row["id"] != alias).unwrap();
    assert_ne!(new["id"], json!(new_local));
    assert_eq!(
        *new,
        json!({"id":new["id"],"profileLabel":"Fixture","host":"target.invalid",
        "production":false,"protected":false,"sftpRead":true,"sftpWrite":true})
    );
}

#[tokio::test]
async fn n9_sessions_list_classifies_protected_sessions() {
    use crate::profile::Environment;
    for (env, production, protected) in [
        (Some(Environment::Production), true, true),
        (None, false, true),
        (Some(Environment::Development), false, false),
        (Some(Environment::Staging), false, false),
    ] {
        let desktop = Desktop::new().await;
        let device = desktop.pair().await;
        let (local, _, _) = fixture(&desktop, env, false).await;
        let mut phone = authenticate(&desktop, &device).await;
        send(
            &mut phone,
            json!({"type":"request","rid":"list","op":"sessions.list"}),
        )
        .await;
        let reply = read_control(&mut phone).await;
        let alias = &reply["result"]["sessions"][0]["id"];
        assert_ne!(*alias, json!(local));
        assert!(alias.as_str().is_some_and(|id| Uuid::parse_str(id).is_ok()));
        assert_eq!(
            reply,
            json!({"type":"response","rid":"list","result":{"sessions":[
                {"id":alias,"profileLabel":"Fixture","host":"target.invalid","production":production,
                 "protected":protected,"sftpRead":true,"sftpWrite":true}
            ]}}),
            "{env:?}"
        );
    }
}

#[tokio::test]
async fn first_terminal_credit_does_not_wait_for_audit_disk() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let (_, _ssh, _) = fixture(&desktop, None, false).await;
    let mut phone = authenticate(&desktop, &device).await;
    let alias = terminal_alias(&mut phone).await;
    let audit = desktop.app.remote.audit.get().unwrap();
    audit.delay_ms.store(350, Ordering::Relaxed);
    let start = tokio::time::Instant::now();
    send(&mut phone, terminal_open("open", &alias)).await;
    opened_terminal(&mut phone, "open").await;
    let elapsed = start.elapsed();
    audit.delay_ms.store(0, Ordering::Relaxed);
    assert!(
        elapsed < Duration::from_millis(250),
        "PTY credit waited {elapsed:?}"
    );
}

#[tokio::test]
async fn n9_protected_terminals_open_without_desktop_interaction() {
    for env in [Some(crate::profile::Environment::Production), None] {
        let desktop = Desktop::new().await;
        let device = desktop.pair().await;
        let (_, mut ssh, _) = fixture(&desktop, env, false).await;
        lock_vault_at(&desktop.app).await;
        let mut phone = authenticate(&desktop, &device).await;
        let alias = terminal_alias(&mut phone).await;
        let open = terminal_open("open", &alias);
        send(&mut phone, open.clone()).await;
        let channel = opened_terminal(&mut phone, "open").await;
        event(&mut ssh, "open").await;
        event(&mut ssh, "shell").await;
        assert_eq!(desktop.status().await["terminals"][0]["channel"], channel);

        send(&mut phone, json!({"type":"close","channel":channel})).await;
        assert_eq!(
            read_control(&mut phone).await,
            json!({"type":"closed","channel":channel})
        );
        event(&mut ssh, "close").await;
        assert_eq!(desktop.status().await["terminals"], json!([]));
        desktop
            .assert_audit("terminal.open", device.id, alias.clone(), &["ok"])
            .await;
        desktop
            .assert_audit("terminal.close", device.id, alias, &["ok"])
            .await;

        send(&mut phone, open).await;
        fatal(&mut phone, "PROTOCOL_ERROR").await;
        assert!(ssh.try_recv().is_err());
    }
}

#[tokio::test]
async fn n8_session_list_keeps_large_responses_within_the_v1_wire_limit() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let (original, _, _) = fixture(&desktop, None, false).await;
    let mut phone = authenticate(&desktop, &device).await;
    let gate = desktop.app.remote.gate().await.unwrap();
    let list = |rid| json!({"type":"request","rid":rid,"op":"sessions.list"});

    for (rid, count) in [("fits", 35), ("overflow", 65)] {
        {
            let mut sessions = desktop.app.sessions.lock().await;
            let mut fixtures = gate.policy.fixture.lock().unwrap();
            let ssh = fixtures[&original].clone();
            for _ in 0..count {
                let id = Uuid::new_v4();
                let mut session = crate::state::test_connected_session(id);
                session.profile.name = "🌐".repeat(128);
                session.profile.host = "🌐".repeat(128);
                fixtures.insert(id, ssh.clone());
                sessions.insert(id, session);
            }
        }

        send(&mut phone, list(rid)).await;
        if rid == "fits" {
            let visible = read_control(&mut phone).await;
            assert_eq!(visible["rid"], rid);
            assert_eq!(visible["result"]["sessions"].as_array().unwrap().len(), 36);
        } else {
            terminal_error(&mut phone, rid, "BACKPRESSURE").await;
            send(&mut phone, json!({"type":"ping"})).await;
            assert_eq!(read_control(&mut phone).await, json!({"type":"pong"}));
        }
    }
}

const FLOW_CONTROL_PROBE: [u8; 1024] = [0; 1024];

#[derive(Clone)]
pub(super) struct TestSsh {
    client: Arc<Mutex<russh::client::Handle<TestClient>>>,
    interleave_flow_control: bool,
}

impl TestSsh {
    pub(super) async fn open(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<russh::Channel<russh::client::Msg>, AppError> {
        crate::ssh::session::ssh_request(cancel, Duration::from_secs(3), async {
            let channel = self.client.lock().await.channel_open_session().await?;
            if self.interleave_flow_control {
                // Exhaust the fixture's receive window so russh sends a real WINDOW_ADJUST
                // before the fixture receives or replies to the next client request.
                channel.data(FLOW_CONTROL_PROBE.as_slice()).await?;
            }
            Ok(channel)
        })
        .await
    }
}

struct TestClient(russh::keys::PublicKey);

impl russh::client::Handler for TestClient {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        crate::ssh::known_hosts::verify_fixture_key(key, &self.0)
    }
}

use russh::{server, ChannelId, Pty};
use tokio::sync::{mpsc, oneshot};
use tokio_util::bytes::Bytes;

struct TestServer {
    events: mpsc::UnboundedSender<&'static str>,
    stall: Option<oneshot::Receiver<()>>,
    interleave_flow_control: bool,
}

impl server::Handler for TestServer {
    type Error = russh::Error;

    async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }

    async fn channel_open_session(
        &mut self,
        _: russh::Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.events.send("open").unwrap();
        if let Some(stall) = self.stall.take() {
            stall.await.unwrap();
        }
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        id: ChannelId,
        term: &str,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.interleave_flow_control {
            assert_eq!(term, "xterm-256color");
            assert_eq!(rows, 24);
            if cols == 81 {
                self.events.send("pty_refused").unwrap();
                return s.channel_failure(id);
            }
            assert_eq!(cols, 80);
        }
        s.channel_success(id)
    }

    async fn exec_request(
        &mut self,
        id: ChannelId,
        command: &[u8],
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let _ = self.events.send("exec");
        s.channel_success(id)?;
        if command != b"stall" {
            let data: &[u8] = if command == b"fixture-token" {
                b"AKIAABCDEFGHIJKLMNOP"
            } else {
                b"PASSWORD=example\nhello\n"
            };
            s.data(id, Bytes::copy_from_slice(data))?;
            s.extended_data(id, 1, Bytes::from_static(b"error output"))?;
            s.exit_status_request(id, 7)?;
            s.eof(id)?;
        }
        Ok(())
    }

    async fn shell_request(
        &mut self,
        id: ChannelId,
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.events.send("shell").unwrap();
        if self.interleave_flow_control {
            s.xon_xoff_request(id, true)?;
        }
        s.channel_success(id)
    }

    async fn window_change_request(
        &mut self,
        _: ChannelId,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!((cols, rows), (92, 28));
        self.events.send("resize").unwrap();
        Ok(())
    }

    async fn data(
        &mut self,
        id: ChannelId,
        bytes: &[u8],
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if self.interleave_flow_control && bytes == FLOW_CONTROL_PROBE {
            return Ok(());
        }
        s.data(id, Bytes::copy_from_slice(bytes))?;
        s.eof(id)
    }

    async fn channel_close(
        &mut self,
        _: ChannelId,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        let _ = self.events.send("close");
        Ok(())
    }
}

pub(super) async fn make_test_ssh(
    stall: bool,
    interleave_flow_control: bool,
) -> (
    TestSsh,
    mpsc::UnboundedReceiver<&'static str>,
    oneshot::Sender<()>,
) {
    let mut cfg = server::Config::default();
    if interleave_flow_control {
        cfg.window_size = FLOW_CONTROL_PROBE.len() as u32;
    }
    let key =
        russh::keys::PrivateKey::random(&mut ssh_rand::rng(), russh::keys::Algorithm::Ed25519)
            .unwrap();
    let client = TestClient(key.public_key().clone());
    cfg.keys.push(key);
    let (a, b) = tokio::io::duplex(64 * 1024);
    let (send, wait) = oneshot::channel();
    let (events, rx) = mpsc::unbounded_channel();
    let peer = TestServer {
        events,
        stall: stall.then_some(wait),
        interleave_flow_control,
    };
    let (_, client) = timeout(Duration::from_secs(3), async {
        tokio::join!(
            server::run_stream(Arc::new(cfg), a, peer),
            russh::client::connect_stream(Arc::default(), b, client)
        )
    })
    .await
    .unwrap();
    let mut client = client.unwrap();
    assert!(client.authenticate_none("fixture").await.unwrap().success());
    (
        TestSsh {
            client: Arc::new(Mutex::new(client)),
            interleave_flow_control,
        },
        rx,
        send,
    )
}

async fn fixture(
    desktop: &Desktop,
    environment: Option<crate::profile::Environment>,
    stall: bool,
) -> (
    Uuid,
    mpsc::UnboundedReceiver<&'static str>,
    oneshot::Sender<()>,
) {
    fixture_with_flow_control(desktop, environment, stall, false).await
}

async fn fixture_with_flow_control(
    desktop: &Desktop,
    environment: Option<crate::profile::Environment>,
    stall: bool,
    interleave_flow_control: bool,
) -> (
    Uuid,
    mpsc::UnboundedReceiver<&'static str>,
    oneshot::Sender<()>,
) {
    let (ssh, rx, send) = make_test_ssh(stall, interleave_flow_control).await;
    let id = Uuid::new_v4();
    let mut session = crate::state::test_connected_session(id);
    session.profile.id = Uuid::new_v4();
    session.profile.name = "Fixture".into();
    session.profile.host = "target.invalid".into();
    session.profile.environment = environment;
    {
        let mut profiles = desktop.app.profiles.lock().await;
        profiles.push(session.profile.clone());
        desktop.app.remote.sync_profiles(&profiles).await;
    }
    let gate = desktop.app.remote.gate().await.unwrap();
    gate.policy.fixture.lock().unwrap().insert(id, ssh);
    desktop.app.sessions.lock().await.insert(id, session);
    (id, rx, send)
}

async fn authenticate(desktop: &Desktop, device: &Device) -> UnixStream {
    let mut phone = desktop.peer().await;
    let proof = device.challenge(&mut phone).await;
    send(&mut phone, proof).await;
    assert_eq!(read_control(&mut phone).await, json!({"type":"auth.ok"}));
    phone
}

async fn event(rx: &mut mpsc::UnboundedReceiver<&'static str>, expected: &str) {
    assert_eq!(
        timeout(Duration::from_secs(2), rx.recv()).await.unwrap(),
        Some(expected)
    );
}

#[tokio::test]
async fn n4_launcher_terminal_open_waits_for_replies_amid_flow_control() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let (_, mut ssh, _) = fixture_with_flow_control(
        &desktop,
        Some(crate::profile::Environment::Development),
        false,
        true,
    )
    .await;
    let mut phone = authenticate(&desktop, &device).await;
    let alias = terminal_alias(&mut phone).await;
    let request = |rid: &str, cols: u32| {
        json!({"type":"request","rid":rid,"op":"terminal.open",
            "params":{"session":alias,"cols":cols,"rows":24}})
    };

    send(&mut phone, request("r2", 80)).await;
    let channel = opened_terminal(&mut phone, "r2").await;
    event(&mut ssh, "open").await;
    event(&mut ssh, "shell").await;
    send(&mut phone, json!({"type":"close","channel":channel})).await;
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"closed","channel":channel})
    );
    event(&mut ssh, "close").await;

    send(&mut phone, request("r3", 81)).await;
    terminal_error(&mut phone, "r3", "TERMINAL_FAILED").await;
    for expected in ["open", "pty_refused", "close"] {
        event(&mut ssh, expected).await;
    }
    assert_eq!(desktop.status().await["terminals"], json!([]));
}

#[tokio::test]
async fn n4_device_alias_isolation_pty_bytes_resize_and_eof() {
    use super::protocol_tests::{binary, read_wire};
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let stranger = desktop.pair().await;
    let (id, mut ssh, _) = fixture(
        &desktop,
        Some(crate::profile::Environment::Development),
        false,
    )
    .await;
    let mut other = authenticate(&desktop, &stranger).await;
    let mut phone = authenticate(&desktop, &device).await;
    let alias = terminal_alias(&mut phone).await;
    let other_alias = terminal_alias(&mut other).await;
    assert_ne!(alias, other_alias);
    assert_ne!(alias, json!(id));
    send(&mut other, terminal_open("other-device", &alias)).await;
    terminal_error(&mut other, "other-device", "FORBIDDEN").await;
    assert!(ssh.try_recv().is_err());
    send(&mut phone, terminal_open("open", &alias)).await;
    event(&mut ssh, "open").await;
    event(&mut ssh, "shell").await;
    let reply = read_control(&mut phone).await;
    let ch = reply["result"]["channel"].as_u64().unwrap() as u32;
    assert_eq!(
        reply,
        json!({"type":"response","rid":"open","result":{"channel":ch}})
    );
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"credit","channel":ch,"bytes":32768})
    );
    send(&mut phone, json!({"type":"request","rid":"resize","op":"terminal.resize","params":{"channel":ch,"cols":92,"rows":28}})).await;
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"response","rid":"resize","result":{}})
    );
    event(&mut ssh, "resize").await;

    let bytes = [0, 255, 27, 128];
    send(
        &mut phone,
        json!({"type":"credit","channel":ch,"bytes":bytes.len()}),
    )
    .await;
    phone.write_all(&binary(ch, 1, &bytes)).await.unwrap();
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"credit","channel":ch,"bytes":4})
    );
    assert_eq!(
        read_wire(&mut phone).await,
        (2, binary(ch, 1, &bytes)[5..].to_vec())
    );
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"closed","channel":ch})
    );
    event(&mut ssh, "close").await;
    assert!(desktop.app.sessions.lock().await[&id].terminals.is_empty());
}

#[tokio::test]
async fn n4_classification_change_and_late_open_cleanup_outside_sessions_lock() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let (_, mut ssh, release) = fixture(&desktop, None, true).await;
    let mut phone = authenticate(&desktop, &device).await;
    let list = |rid| json!({"type":"request","rid":rid,"op":"sessions.list"});
    let alias = terminal_alias(&mut phone).await;
    send(&mut phone, terminal_open("opening", &alias)).await;
    event(&mut ssh, "open").await;

    // A second list must acquire the global sessions lock during the stalled SSH open.
    send(&mut phone, list("concurrent")).await;
    assert_eq!(read_control(&mut phone).await["rid"], "concurrent");

    let mut profiles = desktop.app.profiles.lock().await;
    profiles[0].environment = Some(crate::profile::Environment::Production);
    desktop.app.remote.sync_profiles(&profiles).await;
    drop(profiles);
    release.send(()).unwrap();
    terminal_error(&mut phone, "opening", "SESSION_GONE").await;
    event(&mut ssh, "close").await; // Receiving 'shell' here would be a leaked late open.
    send(&mut phone, terminal_open("old-alias", &alias)).await;
    terminal_error(&mut phone, "old-alias", "FORBIDDEN").await;
    send(&mut phone, list("production")).await;
    let production = read_control(&mut phone).await;
    assert_eq!(production["result"]["sessions"][0]["production"], true);
    assert_eq!(production["result"]["sessions"][0]["protected"], true);
    assert_ne!(production["result"]["sessions"][0]["id"], alias);
}

fn terminal_open(rid: &str, alias: &Value) -> Value {
    json!({"type":"request","rid":rid,"op":"terminal.open",
        "params":{"session":alias,"cols":80,"rows":24}})
}

async fn terminal_alias(phone: &mut UnixStream) -> Value {
    send(
        phone,
        json!({"type":"request","rid":"list","op":"sessions.list"}),
    )
    .await;
    read_control(phone).await["result"]["sessions"][0]["id"].clone()
}

async fn terminal_error(phone: &mut UnixStream, rid: &str, code: &str) {
    let expected = format!(r#"{{"error":{{"code":"{code}"}},"rid":"{rid}","type":"response"}}"#);
    assert_eq!(
        super::protocol_tests::read_wire(phone).await,
        (1, expected.into_bytes())
    );
}

async fn opened_terminal(phone: &mut UnixStream, rid: &str) -> u32 {
    let reply = read_control(phone).await;
    let channel = reply["result"]["channel"]
        .as_u64()
        .expect("successful terminal open") as u32;
    assert_eq!(
        reply,
        json!({"type":"response","rid":rid,"result":{"channel":channel}})
    );
    assert_eq!(
        read_control(phone).await,
        json!({"type":"credit","channel":channel,"bytes":32768})
    );
    channel
}

#[tokio::test]
async fn n4_disconnect_and_lifecycle_cancel_pending_terminal_open() {
    for reason in ["disconnect", "disable", "revoke", "reset"] {
        let desktop = Desktop::new().await;
        let device = desktop.pair().await;
        let (_, mut ssh, release) = fixture(&desktop, None, true).await;
        let mut phone = authenticate(&desktop, &device).await;
        let alias = terminal_alias(&mut phone).await;
        send(&mut phone, terminal_open("opening", &alias)).await;
        event(&mut ssh, "open").await;
        match reason {
            "revoke" => desktop.app.remote.revoke(device.id).await.unwrap(),
            "disable" => desktop.app.remote.disable(&desktop.data).await.unwrap(),
            "reset" => reset_vault_at(&desktop.app, &desktop.data).await.unwrap(),
            _ => phone.shutdown().await.unwrap(),
        }
        eof(&mut phone).await;
        release.send(()).unwrap();
        event(&mut ssh, "close").await;
        let status = desktop.status().await;
        assert_eq!(status["terminals"], json!([]));
        assert_eq!(status["enabled"], matches!(reason, "disconnect" | "revoke"));
    }
}

#[tokio::test]
async fn n4_desktop_close_only_closes_the_selected_phone_channel() {
    let desktop = Desktop::new().await;
    let device = desktop.pair().await;
    let (session, mut ssh, _) =
        fixture(&desktop, Some(crate::profile::Environment::Staging), false).await;
    let mut phone = authenticate(&desktop, &device).await;
    let alias = terminal_alias(&mut phone).await;
    send(&mut phone, terminal_open("one", &alias)).await;
    let one = opened_terminal(&mut phone, "one").await;
    send(&mut phone, terminal_open("two", &alias)).await;
    let two = opened_terminal(&mut phone, "two").await;
    for expected in ["open", "shell", "open", "shell"] {
        event(&mut ssh, expected).await;
    }
    let active = desktop.status().await["terminals"]
        .as_array()
        .expect("active phone terminals")
        .clone();
    assert_eq!(active.len(), 2);
    for row in &active {
        assert_eq!(row["device"], json!(device.id));
        assert_eq!(row["sessionLabel"], "Fixture");
        assert!(row["openedAt"].as_u64().unwrap() > 0);
    }
    let row = active.iter().find(|row| row["channel"] == one).unwrap();
    let id = Uuid::parse_str(row["id"].as_str().unwrap()).unwrap();
    desktop.app.remote.close_terminal(id).await.unwrap();
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"closed","channel":one,"code":"CANCELED"})
    );
    event(&mut ssh, "close").await;
    assert!(desktop.app.remote.close_terminal(id).await.is_err());
    let status = desktop.status().await;
    assert_eq!(
        status["terminals"],
        json!([active.iter().find(|row| row["channel"] == two).unwrap()])
    );

    // Already-credited frames in flight for the canceled PTY must not kill its sibling.
    phone
        .write_all(&super::protocol_tests::binary(one, 1, b"in flight"))
        .await
        .unwrap();
    send(&mut phone, json!({"type":"request","rid":"resize","op":"terminal.resize","params":{"channel":two,"cols":92,"rows":28}})).await;
    assert_eq!(
        read_control(&mut phone).await,
        json!({"type":"response","rid":"resize","result":{}})
    );
    event(&mut ssh, "resize").await;
    assert!(desktop.app.sessions.lock().await[&session]
        .terminals
        .is_empty());
}
