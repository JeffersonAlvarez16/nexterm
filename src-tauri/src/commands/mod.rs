// commands/ — Tauri IPC command handlers
//
// Each submodule exposes #[tauri::command] functions that are
// registered in main.rs via generate_handler![].

pub mod connection;
pub mod docker;
pub mod edit_hash;
pub mod exec;
pub mod keygen;
pub mod monitoring;
pub mod passwords;
pub mod profile;
pub mod proxmox;
pub mod remote;
pub mod sftp;
pub mod terminal;
pub mod tunnel;
pub mod vault;
