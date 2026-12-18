use std::{collections::HashMap, io, sync::Mutex, time::Duration};

use chrono::Utc;
use russh_sftp::{client::error::Error as SftpError, protocol::StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::{
    io::AsyncReadExt,
    sync::oneshot,
    time::{timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    agent::{
        audit::{mask_secrets, Approver, AuditEvent, AuditResult, Decision as AuditDecision},
        policy::{decide, AgentPolicy, AgentRequest, Decision, DenyReason, HostGrant},
    },
    error::AppError,
    profile::Environment,
    ssh::{exec::run_agent_on_channel, session::open_ssh_channel, sftp},
    state::{SessionHandle, SessionState, SharedSshHandle},
};

use super::{Agent, ApprovalView, Lease, Service};

type Reply = Result<Value, &'static str>;
const DEFAULT_CAP: usize = 256 * 1024;
const FILE_CAP: usize = 1024 * 1024;
const DIRECTORY_CAP: usize = 256 * 1024;
const HOST_CAP: usize = 256;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Request {
    ListHosts,
    RunCommand {
        alias: Uuid,
        command: String,
        timeout_secs: Option<u64>,
        output_cap_bytes: Option<usize>,
    },
    ListDir {
        alias: Uuid,
        path: String,
    },
    ReadFile {
        alias: Uuid,
        path: String,
    },
}

impl Request {
    fn name(&self) -> &'static str {
        match self {
            Self::ListHosts => "list_hosts",
            Self::RunCommand { .. } => "run_command",
            Self::ListDir { .. } => "list_dir",
            Self::ReadFile { .. } => "read_file",
        }
    }

    fn target(&self) -> Option<(Uuid, &str)> {
        match self {
            Self::ListHosts => None,
            Self::RunCommand { alias, command, .. } => Some((*alias, command)),
            Self::ListDir { alias, path } | Self::ReadFile { alias, path } => Some((*alias, path)),
        }
    }

    pub(super) fn valid(&self) -> bool {
        if let Some((_, text)) = self.target() {
            if text.is_empty() || text.len() > 4096 || text.contains('\0') {
                return false;
            }
        }
        match self {
            Self::RunCommand {
                timeout_secs,
                output_cap_bytes,
                ..
            } => {
                (1..=600).contains(&timeout_secs.unwrap_or(60))
                    && (1..=FILE_CAP).contains(&output_cap_bytes.unwrap_or(DEFAULT_CAP))
            }
            _ => true,
        }
    }

    fn policy_request(&self, profile_id: String, target: &str) -> AgentRequest {
        match self {
            Self::ListHosts => AgentRequest::ListHosts,
            Self::RunCommand { .. } => AgentRequest::RunCommand {
                profile_id,
                command: target.into(),
            },
            Self::ListDir { .. } => AgentRequest::ListDir {
                profile_id,
                path: target.into(),
            },
            Self::ReadFile { .. } => AgentRequest::ReadFile {
                profile_id,
                path: target.into(),
            },
        }
    }
}

#[derive(Default)]
pub(super) struct Aliases(HashMap<Uuid, Uuid>);

#[derive(Clone)]
enum Target {
    Ssh(SharedSshHandle),
    #[cfg(test)]
    Fixture(crate::remote::n3_tests::TestSsh),
}

struct Host {
    profile: Uuid,
    label: String,
    environment: Option<Environment>,
    session_stop: CancellationToken,
    target: Target,
}

impl Host {
    fn protected(&self) -> bool {
        !matches!(
            self.environment,
            Some(Environment::Development | Environment::Staging)
        )
    }
}

#[derive(Default)]
pub(super) struct Approvals(Mutex<HashMap<Uuid, Pending>>);

struct Pending {
    digest: [u8; 32],
    expires: Instant,
    send: oneshot::Sender<([u8; 32], bool)>,
}

struct Cleanup<'a>(&'a Approvals, Uuid);

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        self.0 .0.lock().unwrap().remove(&self.1);
    }
}

