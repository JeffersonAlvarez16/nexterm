// lib/types.ts — Shared TypeScript types mirroring Rust types
//
// All types use camelCase to match Rust's #[serde(rename_all = "camelCase")].
// These are the IPC contract types between frontend and backend.

// ─── ID Types ───────────────────────────────────────────

export type SessionId = string; // UUID
export type TerminalId = string; // UUID
export type TunnelId = string; // UUID
export type TransferId = string; // UUID

export type ActiveFeature = "terminal" | "sftp" | "tunnel";

// ─── User Credential (per-user auth within a profile) ───

export interface UserCredential {
  id: string;           // UUID
  username: string;
  authMethod: AuthMethodConfig;
  isDefault?: boolean;
}

// ─── Proxy Jump (Bastion) Config ────────────────────────

export type JumpAuthConfig =
  | { type: "password" }
  | { type: "publicKey"; privateKeyPath: string; passphraseInKeychain: boolean };

export interface ProxyJumpConfig {
  id: string; // UUID
  host: string;
  port: number;
  user: string;
  authMethod: JumpAuthConfig;
}

// ─── Connection Profile ─────────────────────────────────

export type EnvironmentTag = "development" | "staging" | "production";

export interface ConnectionProfile {
  id: string;
  name: string;
  host: string;
  port: number;
  environment?: EnvironmentTag;
  jumpHost?: ProxyJumpConfig;
  users: UserCredential[];
  startupDirectory?: string;
  startupCommands?: string[];
  /** User-assigned folder for sidebar grouping. When set the sidebar shows
   *  this profile under the folder name; when absent, falls back to
   *  name-heuristic grouping (deriveGroup). */
  folder?: string;
  tunnels: TunnelConfig[];
  displayOrder?: number;
  createdAt: string; // ISO 8601
  updatedAt: string; // ISO 8601
}

export type AuthMethodConfig =
  | { type: "password" }
  | { type: "publicKey"; privateKeyPath: string; passphraseInKeychain: boolean }
  | { type: "keyboardInteractive" }
  | { type: "agent"; keyId?: string };

// ─── Session State ──────────────────────────────────────

export type SessionState =
  | "disconnected"
  | "connecting"
  | "authenticating"
  | "connected"
  | { error: { message: string } };

export interface SessionInfo {
  id: SessionId;
  profileId: string;
  profileName: string;
  host: string;
  port: number;
  userId: string;
  username: string;
  state: SessionState;
  terminalCount: number;
  hasSftp: boolean;
  tunnelCount: number;
}

// ─── File Entry ─────────────────────────────────────────

export interface FileEntry {
  name: string;
  path: string;
  fileType: FileType;
  size: number;
  permissions: number;
  permissionsStr: string;
  modified: number | null; // Unix timestamp
  accessed: number | null;
  owner: number | null; // UID
  group: number | null; // GID
  /** For symlinks: the type of the target. Absent for non-symlink entries. */
  linkTarget?: "directory" | "file" | "broken" | null;
}

export type FileType = "file" | "directory" | "symlink" | "other";

// ─── Tunnel ─────────────────────────────────────────────

export interface TunnelConfig {
  id: TunnelId;
  tunnelType: TunnelType;
  bindHost: string;
  bindPort: number;
  targetHost: string;
  targetPort: number;
  label?: string;
}

export type TunnelType = "local" | "remote" | "dynamic";

export type TunnelState =
  | "stopped"
  | "starting"
  | { active: { connections: number } }
  | { error: { message: string } };

export interface TunnelInfo {
  config: TunnelConfig;
  state: TunnelState;
  bytesIn: number;
  bytesOut: number;
  activeConnections: number;
}

// ─── Transfer ───────────────────────────────────────────

export type TransferDirection = "upload" | "download";

export interface TransferProgress {
  id: TransferId;
  fileName: string;
  direction: TransferDirection;
  totalBytes: number;
  bytesTransferred: number;
  status: "active" | "completed" | "failed" | "cancelled";
  error?: string;
}

// ─── SFTP Conflict Resolution ───────────────────────────

export type ConflictResolution = "skip" | "overwrite" | "skip_all" | "overwrite_all";

/** Information about a single-file conflict shown in ConflictDialog. */
export interface ConflictInfo {
  /** File name (basename). */
  fileName: string;
  /** Full path at the destination. */
  destinationPath: string;
  /** Size of the already-existing destination file (bytes). */
  existingSize: number;
  /** mtime of the existing file as Unix timestamp, or null if unknown. */
  existingModified: number | null;
  /** Size of the incoming source file (bytes). */
  incomingSize: number;
  /** Whether the transfer is uploading or downloading. */
  direction: TransferDirection;
}

/** Result returned by the `local_stat` Tauri command. */
export interface LocalFileStat {
  size: number;
  /** Unix timestamp (seconds). */
  modified: number;
}

/** Single entry returned by the `sftp_check_conflicts` Tauri command. */
export interface ConflictEntry {
  /** Remote path of the file. */
  remotePath: string;
  /** Resolved local path where the file would be downloaded. */
  localPath: string;
  /** Size of the remote (incoming) file. */
  incomingSize: number;
  /** Size of the existing local file. */
  existingSize: number;
  /** mtime of the existing local file. */
  existingModified: number;
}

