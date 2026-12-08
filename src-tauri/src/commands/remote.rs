//! Local experimental settings commands; none are dispatched from the socket.

use serde_json::Value;
use tauri::{AppHandle, State, Window};
use uuid::Uuid;

use crate::{error::AppError, state::AppState};

#[cfg(all(desktop, unix))]
fn local_window(window: &Window) -> Result<(), AppError> {
    if !crate::remote::EXPERIMENTAL_AVAILABLE {
        return Err(unsupported());
    }
    if window.label() != "main" {
        return Err(AppError::Other(
            "Remote access can only be changed from the main window".into(),
        ));
    }
    Ok(())
}

#[cfg(all(desktop, unix))]
fn local_data_dir(app: &AppHandle, window: &Window) -> Result<std::path::PathBuf, AppError> {
    use tauri::Manager;
    local_window(window)?;
    app.path()
        .app_data_dir()
        .map_err(|_| AppError::Other("Cannot determine app data directory".into()))
}

fn unsupported() -> AppError {
    AppError::Other("Experimental remote access is unavailable in this build".into())
}

#[cfg(all(desktop, unix))]
fn approval_notifier(app: AppHandle) -> impl Fn() + Send + Sync + 'static {
    use tauri::{Emitter, EventTarget};
    move || {
        let _ = app.emit_to(
            EventTarget::webview_window("main"),
            "remote-terminal-approvals-changed",
            (),
        );
    }
}

#[cfg(all(desktop, unix))]
pub(crate) fn restore_at_startup(app: AppHandle) {
    use tauri::Manager;
    if !cfg!(target_os = "macos") {
        return;
    }
    let Ok(data) = app.path().app_data_dir() else {
        tracing::warn!("Cannot determine remote access app data directory");
        return;
    };
    let state = app.state::<AppState>();
    let remote = state.remote.clone();
    // Bind the registry path before IPC can unlock or reset the vault. A release
    // build must still be able to migrate or clear devices without serving peers.
    #[cfg(all(target_os = "macos", not(test)))]
    remote.configure_store(&data);
    if !crate::remote::EXPERIMENTAL_AVAILABLE {
        return;
    }
    let vault = state.vault.clone();
    let sessions = state.sessions.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(error) = remote
            .restore_with_notifications(&data, vault, sessions, approval_notifier(app))
            .await
        {
            tracing::warn!(%error, "Could not restore remote access");
        }
    });
}

#[tauri::command]
pub async fn enable_remote_access(
    app: AppHandle,
    window: Window,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    #[cfg(all(desktop, unix))]
    {
        let data = local_data_dir(&app, &window)?;
        state
            .remote
            .enable_with_notifications(
                &data,
                state.vault.clone(),
                state.sessions.clone(),
                approval_notifier(app),
            )
            .await
    }
    #[cfg(not(all(desktop, unix)))]
    {
        let _ = (app, window, state);
        Err(unsupported())
    }
}

#[tauri::command]
pub async fn disable_remote_access(
    app: AppHandle,
    window: Window,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    #[cfg(all(desktop, unix))]
    {
        state
            .remote
            .disable(&local_data_dir(&app, &window)?)
            .await?;
        Ok(())
    }
    #[cfg(not(all(desktop, unix)))]
    {
        let _ = (app, window, state);
        Err(unsupported())
    }
}

#[tauri::command]
pub async fn remote_status(window: Window, state: State<'_, AppState>) -> Result<Value, AppError> {
    #[cfg(all(desktop, unix))]
    {
        local_window(&window)?;
        Ok(serde_json::to_value(
            state.remote.status(&state.vault).await,
        )?)
    }
    #[cfg(not(all(desktop, unix)))]
    {
        let _ = (window, state);
        Err(unsupported())
    }
}

#[tauri::command]
pub async fn remote_pair_invite(
    window: Window,
    state: State<'_, AppState>,
) -> Result<Value, AppError> {
    #[cfg(all(desktop, unix))]
    {
        local_window(&window)?;
        Ok(serde_json::to_value(
            state.remote.invite(&state.vault).await?,
        )?)
    }
    #[cfg(not(all(desktop, unix)))]
    {
        let _ = (window, state);
        Err(unsupported())
    }
}

#[tauri::command]
pub async fn remote_pair_decide(
    window: Window,
    state: State<'_, AppState>,
    id: Uuid,
    code: Option<String>,
    name: Option<String>,
) -> Result<(), AppError> {
    #[cfg(all(desktop, unix))]
    {
        local_window(&window)?;
        state
            .remote
            .decide(&state.vault, id, code.as_deref(), name.as_deref())
            .await
    }
    #[cfg(not(all(desktop, unix)))]
    {
        let _ = (window, state, id, code, name);
        Err(unsupported())
    }
}

/// A local grant to list a live session, optionally with terminal.use, sftp.read or sftp.write.
#[tauri::command]
pub async fn remote_share_session(
    window: Window,
    state: State<'_, AppState>,
    device: Uuid,
    session: Uuid,
    terminal: Option<bool>,
    sftp: Option<bool>,
    sftp_write: Option<bool>,
) -> Result<(), AppError> {
    #[cfg(all(desktop, unix))]
    {
        local_window(&window)?;
        let profiles = state.profiles.lock().await;
        state
            .remote
            .share_session(
                &state.vault,
                &profiles,
                device,
                session,
                terminal
                    .map(|terminal| (terminal, sftp.unwrap_or(false), sftp_write.unwrap_or(false))),
            )
            .await
    }
    #[cfg(not(all(desktop, unix)))]
    {
        let _ = (window, state, device, session, terminal, sftp, sftp_write);
        Err(unsupported())
    }
}

#[tauri::command]
pub async fn remote_terminal_decide(
    window: Window,
    state: State<'_, AppState>,
    id: Uuid,
    approve: bool,
) -> Result<(), AppError> {
    #[cfg(all(desktop, unix))]
    {
        local_window(&window)?;
        state
            .remote
            .decide_terminal(&state.vault, id, approve)
            .await
    }
    #[cfg(not(all(desktop, unix)))]
    {
        let _ = (window, state, id, approve);
        Err(unsupported())
    }
}

#[tauri::command]
pub async fn remote_terminal_close(
    window: Window,
    state: State<'_, AppState>,
    id: Uuid,
) -> Result<(), AppError> {
    #[cfg(all(desktop, unix))]
    {
        local_window(&window)?;
        state.remote.close_terminal(id).await
    }
    #[cfg(not(all(desktop, unix)))]
    {
        let _ = (window, state, id);
        Err(unsupported())
    }
}

#[tauri::command]
pub async fn remote_revoke(
    window: Window,
    state: State<'_, AppState>,
    id: Uuid,
) -> Result<(), AppError> {
    #[cfg(all(desktop, unix))]
    {
        local_window(&window)?;
        state.remote.revoke(id).await
    }
    #[cfg(not(all(desktop, unix)))]
    {
        let _ = (window, state, id);
        Err(unsupported())
    }
}
