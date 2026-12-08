//! Non-interactive SSH entry point. Stdout is reserved for socket bytes.

use std::process::ExitCode;

#[cfg(unix)]
#[path = "../remote/endpoint.rs"]
mod endpoint;
#[cfg(unix)]
#[path = "../remote/relay.rs"]
mod relay;

fn main() -> ExitCode {
    if std::env::args_os().len() != 1 {
        eprintln!("Usage: nexterm-remote-bridge");
        return ExitCode::FAILURE;
    }
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            use std::io::ErrorKind::{ConnectionRefused, NotFound};
            match e.kind() {
                NotFound | ConnectionRefused => {
                    eprintln!("nexterm-remote-bridge: NexTerm is not running or remote access is disabled");
                }
                _ => eprintln!("nexterm-remote-bridge: {e}"),
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(unix)]
fn run() -> std::io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(async {
        use endpoint::{check_parent, check_peer, owned_socket, socket_path, uid, CONNECT_TIMEOUT};
        use std::{io, os::unix::fs::MetadataExt};
        use tokio::{io as async_io, net::UnixStream, time::timeout};

        let config: serde_json::Value =
            serde_json::from_str(include_str!("../../tauri.conf.json"))?;
        let identifier = config["identifier"]
            .as_str()
            .ok_or_else(|| io::Error::other("Missing NexTerm app identifier"))?;
        let data = dirs::data_dir()
            .ok_or_else(|| io::Error::other("Cannot determine app data directory"))?;
        let path = socket_path(&data.join(identifier))?;
        check_parent(path.parent().expect("socket has a parent"), false)?;
        if owned_socket(&path)?.mode() & 0o7777 != 0o600 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Unsafe remote control socket permissions",
            ));
        }

        let socket = timeout(CONNECT_TIMEOUT, UnixStream::connect(&path))
            .await
            .map_err(|_| {
                io::Error::new(io::ErrorKind::TimedOut, "Timed out connecting to NexTerm")
            })??;
        check_peer(&socket, uid())?;
        relay::relay(socket, async_io::stdin(), async_io::stdout()).await
    });
    // Tokio's pending OS stdin read cannot be cancelled. Socket EOF must still
    // return immediately; the standalone process exits and closes its pipes.
    runtime.shutdown_background();
    result
}

#[cfg(not(unix))]
fn run() -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Remote access is unsupported on this platform",
    ))
}