impl Approvals {
    pub(super) fn respond(&self, id: Uuid, approve: bool) -> io::Result<()> {
        let stale = || io::Error::new(io::ErrorKind::NotFound, "Unknown or expired agent approval");
        let pending = self.0.lock().unwrap().remove(&id).ok_or_else(stale)?;
        if Instant::now() >= pending.expires {
            return Err(stale());
        }
        pending
            .send
            .send((pending.digest, approve))
            .map_err(|_| stale())
    }
}

fn binding(agent: Uuid, profile: Uuid, op: &str, text: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"nexterm-agent-approval-v1\0");
    hash.update(agent.as_bytes());
    hash.update(profile.as_bytes());
    hash.update((op.len() as u32).to_be_bytes());
    hash.update(op.as_bytes());
    hash.update(text.as_bytes());
    hash.finalize().into()
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Rejection {
    Malformed,
    UnknownOperation,
    OversizedFrame,
    Authentication,
}

impl Rejection {
    fn name(self) -> &'static str {
        match self {
            Self::Malformed => "malformed_request",
            Self::UnknownOperation => "unknown_operation",
            Self::OversizedFrame => "oversized_frame",
            Self::Authentication => "auth_failure",
        }
    }
}

#[derive(Clone)]
struct Record {
    start: Instant,
    op: &'static str,
    input: Option<String>,
    profile: Option<String>,
    host: Option<String>,
    decision: AuditDecision,
    approver: Approver,
    output: Option<String>,
    result: AuditResult,
}

impl Record {
    fn new(request: &Result<Request, Rejection>) -> Self {
        let (op, input, decision) = match request {
            Ok(request) => (
                request.name(),
                request.target().map(|(_, text)| text.into()),
                AuditDecision::Denied,
            ),
            Err(reason) => (reason.name(), None, AuditDecision::Rejected),
        };
        Self {
            start: Instant::now(),
            op,
            input,
            profile: None,
            host: None,
            decision,
            approver: Approver::None,
            output: None,
            result: AuditResult {
                outcome: None,
                request_id: Some(Uuid::new_v4()),
                exit_code: None,
                duration_ms: 0,
                stdout_bytes: 0,
                stderr_bytes: 0,
                stdout_truncated: false,
                stderr_truncated: false,
            },
        }
    }
}

impl Service {
    pub(super) async fn reject(
        &self,
        agent: Option<&Agent>,
        reason: Rejection,
        outcome: &'static str,
    ) {
        let _ = self
            .persist(agent, Record::new(&Err(reason)), outcome)
            .await;
    }

    async fn finish(&self, agent: &Agent, record: Record, reply: Reply) -> Reply {
        self.persist(
            Some(agent),
            record,
            reply.as_ref().err().copied().unwrap_or("OK"),
        )
        .await?;
        reply
    }

