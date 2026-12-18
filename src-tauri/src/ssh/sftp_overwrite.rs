//! Publish a staged file on SFTP v3 servers without atomic replacement.
use russh_sftp::{
    client::{error::Error, RawSftpSession, SftpSession},
    protocol::StatusCode,
};
use std::future::Future;
use uuid::Uuid;

pub(crate) fn sibling(path: &str, prefix: &str) -> String {
    let name = format!(".nexterm-{prefix}-{}", Uuid::new_v4());
    match path.rsplit_once('/') {
        Some((parent, _)) => format!("{parent}/{name}"),
        None => name,
    }
}

pub(crate) trait Files: Sync {
    fn rename(&self, from: &str, to: &str) -> impl Future<Output = Result<(), Error>> + Send;
    fn remove(&self, path: &str) -> impl Future<Output = Result<(), Error>> + Send;
    fn exists(&self, path: &str) -> impl Future<Output = Result<bool, Error>> + Send;
}

impl Files for SftpSession {
    async fn rename(&self, from: &str, to: &str) -> Result<(), Error> {
        self.rename(from, to).await
    }

    async fn remove(&self, path: &str) -> Result<(), Error> {
        self.remove_file(path).await
    }

    async fn exists(&self, path: &str) -> Result<bool, Error> {
        exists(self.symlink_metadata(path).await)
    }
}

impl Files for RawSftpSession {
    async fn rename(&self, from: &str, to: &str) -> Result<(), Error> {
        self.rename(from, to).await.map(drop)
    }

    async fn remove(&self, path: &str) -> Result<(), Error> {
        self.remove(path).await.map(drop)
    }

    async fn exists(&self, path: &str) -> Result<bool, Error> {
        exists(self.lstat(path).await)
    }
}

fn exists<T>(result: Result<T, Error>) -> Result<bool, Error> {
    match result {
        Ok(_) => Ok(true),
        Err(error) if super::is_no_such_file(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn uncertain(error: &Error) -> bool {
    !matches!(error, Error::Status(status) if !matches!(status.status_code,
        StatusCode::NoConnection | StatusCode::ConnectionLost))
}

pub(crate) enum SwapError<E> {
    Rejected(Error),
    Stopped(E),
    Uncertain { backup: String },
}

/// Publish after the caller has verified the destination is a regular file.
/// Once it has been moved aside, never remove the backup unless publication
/// was acknowledged. Restoration is cleanup, not a new user-requested write.
pub(crate) async fn replace<E>(
    sftp: &impl Files,
    staged: &str,
    destination: &str,
    check_before_publish: impl FnOnce() -> Result<(), E>,
) -> Result<bool, SwapError<E>> {
    let backup = sibling(destination, "backup");
    if let Err(error) = sftp.rename(destination, &backup).await {
        return Err(if uncertain(&error) {
            SwapError::Uncertain { backup }
        } else {
            SwapError::Rejected(error)
        });
    }

    let failure = match check_before_publish() {
        Err(reason) => SwapError::Stopped(reason),
        Ok(()) => match sftp.rename(staged, destination).await {
            Ok(()) => {
                let cleanup_failed = sftp
                    .remove(&backup)
                    .await
                    .is_err_and(|e| !super::is_no_such_file(&e));
                return Ok(cleanup_failed);
            }
            // An unacknowledged rename may already have published. Never
            // overwrite that output, or another writer's output, to recover.
            Err(error) if uncertain(&error) => return Err(SwapError::Uncertain { backup }),
            Err(error) => SwapError::Rejected(error),
        },
    };

    // Plain RENAME is not guaranteed to refuse replacing an existing file on
    // all servers. Narrow the rollback race by checking the name again first.
    if matches!(sftp.exists(destination).await, Ok(false))
        && sftp.rename(&backup, destination).await.is_ok()
    {
        Err(failure)
    } else {
        Err(SwapError::Uncertain { backup })
    }
}
