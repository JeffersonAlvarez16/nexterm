// features/connection/ConnectionDialog.tsx — Create/edit connection profile form
//
// Multi-user redesign: Server section (name/host/port) + Users section
// (collapsible user cards with username + auth method + default toggle).

import { useCallback, useState, useEffect, useRef } from "react";
import { open as openFileDialog } from "@tauri-apps/plugin-dialog";
import { Dialog } from "../../components/ui/Dialog";
import { Input } from "../../components/ui/Input";
import { Select } from "../../components/ui/Select";
import { Button } from "../../components/ui/Button";
import {
  ProfileCredentialWriteError,
  ProfileSaveCancelled,
  useProfileStore,
  type ProfileCredentialWrite,
} from "../../stores/profileStore";
import { useToastStore } from "../../stores/toastStore";
import { isVaultLockedError } from "../../stores/profileErrors";
import { tauriInvoke } from "../../lib/tauri";
import { DEFAULT_SSH_PORT } from "../../lib/constants";
import { useI18n } from "../../lib/i18n";
import type {
  ConnectionProfile,
  AuthMethodConfig,
  UserCredential,
  TestConnectionResult,
  KeyInfo,
  ProxyJumpConfig,
  EnvironmentTag,
} from "../../lib/types";
import {
  classifyTestResult,
  TEST_FAILURE_LABELS,
  type TestTone,
} from "./testResult";
import { normalizeStartupCommands } from "./startupCommands";
import { sameBastionLogin, targetFromProfile, type ConnectDestination } from "./connectionTarget";
import { KeygenDialog } from "./KeygenDialog";

interface ConnectionDialogProps {
  open: boolean;
  onClose: () => void;
  editProfileId?: string | null;
  onConnectAfterSave?: (
    profileId: string,
    password?: string,
    userId?: string,
    expectedTarget?: ConnectDestination,
  ) => void;
}

function defaultJumpHost(): ProxyJumpConfig {
  return {
    id: crypto.randomUUID(),
    host: "",
    port: DEFAULT_SSH_PORT,
    user: "",
    authMethod: { type: "password" },
  };
}

/* ─── Icons (inline SVG to avoid deps) ──────────── */

function ServerIcon() {
  return (
    <svg
      width="20"
      height="20"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <rect x="2" y="2" width="20" height="8" rx="2" ry="2" />
      <rect x="2" y="14" width="20" height="8" rx="2" ry="2" />
      <line x1="6" y1="6" x2="6.01" y2="6" />
      <line x1="6" y1="18" x2="6.01" y2="18" />
    </svg>
  );
}

function KeyIcon() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M21 2l-2 2m-7.61 7.61a5.5 5.5 0 1 1-7.778 7.778 5.5 5.5 0 0 1 7.777-7.777zm0 0L15.5 7.5m0 0l3 3L22 7l-3-3m-3.5 3.5L19 4" />
    </svg>
  );
}

function LockIcon() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <rect x="3" y="11" width="18" height="11" rx="2" ry="2" />
      <path d="M7 11V7a5 5 0 0 1 10 0v4" />
    </svg>
  );
}

function UserPlusIcon() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M16 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2" />
      <circle cx="8.5" cy="7" r="4" />
      <line x1="20" y1="8" x2="20" y2="14" />
      <line x1="23" y1="11" x2="17" y2="11" />
    </svg>
  );
}

function KeyboardIcon() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <rect x="2" y="6" width="20" height="12" rx="2" ry="2" />
      <line x1="6" y1="10" x2="6" y2="10" />
      <line x1="10" y1="10" x2="10" y2="10" />
      <line x1="14" y1="10" x2="14" y2="10" />
      <line x1="18" y1="10" x2="18" y2="10" />
      <line x1="6" y1="14" x2="18" y2="14" />
    </svg>
  );
}

function AgentIcon() {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z" />
      <path d="M9 12l2 2 4-4" />
    </svg>
  );
}

const AUTH_METHODS = [
  { type: "password", labelKey: "connection.password", Icon: LockIcon },
  { type: "publicKey", labelKey: "connection.publicKey", Icon: KeyIcon },
  {
    type: "keyboardInteractive",
    labelKey: "connection.keyboardInteractive",
    Icon: KeyboardIcon,
  },
  { type: "agent", labelKey: "connection.agent", Icon: AgentIcon },
] as const;

const ENVIRONMENT_OPTIONS: { value: EnvironmentTag; label: string }[] = [
  { value: "development", label: "Development" },
  { value: "staging", label: "Staging" },
  { value: "production", label: "Production" },
];

function newUserCredential(): UserCredential {
  return {
    id: crypto.randomUUID(),
    username: "",
    authMethod: { type: "password" },
    isDefault: false,
  };
}

function newProfile(): ConnectionProfile {
  const defaultUser = { ...newUserCredential(), isDefault: true };
  return {
    id: crypto.randomUUID(),
    name: "",
    host: "",
    port: DEFAULT_SSH_PORT,
    environment: "development",
    users: [defaultUser],
    startupCommands: [],
    tunnels: [],
    createdAt: new Date().toISOString(),
    updatedAt: new Date().toISOString(),
  };
}

