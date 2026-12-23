//! All quit and restart routes share one request-scoped authorization gate.

#[cfg(desktop)]
use crate::lifecycle::Request;
use crate::{
    lifecycle::{work::PageWork, ExitKind, ExitState, Phase, Snapshot, Timeout, FRONTEND_GRACE},
    state::{AppState, SessionState},
};
use std::time::Instant;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogBuilder, MessageDialogButtons, MessageDialogKind,
};
use uuid::Uuid;

const EXIT_STATE: &str = "app-exit-state";

fn current_state(state: &AppState) -> ExitState {
    let mut exit = state.exit.state();
    (exit.unknown_work, exit.writing) = state.work.review(|page| {
        sessions_accounted(state, page)
            && state
                .archives
                .accounts_for(page.map_or(&[], |page| &page.archives))
    });
    if let (Some(snapshot), Some(start)) = (&mut exit.snapshot, exit.started) {
        if snapshot.phase == Phase::Review {
            snapshot.reports = state.archives.save_reports_since(start);
        }
    }
    exit
}

fn announce(app: &AppHandle) {
    let _ = app.emit_to("main", EXIT_STATE, current_state(&app.state::<AppState>()));
}

pub(super) fn archive_save_completed(app: &AppHandle) {
    let exit = current_state(&app.state::<AppState>());
    if exit
        .snapshot
        .as_ref()
        .is_some_and(|snapshot| snapshot.phase == Phase::Review)
    {
        let _ = app.emit_to("main", EXIT_STATE, exit);
    }
}

/// Freeze new command work after consent, without blocking exit acknowledgments
/// or cancellation of an already-issued transfer.
pub(crate) fn guard_invokes(
    dispatch: impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static,
) -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    move |invoke| {
        let webview = invoke.message.webview();
        let command = invoke.message.command();
        if webview.state::<AppState>().exit.rejects_new_work()
            && !matches!(
                command,
                "app_exit_state"
                    | "app_exit_seen"
                    | "app_exit_failure_seen"
                    | "app_exit_work"
                    | "app_finish_exit"
                    | "archive_close"
                    | "sftp_cancel_transfer"
            )
        {
            if command.starts_with("archive_") {
                invoke.resolver.reject(serde_json::json!({"code":"busy"}));
            } else {
                invoke
                    .resolver
                    .reject("App shutdown is already in progress");
            }
            return true;
        }
        dispatch(invoke)
    }
}

fn sessions_accounted(state: &AppState, page: Option<&PageWork>) -> bool {
    state.sessions.try_lock().is_ok_and(|sessions| {
        sessions.iter().all(|(id, session)| {
            matches!(
                session.state,
                SessionState::Disconnected | SessionState::Error { .. }
            ) || page.is_some_and(|page| page.sessions.contains(id))
        })
    })
}

/// No page can certify clean on AppKit's native route. In particular, live
/// sessions may have external changes the webview has not reported yet.
pub(crate) fn seal_clean(state: &AppState) -> bool {
    state.work.seal_auto(None, |_| {
        sessions_accounted(state, None) && state.archives.seal_if_idle()
    })
}

pub(super) fn seal_automatic(state: &AppState, proof: PageWork) -> bool {
    state.work.seal_auto(Some(proof), |page| {
        sessions_accounted(state, page)
            && state
                .archives
                .seal_if_accounted_and_clean(page.map_or(&[], |page| &page.archives))
    })
}

pub(crate) fn request_quit(app: &AppHandle) {
    let state = app.state::<AppState>();
    let request = state.exit.request_quit();
    announce(app);
    if let Some(request) = request {
        watch_webview(app.clone(), request.id, Phase::Review);
    } else {
        // Replay to any reloaded coordinator and wake the current watchdog so
        // it rechecks liveness immediately. Only one owner can take over.
        state.exit.retry.notify_one();
    }
}

fn watch_webview(app: AppHandle, id: Uuid, phase: Phase) {
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        loop {
            tokio::select! {
                _ = tokio::time::sleep(FRONTEND_GRACE) => {},
                _ = state.exit.retry.notified() => {},
            }
            match state
                .exit
                .timeout(id, phase, Instant::now(), || seal_clean(&state))
            {
                Timeout::Obsolete => break,
                Timeout::Wait => continue,
                Timeout::Clean => {
                    app.exit(0);
                    break;
                }
                Timeout::Native(snapshot) => {
                    announce(&app);
                    if phase == Phase::Review {
                        native_review(&app, snapshot);
                    } else {
                        native_ready(&app, snapshot);
                    }
                    break;
                }
            }
        }
    });
}

