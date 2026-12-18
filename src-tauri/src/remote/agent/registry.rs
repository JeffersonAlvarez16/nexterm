use std::{fs, io, os::unix::fs::MetadataExt, path::Path};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{agent::policy::CommandRule, fs_secure::secure_write_durable};

use super::super::{endpoint::uid, pair_crypto::Key};

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "pattern")]
pub(crate) enum Rule {
    Exact(String),
    Prefix(String),
}

impl From<&Rule> for CommandRule {
    fn from(rule: &Rule) -> Self {
        match rule {
            Rule::Exact(text) => Self::Exact(text.clone()),
            Rule::Prefix(text) => Self::Prefix(text.clone()),
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Agent {
    pub id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub enabled: bool,
    pub hosts: Vec<Uuid>,
    pub allowlist: Vec<Rule>,
}

impl Agent {
    pub(super) fn validate(&mut self) -> io::Result<()> {
        self.name = self.name.trim().into();
        if self.name.is_empty()
            || self.name.len() > 128
            || self.name.chars().any(char::is_control)
            || self.hosts.len() > 256
            || self.allowlist.len() > 128
            || self.allowlist.iter().any(|rule| match rule {
                Rule::Exact(text) | Rule::Prefix(text) => {
                    text.trim().is_empty() || text.len() > 4096 || text.contains('\0')
                }
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid agent settings",
            ));
        }
        self.hosts.sort_unstable();
        self.hosts.dedup();
        Ok(())
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Registry {
    pub enabled: bool,
    pub kill_switch: bool,
    pub agents: Vec<Agent>,
}

impl Registry {
    pub(super) fn load(path: &Path) -> io::Result<Self> {
        if !checked_file(path)? {
            return Ok(Self::default());
        }
        let mut registry: Self = serde_json::from_slice(&fs::read(path)?)?;
        let mut ids = std::collections::HashSet::new();
        for agent in &mut registry.agents {
            agent.validate()?;
            if !ids.insert(agent.id) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Duplicate agent ID",
                ));
            }
        }
        Ok(registry)
    }

    pub(super) fn save(&self, path: &Path) -> io::Result<()> {
        checked_file(path)?;
        checked_file(&path.with_extension("json.tmp"))?;
        let outcome = secure_write_durable(path, &serde_json::to_vec(self)?)?;
        if let crate::fs_secure::ReplaceOutcome::DurabilityUnconfirmed(error) = outcome {
            tracing::warn!(kind = ?error.kind(), "Agent registry durability is unconfirmed");
        }
        Ok(())
    }
}

fn checked_file(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta)
            if meta.is_file()
                && meta.uid() == uid()
                && meta.nlink() == 1
                && meta.mode() & 0o7777 == 0o600 =>
        {
            Ok(true)
        }
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Unsafe agent registry file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) trait Keys: Send + Sync {
    fn put(&self, id: Uuid, key: &Key) -> io::Result<()>;
    fn get(&self, id: Uuid) -> io::Result<Key>;
    fn delete(&self, id: Uuid) -> io::Result<()>;
}

#[cfg(target_os = "macos")]
pub(super) struct Keychain;

#[cfg(target_os = "macos")]
impl Keys for Keychain {
    fn put(&self, id: Uuid, key: &Key) -> io::Result<()> {
        use security_framework::passwords::{set_generic_password_options, PasswordOptions};

        // Keep legacy login-Keychain compatibility with nexterm-mcp. Data Protection
        // and synchronizable attributes are deliberately not set on this query.
        let mut options = PasswordOptions::new_generic_password(SERVICE, &id.to_string());
        options.set_label("NexTerm agent access key");
        set_generic_password_options(&key.0, options)
            .map_err(|_| io::Error::other("Could not store agent key in Keychain"))
    }

    fn get(&self, id: Uuid) -> io::Result<Key> {
        let bytes = zeroize::Zeroizing::new(
            security_framework::passwords::get_generic_password(SERVICE, &id.to_string())
                .map_err(|_| io::Error::other("Could not read agent key from Keychain"))?,
        );
        bytes
            .as_slice()
            .try_into()
            .map(Key)
            .map_err(|_| io::Error::other("Invalid agent key in Keychain"))
    }

    fn delete(&self, id: Uuid) -> io::Result<()> {
        match security_framework::passwords::delete_generic_password(SERVICE, &id.to_string()) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == -25300 => Ok(()),
            Err(_) => Err(io::Error::other(
                "Could not remove revoked agent key from Keychain",
            )),
        }
    }
}

#[cfg(target_os = "macos")]
const SERVICE: &str = "com.jeffersonalvarez.nexterm.agent.v1";
