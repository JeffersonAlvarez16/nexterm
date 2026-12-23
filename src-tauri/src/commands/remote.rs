//! Local phone access commands; none are dispatched from the socket.

use serde_json::Value;
use tauri::{AppHandle, State, Window};
use uuid::Uuid;

use crate::{error::AppError, state::AppState};

#[cfg(all(desktop, unix))]
fn local_window(window: &Window) -> Result<(), AppError> {
    if !crate::remote::AVAILABLE {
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
    AppError::Other("Phone access is only available on macOS".into())
}

#[tauri::command]
pub fn remote_access_available() -> bool {
    #[cfg(all(desktop, unix))]
    {
        crate::remote::AVAILABLE
    }
    #[cfg(not(all(desktop, unix)))]
    {
        false
    }
}

#[cfg(all(desktop, unix))]
fn pairing_notifier(app: AppHandle) -> impl Fn() + Send + Sync + 'static {
    use tauri::{Emitter, EventTarget};
    move || {
        let _ = app.emit_to(
            EventTarget::webview_window("main"),
            "remote-pairing-changed",
            (),
        );
    }
}

#[cfg(all(desktop, unix))]
fn configure_connector(app: &AppHandle, state: &AppState) {
    use tauri::{Emitter, EventTarget};
    let app = app.clone();
    state
        .remote
        .configure_connector(crate::commands::connection::RemoteConnector::new(
            state,
            move |id, connected| {
                let _ = app.emit_to(
                    EventTarget::webview_window("main"),
                    "remote-session-changed",
                    (id, connected),
                );
            },
        ));
}

#[cfg(all(desktop, unix))]
pub(crate) fn restore_at_startup(app: AppHandle) {
    use tauri::Manager;
    if !crate::remote::AVAILABLE {
        return;
    }
    let Ok(data) = app.path().app_data_dir() else {
        tracing::warn!("Cannot determine remote access app data directory");
        return;
    };
    let state = app.state::<AppState>();
    let remote = state.remote.clone();
    configure_connector(&app, &state);
    // Set up the registry before IPC can unlock or reset the vault.
    #[cfg(all(target_os = "macos", not(test)))]
    remote.configure_store(&data);
    let vault = state.vault.clone();
    let sessions = state.sessions.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let profiles = state.profiles.lock().await;
        if remote
            .restore_with_notifications(
                &data,
                vault,
                sessions,
                &profiles,
                pairing_notifier(app.clone()),
            )
            .await
            .is_err()
        {
            tracing::warn!("Could not restore remote access");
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
        local_window(&window)?;
        // Reject before consulting profiles. The backend checks again while
        // holding the vault for the full enable transaction (profiles -> vault).
        crate::remote::require_unlocked(&state.vault).await?;
        configure_connector(&app, &state);
        let data = local_data_dir(&app, &window)?;
        let profiles = state.profiles.lock().await;
        state
            .remote
            .enable_with_notifications(
                &data,
                state.vault.clone(),
                state.sessions.clone(),
                &profiles,
                pairing_notifier(app),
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
pub async fn reset_remote_access(
    app: AppHandle,
    window: Window,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    #[cfg(all(desktop, unix))]
    {
        state
            .remote
            .repair(&local_data_dir(&app, &window)?, &state.vault)
            .await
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
    approve: bool,
) -> Result<(), AppError> {
    #[cfg(all(desktop, unix))]
    {
        local_window(&window)?;
        state.remote.decide(&state.vault, id, approve).await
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
