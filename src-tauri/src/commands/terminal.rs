// commands/terminal.rs — Terminal Tauri commands
//
// Handles: open_terminal, write_terminal, resize_terminal, close_terminal, terminal_diag_log
//
// Terminal output is streamed from Rust to frontend via Tauri Channel<TerminalEvent>.
// Terminal input is sent from frontend to Rust via invoke('write_terminal').

use tauri::ipc::Channel;
use tauri::State;

use crate::error::AppError;
use crate::ssh::terminal as term;
use crate::state::{AppState, SessionId, SessionState, TerminalEvent, TerminalId};

// ─── Commands ───────────────────────────────────────────

#[tauri::command]
pub async fn open_terminal(
    state: State<'_, AppState>,
    session_id: SessionId,
    cols: u32,
    rows: u32,
    on_output: Channel<TerminalEvent>,
) -> Result<TerminalId, AppError> {
    let (ssh_handle, cancel) = {
        let sessions = state.sessions.lock().await;
        let session = sessions
            .get(&session_id)
            .ok_or(AppError::SessionNotFound(session_id))?;
        if session.state != SessionState::Connected {
            return Err(AppError::NotConnected);
        }
        (
            session.ssh_handle.clone().ok_or(AppError::NotConnected)?,
            session.cancel_token.clone(),
        )
    };
    let terminal_handle = term::open_pty(&ssh_handle, &cancel, cols, rows, on_output).await?;
    let terminal_id = terminal_handle.id;

    let mut sessions = state.sessions.lock().await;
    let error = match sessions.get_mut(&session_id) {
        Some(session) if session.state == SessionState::Connected && !cancel.is_cancelled() => {
            session.terminals.insert(terminal_id, terminal_handle);
            tracing::info!("Opened terminal {terminal_id} on session {session_id} ({cols}x{rows})");
            return Ok(terminal_id);
        }
        Some(_) => AppError::NotConnected,
        None => AppError::SessionNotFound(session_id),
    };
    drop(sessions);
    let _ = term::close_terminal(&terminal_handle.command_tx).await;
    if let Some(mut task) = terminal_handle.reader_task {
        if tokio::time::timeout(std::time::Duration::from_millis(500), &mut task)
            .await
            .is_err()
        {
            task.abort();
        }
    }
    Err(error)
}

#[tauri::command]
pub async fn write_terminal(
    state: State<'_, AppState>,
    session_id: SessionId,
    terminal_id: TerminalId,
    data: Vec<u8>,
) -> Result<(), AppError> {
    write_terminal_inner(&state, session_id, terminal_id, data).await
}

async fn write_terminal_inner(
    state: &AppState,
    session_id: SessionId,
    terminal_id: TerminalId,
    data: Vec<u8>,
) -> Result<(), AppError> {
    let tx = terminal_sender(state, session_id, terminal_id).await?;
    term::write_data(&tx, &data).await
}

async fn terminal_sender(
    state: &AppState,
    session_id: SessionId,
    terminal_id: TerminalId,
) -> Result<tokio::sync::mpsc::Sender<crate::state::TerminalCommand>, AppError> {
    let sessions = state.sessions.lock().await;
    let terminal = sessions
        .get(&session_id)
        .ok_or(AppError::SessionNotFound(session_id))?
        .terminals
        .get(&terminal_id)
        .ok_or(AppError::TerminalNotFound(terminal_id))?;
    Ok(terminal.command_tx.clone())
}

#[tauri::command]
pub async fn resize_terminal(
    state: State<'_, AppState>,
    session_id: SessionId,
    terminal_id: TerminalId,
    cols: u32,
    rows: u32,
) -> Result<(), AppError> {
    let tx = terminal_sender(&state, session_id, terminal_id).await?;
    term::resize_pty(&tx, cols, rows).await?;

    // The terminal may have closed while the resize was queued.
    if let Some(terminal) = state
        .sessions
        .lock()
        .await
        .get_mut(&session_id)
        .and_then(|session| session.terminals.get_mut(&terminal_id))
    {
        terminal.cols = cols;
        terminal.rows = rows;
    }
    Ok(())
}

