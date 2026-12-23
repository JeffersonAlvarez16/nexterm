//! Saved-profile aliases are independent of session aliases, and exist only for
//! the paired device and this listener epoch. Only explicit DTOs go on the wire.
use super::wire::{self, Code};
use crate::profile::{ConnectionProfile, Environment, UserCredential};
use serde::Serialize;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const PAGE_ROWS: usize = 50;
const SESSION_ALIASES: usize = 8;

#[derive(Clone)]
pub(super) struct Saved {
    pub(super) profile: ConnectionProfile,
    pub(super) stop: CancellationToken,
    revision: Uuid,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Identity {
    profile: Uuid,
    user: Uuid,
    username: String,
    host: String,
    port: u16,
    environment: Option<Environment>,
}

impl Identity {
    fn of(profile: &ConnectionProfile, user: &UserCredential) -> Self {
        Self {
            profile: profile.id,
            user: user.id,
            username: user.username.clone(),
            host: profile.host.clone(),
            port: profile.port,
            environment: profile.environment,
        }
    }
}

#[derive(Default)]
struct Projection {
    active: HashMap<Identity, Uuid>,
    // Keep retired aliases as tombstones, not as connections to new targets.
    listed: HashMap<Uuid, Option<(Uuid, Uuid)>>,
    cursors: HashMap<Uuid, usize>,
    positions: HashMap<usize, Uuid>,
}

#[derive(Default)]
pub(super) struct Catalog {
    profiles: Vec<Saved>,
    devices: HashMap<Uuid, Projection>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: Uuid,
    profile_label: String,
    user: String,
    host: String,
    port: u16,
    production: bool,
    protected: bool,
    connected: bool,
    sessions: Vec<Uuid>,
}

impl Catalog {
    pub(super) fn sync(&mut self, profiles: &[ConnectionProfile]) {
        if self.profiles.iter().map(|p| &p.profile).eq(profiles) {
            return;
        }
        let identities: std::collections::HashSet<_> = profiles
            .iter()
            .flat_map(|p| p.users.iter().map(|u| Identity::of(p, u)))
            .collect();
        for projection in self.devices.values_mut() {
            projection.cursors.clear();
            projection.positions.clear();
            projection.active.retain(|identity, alias| {
                if identities.contains(identity) {
                    true
                } else {
                    projection.listed.insert(*alias, None);
                    false
                }
            });
        }
        let mut previous = std::mem::take(&mut self.profiles);
        self.profiles = profiles
            .iter()
            .map(|p| {
                if let Some(index) = previous.iter().position(|saved| saved.profile == *p) {
                    return previous.swap_remove(index);
                }
                Saved {
                    profile: p.clone(),
                    stop: CancellationToken::new(),
                    revision: Uuid::new_v4(),
                }
            })
            .collect();
        for retired in previous {
            retired.stop.cancel();
        }
    }

    pub(super) fn revoke(&mut self, device: Uuid) {
        self.devices.remove(&device);
    }

    pub(super) fn resolve(
        &self,
        device: Uuid,
        alias: Uuid,
    ) -> Result<(Saved, UserCredential), Code> {
        let (revision, user) = self
            .devices
            .get(&device)
            .and_then(|d| d.listed.get(&alias))
            .ok_or(Code::Forbidden)?
            .ok_or(Code::ProfileGone)?;
        let saved = self
            .profiles
            .iter()
            .find(|s| s.revision == revision)
            .ok_or(Code::ProfileGone)?;
        let user = saved
            .profile
            .users
            .iter()
            .find(|u| u.id == user)
            .ok_or(Code::ProfileGone)?;
        Ok((saved.clone(), user.clone()))
    }

    pub(super) fn page(
        &mut self,
        device: Uuid,
        rid: &str,
        cursor: Option<Uuid>,
        locked: bool,
        mut sessions: impl FnMut(&ConnectionProfile, &UserCredential) -> Vec<Uuid>,
    ) -> Result<Vec<u8>, Code> {
        let projection = self.devices.entry(device).or_default();
        let offset = match cursor {
            Some(cursor) => *projection.cursors.get(&cursor).ok_or(Code::InvalidParams)?,
            None => 0,
        };
        let mut candidates = self
            .profiles
            .iter()
            .flat_map(|p| p.profile.users.iter().map(move |u| (p, u)))
            .skip(offset)
            .take(PAGE_ROWS + 1)
            .collect::<VecDeque<_>>();
        let mut rows = Vec::new();
        let frame = |rows: &[Row], next: Option<Uuid>| {
            wire::bounded_control(json!({
                "type":"response","rid":rid,"result":{"locked":locked,"next":next,"profiles":rows}
            }))
        };
        while rows.len() < PAGE_ROWS {
            let Some((saved, user)) = candidates.pop_front() else {
                break;
            };
            let p = &saved.profile;
            let identity = Identity::of(p, user);
            let alias = *projection
                .active
                .entry(identity)
                .or_insert_with(Uuid::new_v4);
            let mut aliases = sessions(p, user);
            aliases.truncate(SESSION_ALIASES);
            rows.push(Row {
                id: alias,
                profile_label: limited(&p.name),
                user: limited(&user.username),
                host: limited(&p.host),
                port: p.port,
                production: p.environment == Some(Environment::Production),
                protected: super::policy::protected(p.environment),
                connected: !aliases.is_empty(),
                sessions: aliases,
            });
            // A UUID placeholder has the same encoded size as the final cursor.
            if frame(&rows, (!candidates.is_empty()).then_some(Uuid::nil())).is_err() {
                rows.pop();
                candidates.push_front((saved, user));
                break;
            }
            projection
                .listed
                .insert(alias, Some((saved.revision, user.id)));
        }
        let next = if candidates.is_empty() {
            None
        } else {
            if rows.is_empty() {
                return Err(Code::Backpressure);
            }
            let position = offset + rows.len();
            let next = *projection
                .positions
                .entry(position)
                .or_insert_with(Uuid::new_v4);
            projection.cursors.insert(next, position);
            Some(next)
        };
        frame(&rows, next)
    }
}

fn limited(text: &str) -> String {
    text.chars().take(128).collect()
}