fn native_dialog(app: &AppHandle, body: String) -> MessageDialogBuilder<tauri::Wry> {
    let builder = app.dialog().message(body).title("NexTerm");
    #[cfg(desktop)]
    let builder = if let Some(window) = app.get_webview_window("main") {
        builder.parent(&window)
    } else {
        builder
    };
    builder
}

fn native_review(app: &AppHandle, snapshot: Snapshot) {
    let id = snapshot.request.id;
    let action = match snapshot.request.kind {
        ExitKind::Quit => "Quit NexTerm",
        ExitKind::Restart => "Update and restart NexTerm",
    };
    let app = app.clone();
    native_dialog(&app, format!("{action}? NexTerm cannot check the editor right now. Continuing discards unsaved text and other pending changes, but waits for remote writes and recovery. Cancel keeps your work."))
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom("Continue".into(), "Cancel".into()))
        .show(move |allow| { let _ = answer_exit(&app, id, true, allow, true, None); });
}

fn native_ready(app: &AppHandle, snapshot: Snapshot) {
    let id = snapshot.request.id;
    let handle = app.clone();
    let finish = move || {
        tauri::async_runtime::spawn(async move {
            if finish_exit(handle, id, true).await.is_err() {
                tracing::warn!(%id, "Native exit could not finish");
            }
        });
    };
    if snapshot.reports.is_empty() {
        finish();
        return;
    }
    let mut body = String::from("NexTerm finished waiting for archive saves. Review these results and paths before leaving.\n");
    for report in snapshot.reports {
        use std::fmt::Write;
        let _ = writeln!(body, "\n{}", report.outcome);
        if report.outcome == "saved" {
            body.push_str("Restart the application that uses this archive to load the changes.\n");
        }
        if let Some(detail) = report.detail {
            let _ = writeln!(body, "{detail}");
        }
        for path in report.backup_path.into_iter().chain(report.paths) {
            let _ = writeln!(body, "{path}");
        }
    }
    // Approval already happened. Closing this informational dialog is also
    // acknowledgment; it cannot strand the request in native Ready.
    native_dialog(app, body).show(move |_| finish());
}

#[tauri::command]
pub(crate) fn app_exit_state(state: State<'_, AppState>) -> ExitState {
    current_state(&state)
}

#[tauri::command]
pub(crate) fn app_exit_seen(state: State<'_, AppState>, request_id: Uuid, phase: Phase) -> bool {
    state.exit.heartbeat(request_id, phase, Instant::now())
}

#[tauri::command]
pub(crate) fn app_exit_failure_seen(state: State<'_, AppState>, request_id: Uuid) {
    state.exit.failure_seen(request_id);
}

#[tauri::command]
pub(crate) fn app_exit_work(app: AppHandle, work: PageWork) {
    let state = app.state::<AppState>();
    state.work.report(work);
    if state
        .exit
        .state()
        .snapshot
        .is_some_and(|snapshot| snapshot.phase == Phase::Review && !snapshot.native)
    {
        announce(&app);
    }
}

pub(crate) async fn settle_exit(state: &AppState) {
    state.work.seal();
    tokio::join!(state.work.drain(), state.archives.shutdown());
}