#[tauri::command]
pub async fn close_terminal(
    state: State<'_, AppState>,
    session_id: SessionId,
    terminal_id: TerminalId,
) -> Result<(), AppError> {
    let terminal = state
        .sessions
        .lock()
        .await
        .get_mut(&session_id)
        .ok_or(AppError::SessionNotFound(session_id))?
        .terminals
        .remove(&terminal_id)
        .ok_or(AppError::TerminalNotFound(terminal_id))?;

    // Send close command through the mpsc channel.
    term::close_terminal(&terminal.command_tx).await?;

    if let Some(task) = terminal.reader_task {
        let _ = tokio::time::timeout(std::time::Duration::from_millis(500), task).await;
    }

    tracing::info!("Closed terminal {terminal_id} on session {session_id}");

    Ok(())
}

/// Only numeric observations cross IPC; never accept arbitrary diagnostic text.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalDiagReport {
    input_events: u64,
    input_bytes: u64,
    input_max_bytes: u64,
    channel_events: u64,
    channel_bytes: u64,
    channel_max_bytes: u64,
    writes: u64,
    write_bytes: u64,
    write_max_bytes: u64,
    write_completions: u64,
    write_latency_us: u64,
    write_max_latency_us: u64,
    focused_keydowns: u64,
    unfocused_keydowns: u64,
}

#[tauri::command]
pub fn terminal_diag_log(terminal_id: TerminalId, report: TerminalDiagReport) {
    if crate::terminal_diag_enabled() {
        tracing::info!(
            target: crate::TERMINAL_DIAG_LOG_TARGET,
            %terminal_id,
            event = "frontend",
            input_events = report.input_events,
            input_bytes = report.input_bytes,
            input_max_bytes = report.input_max_bytes,
            channel_events = report.channel_events,
            channel_bytes = report.channel_bytes,
            channel_max_bytes = report.channel_max_bytes,
            writes = report.writes,
            write_bytes = report.write_bytes,
            write_max_bytes = report.write_max_bytes,
            write_completions = report.write_completions,
            write_latency_us = report.write_latency_us,
            write_max_latency_us = report.write_max_latency_us,
            focused_keydowns = report.focused_keydowns,
            unfocused_keydowns = report.unfocused_keydowns,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{test_connected_session, TerminalChannelHandle, TerminalCommand};
    use russh::keys::ssh_encoding::{Decode, Decoder};
    use tokio::sync::mpsc;
    use uuid::Uuid;

    async fn terminal(
        state: &AppState,
    ) -> (SessionId, TerminalId, mpsc::Receiver<TerminalCommand>) {
        let session_id = Uuid::new_v4();
        let id = Uuid::new_v4();
        let mut session = test_connected_session(session_id);
        let (command_tx, rx) = mpsc::channel(1);
        session.terminals.insert(
            id,
            TerminalChannelHandle {
                id,
                channel_id: russh::ChannelId::decode(&mut Decoder::new(&[0; 4][..]).unwrap())
                    .unwrap(),
                command_tx,
                reader_task: None,
                cols: 80,
                rows: 24,
            },
        );
        state.sessions.lock().await.insert(session_id, session);
        (session_id, id, rx)
    }

    #[tokio::test]
    async fn t4_slow_terminal_does_not_block_another_session() {
        let state = AppState::default();
        let (a, terminal_a, mut rx_a) = terminal(&state).await;
        let (b, terminal_b, mut rx_b) = terminal(&state).await;
        write_terminal_inner(&state, a, terminal_a, vec![1])
            .await
            .unwrap();
        let mut slow = std::pin::pin!(write_terminal_inner(&state, a, terminal_a, vec![2]));
        tokio::select! {
            biased;
            result = &mut slow => panic!("full terminal queue unexpectedly completed: {result:?}"),
            _ = std::future::ready(()) => {}
        }

        tokio::select! {
            biased;
            result = write_terminal_inner(&state, b, terminal_b, vec![3]) => result.unwrap(),
            _ = std::future::ready(()) => panic!("session B was blocked by session A's full terminal queue"),
        }
        assert!(matches!(rx_b.try_recv(), Ok(TerminalCommand::Write(data)) if data == [3]));
        assert!(matches!(rx_a.try_recv(), Ok(TerminalCommand::Write(data)) if data == [1]));
        slow.await.unwrap();
        assert!(matches!(rx_a.try_recv(), Ok(TerminalCommand::Write(data)) if data == [2]));
    }
}