    async fn persist(
        &self,
        agent: Option<&Agent>,
        mut record: Record,
        outcome: &'static str,
    ) -> Result<(), &'static str> {
        record.result.outcome = Some(outcome.into());
        record.result.duration_ms = record.start.elapsed().as_millis() as u64;
        let log = self.audit.clone();
        let (id, name) = agent
            .map(|agent| (agent.id.to_string(), agent.name.clone()))
            .unwrap_or_default();
        let saved = tokio::task::spawn_blocking(move || {
            log.append(AuditEvent {
                agent_id: &id,
                agent_name: &name,
                request_kind: record.op,
                profile_id: record.profile.as_deref(),
                host_label: record.host.as_deref(),
                command_or_path: record.input.as_deref(),
                decision: record.decision,
                approver: record.approver,
                result: Some(record.result),
                output: record.output.as_deref(),
            })
        })
        .await;
        if !matches!(saved, Ok(Ok(()))) {
            tracing::error!("Could not write agent audit record");
            return Err("AUDIT_UNAVAILABLE");
        }
        Ok(())
    }

    pub(super) async fn dispatch(
        &self,
        agent: &Agent,
        lease: &Lease,
        aliases: &mut Aliases,
        request: Result<Request, Rejection>,
        stop: &CancellationToken,
    ) -> Reply {
        let mut record = Record::new(&request);
        let live = match self.with_live_agent(agent.id, lease, Clone::clone) {
            Ok(live) => live,
            Err(error) => return self.finish(agent, record, Err(error)).await,
        };
        let result = match lease.admit() {
            Ok(_permit) if !stop.is_cancelled() && !lease.stop.is_cancelled() => match request {
                Ok(request) => {
                    self.authorize(&live, lease, aliases, request, stop, &mut record)
                        .await
                }
                Err(_) => Err("INVALID_REQUEST"),
            },
            Ok(_) => Err("CANCELED"),
            Err(error) => Err(error),
        };
        self.finish(&live, record, result).await
    }

    fn live_host(
        &self,
        session: &SessionHandle,
        profiles: &[crate::profile::ConnectionProfile],
    ) -> Option<Host> {
        if session.state != SessionState::Connected || session.cancel_token.is_cancelled() {
            return None;
        }
        let profile = profiles
            .iter()
            .find(|profile| profile.id == session.profile.id)?;
        // Do not apply a replacement profile's classification to an existing connection to a different host.
        if profile.host != session.profile.host || profile.port != session.profile.port {
            return None;
        }
        #[cfg(test)]
        let fixture = self.fixtures.lock().unwrap().get(&session.id).cloned();
        #[cfg(test)]
        let target = if let Some(fixture) = fixture {
            Target::Fixture(fixture)
        } else {
            Target::Ssh(session.ssh_handle.clone()?)
        };
        #[cfg(not(test))]
        let target = Target::Ssh(session.ssh_handle.clone()?);
        Some(Host {
            profile: profile.id,
            label: profile.name.chars().take(128).collect(),
            environment: profile.environment,
            session_stop: session.cancel_token.clone(),
            target,
        })
    }

    async fn hosts(&self, agent: &Agent, lease: &Lease, aliases: &mut Aliases) -> Reply {
        let profiles = self.profiles.lock().await;
        let sessions = self.sessions.lock().await;
        let mut hosts = Vec::new();
        let mut issued = HashMap::new();
        for session in sessions.values() {
            if !agent.hosts.contains(&session.profile.id) {
                continue;
            }
            let Some(host) = self.live_host(session, &profiles) else {
                continue;
            };
            if hosts.len() >= HOST_CAP {
                return Err("TOO_MANY_HOSTS");
            }
            let alias = aliases
                .0
                .iter()
                .find_map(|(alias, local)| (*local == session.id).then_some(*alias))
                .unwrap_or_else(Uuid::new_v4);
            issued.insert(alias, session.id);
            hosts.push(json!({"alias":alias, "profile_name":mask_secrets(&host.label), "protected":host.protected()}));
        }
        self.with_live_agent(agent.id, lease, |_| ())?;
        aliases.0 = issued;
        Ok(json!({"hosts":hosts}))
    }

    async fn resolve(&self, local: Uuid) -> Result<Host, &'static str> {
        let profiles = self.profiles.lock().await;
        let sessions = self.sessions.lock().await;
        sessions
            .get(&local)
            .and_then(|session| self.live_host(session, &profiles))
            .ok_or("SESSION_GONE")
    }

    async fn approve(
        &self,
        agent: &Agent,
        host: &Host,
        op: &'static str,
        text: &str,
        stop: &CancellationToken,
    ) -> Result<[u8; 32], &'static str> {
        let id = Uuid::new_v4();
        let digest = binding(agent.id, host.profile, op, text);
        let expires = Instant::now() + self.approval_ttl;
        let (send, receive) = oneshot::channel();
        self.approvals.0.lock().unwrap().insert(
            id,
            Pending {
                digest,
                expires,
                send,
            },
        );
        let _cleanup = Cleanup(&self.approvals, id);
        if !(self.notify)(ApprovalView {
            request_id: id,
            agent_name: agent.name.clone(),
            host: host.label.clone(),
            profile_id: host.profile,
            protected: host.protected(),
            operation: op,
            target: text.into(),
            expires_at: Utc::now() + chrono::Duration::seconds(self.approval_ttl.as_secs() as i64),
        }) {
            return Err("APPROVAL_UNAVAILABLE");
        }
        tokio::select! {
            biased;
            _ = stop.cancelled() => Err("CANCELED"),
            _ = host.session_stop.cancelled() => Err("SESSION_GONE"),
            answer = timeout_at(expires, receive) => {
                if Instant::now() >= expires { return Err("APPROVAL_EXPIRED"); }
                match answer {
                    Ok(Ok((actual, true))) if actual == digest => Ok(actual),
                    Ok(Ok((_, true))) => Err("APPROVAL_MISMATCH"),
                    Ok(_) => Err("APPROVAL_DENIED"),
                    Err(_) => Err("APPROVAL_EXPIRED"),
                }
            }
        }
    }

    async fn authorize(
        &self,
        agent: &Agent,
        lease: &Lease,
        aliases: &mut Aliases,
        request: Request,
        stop: &CancellationToken,
        record: &mut Record,
    ) -> Reply {
        let mut policy = AgentPolicy {
            enabled: agent.enabled,
            agent_id: agent.id.to_string(),
            command_allowlist: agent.allowlist.iter().map(Into::into).collect(),
            hosts: Vec::new(),
        };
        let Some((alias, text)) = request.target() else {
            check(decide(&policy, &AgentRequest::ListHosts))?;
            record.decision = AuditDecision::Allowed;
            return self.hosts(agent, lease, aliases).await;
        };
        let local = *aliases.0.get(&alias).ok_or("HOST_NOT_GRANTED")?;
        let host = self.resolve(local).await?;
        self.with_live_agent(agent.id, lease, |_| ())?;
        let profile_id = host.profile.to_string();
        record.profile = Some(profile_id.clone());
        record.host = Some(host.label.clone());
        if agent.hosts.contains(&host.profile) {
            policy.hosts.push(HostGrant {
                profile_id: profile_id.clone(),
                protected: host.protected(),
            });
        }
        let policy_request = request.policy_request(profile_id, text);
        let proof = match check(decide(&policy, &policy_request))? {
            Decision::NeedsApproval => {
                record.approver = Approver::User;
                match self.approve(agent, &host, request.name(), text, stop).await {
                    Ok(proof) => {
                        record.decision = AuditDecision::Approved;
                        Some(proof)
                    }
                    Err(error) => {
                        if error == "APPROVAL_EXPIRED" {
                            record.decision = AuditDecision::Expired;
                        }
                        return Err(error);
                    }
                }
            }
            _ => {
                record.approver = Approver::AutoRule;
                record.decision = AuditDecision::Allowed;
                None
            }
        };
        let recheck = Recheck {
            service: self,
            stop,
            lease,
            local,
            host: &host,
            agent: agent.id,
            op: request.name(),
            text,
            proof,
        };
        // Never issue an SSH operation without a durable audit intent. Its final
        // result is logged under the same ID before replying to the client.
        self.persist(Some(agent), record.clone(), "STARTED").await?;
        recheck.validate().await?;
        let operation_stop = stop.child_token();
        let operation = perform(&host.target, &request, &operation_stop, &recheck, record);
        tokio::pin!(operation);
        let result = tokio::select! {
            biased;
            _ = host.session_stop.cancelled() => { operation_stop.cancel(); let _ = operation.await; Err("SESSION_GONE") }
            result = &mut operation => result,
        };
        recheck.validate().await?;
        result
    }
}

