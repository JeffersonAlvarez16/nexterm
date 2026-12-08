//! Local settings commands. Neither is dispatched from the socket.

use tauri::{AppHandle, State, Window};

use crate::{error::AppError, state::AppState};

#[cfg(all(desktop, unix))]
fn local_data_dir(app: &AppHandle, window: &Window) -> Result<std::path::PathBuf, AppError> {
    use tauri::Manager;

    if window.label() != "main" {
        return Err(AppError::Other(
            "Remote access can only be changed from the main window".into(),
        ));
    }
    app.path()
        .app_data_dir()
        .map_err(|_| AppError::Other("Cannot determine app data directory".into()))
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
        let vault = state.vault.lock().await;
        if !vault.as_ref().is_some_and(crate::vault::Vault::is_unlocked) {
            return Err(AppError::VaultLocked);
        }
        state.remote.enable(&data).await?;
        Ok(())
    }
    #[cfg(not(all(desktop, unix)))]
    {
        let _ = (app, window, state);
        Err(AppError::Other(
            "Remote access is unsupported on this platform".into(),
        ))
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
        Err(AppError::Other(
            "Remote access is unsupported on this platform".into(),
        ))
    }
}
