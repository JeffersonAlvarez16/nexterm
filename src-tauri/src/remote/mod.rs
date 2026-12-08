use std::{
    fs::{self, Metadata},
    io,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    net::{UnixListener, UnixStream},
    sync::Mutex,
    task::{JoinHandle, JoinSet},
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

mod endpoint;
mod flow;
mod protocol;
mod wire;
use endpoint::{check_parent, check_peer, owned_socket, socket_path, uid, CONNECT_TIMEOUT};

const MAX_PEERS: usize = 32;

#[derive(Default)]
pub(crate) struct RemoteAccess(Mutex<Option<Listener>>);

impl RemoteAccess {
    pub(crate) async fn enable(&self, data: &Path) -> io::Result<()> {
        let mut active = self.0.lock().await;
        if active.is_some() {
            return Ok(());
        }
        let path = socket_path(data)?;
        let parent = path.parent().expect("socket has a parent");
        check_parent(parent, true)?;

        // The desktop single-instance lock plus this state lock serialize bind and cleanup.
        match owned_socket(&path) {
            Ok(meta) => match timeout(CONNECT_TIMEOUT, UnixStream::connect(&path)).await {
                Ok(Err(e)) if e.kind() == io::ErrorKind::ConnectionRefused => {
                    unlink_socket(&path, &meta)?
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "Remote control socket may still be in use",
                    ))
                }
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }

        let listener = UnixListener::bind(&path)?;
        let file = SocketFile {
            identity: owned_socket(&path)?,
            path,
        };
        fs::set_permissions(&file.path, fs::Permissions::from_mode(0o600))?;
        save_setting(parent_for(&file.path), true)?;

        let stop = CancellationToken::new();
        let task = tokio::spawn(serve(listener, stop.clone()));
        *active = Some(Listener {
            stop,
            task,
            _file: file,
        });
        Ok(())
    }

    pub(crate) async fn disable(&self, data: &Path) -> io::Result<()> {
        let mut active = self.0.lock().await;
        // Disable even when the filesystem can no longer persist the preference.
        stop_listener(active.take()).await;
        let path = socket_path(data)?;
        let parent = parent_for(&path);
        check_parent(parent, true)?;
        save_setting(parent, false)
    }

    pub(crate) async fn shutdown(&self) {
        let mut active = self.0.lock().await;
        stop_listener(active.take()).await;
    }
}

fn parent_for(path: &Path) -> &Path {
    path.parent().expect("socket has a parent")
}

fn save_setting(parent: &Path, enabled: bool) -> io::Result<()> {
    // secure_write stages to .tmp; don't let an existing symlink or hard link
    // redirect that write, even in the private directory.
    for name in ["settings.json", "settings.json.tmp"] {
        match fs::symlink_metadata(parent.join(name)) {
            Ok(meta) if meta.is_file() && meta.uid() == uid() && meta.nlink() == 1 => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "Unsafe remote access settings file",
                ))
            }
        }
    }
    crate::fs_secure::secure_write(
        &parent.join("settings.json"),
        if enabled {
            br#"{"enabled":true}"#
        } else {
            br#"{"enabled":false}"#
        },
    )
}

struct SocketFile {
    path: PathBuf,
    identity: Metadata,
}

impl Drop for SocketFile {
    fn drop(&mut self) {
        if let Err(error) = unlink_socket(&self.path, &self.identity) {
            tracing::warn!(kind = ?error.kind(), "Could not remove remote control socket");
        }
    }
}

fn unlink_socket(path: &Path, identity: &Metadata) -> io::Result<()> {
    let current = match owned_socket(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    if (current.dev(), current.ino()) != (identity.dev(), identity.ino()) {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "Remote control socket was replaced",
        ));
    }
    fs::remove_file(path)
}

struct Listener {
    stop: CancellationToken,
    task: JoinHandle<()>,
    _file: SocketFile,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

async fn stop_listener(listener: Option<Listener>) {
    if let Some(mut listener) = listener {
        listener.stop.cancel();
        let _ = (&mut listener.task).await;
    }
}

async fn serve(listener: UnixListener, stop: CancellationToken) {
    let mut peers = JoinSet::new();
    let own_uid = uid();
    loop {
        tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            _ = peers.join_next(), if !peers.is_empty() => {}
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) if check_peer(&stream, own_uid).is_ok() && peers.len() < MAX_PEERS => {
                    // The UID gate does not authenticate a device. No wire message
                    // can provision a channel or reach an application operation in N2.
                    peers.spawn(protocol::run(stream, stop.clone(), protocol::Channels::default(), |_, _| {
                        Err(protocol::Code::Unauthenticated)
                    }));
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(kind = ?error.kind(), "Remote control accept failed");
                    tokio::select! {
                        _ = stop.cancelled() => break,
                        _ = sleep(Duration::from_millis(100)) => {}
                    }
                }
            }
        }
    }
    drop(listener);
    peers.shutdown().await;
}

#[cfg(test)]
mod protocol_tests;
#[cfg(test)]
mod tests;