struct Recheck<'a> {
    service: &'a Service,
    stop: &'a CancellationToken,
    lease: &'a Lease,
    local: Uuid,
    host: &'a Host,
    agent: Uuid,
    op: &'static str,
    text: &'a str,
    proof: Option<[u8; 32]>,
}

impl Recheck<'_> {
    async fn validate(&self) -> Result<(), &'static str> {
        self.acquire().await.map(drop)
    }

    async fn acquire(
        &self,
    ) -> Result<tokio::sync::OwnedMutexGuard<Vec<crate::profile::ConnectionProfile>>, &'static str>
    {
        let profiles = self.service.profiles.clone().lock_owned().await;
        let sessions = self.service.sessions.lock().await;
        if self.stop.is_cancelled() || self.lease.stop.is_cancelled() {
            return Err("CANCELED");
        }
        let granted = self
            .service
            .with_live_agent(self.agent, self.lease, |agent| {
                agent.hosts.contains(&self.host.profile)
            })?;
        if !granted {
            return Err("HOST_NOT_GRANTED");
        }
        let current = sessions
            .get(&self.local)
            .and_then(|session| self.service.live_host(session, &profiles))
            .ok_or("SESSION_GONE")?;
        if current.profile != self.host.profile
            || current.environment != self.host.environment
            || self.host.session_stop.is_cancelled()
        {
            return Err("SESSION_CHANGED");
        }
        if self
            .proof
            .is_some_and(|proof| proof != binding(self.agent, current.profile, self.op, self.text))
        {
            return Err("APPROVAL_MISMATCH");
        }
        Ok(profiles)
    }
}

