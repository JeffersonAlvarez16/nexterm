//! Local main-window commands; no agent socket request can invoke these.

use std::sync::Arc;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, EventTarget, Manager, State, Window};
use uuid::Uuid;

use crate::{
    agent::audit::AuditRecord,
    error::AppError,
    remote::agent::{Enrollment, Registry, Rule, Service},
    state::AppState,
};

async fn service(app: &AppHandle, state: &AppState) -> Result<Arc<Service>, AppError> {
    let data = app
        .path()
        .app_data_dir()
        .map_err(|_| AppError::Other("Cannot determine app data directory".into()))?;
    let app = app.clone();
    let service = state
        .agents
        .get_or_try_init(|| async {
            Service::open(&data, state, move |request| {
                app.get_webview_window("main").is_some()
                    && app
                        .emit_to(
                            EventTarget::webview_window("main"),
                            "agent-approval-request",
                            request,
                        )
                        .is_ok()
            })
        })
        .await?;
    Ok(service.clone())
}

fn local(window: &Window) -> Result<(), AppError> {
    if window.label() != "main" {
        return Err(AppError::Other(
            "Agent access can only be changed from the main window".into(),
        ));
    }
    Ok(())
}

pub(crate) fn restore_at_startup(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let result = async {
            service(&app, &app.state::<AppState>())
                .await?
                .restore()
                .await?;
            Ok::<(), AppError>(())
        }
        .await;
        if result.is_err() {
            tracing::warn!("Could not restore agent access");
        }
    });
}

#[tauri::command]
pub(crate) async fn agent_create(
    app: AppHandle,
    window: Window,
    state: State<'_, AppState>,
    name: String,
    hosts: Vec<Uuid>,
    allowlist: Vec<Rule>,
) -> Result<Enrollment, AppError> {
    local(&window)?;
    Ok(service(&app, &state)
        .await?
        .create(name, hosts, allowlist)
        .await?)
}

#[derive(serde::Deserialize)]
pub(crate) struct Update {
    name: String,
    hosts: Vec<Uuid>,
    allowlist: Vec<Rule>,
    enabled: bool,
}

#[tauri::command]
pub(crate) async fn agent_update(
    app: AppHandle,
    window: Window,
    state: State<'_, AppState>,
    agent_id: Uuid,
    update: Update,
) -> Result<(), AppError> {
    local(&window)?;
    Ok(service(&app, &state).await?.update(
        agent_id,
        update.name,
        update.hosts,
        update.allowlist,
        update.enabled,
    )?)
}

#[tauri::command]
pub(crate) async fn agent_revoke(
    app: AppHandle,
    window: Window,
    state: State<'_, AppState>,
    agent_id: Uuid,
) -> Result<(), AppError> {
    local(&window)?;
    Ok(service(&app, &state).await?.revoke(agent_id).await?)
}

#[tauri::command]
pub(crate) async fn agent_list(
    app: AppHandle,
    window: Window,
    state: State<'_, AppState>,
) -> Result<Registry, AppError> {
    local(&window)?;
    Ok(service(&app, &state).await?.list())
}

#[tauri::command(rename_all = "snake_case")]
pub(crate) async fn agent_audit_recent(
    app: AppHandle,
    window: Window,
    state: State<'_, AppState>,
    limit: usize,
    agent_id: Option<Uuid>,
) -> Result<Vec<AuditRecord>, AppError> {
    local(&window)?;
    Ok(service(&app, &state)
        .await?
        .audit_recent(limit, agent_id)
        .await?)
}

#[tauri::command]
pub(crate) async fn agents_kill_switch(
    app: AppHandle,
    window: Window,
    state: State<'_, AppState>,
    on: bool,
) -> Result<(), AppError> {
    local(&window)?;
    Ok(service(&app, &state).await?.set_kill(on).await?)
}

#[tauri::command]
pub(crate) async fn agent_access_enabled(
    app: AppHandle,
    window: Window,
    state: State<'_, AppState>,
    enabled: Option<bool>,
) -> Result<Value, AppError> {
    local(&window)?;
    let service = service(&app, &state).await?;
    if let Some(enabled) = enabled {
        service.set_enabled(enabled).await?;
    }
    let registry = service.list();
    Ok(json!({"enabled":registry.enabled, "kill_switch":registry.kill_switch}))
}

#[tauri::command]
pub(crate) async fn agent_approval_respond(
    window: Window,
    state: State<'_, AppState>,
    request_id: Uuid,
    approve: bool,
) -> Result<(), AppError> {
    local(&window)?;
    let service = state
        .agents
        .get()
        .ok_or_else(|| AppError::Other("Agent access is not initialized".into()))?;
    Ok(service.respond(request_id, approve)?)
}
