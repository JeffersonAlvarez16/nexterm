import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { I18nProvider } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";

vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
import { ConnectionErrorMessage, connectionErrorLabel } from "./ConnectionErrorMessage";

// Wire forms from commands/connection.rs, ssh/keys.rs, ssh/session.rs and
// AppError's Display. Values substituted by Rust/dependencies are fixtures.
const classified = [
  ["Server rejected authentication for user 'demo'", "connection.errorLoginRejected"],
  ["Server rejected public key for user 'demo'", "connection.errorLoginRejected"],
  ["Authentication failed: Server rejected authentication for user 'demo'", "connection.errorLoginRejected"],
  ["Authentication failed: Bastion relay:22 rejected authentication for user 'demo'", "connection.errorLoginRejected"],
  ["AppError: Authentication failed: Bastion connection failed: Authentication failed: Bastion relay:22 rejected authentication for user 'demo'", "connection.errorLoginRejected"],
  ["Key error: Key file not found: /demo", "connection.errorUnreadableKey"],
  ["Key error: Failed to read key file /demo: Permission denied (os error 13)", "connection.errorUnreadableKey"],
  ["Key error: Failed to decrypt key /demo: cryptographic error", "connection.errorPassphrase"],
  ["Key error: Failed to load key /demo: Invalid PuTTY key or passphrase", "connection.errorPuttyKey"],
] as const;

const unchanged = [
  "AppError: Could not read known_hosts: Access is denied. (os error 5)",
  "AppError: Could not read known_hosts: stream did not contain valid UTF-8",
  "AppError: Could not read NexTerm's known_hosts at /app-data/known_hosts: permission denied",
  "Authentication failed: Connection attempt cancelled",
  "Authentication failed: Password or passphrase required — please provide credentials",
  "Authentication failed: Password or passphrase required",
  "Authentication failed: Bastion relay:22 requires a stored password or key passphrase — none found in vault",
  "Authentication failed: Bastion relay:22 host key is trusted",
  "Authentication failed: Bastion relay:22 host key is not trusted yet. Connect to the bastion directly once to verify and save its key, then retry.",
  "Authentication failed: Bastion relay:22 host key has CHANGED — possible MITM. Connect to the bastion directly to review and accept the new key first.",
  "Authentication failed: Bastion relay:22 host key is REVOKED — refusing to connect.",
  "Authentication failed: Bastion connection failed: SSH error: Connection refused",
  "Host reachable, but its host key is not trusted yet. Connect once to verify and save the key, then test credentials.",
  "Host key has CHANGED — possible MITM. Connect to review and explicitly accept the new key first.",
  "Host key is REVOKED.",
  "Host key verification failed",
  "Key error: /demo.pub is a public key — select the private key file (same name without .pub)",
  "Key error: Key /demo is encrypted — passphrase required",
  "Key error: Unsupported PEM cipher AES-256-CBC for key /demo; convert the key with ssh-keygen -p",
  "Key error: Failed to load key /demo: Unsupported key type",
  "Key error: Failed to load key /demo: Could not read key",
  "Key error: Failed to decrypt key /demo: unsupported algorithm",
  "Key error: Failed to read ~/.ssh/ directory: Permission denied",
  "Keyboard-interactive authentication error: expected 2 answer(s) for the challenge, got 1",
  "Keyboard-interactive authentication error: keyboard-interactive auth cannot be tested non-interactively",
  "Keyboard-interactive authentication error: keyboard-interactive auth is not supported for the bastion hop",
  "Keyboard-interactive authentication error: challenge channel closed before the prompt could be delivered",
  "Keyboard-interactive authentication error: timed out waiting for the keyboard-interactive response",
  "Keyboard-interactive authentication error: keyboard-interactive response channel dropped",
  "Keyboard-interactive authentication error: no challenge bridge supplied for keyboard-interactive auth",
  "Keyboard-interactive authentication error: server exceeded the maximum of 5 challenge rounds",
  "Keyboard-interactive authentication error: keyboard-interactive challenge channel already closed",
  "Keyboard-interactive authentication error: no pending keyboard-interactive challenge for session 00000000-0000-0000-0000-000000000001",
  "Authentication failed",
  "Connection timeout",
  "Connection target changed or could not be confirmed. Start the connection again.",
  "SSH agent error: SSH agent auth cannot be tested non-interactively",
  "SSH agent error: SSH agent auth is not supported for the bastion hop",
  "SSH agent error: SSH agent unavailable (is ssh-agent running and SSH_AUTH_SOCK set?): unavailable",
  "SSH agent error: failed to list agent identities: unavailable",
  "SSH agent error: no identities in agent — add a key with `ssh-add` first",
  "SSH agent error: pinned agent key 'demo' is not loaded in the agent",
  "SSH agent error: agent signing failed: unavailable",
  "Vault is locked — unlock with master password first",
  "SSH error: opaque library diagnostic",
];

describe("connection error wire inventory", () => {
  it.each(classified)("explains %s", (message, label) => {
    expect(connectionErrorLabel(message)).toBe(label);
  });
  it.each(unchanged)("preserves %s as-is", (message) => {
    expect(connectionErrorLabel(message)).toBeNull();
    render(<ConnectionErrorMessage message={message} />, { wrapper: I18nProvider });
    expect(screen.getByText(message)).toBeVisible();
    expect(document.querySelector("details")).toBeNull();
    expect(screen.queryByRole("button", { name: "Use NexTerm's own list" })).toBeNull();
  });
});

const deniedMessage = "AppError: Your user cannot read the OpenSSH known hosts file: C:\\Example\\known_hosts";

it("offers the own list only on the distinct error and invokes consent before retry", async () => {
  const user = userEvent.setup();
  const retry = vi.fn();
  vi.mocked(tauriInvoke).mockReset().mockResolvedValue(undefined);
  render(<ConnectionErrorMessage message={deniedMessage} onRetry={retry} />, { wrapper: I18nProvider });

  expect(screen.getByText("C:\\Example\\known_hosts")).toBeVisible();
  expect(screen.getByText(/asked to verify known servers again/i)).toBeVisible();
  expect(screen.getByText(/saved identities and revocations.+will not apply/i)).toBeVisible();
  expect(tauriInvoke).not.toHaveBeenCalled();
  expect(retry).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button", { name: "Use NexTerm's own list" }));
  expect(tauriInvoke).toHaveBeenCalledExactlyOnceWith("use_nexterm_known_hosts");
  expect(retry).not.toHaveBeenCalled();
  await user.click(await screen.findByRole("button", { name: "Retry" }));
  expect(retry).toHaveBeenCalledOnce();
});

it("keeps the consent offer and does not allow retry when creation fails", async () => {
  const user = userEvent.setup();
  const retry = vi.fn();
  vi.mocked(tauriInvoke).mockReset().mockRejectedValue(new Error("Could not create NexTerm's list"));
  render(<ConnectionErrorMessage message={deniedMessage} onRetry={retry} />, { wrapper: I18nProvider });

  await user.click(screen.getByRole("button", { name: "Use NexTerm's own list" }));
  expect(await screen.findByText(/Could not create NexTerm's list/)).toBeVisible();
  expect(screen.getByRole("button", { name: "Use NexTerm's own list" })).toBeEnabled();
  expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  expect(retry).not.toHaveBeenCalled();
});