fn check(decision: Decision) -> Result<Decision, &'static str> {
    match decision {
        Decision::Deny { reason } => Err(match reason {
            DenyReason::AgentDisabled => "UNAUTHENTICATED",
            DenyReason::HostNotGranted => "HOST_NOT_GRANTED",
            DenyReason::ProtectedHost => "PROTECTED_HOST",
            DenyReason::InvalidPath(_) => "INVALID_REQUEST",
        }),
        _ => Ok(decision),
    }
}

async fn perform(
    target: &Target,
    request: &Request,
    stop: &CancellationToken,
    recheck: &Recheck<'_>,
    record: &mut Record,
) -> Reply {
    match request {
        Request::RunCommand {
            command,
            timeout_secs,
            output_cap_bytes,
            ..
        } => {
            let deadline = Instant::now() + Duration::from_secs(timeout_secs.unwrap_or(60));
            let cap = output_cap_bytes.unwrap_or(DEFAULT_CAP);
            let open = async {
                match target {
                    Target::Ssh(ssh) => open_ssh_channel(ssh, stop).await,
                    #[cfg(test)]
                    Target::Fixture(ssh) => ssh.open(stop).await,
                }
            };
            let channel = timeout_at(deadline, open)
                .await
                .map_err(|_| "TIMEOUT")?
                .map_err(ssh_error)?;
            let profiles = match recheck.acquire().await {
                Ok(profiles) => profiles,
                Err(error) => {
                    let _ = tokio::time::timeout(Duration::from_secs(1), channel.close()).await;
                    return Err(error);
                }
            };
            let mut output =
                run_agent_on_channel(channel, command, cap + 4096, deadline, stop, profiles)
                    .await
                    .map_err(ssh_error)?;
            record.result.stdout_bytes = output.stdout.len() as u64;
            record.result.stderr_bytes = output.stderr.len() as u64;
            record.result.exit_code = output.exit_code;
            // Capture extra context so a deliberately small response cap does not
            // split a recognizable secret before masking. Cap the UTF-8 reply last.
            output.stdout = mask_secrets(&output.stdout);
            output.stderr = mask_secrets(&output.stderr);
            output.stdout_truncated |= cap_text(&mut output.stdout, cap);
            output.stderr_truncated |= cap_text(&mut output.stderr, cap - output.stdout.len());
            if let Some(signal) = &mut output.exit_signal {
                *signal = mask_secrets(signal);
                cap_text(signal, 128);
            }
            record.result.stdout_truncated = output.stdout_truncated;
            record.result.stderr_truncated = output.stderr_truncated;
            record.output = Some(format!("{}\n{}", output.stdout, output.stderr));
            serde_json::to_value(output).map_err(|_| "INTERNAL_ERROR")
        }
        Request::ListDir { path, .. } | Request::ReadFile { path, .. } => {
            let deadline = Instant::now() + Duration::from_secs(60);
            tokio::select! {
                biased;
                _ = stop.cancelled() => Err("CANCELED"),
                result = timeout_at(deadline, async {
                    match request {
                        Request::ListDir { .. } => list_dir(target, path, stop, recheck, record).await,
                        _ => read_file(target, path, stop, recheck, record).await,
                    }
                }) => result.map_err(|_| "TIMEOUT")?,
            }
        }
        Request::ListHosts => Err("INVALID_REQUEST"),
    }
}

