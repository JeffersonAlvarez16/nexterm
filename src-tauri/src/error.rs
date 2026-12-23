// error.rs — Unified error type for all Tauri IPC commands
//
// All internal errors convert to AppError via From impls.
// AppError serializes as a string for Tauri IPC transport.

use uuid::Uuid;

use crate::state::{SessionId, TerminalId};
use thiserror::Error;

#[cfg(all(desktop, unix))]
#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopReason {
    HostKey,
    Credentials,
    Mfa,
    KnownHosts,
}

#[derive(Error, Debug)]
pub enum AppError {
    #[error("SSH error: {0}")]
    Ssh(#[from] russh::Error),

    #[error("SFTP error: {0}")]
    Sftp(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Session not found: {0}")]
    SessionNotFound(SessionId),

    #[error("Not connected")]
    NotConnected,

    #[error("Authentication failed: {0}")]
    AuthFailed(String),

    #[error("Keyboard-interactive authentication error: {0}")]
    KeyboardInteractive(String),

    #[error("SSH agent error: {0}")]
    Agent(String),

    #[error("Host key verification failed")]
    HostKeyRejected,

    #[cfg(all(desktop, unix))]
    #[error("Connection needs desktop interaction")]
    NeedsDesktop(DesktopReason),

    #[error("Your user cannot read the OpenSSH known hosts file: {}", .0.display())]
    KnownHostsPermissionDenied(std::path::PathBuf),

    #[error("Terminal not found: {0}")]
    TerminalNotFound(TerminalId),

    #[error("Tunnel error: {0}")]
    TunnelError(String),

    #[error("Profile error: {0}")]
    ProfileError(String),

    #[error("Keychain error: {0}")]
    KeychainError(String),

    #[error("Vault error: {0}")]
    VaultError(String),

    #[error("Vault is locked — unlock with master password first")]
    VaultLocked,

    #[error("Wrong master password")]
    VaultWrongPassword,

    #[error("Reveal not authorized — re-authenticate to reveal this secret")]
    RevealNotAuthorized,

    #[error("Transfer cancelled")]
    TransferCancelled,

    #[error("Key error: {0}")]
    KeyError(String),

    #[error("Connection timeout")]
    ConnectionTimeout,

    #[error("Connection target changed or could not be confirmed. Start the connection again.")]
    ConnectionTargetChanged,

    #[error("Exec timeout")]
    ExecTimeout,

    #[error("Exec cancelled")]
    ExecCancelled,

    #[error("User selection required: profile has multiple users — provide a userId")]
    UserSelectionRequired,

    #[error("User not found: {0}")]
    UserNotFound(Uuid),

    #[error("{0}")]
    Other(String),
}

// Serialize as string for Tauri IPC — Tauri requires Serialize on error types
impl serde::Serialize for AppError {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(&self.to_string())
    }
}

impl From<serde_json::Error> for AppError {
    fn from(err: serde_json::Error) -> Self {
        AppError::Other(format!("JSON error: {err}"))
    }
}

impl From<uuid::Error> for AppError {
    fn from(err: uuid::Error) -> Self {
        AppError::Other(format!("UUID error: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_serializes_to_string() {
        let err = AppError::NotConnected;
        let serialized = serde_json::to_string(&err).unwrap();
        assert_eq!(serialized, "\"Not connected\"");
    }

    #[test]
    fn auth_failed_serializes_with_message() {
        let err = AppError::AuthFailed("wrong password".to_string());
        let serialized = serde_json::to_string(&err).unwrap();
        assert_eq!(serialized, "\"Authentication failed: wrong password\"");
    }

    #[test]
    fn session_not_found_serializes() {
        let id = uuid::Uuid::nil();
        let err = AppError::SessionNotFound(id);
        let serialized = serde_json::to_string(&err).unwrap();
        assert!(serialized.contains("Session not found"));
    }

    #[test]
    fn io_error_converts() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let app_err: AppError = io_err.into();
        assert!(matches!(app_err, AppError::Io(_)));
    }

    #[test]
    fn keyboard_interactive_serializes_with_message() {
        let err = AppError::KeyboardInteractive("answer count mismatch".to_string());
        let serialized = serde_json::to_string(&err).unwrap();
        assert_eq!(
            serialized,
            "\"Keyboard-interactive authentication error: answer count mismatch\""
        );
    }

    #[test]
    fn agent_serializes_with_message() {
        let err = AppError::Agent("no identities in agent".to_string());
        let serialized = serde_json::to_string(&err).unwrap();
        assert_eq!(serialized, "\"SSH agent error: no identities in agent\"");
    }

    #[test]
    fn reveal_not_authorized_serializes_to_clear_string() {
        let err = AppError::RevealNotAuthorized;
        let serialized = serde_json::to_string(&err).unwrap();
        assert_eq!(
            serialized,
            "\"Reveal not authorized — re-authenticate to reveal this secret\""
        );
    }

    #[test]
    fn exec_cancelled_serializes() {
        let err = AppError::ExecCancelled;
        let serialized = serde_json::to_string(&err).unwrap();
        assert_eq!(serialized, "\"Exec cancelled\"");
    }

    #[test]
    fn all_variants_serialize() {
        let id = uuid::Uuid::nil();
        let variants: Vec<AppError> = vec![
            AppError::Sftp("test".into()),
            AppError::Agent("test".into()),
            AppError::Io(std::io::Error::other("test")),
            AppError::SessionNotFound(id),
            AppError::NotConnected,
            AppError::AuthFailed("test".into()),
            AppError::KeyboardInteractive("test".into()),
            AppError::HostKeyRejected,
            AppError::TerminalNotFound(id),
            AppError::TunnelError("test".into()),
            AppError::ProfileError("test".into()),
            AppError::KeychainError("test".into()),
            AppError::VaultError("test".into()),
            AppError::VaultLocked,
            AppError::VaultWrongPassword,
            AppError::RevealNotAuthorized,
            AppError::TransferCancelled,
            AppError::KeyError("test".into()),
            AppError::ConnectionTimeout,
            AppError::ConnectionTargetChanged,
            AppError::ExecTimeout,
            AppError::ExecCancelled,
            AppError::UserSelectionRequired,
            AppError::UserNotFound(id),
            AppError::Other("test".into()),
        ];

        for variant in variants {
            let result = serde_json::to_string(&variant);
            assert!(result.is_ok(), "Failed to serialize: {:?}", variant);
        }
    }
}
