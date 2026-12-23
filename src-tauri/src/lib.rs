// lib.rs — Module declarations and re-exports for NexTerm
//
// The crate is organized into domain modules:
// - agent: Backend policy for agent requests
// - error: Unified error type (AppError)
// - state: Application state, session handles, shared types
// - profile: Connection profile types and persistence
// - ssh: SSH protocol operations (session, handler, terminal, sftp, tunnel, keys, known_hosts)
// - commands: Tauri IPC command handlers

pub mod agent;
pub mod archive;
pub mod commands;
pub mod crypto;
pub mod error;
pub mod fs_secure;
mod lifecycle;
pub mod passwords;
pub mod profile;
#[cfg(all(desktop, unix))]
mod remote;
pub mod secure_mem;
pub mod ssh;
pub mod state;
pub mod vault;

use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, Instant};

use passwords::PasswordStore;
use state::{AppState, AutoLockState};
use tokio::sync::Mutex;
use vault::{suspend_gap_detected, Vault};

/// How often the background auto-lock task wakes up to check idle/suspend.
const AUTO_LOCK_TICK: Duration = Duration::from_secs(15);

/// Tolerated scheduling jitter on top of [`AUTO_LOCK_TICK`] before a tick gap is
/// treated as an OS suspend. Generous enough to absorb a stalled/overloaded
/// event loop without false-locking, tight enough that real sleep (seconds to
/// hours of frozen wall time) is always caught.
const SUSPEND_SLACK: Duration = Duration::from_secs(20);

/// Lock the vault in `AppState` if it is currently unlocked, zeroizing the
/// derived key. Idempotent: safe to call when already locked or absent.
async fn lock_vault(
    vault: &Mutex<Option<Vault>>,
    #[cfg(all(desktop, unix))] auto_lock: &AutoLockState,
) {
    let mut guard = vault.lock().await;
    if let Some(v) = guard.as_mut() {
        if v.is_unlocked() {
            v.lock(); // drops the Zeroizing<[u8;32]>, wiping key material
            #[cfg(all(desktop, unix))]
            auto_lock.cancel_connections();
            tracing::info!("Vault auto-locked");
        }
    }
}

/// Lock the INDEPENDENT password store if it is currently unlocked, zeroizing
/// the derived key, and clear any outstanding reveal grant. Idempotent: safe to
/// call when already locked or absent. Mirrors [`lock_vault`] but is a separate
/// path so the password store auto-locks on ITS OWN clock and suspend, never
/// extended by SSH-vault activity. Clearing the reveal grant here guarantees a
/// store that auto-locks can never be revealed again without a fresh re-auth.
async fn lock_passwords(
    passwords: &Mutex<Option<PasswordStore>>,
    reveal_grant: &StdMutex<Option<(String, Instant)>>,
) {
    let mut guard = passwords.lock().await;
    if let Some(s) = guard.as_mut() {
        if s.is_unlocked() {
            s.lock(); // drops the Zeroizing<[u8;32]>, wiping key material
            tracing::info!("Password store auto-locked");
        }
    }
    // Always clear the grant on auto-lock, independent of prior unlock state.
    *reveal_grant.lock().unwrap() = None;
}

/// Handle a watchdog tick gap without changing remote access or the SSH vault.
async fn handle_suspend(
    gap: Duration,
    passwords: &Mutex<Option<PasswordStore>>,
    grant: &StdMutex<Option<(String, Instant)>>,
) -> bool {
    if !suspend_gap_detected(gap, AUTO_LOCK_TICK, SUSPEND_SLACK) {
        return false;
    }
    tracing::info!("Detected clock gap of {gap:?} (likely OS suspend) — locking password store");
    lock_passwords(passwords, grant).await;
    true
}

