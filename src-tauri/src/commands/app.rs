//! All in-app quit/restart requests use the same authorization gate. In
//! particular the updater never invokes an unguarded restart or installer.

use crate::{
    lifecycle::{ExitKind, Fallback, Request, Snapshot},
    state::AppState,
};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, State};
use uuid::Uuid;

const EXIT_STATE: &str = "app-exit-state";
const FRONTEND_GRACE: Duration = Duration::from_secs(2);

fn announce(app: &AppHandle) {
    let _ = app.emit_to("main", EXIT_STATE, app.state::<AppState>().exit.snapshot());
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
                    | "app_external_editor"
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

pub(crate) fn request_quit(app: &AppHandle) {
    let request = app.state::<AppState>().exit.request(ExitKind::Quit);
    announce(app);
    let Some(request) = request else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FRONTEND_GRACE).await;
        let state = app.state::<AppState>();
        let sessions = state.sessions.lock().await;
        // With a live session but no webview response, an external editor may
        // have work not yet polled. An archive lease can also stand for a draft
        // only the webview knows about. Never infer consent from either case.
        let clean =
            sessions.is_empty() && !state.exit.has_external_editor() && state.archives.is_idle();
        let fallback = state.exit.fallback(request.id, clean);
        if fallback == Fallback::Clean && state.archives.seal_if_idle() {
            drop(sessions);
            if state.exit.ready(request.id, Vec::new()) {
                let _ = app_finish_exit(app, request.id).await;
            }
            return;
        }
        drop(sessions);
        if fallback == Fallback::Clean {
            state.exit.reset(request.id);
        }
        if matches!(fallback, Fallback::Notify | Fallback::Clean) {
            announce(&app);
            notice_unresponsive(&app);
        }
    });
}

fn notice_unresponsive(app: &AppHandle) {
    use tauri_plugin_dialog::DialogExt;
    if !app.state::<AppState>().exit.begin_notice() {
        return;
    }
    let builder = app.dialog().message("NexTerm could not check for pending work. Nothing was discarded. Return to NexTerm and try quitting again.").title("NexTerm");
    #[cfg(desktop)]
    let builder = if let Some(window) = app.get_webview_window("main") {
        builder.parent(&window)
    } else {
        builder
    };
    let app = app.clone();
    builder.show(move |_| app.state::<AppState>().exit.end_notice());
}

async fn report_without_webview(app: AppHandle, id: Uuid) {
    use tauri_plugin_dialog::DialogExt;
    tokio::time::sleep(FRONTEND_GRACE).await;
    let Some(snapshot) = app.state::<AppState>().exit.take_unseen_ready(id) else {
        return;
    };
    if snapshot.reports.is_empty() {
        let _ = app_finish_exit(app, id).await;
        return;
    }
    let mut body = String::from("The requested shutdown has finished waiting for archive saves. Review these results and paths before leaving.\n");
    for report in snapshot.reports {
        use std::fmt::Write;
        let _ = writeln!(body, "\n{}", report.outcome);
        if let Some(detail) = report.detail {
            let _ = writeln!(body, "{detail}");
        }
        for path in report.backup_path.into_iter().chain(report.paths) {
            let _ = writeln!(body, "{path}");
        }
    }
    let dialog = app.dialog().message(body).title("NexTerm");
    dialog.show(move |acknowledged| {
        if acknowledged {
            tauri::async_runtime::spawn(async move {
                let _ = app_finish_exit(app, id).await;
            });
        }
    });
}

#[tauri::command]
pub(crate) fn app_exit_state(state: State<'_, AppState>) -> Option<Snapshot> {
    state.exit.snapshot()
}

#[tauri::command]
pub(crate) fn app_exit_seen(state: State<'_, AppState>, request_id: Uuid) {
    state.exit.seen(request_id);
}

#[tauri::command]
pub(crate) fn app_external_editor(state: State<'_, AppState>, present: bool) {
    state.exit.set_external_editor(present);
}

#[tauri::command]
pub(crate) async fn app_answer_exit(
    app: AppHandle,
    request_id: Uuid,
    allow: bool,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let start = state.exit.started(request_id).ok_or("stale_exit_request")?;
    if !state.exit.answer(request_id, allow) {
        return Err("stale_exit_request".into());
    }
    if !allow {
        #[cfg(desktop)]
        state.exit.take_update(request_id);
        announce(&app);
        return Ok(());
    }
    state.archives.begin_shutdown();
    announce(&app);
    // This task outlives the webview and always waits for publishing/cleanup.
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        state.archives.shutdown().await;
        if state
            .exit
            .ready(request_id, state.archives.save_reports_since(start))
        {
            announce(&app);
            report_without_webview(app.clone(), request_id).await;
        }
    });
    Ok(())
}

#[tauri::command]
pub(crate) async fn app_finish_exit(app: AppHandle, request_id: Uuid) -> Result<(), String> {
    let state = app.state::<AppState>();
    match state.exit.finish(request_id).ok_or("stale_exit_request")? {
        ExitKind::Quit => app.exit(0),
        ExitKind::Restart => {
            #[cfg(desktop)]
            {
                let result = if let Some(prepared) = state.exit.take_update(request_id) {
                    // Windows runs the installer and exits from this call. The
                    // archives have already finished, and paths were reviewed.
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
                if let Err(error) = result {
                    state.exit.reset(request_id);
                    state.archives.reopen_after_failed_update();
                    announce(&app);
                    return Err(error);
                }
                // Unlike restart() on the main thread, this delivers RunEvent::Exit.
                app.request_restart();
            }
            #[cfg(not(desktop))]
            return Err("restart_unavailable".into());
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
    if app.state::<AppState>().exit.snapshot().is_some() {
        return Err("exit_in_progress".into());
    }
    // This resource came from the updater's signed-update check. Download and
    // signature verification are harmless to the running process; install is
    // only callable by finish after approval and drain.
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
    let state = app.state::<AppState>();
    let request = state
        .exit
        .request(ExitKind::Restart)
        .ok_or("exit_in_progress")?;
    state.exit.set_update(
        request.id,
        crate::lifecycle::PreparedUpdate { update, bytes },
    );
    announce(app);
    Ok(request)
}