fn ssh_error(error: AppError) -> &'static str {
    match error {
        AppError::ExecTimeout | AppError::ConnectionTimeout => "TIMEOUT",
        AppError::ExecCancelled | AppError::TransferCancelled | AppError::NotConnected => {
            "CANCELED"
        }
        _ => "SSH_FAILED",
    }
}

fn cap_text(text: &mut String, cap: usize) -> bool {
    let len = text.floor_char_boundary(cap);
    let truncated = len < text.len();
    text.truncate(len);
    truncated
}

async fn list_dir(
    target: &Target,
    path: &str,
    stop: &CancellationToken,
    recheck: &Recheck<'_>,
    record: &mut Record,
) -> Reply {
    let session = match target {
        Target::Ssh(ssh) => sftp::listing::open(ssh, stop).await.map_err(ssh_error)?,
        #[cfg(test)]
        Target::Fixture(_) => {
            let session =
                russh_sftp::client::RawSftpSession::new(super::tests::files_transport().await);
            session.init().await.map_err(|_| "SFTP_FAILED")?;
            session
        }
    };
    recheck.validate().await?;
    let handle = session
        .opendir(path)
        .await
        .map_err(|_| "SFTP_FAILED")?
        .handle;
    let mut entries = Vec::new();
    let mut size = 0usize;
    loop {
        match session.readdir(handle.as_str()).await {
            Ok(reply) => {
                for entry in reply.files {
                    if [".", ".."].contains(&entry.filename.as_str()) {
                        continue;
                    }
                    let item = json!({"name":mask_secrets(&entry.filename), "kind":crate::remote::sftp::file_kind(&entry.attrs), "size":entry.attrs.size});
                    size += item.to_string().len() + 1;
                    if size > DIRECTORY_CAP || entries.len() >= 4096 {
                        return Err("DIRECTORY_TOO_LARGE");
                    }
                    entries.push(item);
                }
            }
            Err(SftpError::Status(status)) if status.status_code == StatusCode::Eof => break,
            Err(_) => return Err("SFTP_FAILED"),
        }
    }
    session.close(handle).await.map_err(|_| "SFTP_FAILED")?;
    let result = json!({"entries":entries});
    record.output = Some(result.to_string());
    record.result.stdout_bytes = size as u64;
    Ok(result)
}

async fn read_file(
    target: &Target,
    path: &str,
    stop: &CancellationToken,
    recheck: &Recheck<'_>,
    record: &mut Record,
) -> Reply {
    let session = match target {
        Target::Ssh(ssh) => sftp::open_sftp(ssh, stop).await.map_err(ssh_error)?,
        #[cfg(test)]
        Target::Fixture(_) => std::sync::Arc::new(
            russh_sftp::client::SftpSession::new(super::tests::files_transport().await)
                .await
                .map_err(|_| "SFTP_FAILED")?,
        ),
    };
    recheck.validate().await?;
    // Check before opening to avoid waiting on a FIFO; check again on the open handle.
    let attrs = session.metadata(path).await.map_err(|_| "SFTP_FAILED")?;
    check_file(&attrs)?;
    let file = session.open(path).await.map_err(|_| "SFTP_FAILED")?;
    let attrs = file.metadata().await.map_err(|_| "SFTP_FAILED")?;
    check_file(&attrs)?;
    let mut bytes = Vec::new();
    file.take((FILE_CAP + 1) as u64)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| "SFTP_FAILED")?;
    if bytes.len() > FILE_CAP {
        return Err("FILE_TOO_LARGE");
    }
    if bytes.contains(&0) {
        return Err("BINARY_FILE");
    }
    let text = mask_secrets(std::str::from_utf8(&bytes).map_err(|_| "BINARY_FILE")?);
    if text.len() > FILE_CAP {
        return Err("FILE_TOO_LARGE");
    }
    record.output = Some(text.clone());
    record.result.stdout_bytes = bytes.len() as u64;
    Ok(json!({"text":text}))
}

fn check_file(attrs: &russh_sftp::protocol::FileAttributes) -> Result<(), &'static str> {
    if !attrs.file_type().is_file() {
        return Err("NOT_A_FILE");
    }
    if attrs.size.is_some_and(|size| size > FILE_CAP as u64) {
        return Err("FILE_TOO_LARGE");
    }
    Ok(())
}