/// Spawn the background idle/suspend auto-lock task.
///
/// The task wakes every [`AUTO_LOCK_TICK`] and:
///  1. Detects OS suspend by the *monotonic-clock gap* heuristic. Tauri 2.10's
///     `RunEvent` exposes no OS suspend/resume signal (only winit-level
///     `Resumed`, which is a rendering-lifecycle event, not power management),
///     so we infer suspension: while the machine sleeps this task is frozen, so
///     on wake the elapsed gap between ticks far exceeds the tick interval.
///     `suspend_gap_detected` turns that into a defensive immediate lock.
///  2. Otherwise applies the idle-timeout policy via `AutoLockState`.
///
/// It does nothing while a store is locked or absent (the lock call is a
/// no-op). Cleanly stops with the app: it is a detached task on Tauri's async
/// runtime which is torn down on exit — it never panics on shutdown because it
/// only ever locks (idempotent) and reads atomics/mutexes that outlive it for
/// the process lifetime via `Arc`.
///
/// The SSH vault and the INDEPENDENT password store are each evaluated on their
/// OWN [`AutoLockState`] clock within the same tick, so SSH activity can never
/// keep the password store unlocked (and vice-versa). On suspend only the
/// password store is locked defensively: the SSH vault stays unlocked so live
/// sessions and new connections survive a laptop sleep without re-prompting for
/// the master password. Locking the password store also clears its reveal grant.
fn spawn_auto_lock_task(
    vault: Arc<Mutex<Option<Vault>>>,
    auto_lock: Arc<AutoLockState>,
    passwords: Arc<Mutex<Option<PasswordStore>>>,
    passwords_auto_lock: Arc<AutoLockState>,
    pw_reveal_grant: Arc<StdMutex<Option<(String, Instant)>>>,
) {
    tauri::async_runtime::spawn(async move {
        let mut last_tick = Instant::now();
        loop {
            tokio::time::sleep(AUTO_LOCK_TICK).await;

            let now = Instant::now();
            let gap = now.saturating_duration_since(last_tick);
            last_tick = now;

            if handle_suspend(gap, &passwords, &pw_reveal_grant).await {
                // Treat resume as fresh: don't also fire an idle lock on the
                // same tick using a now-stale activity timestamp.
                continue;
            }

            // Idle policy, evaluated INDEPENDENTLY per store on its own clock.
            // `should_lock_now` already honors timeout==0 (disabled).
            if auto_lock.should_lock_now(now) {
                lock_vault(
                    &vault,
                    #[cfg(all(desktop, unix))]
                    &auto_lock,
                )
                .await;
            }
            if passwords_auto_lock.should_lock_now(now) {
                lock_passwords(&passwords, &pw_reveal_grant).await;
            }
        }
    });
}

pub(crate) const SFTP_LISTING_LOG_TARGET: &str = "nexterm_sftp_listing";
pub(crate) const TERMINAL_DIAG_LOG_TARGET: &str = "nexterm_terminal_diag";
static TERMINAL_DIAG_ENABLED: OnceLock<bool> = OnceLock::new();

pub(crate) fn terminal_diag_enabled() -> bool {
    TERMINAL_DIAG_ENABLED.get().copied().unwrap_or(false)
}

#[cfg(test)]
#[test]
fn terminal_diagnostics_are_disabled_by_default() {
    assert!(!terminal_diag_enabled());
}

#[cfg(any(target_os = "macos", test))]
fn open_daily_listing_log(
    dir: &std::path::Path,
    date: chrono::NaiveDate,
) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options
        .append(true)
        .create(true)
        .open(dir.join(format!("sftp-{date}.log")))
}

#[cfg(test)]
#[test]
fn listing_log_appends_and_rolls_daily() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let day = chrono::NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
    let next = day.succ_opt().unwrap();
    open_daily_listing_log(dir.path(), day)
        .unwrap()
        .write_all(b"read\n")
        .unwrap();
    open_daily_listing_log(dir.path(), day)
        .unwrap()
        .write_all(b"serialized\n")
        .unwrap();
    open_daily_listing_log(dir.path(), next)
        .unwrap()
        .write_all(b"read\n")
        .unwrap();
    assert_eq!(
        std::fs::read(dir.path().join("sftp-2025-01-01.log")).unwrap(),
        b"read\nserialized\n"
    );
    assert_eq!(
        std::fs::read(dir.path().join("sftp-2025-01-02.log")).unwrap(),
        b"read\n"
    );
}

fn init_tracing() {
    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
    let stderr_filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let stderr = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
    use tracing_subscriber::Layer;
    let subscriber = tracing_subscriber::registry().with(stderr.with_filter(stderr_filter));

    #[cfg(target_os = "macos")]
    let subscriber = subscriber.with(dirs::home_dir().and_then(|home| {
        let dir = home.join("Library/Logs/com.jeffersonalvarez.nexterm");
        if std::fs::create_dir_all(&dir).is_err() {
            eprintln!("Could not initialize persistent SFTP listing diagnostics");
            return None;
        }
        let terminal_diag = terminal_diag_enabled();
        Some(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || -> Box<dyn std::io::Write> {
                    match open_daily_listing_log(&dir, chrono::Utc::now().date_naive()) {
                        Ok(file) => Box::new(file),
                        Err(_) => Box::new(std::io::sink()),
                    }
                })
                // Persist only the dedicated, path-free diagnostics. Other app and
                // dependency traces can contain command arguments.
                .with_filter(tracing_subscriber::filter::filter_fn(move |meta| {
                    meta.target() == SFTP_LISTING_LOG_TARGET
                        || (terminal_diag && meta.target() == TERMINAL_DIAG_LOG_TARGET)
                })),
        )
    }));
    subscriber.init();
}