/** Which vault entry the secret typed for `user` belongs to. */
function secretType(user: UserCredential): "password" | "passphrase" {
  return user.authMethod.type === "publicKey" ? "passphrase" : "password";
}

export function ConnectionDialog({
  open,
  onClose,
  editProfileId,
  onConnectAfterSave,
}: ConnectionDialogProps) {
  const { t } = useI18n();
  const { profiles, saveProfile } = useProfileStore();
  const [profile, setProfile] = useState<ConnectionProfile>(newProfile);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);

  function reportSaveError(
    formSession: symbol,
    error: unknown,
  ) {
    if (error instanceof ProfileSaveCancelled) return;
    const credentialFailure = error instanceof ProfileCredentialWriteError;
    const locked = isVaultLockedError(credentialFailure ? error.cause : error);
    const message = t(locked ? "vault.unlockToContinue"
      : credentialFailure ? "vault.storeCredentialFailed" : "connection.saveFailed");
    if (formSession === formSessionRef.current) {
      if (credentialFailure) setProfile((p) => ({ ...p, id: error.profileId }));
      setSaveError(message);
    } else useToastStore.getState().showToast("error", message);
  }
  // Per-user password map: userId -> password string
  const [passwords, setPasswords] = useState<Record<string, string>>({});
  // Per-user test state
  const [testingUser, setTestingUser] = useState<string | null>(null);
  const [testResults, setTestResults] = useState<
    Record<string, { tone: TestTone; message: string }>
  >({});
  // Discovered SSH keys for the key picker dropdown
  const [availableKeys, setAvailableKeys] = useState<KeyInfo[]>([]);
  // Keygen dialog state: which user we're generating a key for (null = closed)
  const [keygenForUserId, setKeygenForUserId] = useState<string | null>(null);
  // User IDs that explicitly picked "Other…" in the key picker, so the manual
  // path row (with Browse) stays visible even while the path is still empty.
  const [manualKeyUserIds, setManualKeyUserIds] = useState<Set<string>>(
    () => new Set(),
  );
  // Bastion / Jump Host (ProxyJump) state
  const [enableJumpHost, setEnableJumpHost] = useState(false);
  const [jumpHost, setJumpHost] = useState<ProxyJumpConfig>(defaultJumpHost);
  const [jumpPassword, setJumpPassword] = useState("");
  const [jumpPassphrase, setJumpPassphrase] = useState("");

  // Distinct folders already in use, for the folder combobox suggestions.
  const existingFolders = Array.from(
    new Set(
      profiles.map((p) => p.folder?.trim()).filter((f): f is string => !!f),
    ),
  ).sort((a, b) => a.localeCompare(b));

  // Guards the load effect so it runs once per open target. Without it, any
  // `profiles` change while the dialog is open (a save from inside the dialog)
  // reloads the form and discards everything the user typed.
  const loadedTargetRef = useRef<string | null>(null);
  // Changes whenever the form closes or loads another target. Async work must
  // compare it before touching the form: it may now show a different profile.
  const formSessionRef = useRef(Symbol());

  useEffect(() => {
    if (!open) {
      loadedTargetRef.current = null;
      formSessionRef.current = Symbol();
      return;
    }
    const target = editProfileId ?? "__new__";
    if (loadedTargetRef.current === target) return;
    loadedTargetRef.current = target;
    formSessionRef.current = Symbol();
    setSaving(false);

    if (editProfileId) {
      const existing = profiles.find((p) => p.id === editProfileId);
      if (existing) {
        setProfile({
          ...existing,
          environment: existing.environment ?? "development",
          users: existing.users.map((u) => ({ ...u })),
        });
        if (existing.jumpHost) {
          setEnableJumpHost(true);
          setJumpHost({ ...existing.jumpHost });
        } else {
          setEnableJumpHost(false);
          setJumpHost(defaultJumpHost());
        }
      }
    } else {
      setProfile(newProfile());
      setEnableJumpHost(false);
      setJumpHost(defaultJumpHost());
    }
    setErrors({});
    setSaveError(null);
    setPasswords({});
    setJumpPassword("");
    setJumpPassphrase("");
    setTestingUser(null);
    setTestResults({});
    setManualKeyUserIds(new Set());
  }, [open, editProfileId, profiles]);

  function handleClose() {
    setPasswords({});
    setJumpPassword("");
    setJumpPassphrase("");
    setEnableJumpHost(false);
    setJumpHost(defaultJumpHost());
    setTestingUser(null);
    setTestResults({});
    setManualKeyUserIds(new Set());
    loadedTargetRef.current = null;
    formSessionRef.current = Symbol();
    onClose();
  }

  const latestKeyRequest = useRef(0);
  const refreshKeys = useCallback(async () => {
    const formSession = formSessionRef.current;
    const request = ++latestKeyRequest.current;
    const keys = await tauriInvoke<KeyInfo[]>("list_ssh_keys").catch(() => []);
    if (formSession === formSessionRef.current && request === latestKeyRequest.current) {
      setAvailableKeys(keys);
    }
  }, []);

  // List keys once per form target, not whenever the profile store refreshes.
  useEffect(() => {
    if (!open) return;
    setAvailableKeys([]);
    void refreshKeys();
    return () => { formSessionRef.current = Symbol(); };
  }, [open, editProfileId, refreshKeys]);

  // ─── User management helpers ─────────────────────────

  function updateUser(userId: string, updates: Partial<UserCredential>) {
    setProfile((p) => ({
      ...p,
      users: p.users.map((u) => (u.id === userId ? { ...u, ...updates } : u)),
    }));
    // Clear test result when credentials change
    setTestResults((prev) => {
      if (!(userId in prev)) return prev;
      const next = { ...prev };
      delete next[userId];
      return next;
    });
  }

  function setUserAuthType(userId: string, type: AuthMethodConfig["type"]) {
    if (profile.users.find((user) => user.id === userId)?.authMethod.type === type) return;
    let authMethod: AuthMethodConfig;
    if (type === "publicKey") {
      authMethod = {
        type: "publicKey",
        privateKeyPath: "",
        passphraseInKeychain: false,
      };
      // Fetch (or refresh) available keys when switching to publicKey auth
      void refreshKeys();
    } else if (type === "keyboardInteractive") {
      authMethod = { type: "keyboardInteractive" };
    } else if (type === "agent") {
      authMethod = { type: "agent" };
    } else {
      authMethod = { type: "password" };
    }
    updateUser(userId, { authMethod });
    // A server password must never be reused as a key passphrase, or vice versa
    updateSecret(userId, "");
  }

  function updateSecret(userId: string, value: string) {
    setPasswords((prev) => ({ ...prev, [userId]: value }));
    setTestResults((prev) => {
      if (!(userId in prev)) return prev;
      const next = { ...prev };
      delete next[userId];
      return next;
    });
  }

  function addUser() {
    const newUser = newUserCredential();
    setProfile((p) => ({
      ...p,
      users: [...p.users, newUser],
    }));
  }

  function removeUser(userId: string) {
    setProfile((p) => {
      const remaining = p.users.filter((u) => u.id !== userId);
      // If we removed the default, make the first one default
      const first = remaining[0];
      if (first && !remaining.some((u) => u.isDefault)) {
        remaining[0] = { ...first, isDefault: true };
      }
      return { ...p, users: remaining };
    });
    // Drop every piece of per-user state so nothing orphaned survives in memory
    setPasswords((prev) => {
      const next = { ...prev };
      delete next[userId];
      return next;
    });
    setTestResults((prev) => {
      if (!(userId in prev)) return prev;
      const next = { ...prev };
      delete next[userId];
      return next;
    });
    setManualKeyUserIds((prev) => {
      if (!prev.has(userId)) return prev;
      const next = new Set(prev);
      next.delete(userId);
      return next;
    });
  }

  // ─── Validation ──────────────────────────────────────

  function validate(): boolean {
    const e: Record<string, string> = {};
    if (!profile.name.trim()) e["name"] = t("connection.nameRequired");
    if (!profile.host.trim()) e["host"] = t("connection.hostRequired");
    if (
      !Number.isInteger(profile.port) ||
      profile.port < 1 ||
      profile.port > 65535
    ) {
      e["port"] = t("connection.portRange");
    }

    if (enableJumpHost) {
      if (!jumpHost.host.trim()) {
        e["jumpHost"] = t("connection.jumpHostHostRequired");
      }
      if (!jumpHost.user.trim()) {
        e["jumpUser"] = t("connection.jumpHostUserRequired");
      }
      if (
        !Number.isInteger(jumpHost.port) ||
        jumpHost.port < 1 ||
        jumpHost.port > 65535
      ) {
        e["jumpPort"] = t("connection.jumpHostPortRange");
      }
      if (
        jumpHost.authMethod.type === "publicKey" &&
        !jumpHost.authMethod.privateKeyPath.trim()
      ) {
        e["jumpKeyPath"] = t("connection.keyPathRequired");
      }
    }

    if (profile.users.length === 0) {
      e["users"] = t("connection.atLeastOneUser");
    } else {
      for (const user of profile.users) {
        if (!user.username.trim()) {
          e[`user-${user.id}-username`] = t("connection.usernameRequired");
        }
        if (
          user.authMethod.type === "publicKey" &&
          !user.authMethod.privateKeyPath.trim()
        ) {
          e[`user-${user.id}-keyPath`] = t("connection.keyPathRequired");
        }
      }
    }

    setErrors(e);
    return Object.keys(e).length === 0;
  }

  // ─── Save / Save & Connect ───────────────────────────

  function profileForSave(): ConnectionProfile {
    return {
      ...profile,
      startupCommands: normalizeStartupCommands(profile.startupCommands ?? []),
    };
  }

  async function handleSave(connectAfter = false) {
    setSaveError(null);
    if (!validate()) return;
    setSaving(true);
    const formSession = formSessionRef.current;
    const isCurrent = () => formSession === formSessionRef.current;
    try {
      const profileToSave = { ...profileForSave(), jumpHost: enableJumpHost ? jumpHost : undefined };
      const target = connectAfter ? profile.users.find((u) => u.isDefault) ?? profile.users[0] : undefined;
      const credentials: ProfileCredentialWrite[] = [];
      for (const user of profile.users) {
        if (user.id === target?.id) continue; // Remember the override only after successful auth.
        const value = passwords[user.id];
        if (value) credentials.push({ userId: user.id, value, type: secretType(user) });
      }
      let bastionSecret: string | undefined;
      if (profileToSave.jumpHost) {
        const usesKey = profileToSave.jumpHost.authMethod.type === "publicKey";
        const value = usesKey ? jumpPassphrase : jumpPassword;
        if (value && !connectAfter) {
          credentials.push({ userId: null, value, type: usesKey ? "passphrase" : "password" });
        } else if (value) {
          bastionSecret = value;
        }
        // The id names the vault entry. Derive it from the persisted profile on every
        // save, so a failed save cannot leave the form pointing at the wrong entry. A
        // value typed for another bastion gets its own entry: if it is rejected or not
        // stored, a retry must not send the new bastion the previous one's credential.
        const stored = profiles.find((p) => p.id === profile.id)?.jumpHost;
        const keepsEntry = !value || (stored && sameBastionLogin(stored, profileToSave.jumpHost));
        profileToSave.jumpHost = {
          ...profileToSave.jumpHost,
          id: keepsEntry ? (stored ?? profileToSave.jumpHost).id : crypto.randomUUID(),
        };
      }
      const id = await saveProfile(profileToSave, { credentials });
      if (!isCurrent()) return; // Cancelled while saving: nothing to close or connect.
      handleClose();
      if (target) {
        const password = passwords[target.id] || undefined;
        const destination = password || bastionSecret ? {
          ...targetFromProfile(profileToSave, target),
          ...(bastionSecret ? { bastionSecret } : {}),
        } : undefined;
        onConnectAfterSave?.(id, password, target.id, destination);
      }
    } catch (error) {
      reportSaveError(formSession, error);
    } finally {
      if (isCurrent()) setSaving(false);
    }
  }

  // ─── Test & Auto-Save per user ───────────────────
  // Tests the connection in-place WITHOUT closing the dialog.
  // On success: saves profile + stores password in vault.

  async function handleTestAndSave(userId: string) {
    const user = profile.users.find((u) => u.id === userId);
    if (!user || !profile.host.trim() || !user.username.trim()) return;

    setSaveError(null);
    setTestingUser(userId);
    const formSession = formSessionRef.current;
    const isCurrent = () => formSession === formSessionRef.current;
    setTestResults((prev) => {
      const next = { ...prev };
      delete next[userId];
      return next;
    });

    try {
      const pw = passwords[userId] ?? "";
      const result = await tauriInvoke<TestConnectionResult>(
        "test_connection",
        {
          host: profile.host,
          port: profile.port,
          username: user.username,
          authMethodType: user.authMethod.type,
          password: pw || null,
          privateKeyPath:
            user.authMethod.type === "publicKey"
              ? user.authMethod.privateKeyPath
              : null,
        },
      );

      if (!isCurrent()) return; // Cancelled while testing: save nothing.

      const cls = classifyTestResult(result);

      // Save profile + credential ONLY when authentication was confirmed
      if (cls.shouldSave) {
        try {
          const credentials = pw ? [{ userId: user.id, value: pw, type: secretType(user) }] : [];
          const id = await saveProfile(profileForSave(), { credentials, isCurrent });
          if (isCurrent()) setProfile((p) => ({ ...p, id }));
        } catch (error) {
          reportSaveError(formSession, error);
        }
      }

      if (!isCurrent()) return;
      setTestResults((prev) => ({
        ...prev,
        [userId]: { tone: cls.tone, message: result.message },
      }));
    } catch (err) {
      if (!isCurrent()) return;
      // The test never reached authentication (network, unreadable key…)
      setTestResults((prev) => ({
        ...prev,
        [userId]: {
          tone: "error" as TestTone,
          message: err instanceof Error ? err.message : String(err),
        },
      }));
    } finally {
      if (isCurrent()) setTestingUser(null);
    }
  }

  const isEdit = !!editProfileId;

  return (
    <Dialog
      open={open}
      onClose={handleClose}
      title=""
      width="540px"
      aria-labelledby="connection-dialog-title"
    >
      {/* ─── Custom Header with Icon ─── */}
      <div className="cd-header">
        <div className="cd-header-icon">
          <ServerIcon />
        </div>
        <div className="cd-header-text">
          <h3 id="connection-dialog-title" className="cd-title">
            {isEdit ? t("connection.editTitle") : t("connection.newTitle")}
          </h3>
        </div>
      </div>

      {/* ─── Section: Connection (Server) ─── */}
      <div className="cd-section">
        <div className="cd-section-label">
          {t("connection.sectionConnection")}
        </div>
        <div className="cd-section-content">
          <Input
            id="profile-name"
            label={t("connection.name")}
            value={profile.name}
            error={errors["name"]}
            onChange={(e) =>
              setProfile((p) => ({ ...p, name: e.target.value }))
            }
            placeholder="My Server"
            autoFocus
          />
          <Input
            id="profile-folder"
            label={t("connection.folder")}
            value={profile.folder ?? ""}
            onChange={(e) =>
              setProfile((p) => ({
                ...p,
                folder: e.target.value || undefined,
              }))
            }
            placeholder={t("connection.folderPlaceholder")}
            list="profile-folder-list"
            autoComplete="off"
          />
          {existingFolders.length > 0 && (
            <datalist id="profile-folder-list">
              {existingFolders.map((f) => (
                <option key={f} value={f} />
              ))}
            </datalist>
          )}
          <div className="cd-row">
            <Input
              id="profile-host"
              label={t("connection.host")}
              value={profile.host}
              error={errors["host"]}
              onChange={(e) => {
                setProfile((p) => ({ ...p, host: e.target.value }));
              }}
              placeholder="server.example.com"
              className="cd-row-flex"
            />
            <Input
              id="profile-port"
              label={t("connection.port")}
              type="number"
              min={1}
              max={65535}
              value={String(profile.port)}
              error={errors["port"]}
              onChange={(e) => {
                const parsed = parseInt(e.target.value, 10);
                setProfile((p) => ({
                  ...p,
                  port: Number.isNaN(parsed)
                    ? DEFAULT_SSH_PORT
                    : Math.min(65535, Math.max(1, parsed)),
                }));
              }}
              className="cd-row-port"
            />
          </div>
          <Select
            id="profile-environment"
            label={t("connection.environment")}
            value={profile.environment ?? "development"}
            onChange={(e) =>
              setProfile((p) => ({
                ...p,
                environment: e.target.value as EnvironmentTag,
              }))
            }
            options={ENVIRONMENT_OPTIONS}
          />
        </div>
      </div>

      {/* ─── Section: Bastion / Jump Host (ProxyJump) ─── */}
      <div className="cd-section">
        <div className="cd-section-label">
          {t("connection.jumpHostSection")}
        </div>
        <div className="cd-section-content">
          <label className="checkbox-label">
            <input
              type="checkbox"
              checked={enableJumpHost}
              onChange={(e) => setEnableJumpHost(e.target.checked)}
            />
            <span>{t("connection.jumpHostEnable")}</span>
          </label>
          <span className="cd-auth-hint">
            {t("connection.jumpHostHint")}
          </span>

          {enableJumpHost && (
            <div className="cd-jump-content">
              <div className="cd-row">
                <Input
                  id="jump-host"
                  label={t("connection.jumpHostHost")}
                  value={jumpHost.host}
                  error={errors["jumpHost"]}
                  onChange={(e) =>
                    setJumpHost((j) => ({ ...j, host: e.target.value }))
                  }
                  placeholder="bastion.example.com"
                  className="cd-row-flex"
                />
                <Input
                  id="jump-port"
                  label={t("connection.jumpHostPort")}
                  type="number"
                  min={1}
                  max={65535}
                  value={String(jumpHost.port)}
                  error={errors["jumpPort"]}
                  onChange={(e) => {
                    const parsed = parseInt(e.target.value, 10);
                    setJumpHost((j) => ({
                      ...j,
                      port: Number.isNaN(parsed)
                        ? DEFAULT_SSH_PORT
                        : Math.min(65535, Math.max(1, parsed)),
                    }));
                  }}
                  className="cd-row-port"
                />
              </div>

              <div className="cd-row">
                <Input
                  id="jump-user"
                  label={t("connection.jumpHostUser")}
                  value={jumpHost.user}
                  error={errors["jumpUser"]}
                  onChange={(e) =>
                    setJumpHost((j) => ({ ...j, user: e.target.value }))
                  }
                  placeholder="ec2-user"
                  className="cd-row-flex"
                />
                <div className="input-group cd-row-flex">
                  <label htmlFor="jump-auth-type" className="input-label">
                    {t("connection.jumpHostAuthMethod")}
                  </label>
                  <select
                    id="jump-auth-type"
                    className="input"
                    value={jumpHost.authMethod.type}
                    onChange={(e) => {
                      const type = e.target.value;
                      if (type === jumpHost.authMethod.type) return;
                      setJumpPassword("");
                      setJumpPassphrase("");
                      if (type === "publicKey") {
                        setJumpHost((j) => ({
                          ...j,
                          authMethod: {
                            type: "publicKey",
                            privateKeyPath: "",
                            passphraseInKeychain: false,
                          },
                        }));
                      } else {
                        setJumpHost((j) => ({
                          ...j,
                          authMethod: { type: "password" },
                        }));
                      }
                    }}
                  >
                    <option value="password">{t("connection.password")}</option>
                    <option value="publicKey">{t("connection.publicKey")}</option>
                  </select>
                </div>
              </div>

              {jumpHost.authMethod.type === "password" ? (
                <Input
                  id="jump-password"
                  type="password"
                  label={t("connection.jumpHostPassword")}
                  value={jumpPassword}
                  onChange={(e) => setJumpPassword(e.target.value)}
                  placeholder={t("connection.jumpHostPasswordPlaceholder")}
                  reveal
                  revealLabel={t("passwords.reveal")}
                  hideLabel={t("passwords.hide")}
                />
              ) : (
                <div className="cd-jump-key-row">
                  <div className="cd-row">
                    <Input
                      id="jump-key-path"
                      label={t("connection.jumpHostKeyPath")}
                      value={jumpHost.authMethod.privateKeyPath}
                      error={errors["jumpKeyPath"]}
                      onChange={(e) => {
                        const path = e.target.value;
                        setJumpHost((j) => ({
                          ...j,
                          authMethod: {
                            type: "publicKey",
                            privateKeyPath: path,
                            passphraseInKeychain:
                              j.authMethod.type === "publicKey"
                                ? j.authMethod.passphraseInKeychain
                                : false,
                          },
                        }));
                      }}
                      placeholder="~/.ssh/id_ed25519"
                      className="cd-row-flex"
                    />
                    <div
                      className="input-group"
                      style={{ alignSelf: "flex-end" }}
                    >
                      <Button
                        type="button"
                        variant="secondary"
                        onClick={async () => {
                          const selected = await openFileDialog({
                            title: t("connection.browseKey"),
                            multiple: false,
                            directory: false,
                          });
                          if (typeof selected === "string") {
                            setJumpHost((j) => ({
                              ...j,
                              authMethod: {
                                type: "publicKey",
                                privateKeyPath: selected,
                                passphraseInKeychain:
                                  j.authMethod.type === "publicKey"
                                    ? j.authMethod.passphraseInKeychain
                                    : false,
                              },
                            }));
                          }
                        }}
                      >
                        {t("connection.browse")}
                      </Button>
                    </div>
                  </div>
                  <Input
                    id="jump-passphrase"
                    type="password"
                    label={t("connection.jumpHostPassphrase")}
                    value={jumpPassphrase}
                    onChange={(e) => {
                      if (jumpHost.authMethod.type !== "publicKey") return;
                      const phrase = e.target.value;
                      setJumpPassphrase(phrase);
                      setJumpHost({
                        ...jumpHost,
                        authMethod: { ...jumpHost.authMethod, passphraseInKeychain: phrase.length > 0 },
                      });
                    }}
                    placeholder={t("connection.jumpHostPassphrasePlaceholder")}
                    reveal
                    revealLabel={t("passwords.reveal")}
                    hideLabel={t("passwords.hide")}
                  />
                </div>
              )}
            </div>
          )}
        </div>
      </div>

      {/* ─── Section: Users ─── */}
      <div className="cd-section">
        <div className="cd-section-label">
          {t("connection.sectionUsers")}
          <span className="cd-section-label-badge">{profile.users.length}</span>
        </div>
        <div className="cd-section-content">
          {errors["users"] && (
            <div className="cd-error-message">{errors["users"]}</div>
          )}

          <div className="cd-user-rows">
            {profile.users.map((user) => {
              const usernameError = errors[`user-${user.id}-username`];
              const keyPathError = errors[`user-${user.id}-keyPath`];
              const testResult = testResults[user.id];
              return (
                <div key={user.id} className="cd-user-row">
                  <div className="cd-user-row-line">
                    {/* Username */}
                    <div className="cd-user-row-field cd-user-row-username">
                      <input
                        className={`cd-user-row-input ${usernameError ? "cd-user-row-input-error" : ""}`}
                        value={user.username}
                        onChange={(e) =>
                          updateUser(user.id, { username: e.target.value })
                        }
                        placeholder={t("connection.username")}
                        aria-label={t("connection.username")}
                        aria-invalid={usernameError ? true : undefined}
                        spellCheck={false}
                      />
                    </div>

                    {/* Auth method segmented control */}
                    <div
                      className="cd-user-row-auth"
                      role="group"
                      aria-label={t("connection.authMethod")}
                    >
                      {AUTH_METHODS.map(({ type, labelKey, Icon }) => {
                        const active = user.authMethod.type === type;
                        return (
                          <button
                            key={type}
                            type="button"
                            className={`cd-user-row-auth-btn ${active ? "cd-user-row-auth-btn-active" : ""}`}
                            onClick={() => setUserAuthType(user.id, type)}
                            title={t(labelKey)}
                            aria-label={t(labelKey)}
                            aria-pressed={active}
                          >
                            <Icon />
                          </button>
                        );
                      })}
                    </div>
                  </div>

                  {usernameError && (
                    <div className="cd-field-error">{usernameError}</div>
                  )}

                  <div className="cd-user-row-line cd-user-row-line-credential">
                    {/* Credential field (password, key picker, or hint) */}
                    <div className="cd-user-row-field cd-user-row-credential">
                      {user.authMethod.type === "password" ? (
                        <Input
                          className="cd-user-row-password"
                          type="password"
                          reveal
                          revealLabel={t("vault.revealPassword")}
                          hideLabel={t("vault.hidePassword")}
                          aria-label={t("connection.password")}
                          value={passwords[user.id] ?? ""}
                          onChange={(e) => updateSecret(user.id, e.target.value)}
                          placeholder={t("connection.passwordPlaceholder")}
                        />
                      ) : user.authMethod.type === "publicKey" ? (
                        // publicKey auth — dropdown picker + manual text fallback
                        (() => {
                          const currentPath = user.authMethod.privateKeyPath;
                          const passphraseInKeychain =
                            user.authMethod.passphraseInKeychain;
                          // "other" means the current value is not in the list
                          const isOther =
                            currentPath !== "" &&
                            !availableKeys.some((k) => k.path === currentPath);
                          const inManualMode = manualKeyUserIds.has(user.id);
                          // Show the manual path row + Browse when the user picked
                          // "Other…", when the saved path is outside ~/.ssh, or when
                          // there are no discovered keys at all.
                          const showManual =
                            isOther ||
                            inManualMode ||
                            (currentPath === "" && availableKeys.length === 0);

                          function enterManualMode() {
                            setManualKeyUserIds((prev) => {
                              if (prev.has(user.id)) return prev;
                              const next = new Set(prev);
                              next.add(user.id);
                              return next;
                            });
                          }

                          function exitManualMode() {
                            setManualKeyUserIds((prev) => {
                              if (!prev.has(user.id)) return prev;
                              const next = new Set(prev);
                              next.delete(user.id);
                              return next;
                            });
                          }

                          function setKeyPath(path: string) {
                            updateUser(user.id, {
                              authMethod: {
                                type: "publicKey",
                                privateKeyPath: path,
                                passphraseInKeychain,
                              },
                            });
                          }

                          async function browseForKey() {
                            const selected = await openFileDialog({
                              title: t("connection.browseKey"),
                              multiple: false,
                              directory: false,
                            });
                            const path = Array.isArray(selected)
                              ? selected[0]
                              : selected;
                            if (path) setKeyPath(path);
                          }

                          return (
                            <div className="cd-key-picker">
                              <button
                                type="button"
                                className="cd-keygen-hint-btn"
                                title={t("connection.keygen.hint")}
                                onClick={() => setKeygenForUserId(user.id)}
                              >
                                <svg
                                  width="12"
                                  height="12"
                                  viewBox="0 0 24 24"
                                  fill="none"
                                  stroke="currentColor"
                                  strokeWidth="2"
                                  strokeLinecap="round"
                                  strokeLinejoin="round"
                                >
                                  <line x1="12" y1="5" x2="12" y2="19" />
                                  <line x1="5" y1="12" x2="19" y2="12" />
                                </svg>
                                {t("connection.keygen.hint")}
                              </button>
                              <select
                                data-testid="key-picker-select"
                                className={`cd-user-row-input cd-key-picker-select ${keyPathError ? "cd-user-row-input-error" : ""}`}
                                value={
                                  isOther || inManualMode
                                    ? "__other__"
                                    : currentPath
                                }
                                onChange={(e) => {
                                  if (e.target.value === "__other__") {
                                    enterManualMode();
                                    setKeyPath(currentPath || "");
                                  } else {
                                    exitManualMode();
                                    setKeyPath(e.target.value);
                                  }
                                }}
                              >
                                <option value="">
                                  {availableKeys.length === 0
                                    ? "~/.ssh/id_ed25519"
                                    : t("connection.privateKeyPath")}
                                </option>
                                {availableKeys.map((key) => (
                                  <option key={key.path} value={key.path}>
                                    {key.keyType}
                                    {key.comment ? ` — ${key.comment}` : ""}
                                    {key.isEncrypted ? " (encrypted)" : ""}
                                  </option>
                                ))}
                                <option value="__other__">Other…</option>
                              </select>
                              {showManual && (
                                <div className="cd-key-picker-manual-row">
                                  <input
                                    className={`cd-user-row-input cd-key-picker-manual ${keyPathError ? "cd-user-row-input-error" : ""}`}
                                    value={currentPath}
                                    onChange={(e) => setKeyPath(e.target.value)}
                                    placeholder="~/.ssh/id_ed25519"
                                    spellCheck={false}
                                  />
                                  <button
                                    type="button"
                                    className="cd-key-picker-browse"
                                    title={t("connection.browseKey")}
                                    onClick={browseForKey}
                                  >
                                    {t("connection.browse")}
                                  </button>
                                </div>
                              )}
                              <Input
                                className="cd-user-row-password"
                                type="password"
                                reveal
                                revealLabel={t("passwords.reveal")}
                                hideLabel={t("passwords.hide")}
                                aria-label={t("connection.keyPassphrase")}
                                value={passwords[user.id] ?? ""}
                                onChange={(e) =>
                                  updateSecret(user.id, e.target.value)
                                }
                                placeholder={t(
                                  "connection.keyPassphrasePlaceholder",
                                )}
                              />
                            </div>
                          );
                        })()
                      ) : user.authMethod.type === "agent" ? (
                        <span className="cd-auth-hint">
                          {t("connection.agentHint")}
                        </span>
                      ) : (
                        // keyboardInteractive
                        <span className="cd-auth-hint">
                          {t("connection.keyboardInteractiveHint")}
                        </span>
                      )}
                    </div>

                    <div className="cd-user-row-actions">
                      {/* Test connection for this user (stays in dialog) */}
                      {(() => {
                        const tr = testResults[user.id];
                        const connClass =
                          tr?.tone === "success"
                            ? "cd-user-row-connect-ok"
                            : tr?.tone === "untrusted"
                              ? "cd-user-row-connect-untrusted"
                              : tr?.tone === "authFailed"
                                ? "cd-user-row-connect-auth-failed"
                                : tr
                                  ? "cd-user-row-connect-fail"
                                  : "";
                        const connTitle =
                          tr?.tone === "success"
                            ? t("connection.testSuccess")
                            : tr
                              ? `${t(TEST_FAILURE_LABELS[tr.tone])}: ${tr.message}`
                              : t("connection.testUser");
                        return (
                          <button
                            type="button"
                            className={`cd-user-row-connect ${connClass}`}
                            onClick={() => handleTestAndSave(user.id)}
                            disabled={
                              testingUser !== null ||
                              !user.username.trim() ||
                              !profile.host.trim()
                            }
                            title={connTitle}
                          >
                            {testingUser === user.id ? (
                              <svg
                                width="12"
                                height="12"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                                className="cd-spin"
                              >
                                <path d="M21 12a9 9 0 1 1-6.219-8.56" />
                              </svg>
                            ) : testResults[user.id]?.tone === "success" ? (
                              <svg
                                width="12"
                                height="12"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2.5"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                              >
                                <polyline points="20 6 9 17 4 12" />
                              </svg>
                            ) : testResults[user.id]?.tone === "untrusted" ? (
                              <svg
                                width="12"
                                height="12"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2.5"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                              >
                                <circle cx="12" cy="12" r="10" />
                                <line x1="12" y1="8" x2="12" y2="12" />
                                <line x1="12" y1="16" x2="12.01" y2="16" />
                              </svg>
                            ) : testResults[user.id] ? (
                              <svg
                                width="12"
                                height="12"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2.5"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                              >
                                <line x1="18" y1="6" x2="6" y2="18" />
                                <line x1="6" y1="6" x2="18" y2="18" />
                              </svg>
                            ) : (
                              <svg
                                width="12"
                                height="12"
                                viewBox="0 0 24 24"
                                fill="currentColor"
                              >
                                <polygon points="5,3 19,12 5,21" />
                              </svg>
                            )}
                          </button>
                        );
                      })()}

                      {/* Delete button */}
                      <button
                        type="button"
                        className="cd-user-row-delete"
                        onClick={() => removeUser(user.id)}
                        disabled={profile.users.length <= 1}
                        title={t("connection.removeUser")}
                      >
                        <svg
                          width="12"
                          height="12"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="2"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                        >
                          <line x1="18" y1="6" x2="6" y2="18" />
                          <line x1="6" y1="6" x2="18" y2="18" />
                        </svg>
                      </button>
                    </div>
                  </div>

                  {keyPathError && (
                    <div className="cd-field-error">{keyPathError}</div>
                  )}
                  {testResult && testResult.tone !== "success" && (
                    <div className="cd-field-error" role="alert">
                      {t(TEST_FAILURE_LABELS[testResult.tone])}: {testResult.message}
                    </div>
                  )}
                </div>
              );
            })}
          </div>

          {/* Add User row */}
          <button type="button" className="cd-add-user-btn" onClick={addUser}>
            <UserPlusIcon />
            <span>{t("connection.addUser")}</span>
          </button>
        </div>
      </div>

      {/* ─── Section: Startup Commands ─── */}
      <div className="cd-section">
        <div className="cd-section-label">{t("connection.sectionStartup")}</div>
        <div className="cd-section-content">
          <label htmlFor="startup-commands" className="sr-only">
            {t("connection.sectionStartup")}
          </label>
          <textarea
            id="startup-commands"
            className="cd-startup-textarea"
            value={(profile.startupCommands ?? []).join("\n")}
            onChange={(e) =>
              setProfile((p) => ({
                ...p,
                startupCommands: e.target.value.split("\n"),
              }))
            }
            placeholder={t("connection.startupPlaceholder")}
            rows={4}
            spellCheck={false}
          />
        </div>
      </div>

      {saveError && <div className="cd-error-message" role="alert">{saveError}</div>}

      {/* ─── Footer Actions ─── */}
      <div className="cd-actions">
        <Button variant="ghost" onClick={handleClose}>
          {t("connection.cancel")}
        </Button>
        <div className="cd-actions-right">
          <Button
            variant={onConnectAfterSave ? "ghost" : undefined}
            onClick={() => void handleSave()}
            disabled={saving}
          >
            {t("connection.save")}
          </Button>
          {onConnectAfterSave && (
            <Button onClick={() => void handleSave(true)} disabled={saving}>
              {t("connection.saveConnect")}
            </Button>
          )}
        </div>
      </div>

      {/* ─── Keygen Dialog (nested, opens when user clicks "Generate new key") ─── */}
      <KeygenDialog
        open={keygenForUserId !== null}
        onClose={() => setKeygenForUserId(null)}
        onKeyGenerated={(privateKeyPath) => {
          if (keygenForUserId === null) return;
          // Set the generated private key as this user's identity
          const user = profile.users.find((u) => u.id === keygenForUserId);
          if (user && user.authMethod.type === "publicKey") {
            updateUser(keygenForUserId, {
              authMethod: {
                type: "publicKey",
                privateKeyPath,
                passphraseInKeychain: user.authMethod.passphraseInKeychain,
              },
            });
          }
          setKeygenForUserId(null);
          // Refresh the key list so the new key appears in the dropdown
          void refreshKeys();
        }}
      />
    </Dialog>
  );
}