// ─── Streaming Events ───────────────────────────────────

export type TerminalEvent =
  | { event: "output"; data: { data: number[] } }
  | { event: "closed"; data: { reason: string } }
  | { event: "error"; data: { message: string } };

export type TransferEvent =
  | {
      event: "started";
      data: {
        transferId: string;
        fileName: string;
        totalBytes: number;
        direction: TransferDirection;
      };
    }
  | {
      event: "progress";
      data: {
        transferId: string;
        bytesTransferred: number;
        totalBytes: number;
      };
    }
  | { event: "completed"; data: { transferId: string } }
  | { event: "failed"; data: { transferId: string; error: string } };

export type TunnelEvent =
  | {
      event: "stateChanged";
      data: { tunnelId: string; state: TunnelState };
    }
  | {
      event: "traffic";
      data: { tunnelId: string; bytesIn: number; bytesOut: number };
    };

// ─── Host Key Verification ──────────────────────────────

export type HostKeyStatus =
  | { type: "trusted" }
  | { type: "unknown"; fingerprint: string; keyType: string }
  | {
      type: "changed";
      oldFingerprint: string;
      newFingerprint: string;
      keyType: string;
      /** Set when the stored key used a different algorithm (e.g. ssh-rsa).
       *  Absent when the key type is the same (genuine fingerprint change). */
      oldKeyType?: string;
    }
  | { type: "revoked" };

export interface HostKeyVerificationRequest {
  host: string;
  port: number;
  status: HostKeyStatus;
  /** Session ID injected by the Rust connect command so the frontend can
   *  respond without waiting for the connect promise to resolve. */
  sessionId?: string;
}

export type HostKeyVerificationResponse =
  | "accept"
  | "acceptAndSave"
  | "reject";

// ─── Keyboard-Interactive (MFA) Challenge ───────────

export interface KeyboardInteractivePrompt {
  text: string;
  echo: boolean;
}

export interface KeyboardInteractiveChallengeRequest {
  sessionId?: string;
  name: string;
  instruction: string;
  prompts: KeyboardInteractivePrompt[];
  round: number;
}

// ─── Test Connection Result ──────────────────────────

export interface TestConnectionResult {
  /** True only if the credential was actually validated against the server. */
  authenticated: boolean;
  /** Host-key verification outcome. */
  hostKey: "trusted" | "unknown" | "changed" | "revoked";
  /** Human-readable summary. */
  message: string;
}

// ─── SSH Key Discovery ───────────────────────────────

/** Mirrors ssh/keys.rs KeyInfo (serde camelCase) */
export interface KeyInfo {
  path: string;
  keyType: string;
  isEncrypted: boolean;
  comment: string | null;
}

// ─── Search Result (SFTP recursive search) ──────────

export interface SearchResult {
  path: string;          // full absolute path on remote
  fileName: string;      // just the name
  fileType: string;      // "file" or "directory"
  size: number;
  relativePath: string;  // path relative to search base_path
}

// ─── SSH Key Generation ──────────────────────────────

/** Mirrors commands/keygen.rs GenerateSshKeyResult (serde camelCase) */
export interface GenerateSshKeyResult {
  publicKeyOpenssh: string;
  privateKeyPath: string;
  publicKeyPath: string;
}

// ─── Local AI agent access ────────────────────────────────

export interface AgentAllowlistRule {
  kind: "exact" | "prefix";
  pattern: string;
}

export interface AgentGrant {
  name: string;
  hosts: string[];
  allowlist: AgentAllowlistRule[];
  enabled: boolean;
}

export interface AgentMetadata extends AgentGrant {
  id: string;
  created_at: string;
}

export interface AgentRegistry {
  enabled: boolean;
  kill_switch: boolean;
  agents: AgentMetadata[];
}

export interface AgentApprovalRequest {
  request_id: string;
  agent_name: string;
  host: string;
  profile_id: string;
  protected: boolean;
  operation: string;
  target: string;
  expires_at: string;
}

export type AgentAuditDecision = "allowed" | "approved" | "denied" | "needs_approval" | "expired" | "rejected";

/** Text fields are already masked by the backend. */
export interface AgentAuditRecord {
  timestamp: string;
  agent_id: string;
  agent_name: string;
  request_kind: string;
  profile_id: string | null;
  host_label: string | null;
  command_or_path: string | null;
  decision: AgentAuditDecision;
  approver: "auto-rule" | "user" | "none";
  result: {
    outcome?: string;
    request_id?: string;
    exit_code: number | null;
    duration_ms: number;
    stdout_bytes: number;
    stderr_bytes: number;
    stdout_truncated: boolean;
    stderr_truncated: boolean;
  } | null;
  output_excerpt: string | null;
  output_excerpt_truncated: boolean;
}

// ─── File Content (SFTP file viewer) ────────────────

export interface FileContent {
  content: string;
  fileName: string;
  fileSize: number;
  encoding: string;
  truncated: boolean;
  totalLines: number;
}