/// Initialize and run the Tauri application
pub fn run() {
    let terminal_diag = *TERMINAL_DIAG_ENABLED
        .get_or_init(|| matches!(std::env::var("NEXTERM_TERMINAL_DIAG").as_deref(), Ok("1")));
    init_tracing();

    let app_state = AppState::default();
    // Clone the shared handles the background auto-lock task needs *before*
    // `manage` takes ownership of the state.
    let vault_handle = Arc::clone(&app_state.vault);
    let auto_lock_handle = Arc::clone(&app_state.auto_lock);
    // Independent password-store handles for the same watchdog (own clock).
    let passwords_handle = Arc::clone(&app_state.passwords);
    let passwords_auto_lock_handle = Arc::clone(&app_state.passwords_auto_lock);
    let pw_reveal_grant_handle = Arc::clone(&app_state.pw_reveal_grant);
    // A SECOND clone of the reveal-grant handle for the window-blur handler,
    // which invalidates the fresh reveal grant the moment the window loses focus
    // (independent of the auto-lock watchdog, which keeps the first clone).
    let pw_reveal_grant_blur = Arc::clone(&app_state.pw_reveal_grant);

    let mut builder = tauri::Builder::default();

    // Single-instance lock MUST be the first registered plugin (per the plugin
    // docs). It guarantees only one process touches profiles.json / vault.json,
    // preventing two instances from racing on those files (silent data loss).
    // A second launch surfaces the already-running window instead of spawning a
    // duplicate. Desktop-only: the plugin is not available on mobile targets.
    #[cfg(desktop)]
    {
        use tauri::Manager;
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }));
    }

    // Signal opt-in before frontend code starts, without a diagnostic IPC call
    // on the default path or a change to the existing open_terminal response.
    if terminal_diag {
        builder = builder.plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("terminal-diag")
                .js_init_script("window.__NEXTERM_TERMINAL_DIAG__ = true;".to_string())
                .build(),
        );
    }

    #[cfg(target_os = "macos")]
    {
        // A predefined Quit item calls native terminate directly. Preserve the
        // rest of the system menu but route its Quit action and Cmd-Q through
        // the same protocol as the close button.
        builder = builder
            .menu(|app| {
                use tauri::menu::{Menu, MenuItem, MenuItemKind};
                let menu = Menu::default(app)?;
                if let Some(MenuItemKind::Submenu(application)) = menu.items()?.first() {
                    if let Some(last) = application.items()?.len().checked_sub(1) {
                        application.remove_at(last)?;
                    }
                    application.append(&MenuItem::with_id(
                        app,
                        "nexterm-request-quit",
                        "Quit NexTerm",
                        true,
                        Some("Cmd+Q"),
                    )?)?;
                }
                Ok(menu)
            })
            .on_menu_event(|app, event| {
                if event.id() == "nexterm-request-quit" {
                    commands::app::request_quit(app);
                }
            });
    }

    builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_opener::init())
        .setup(move |app| {
            #[cfg(desktop)]
            {
                use tauri::Manager;
                if let Ok(data_dir) = app.path().app_data_dir() {
                    ssh::known_hosts::configure_own_known_hosts(&data_dir);
                    // Profiles are independent of the vault and the webview. Fill
                    // the shared inventory before restoring phone access or IPC.
                    let state = app.state::<AppState>();
                    if tauri::async_runtime::block_on(commands::profile::load_profiles_at(
                        &state,
                        Some(&data_dir),
                    ))
                    .is_err()
                    {
                        tracing::warn!("Could not load saved profiles during setup");
                    }
                }
            }
            #[cfg(target_os = "macos")]
            lifecycle::macos::install(app.handle());
            #[cfg(desktop)]
            app.handle()
                .plugin(tauri_plugin_updater::Builder::new().build())?;

            // Start the idle/suspend auto-lock watchdog. It drives BOTH the SSH
            // vault and the independent password store, each on its own clock.
            spawn_auto_lock_task(
                Arc::clone(&vault_handle),
                Arc::clone(&auto_lock_handle),
                Arc::clone(&passwords_handle),
                Arc::clone(&passwords_auto_lock_handle),
                Arc::clone(&pw_reveal_grant_handle),
            );
            #[cfg(all(desktop, unix))]
            commands::remote::restore_at_startup(app.handle().clone());
            #[cfg(all(desktop, target_os = "macos"))]
            commands::agent::restore_at_startup(app.handle().clone());

            // Lock-on-blur for the password reveal grant. When the main window
            // loses focus, invalidate the fresh reveal grant immediately so a
            // revealed secret can never be re-revealed after the user tabs away
            // without a fresh re-auth. This is the SAFE MINIMUM: it clears ONLY
            // the grant (mirroring `lock_passwords`'s grant-clear) and does NOT
            // fully lock the password store — idle/suspend already own full
            // locking. The SSH vault is intentionally left untouched.
            //
            // We also emit `pw-focus-lost` so the frontend can hide any
            // currently-revealed secret in the UI.
            {
                use tauri::{Emitter, Manager};
                let app_handle = app.handle().clone();
                if let Some(window) = app.get_webview_window("main") {
                    let grant = Arc::clone(&pw_reveal_grant_blur);
                    let emit_window = window.clone();
                    window.on_window_event(move |event| match event {
                        tauri::WindowEvent::Focused(false) => {
                            *grant.lock().unwrap() = None;
                            tracing::info!("Window lost focus — cleared password reveal grant");
                            // Best-effort UI notification; ignore emit errors
                            // (e.g. during teardown) since the grant is already
                            // cleared, which is the security-critical part.
                            let _ = emit_window.emit("pw-focus-lost", ());
                        }
                        // macOS keeps the process alive when the last window is
                        // closed (dock convention). NexTerm is a single-window
                        // app, so closing the window (red traffic-light / Cmd-W)
                        // must quit the whole app instead of leaving a headless
                        // process holding the single-instance lock.
                        tauri::WindowEvent::CloseRequested { api, .. } => {
                            api.prevent_close();
                            commands::app::request_quit(&app_handle);
                        }
                        _ => {}
                    });
                }
            }
            Ok(())
        })
        .manage(app_state)
        .invoke_handler(commands::app::guard_invokes(tauri::generate_handler![
            commands::app::app_exit_state,
            commands::app::app_exit_seen,
            commands::app::app_exit_failure_seen,
            commands::app::app_exit_work,
            commands::app::app_answer_exit,
            commands::app::app_finish_exit,
            #[cfg(desktop)]
            commands::app::app_prepare_update,
            commands::remote::remote_access_available,
            commands::remote::enable_remote_access,
            commands::remote::disable_remote_access,
            commands::remote::reset_remote_access,
            commands::remote::remote_status,
            commands::remote::remote_pair_invite,
            commands::remote::remote_pair_decide,
            commands::remote::remote_revoke,
            commands::remote::remote_terminal_close,
            #[cfg(all(desktop, target_os = "macos"))]
            commands::agent::agent_create,
            #[cfg(all(desktop, target_os = "macos"))]
            commands::agent::agent_update,
            #[cfg(all(desktop, target_os = "macos"))]
            commands::agent::agent_revoke,
            #[cfg(all(desktop, target_os = "macos"))]
            commands::agent::agent_list,
            #[cfg(all(desktop, target_os = "macos"))]
            commands::agent::agent_audit_recent,
            #[cfg(all(desktop, target_os = "macos"))]
            commands::agent::agents_kill_switch,
            #[cfg(all(desktop, target_os = "macos"))]
            commands::agent::agent_access_enabled,
            #[cfg(all(desktop, target_os = "macos"))]
            commands::agent::agent_approval_respond,
            // Profile CRUD
            commands::profile::save_profile,
            commands::profile::load_profiles,
            commands::profile::delete_profile,
            commands::profile::get_profile,
            commands::profile::export_profiles,
            commands::profile::import_profiles,
            commands::profile::reorder_profiles,
            // Vault
            commands::vault::vault_status,
            commands::vault::vault_create,
            commands::vault::vault_unlock,
            commands::vault::vault_lock,
            commands::vault::vault_set_idle_timeout,
            commands::vault::vault_reset,
            commands::vault::store_credential,
            commands::vault::has_credential,
            commands::vault::delete_credential,
            // Password manager (independent second vault)
            commands::passwords::pw_status,
            commands::passwords::pw_create,
            commands::passwords::pw_unlock,
            commands::passwords::pw_lock,
            commands::passwords::pw_set_idle_timeout,
            commands::passwords::pw_reset,
            commands::passwords::pw_change_master,
            commands::passwords::pw_list,
            commands::passwords::pw_add,
            commands::passwords::pw_update,
            commands::passwords::pw_update_meta,
            commands::passwords::pw_update_secret,
            commands::passwords::pw_delete,
            commands::passwords::pw_reauth,
            commands::passwords::pw_reveal,
            commands::passwords::pw_generate,
            commands::passwords::pw_export_to_file,
            commands::passwords::pw_import_from_file,
            // Connection
            #[cfg(desktop)]
            commands::connection::use_nexterm_known_hosts,
            commands::connection::connect,
            commands::connection::disconnect,
            commands::connection::list_sessions,
            commands::connection::get_session_state,
            commands::connection::respond_host_key_verification,
            commands::connection::respond_keyboard_interactive_challenge,
            commands::connection::test_connection,
            commands::connection::list_ssh_keys,
            // Terminal
            commands::terminal::open_terminal,
            commands::terminal::write_terminal,
            commands::terminal::resize_terminal,
            commands::terminal::close_terminal,
            commands::terminal::terminal_diag_log,
            // SFTP
            commands::sftp::sftp_open,
            commands::sftp::sftp_close,
            commands::sftp::sftp_list_dir,
            commands::sftp::sftp_list_dir_ack,
            commands::sftp::sftp_cancel_list_dir,
            commands::sftp::sftp_stat,
            commands::sftp::sftp_mkdir,
            commands::sftp::sftp_delete,
            commands::sftp::sftp_rename,
            commands::sftp::sftp_upload,
            commands::sftp::sftp_download,
            commands::sftp::sftp_download_folder,
            commands::sftp::sftp_upload_folder,
            commands::sftp::sftp_read_file,
            commands::sftp::sftp_write_file,
            commands::sftp::sftp_search,
            commands::sftp::sftp_cancel_transfer,
            commands::archive::archive_open,
            commands::archive::archive_level,
            commands::archive::archive_read_text,
            commands::archive::archive_write_text,
            commands::archive::archive_replace,
            commands::archive::archive_add,
            commands::archive::archive_delete,
            commands::archive::archive_extract,
            commands::archive::archive_revert,
            commands::archive::archive_discard,
            commands::archive::archive_save,
            commands::archive::archive_close,
            commands::sftp::choose_application,
            commands::sftp::sftp_open_external,
            commands::sftp::sftp_open_with_app,
            commands::edit_hash::edit_temp_file_sha256,
            commands::sftp::sftp_save_and_reveal,
            commands::sftp::list_local_dir,
            commands::sftp::open_local_file,
            commands::sftp::open_local_file_with,
            commands::sftp::sftp_remote_exists,
            commands::sftp::local_stat,
            commands::sftp::sftp_check_conflicts,
            // Tunnel
            commands::tunnel::create_tunnel,
            commands::tunnel::start_tunnel,
            commands::tunnel::stop_tunnel,
            commands::tunnel::remove_tunnel,
            commands::tunnel::list_tunnels,
            // SSH keygen
            commands::keygen::generate_ssh_key,
            // SSH exec
            commands::exec::ssh_exec,
            // Monitoring
            commands::monitoring::start_monitoring,
            commands::monitoring::stop_monitoring,
            commands::monitoring::kill_remote_process,
            // Docker (remote container management via SSH)
            commands::docker::docker_list_containers,
            commands::docker::docker_lifecycle_action,
            commands::docker::docker_get_logs,
            // Proxmox guest management via SSH (pct for LXC, qm for QEMU VMs)
            commands::proxmox::proxmox_list_lxc,
            commands::proxmox::proxmox_list_vms,
            commands::proxmox::proxmox_lifecycle_action,
            commands::proxmox::proxmox_list_snapshots,
            commands::proxmox::proxmox_create_snapshot,
            commands::proxmox::proxmox_rollback_snapshot,
            commands::proxmox::proxmox_delete_snapshot,
        ]))
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            use tauri::Manager;
            match event {
                tauri::RunEvent::ExitRequested { api, code, .. } => {
                    use lifecycle::ExitKind;
                    let kind = if code == Some(tauri::RESTART_EXIT_CODE) {
                        ExitKind::Restart
                    } else {
                        ExitKind::Quit
                    };
                    if !app.state::<AppState>().exit.permits_exit_kind(kind) {
                        api.prevent_exit();
                        commands::app::request_quit(app);
                    }
                }
                tauri::RunEvent::Exit => {
                    let state = app.state::<AppState>();
                    tauri::async_runtime::block_on(commands::app::settle_exit(&state));
                    #[cfg(all(desktop, unix))]
                    tauri::async_runtime::block_on(state.remote.shutdown());
                    #[cfg(all(desktop, target_os = "macos"))]
                    if let Some(agents) = state.agents.get() {
                        tauri::async_runtime::block_on(agents.shutdown());
                    }
                }
                _ => {}
            }
        });
}