fn answer_exit(
    app: &AppHandle,
    id: Uuid,
    native: bool,
    allow: bool,
    confirmed: bool,
    proof: Option<PageWork>,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let mut unverified = false;
    let start = state.exit.answer_if(id, native, allow, || {
        if confirmed {
            state.work.seal();
            return true;
        }
        let sealed = proof.is_some_and(|page| seal_automatic(&state, page));
        unverified = !sealed;
        sealed
    });
    let Some(start) = start else {
        if unverified {
            announce(app);
        }
        return Err(if unverified {
            "unverified_exit_work"
        } else {
            "stale_exit_request"
        }
        .into());
    };
    if !allow {
        announce(app);
        return Ok(());
    }
    let invalidated = state.archives.begin_shutdown();
    announce(app);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        settle_exit(&state).await;
        if state
            .exit
            .ready(id, state.archives.save_reports_since(start), invalidated)
        {
            announce(&app);
            if native {
                if let Some(snapshot) = current_state(&state).snapshot {
                    native_ready(&app, snapshot);
                }
            } else {
                watch_webview(app, id, Phase::Ready);
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub(crate) async fn app_answer_exit(
    app: AppHandle,
    request_id: Uuid,
    allow: bool,
    confirmed: Option<bool>,
    proof: Option<PageWork>,
) -> Result<(), String> {
    answer_exit(
        &app,
        request_id,
        false,
        allow,
        confirmed.unwrap_or(false),
        proof,
    )
}

#[tauri::command]
pub(crate) async fn app_finish_exit(app: AppHandle, request_id: Uuid) -> Result<(), String> {
    finish_exit(app, request_id, false).await
}

async fn finish_exit(app: AppHandle, id: Uuid, native: bool) -> Result<(), String> {
    let state = app.state::<AppState>();
    match state.exit.finish(id, native).ok_or("stale_exit_request")? {
        ExitKind::Quit => app.exit(0),
        ExitKind::Restart => {
            announce(&app);
            #[cfg(desktop)]
            let result = if let Some(prepared) = state.exit.take_update(id) {
                // Windows runs the installer and exits from this call. The
                // archives have already drained and their paths were shown.
                tauri::async_runtime::spawn_blocking(move || {
                    prepared
                        .update
                        .install(&prepared.bytes)
                        .map_err(|e| e.to_string())
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|value| value)
            } else {
                Err("missing_prepared_update".into())
            };
            #[cfg(not(desktop))]
            let result: Result<(), String> = Err("restart_unavailable".into());
            if let Err(error) = result {
                if state.exit.fail_restart(id, error.clone(), || {
                    state.archives.reopen_after_failed_update();
                    state.work.reopen();
                }) {
                    announce(&app);
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(FRONTEND_GRACE).await;
                        if let Some(failure) = app.state::<AppState>().exit.take_unseen_failure(id)
                        {
                            native_dialog(
                                &app,
                                format!(
                                    "NexTerm could not install the update.\n\n{}",
                                    failure.message
                                ),
                            )
                            .kind(MessageDialogKind::Error)
                            .show(|_| {});
                        }
                    });
                }
                return Err(error);
            }
            #[cfg(desktop)]
            if state.exit.installed(id) {
                // Unlike restart() on the main thread, this delivers RunEvent::Exit.
                app.request_restart();
            }
        }
    }
    Ok(())
}

#[cfg(desktop)]
#[derive(serde::Serialize)]
#[serde(tag = "event", content = "data", rename_all_fields = "camelCase")]
pub(crate) enum UpdateProgress {
    Started { content_length: Option<u64> },
    Progress { chunk_length: usize },
    Finished,
}

#[cfg(desktop)]
#[tauri::command]
pub(crate) async fn app_prepare_update(
    webview: tauri::Webview,
    rid: tauri::ResourceId,
    on_progress: tauri::ipc::Channel<UpdateProgress>,
) -> Result<Request, String> {
    let app = webview.app_handle();
    if current_state(&app.state::<AppState>()).snapshot.is_some() {
        return Err("exit_in_progress".into());
    }
    // Download the signed update now; install is only callable after consent
    // and drain, and the prepared resource belongs to that request alone.
    let update = webview
        .resources_table()
        .get::<tauri_plugin_updater::Update>(rid)
        .map_err(|e| e.to_string())?;
    let mut first = true;
    let bytes = update
        .download(
            |chunk_length, content_length| {
                if first {
                    first = false;
                    let _ = on_progress.send(UpdateProgress::Started { content_length });
                }
                let _ = on_progress.send(UpdateProgress::Progress { chunk_length });
            },
            || {
                let _ = on_progress.send(UpdateProgress::Finished);
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    let request = app
        .state::<AppState>()
        .exit
        .request_restart(crate::lifecycle::PreparedUpdate { update, bytes })
        .ok_or("exit_in_progress")?;
    announce(app);
    watch_webview(app.clone(), request.id, Phase::Review);
    Ok(request)
}
