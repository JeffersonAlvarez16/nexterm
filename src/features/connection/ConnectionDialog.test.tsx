// ConnectionDialog.test.tsx — TDD: key picker dropdown for publicKey auth
//
// Bug: privateKeyPath field is a free-text input — user has to know path.
//
// Fix: fetch available SSH keys via `list_ssh_keys`, show them in a dropdown,
// with a manual fallback for paths not in ~/.ssh.
//
// Root cause of the infinite-render trap:
// The `useEffect([open, editProfileId, profiles])` in ConnectionDialog uses
// `profiles` as a dep. A naive `() => ({ profiles: [] })` mock creates a NEW
// array reference on every render, triggering the effect on every render →
// infinite state updates. We use module-level stable constants to prevent this.

import React from "react";
import { describe, it, expect, vi, beforeEach } from "vitest";
import {
  render,
  screen,
  fireEvent,
  waitFor,
  act,
} from "@testing-library/react";

// ─── Stable mock data (module-level to avoid new-ref-per-render loop) ─────────
const MOCK_KEYS = [
  {
    path: "/Users/dev/.ssh/id_ed25519",
    keyType: "Ed25519",
    isEncrypted: false,
    comment: "dev@laptop",
  },
  {
    path: "/Users/dev/.ssh/id_rsa",
    keyType: "RSA",
    isEncrypted: true,
    comment: null,
  },
];
const STABLE_PROFILES: never[] = [];
const STABLE_SAVE = vi.fn().mockResolvedValue("profile-id-1");

// ─── Mutable store override for edit-mode tests ────────────────────────────
// The store mock below closes over this variable. Tests can swap it to inject
// a profile list for a specific render; reset to STABLE_PROFILES in beforeEach.
let currentMockProfiles: ConnectionProfile[] =
  STABLE_PROFILES;

// ─── Mocks ───────────────────────────────────────────────────────────────────

const mockTauriInvoke = vi.fn();

vi.mock("../../lib/tauri", () => ({
  tauriInvoke: (...args: unknown[]) => mockTauriInvoke(...args),
  AppError: class AppError extends Error {
    constructor(_cmd: string, msg: string) {
      super(msg);
    }
  },
}));

vi.mock("@tauri-apps/api/core", () => ({
  Channel: vi.fn().mockImplementation(() => ({ onmessage: null })),
  invoke: vi.fn().mockResolvedValue(undefined),
}));

const mockOpenFileDialog = vi.fn();
vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: (...args: unknown[]) => mockOpenFileDialog(...args),
}));

vi.mock("../../lib/i18n", () => ({
  useI18n: () => ({ t: (k: string) => k }),
}));

vi.mock("../../stores/profileStore", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../stores/profileStore")>(),
  useProfileStore: () => ({
    profiles: currentMockProfiles,
    saveProfile: STABLE_SAVE,
  }),
}));

// Mock Dialog — jsdom doesn't implement showModal()
vi.mock("../../components/ui/Dialog", () => ({
  Dialog: ({
    open,
    children,
  }: {
    open: boolean;
    children: React.ReactNode;
    onClose: () => void;
    title: string;
    width?: string;
  }) => (open ? <div role="dialog">{children}</div> : null),
}));

// ─── Import after mocks ───────────────────────────────────────────────────────
import { ConnectionDialog } from "./ConnectionDialog";
import { ProfileCredentialWriteError } from "../../stores/profileStore";
import type { ConnectionProfile, ProxyJumpConfig } from "../../lib/types";

function queuedCredentials() {
  return STABLE_SAVE.mock.calls.map(([, options]) => options.credentials);
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

async function renderDialogAndWaitForKeys() {
  let utils!: ReturnType<typeof render>;
  await act(async () => {
    utils = render(<ConnectionDialog open onClose={vi.fn()} />);
  });
  return utils;
}

async function switchToPublicKeyAuth() {
  // Find the key-icon auth button and click it
  const keyButton = screen.getAllByTitle("connection.publicKey")[0];
  if (!keyButton) throw new Error("publicKey auth button not found");
  await act(async () => {
    fireEvent.click(keyButton);
  });
  // Wait for the key list re-fetch on auth type switch
  await waitFor(() => {
    expect(mockTauriInvoke).toHaveBeenCalledWith("list_ssh_keys");
  });
}

// ─── Tests ───────────────────────────────────────────────────────────────────

describe("ConnectionDialog — SSH key picker dropdown", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    // Default: list_ssh_keys returns two keys
    mockTauriInvoke.mockImplementation((cmd: string) => {
      if (cmd === "list_ssh_keys") return Promise.resolve(MOCK_KEYS);
      return Promise.resolve(undefined);
    });
  });

  it("calls list_ssh_keys on dialog open", async () => {
    await renderDialogAndWaitForKeys();
    expect(mockTauriInvoke).toHaveBeenCalledWith("list_ssh_keys");
  });

  it("renders a dropdown with discovered keys when publicKey auth is selected", async () => {
    await renderDialogAndWaitForKeys();
    await switchToPublicKeyAuth();

    await waitFor(() => {
      // The dropdown should show the Ed25519 key
      expect(
        screen.getByRole("option", { name: /Ed25519.*dev@laptop/ }),
      ).toBeInTheDocument();
    });

    // RSA encrypted key
    expect(
      screen.getByRole("option", { name: /RSA.*encrypted/ }),
    ).toBeInTheDocument();
  });

  it("selecting a key from the dropdown sets privateKeyPath", async () => {
    await renderDialogAndWaitForKeys();
    await switchToPublicKeyAuth();

    const select = await waitFor(() => screen.getByTestId("key-picker-select"));

    await act(async () => {
      fireEvent.change(select, {
        target: { value: "/Users/dev/.ssh/id_ed25519" },
      });
    });

    expect((select as HTMLSelectElement).value).toBe(
      "/Users/dev/.ssh/id_ed25519",
    );
  });

  it("shows a manual path input as fallback (Other... option)", async () => {
    await renderDialogAndWaitForKeys();
    await switchToPublicKeyAuth();

    await waitFor(() => {
      const options = screen.getAllByRole("option");
      const hasOtherOption = options.some(
        (o) =>
          o.textContent?.toLowerCase().includes("other") ||
          o.getAttribute("value") === "",
      );
      expect(hasOtherOption).toBe(true);
    });
  });

  it("falls back gracefully when list_ssh_keys fails", async () => {
    mockTauriInvoke.mockImplementation((cmd: string) => {
      if (cmd === "list_ssh_keys")
        return Promise.reject(new Error("permission denied"));
      return Promise.resolve(undefined);
    });

    // Should not throw — renders without keys
    await act(async () => {
      render(<ConnectionDialog open onClose={vi.fn()} />);
    });

    // Component should still render without crashing
    expect(document.querySelector(".cd-user-row")).not.toBeNull();
  });
});

// ─── Test result message ──────────────────────────────────────────────────────

describe("ConnectionDialog — test result message", () => {
  async function runTest(testConnection: () => Promise<unknown>) {
    vi.clearAllMocks();
    currentMockProfiles = STABLE_PROFILES;
    mockTauriInvoke.mockImplementation((cmd: string) => {
      if (cmd === "list_ssh_keys") return Promise.resolve([]);
      if (cmd === "test_connection") return testConnection();
      return Promise.resolve(undefined);
    });
    await renderDialogAndWaitForKeys();
    fireEvent.change(screen.getByLabelText("connection.host"), {
      target: { value: "10.0.0.1" },
    });
    fireEvent.change(screen.getByLabelText("connection.username"), {
      target: { value: "dev" },
    });
    await act(async () => {
      fireEvent.click(screen.getByTitle("connection.testUser"));
    });
  }

  it("shows why the test failed without blaming the host key", async () => {
    await runTest(() => Promise.reject("Key error: Key file not found: /tmp/key"));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(
      "connection.testFailed: Key error: Key file not found: /tmp/key",
    );
    expect(alert).not.toHaveTextContent("connection.testMitm");
    expect(STABLE_SAVE).not.toHaveBeenCalled();
  });

  it.each([
    ["trusted", "connection.testAuthFailed"],
    ["unknown", "connection.testUntrusted"],
    ["changed", "connection.testMitm"],
  ])("shows the reason when the host key is %s", async (hostKey, label) => {
    await runTest(() =>
      Promise.resolve({ authenticated: false, hostKey, message: "details" }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(`${label}: details`);
  });

  it("shows no message when the test succeeds", async () => {
    await runTest(() =>
      Promise.resolve({ authenticated: true, hostKey: "trusted", message: "ok" }),
    );
    await screen.findByTitle("connection.testSuccess");
    expect(screen.queryByRole("alert")).toBeNull();
  });
});

// ─── Key passphrase ───────────────────────────────────────────────────────────

describe("ConnectionDialog — key passphrase", () => {
  beforeEach(async () => {
    vi.clearAllMocks();
    currentMockProfiles = STABLE_PROFILES;
    vi.mocked(STABLE_SAVE).mockResolvedValue("new-id");
    mockTauriInvoke.mockImplementation((cmd: string) => {
      if (cmd === "list_ssh_keys") return Promise.resolve(MOCK_KEYS);
      if (cmd === "test_connection")
        return Promise.resolve({ authenticated: true, hostKey: "trusted", message: "ok" });
      return Promise.resolve(undefined);
    });
    await renderDialogAndWaitForKeys();
    for (const [label, value] of [
      ["connection.name", "srv"],
      ["connection.host", "10.0.0.1"],
      ["connection.username", "dev"],
    ] as const) {
      fireEvent.change(screen.getByLabelText(label), { target: { value } });
    }
  });

  async function enterPassphrase(value = "s3cret") {
    await switchToPublicKeyAuth();
    fireEvent.change(screen.getByTestId("key-picker-select"), {
      target: { value: "/Users/dev/.ssh/id_ed25519" },
    });
    fireEvent.change(screen.getByLabelText("connection.keyPassphrase"), {
      target: { value },
    });
  }

  it.each([
    ["password", "  "],
    ["password", " secret "],
    ["passphrase", "  "],
    ["passphrase", " secret "],
  ])("tests and saves the exact user %s (%j)", async (type, value) => {
    if (type === "passphrase") await enterPassphrase(value);
    else fireEvent.change(screen.getByPlaceholderText("connection.passwordPlaceholder"), { target: { value } });

    await act(async () => { fireEvent.click(screen.getByTitle("connection.testUser")); });
    expect(mockTauriInvoke).toHaveBeenCalledWith("test_connection", expect.objectContaining({ password: value }));
    const expected = [{ userId: expect.any(String), value, type }];
    expect(queuedCredentials()).toEqual([expected]);

    await act(async () => { fireEvent.click(screen.getByText("connection.save")); });
    expect(queuedCredentials()).toEqual([expected, expected]);
  });

  it("sends null and does not store an empty user secret", async () => {
    await act(async () => { fireEvent.click(screen.getByTitle("connection.testUser")); });
    expect(mockTauriInvoke).toHaveBeenCalledWith("test_connection", expect.objectContaining({ password: null }));
    await act(async () => { fireEvent.click(screen.getByText("connection.save")); });
    expect(queuedCredentials()).toEqual([[], []]);
  });

  it.each([
    ["password", "  "],
    ["password", " secret "],
    ["passphrase", "  "],
    ["passphrase", " secret "],
  ])("saves the exact bastion %s (%j)", async (type, value) => {
    fireEvent.click(screen.getByLabelText("connection.jumpHostEnable"));
    fireEvent.change(document.querySelector("#jump-host")!, { target: { value: "bastion.test" } });
    fireEvent.change(document.querySelector("#jump-user")!, { target: { value: "ops" } });
    if (type === "passphrase") {
      fireEvent.change(document.querySelector("#jump-auth-type")!, { target: { value: "publicKey" } });
      fireEvent.change(document.querySelector("#jump-key-path")!, { target: { value: "/test-key" } });
    }
    fireEvent.change(document.querySelector(`#jump-${type}`)!, { target: { value } });
    await act(async () => { fireEvent.click(screen.getByText("connection.save")); });
    const { jumpHost } = STABLE_SAVE.mock.lastCall![0];
    if (type === "passphrase") expect(jumpHost.authMethod.passphraseInKeychain).toBe(true);
    expect(queuedCredentials()).toEqual([[{ userId: null, value, type }]]);
  });

  it("clears bastion secrets when switching auth methods in either direction", () => {
    fireEvent.click(screen.getByLabelText("connection.jumpHostEnable"));
    const auth = document.querySelector("#jump-auth-type")!;
    fireEvent.change(document.querySelector("#jump-password")!, { target: { value: "test-password" } });
    fireEvent.change(auth, { target: { value: "publicKey" } });
    const passphrase = document.querySelector("#jump-passphrase")!;
    expect(passphrase).toHaveValue("");
    fireEvent.change(passphrase, { target: { value: "test-passphrase" } });
    fireEvent.change(auth, { target: { value: "password" } });
    expect(document.querySelector("#jump-password")).toHaveValue("");
    fireEvent.change(auth, { target: { value: "publicKey" } });
    expect(document.querySelector("#jump-passphrase")).toHaveValue("");
  });

  it("keeps a typed password when pressing the active password method", () => {
    const password = screen.getByPlaceholderText("connection.passwordPlaceholder");
    fireEvent.change(password, { target: { value: "typed-password" } });
    fireEvent.click(screen.getByTitle("connection.password"));
    expect(password).toHaveValue("typed-password");
  });

  it("keeps a typed passphrase and key path when pressing the active key method", async () => {
    await enterPassphrase();
    await switchToPublicKeyAuth();
    const passphrase = screen.queryByLabelText("connection.keyPassphrase");
    expect(passphrase).toHaveValue("s3cret");
    expect(screen.getByTestId("key-picker-select")).toHaveValue("/Users/dev/.ssh/id_ed25519");
  });

  it("does not reuse a typed passphrase as the password", async () => {
    await enterPassphrase();
    fireEvent.click(screen.getByTitle("connection.password"));
    expect(screen.getByPlaceholderText("connection.passwordPlaceholder")).toHaveValue("");
  });

  it("tests with the passphrase and stores it as a passphrase", async () => {
    await enterPassphrase();
    await act(async () => {
      fireEvent.click(screen.getByTitle("connection.testUser"));
    });
    expect(mockTauriInvoke).toHaveBeenCalledWith(
      "test_connection",
      expect.objectContaining({ authMethodType: "publicKey", password: "s3cret" }),
    );
    expect(queuedCredentials()).toEqual([[{ userId: expect.any(String), value: "s3cret", type: "passphrase" }]]);
  });

  it("stores the passphrase on save", async () => {
    await enterPassphrase();
    await act(async () => {
      fireEvent.click(screen.getByText("connection.save"));
    });
    expect(queuedCredentials()).toEqual([[{ userId: expect.any(String), value: "s3cret", type: "passphrase" }]]);
  });

  it("does not reuse a typed password as the key passphrase", async () => {
    fireEvent.change(screen.getByPlaceholderText("connection.passwordPlaceholder"), {
      target: { value: "server-password" },
    });
    await switchToPublicKeyAuth();
    expect(screen.getByLabelText("connection.keyPassphrase")).toHaveValue("");
  });
});

// ─── Save & connect ───────────────────────────────────────────────────────────

describe("ConnectionDialog — save and connect", () => {
  async function fillAndRender(onConnectAfterSave?: () => void) {
    vi.clearAllMocks();
    currentMockProfiles = STABLE_PROFILES;
    vi.mocked(STABLE_SAVE).mockResolvedValue("new-id");
    mockTauriInvoke.mockResolvedValue([]);
    const onClose = vi.fn();
    await act(async () => {
      render(
        <ConnectionDialog open onClose={onClose} onConnectAfterSave={onConnectAfterSave} />,
      );
    });
    for (const [label, value] of [
      ["connection.name", "srv"],
      ["connection.host", "10.0.0.1"],
      ["connection.username", "dev"],
    ] as const) {
      fireEvent.change(screen.getByLabelText(label), { target: { value } });
    }
    fireEvent.change(screen.getByPlaceholderText("connection.passwordPlaceholder"), {
      target: { value: "pw" },
    });
    return onClose;
  }

  it("saves, closes and connects as the default user", async () => {
    const onConnect = vi.fn();
    const onClose = await fillAndRender(onConnect);
    await act(async () => {
      fireEvent.click(screen.getByText("connection.saveConnect"));
    });
    expect(STABLE_SAVE).toHaveBeenCalledOnce();
    expect(onClose).toHaveBeenCalledOnce();
    expect(onConnect).toHaveBeenCalledExactlyOnceWith("new-id", "pw", expect.any(String), {
      host: "10.0.0.1", port: 22, username: "dev", authMethod: { type: "password" },
    });
    expect(queuedCredentials()).toEqual([[]]);
  });

  it.each(["password", "publicKey"] as const)("defers the bastion %s on Save & Connect", async (method) => {
    const onConnect = vi.fn();
    await fillAndRender(onConnect);
    fireEvent.change(screen.getByPlaceholderText("connection.passwordPlaceholder"), { target: { value: "" } });
    fireEvent.click(screen.getByLabelText("connection.jumpHostEnable"));
    fireEvent.change(document.querySelector("#jump-host")!, { target: { value: "relay.test" } });
    fireEvent.change(document.querySelector("#jump-user")!, { target: { value: "relay" } });
    if (method === "publicKey") {
      fireEvent.change(document.querySelector("#jump-auth-type")!, { target: { value: method } });
      fireEvent.change(document.querySelector("#jump-key-path")!, { target: { value: "/fixture-key" } });
    }
    const value = "  ";
    fireEvent.change(document.querySelector(method === "password" ? "#jump-password" : "#jump-passphrase")!, {
      target: { value },
    });
    await act(async () => fireEvent.click(screen.getByText("connection.saveConnect")));
    expect(queuedCredentials().every((writes) => writes?.length === 0)).toBe(true);
    expect(onConnect).toHaveBeenCalledOnce();
    const [, password, , target] = onConnect.mock.calls[0]!;
    expect(password).toBeUndefined();
    expect(target?.bastionSecret === value).toBe(true);
    expect(target?.jumpHost.host).toBe("relay.test");
  });

  async function renderExistingBastion(jumpHost: ProxyJumpConfig, onConnectAfterSave: () => void) {
    vi.clearAllMocks();
    vi.mocked(STABLE_SAVE).mockResolvedValue("p-jump");
    mockTauriInvoke.mockResolvedValue([]);
    currentMockProfiles = [{
      id: "p-jump", name: "srv", host: "10.0.0.1", port: 22, jumpHost,
      users: [{ id: "u-1", username: "dev", authMethod: { type: "password" }, isDefault: true }],
      tunnels: [], createdAt: "2026-01-01T00:00:00Z", updatedAt: "2026-01-01T00:00:00Z",
    }];
    await act(async () => {
      render(<ConnectionDialog open onClose={vi.fn()} editProfileId="p-jump" onConnectAfterSave={onConnectAfterSave} />);
    });
  }

  it("sends the bastion secret to the bastion shown when saving", async () => {
    const onConnect = vi.fn();
    await fillAndRender(onConnect);
    fireEvent.click(screen.getByLabelText("connection.jumpHostEnable"));
    fireEvent.change(document.querySelector("#jump-host")!, { target: { value: "relay.test" } });
    const user = document.querySelector("#jump-user")!;
    fireEvent.change(user, { target: { value: "previous" } });
    fireEvent.change(document.querySelector("#jump-password")!, { target: { value: "fixture" } });
    fireEvent.change(user, { target: { value: "current" } });
    await act(async () => fireEvent.click(screen.getByText("connection.saveConnect")));
    expect(onConnect.mock.calls[0]?.[3]).toMatchObject({
      bastionSecret: "fixture", jumpHost: { user: "current" },
    });
  });

  it.each([
    ["another host", "#jump-host", "new-relay.test", "fixture", false],
    ["another login", "#jump-user", "other", "fixture", false],
    ["the same bastion", "#jump-host", "relay.test", "fixture", true],
    ["another host without a typed secret", "#jump-host", "new-relay.test", "", true],
  ] as const)("keeps the stored bastion entry only when it still applies: %s", async (_, field, value, secret, kept) => {
    const jumpHost = { id: "jump-1", host: "relay.test", port: 22, user: "relay", authMethod: { type: "password" as const } };
    const onConnect = vi.fn();
    await renderExistingBastion(jumpHost, onConnect);
    fireEvent.change(document.querySelector(field)!, { target: { value } });
    if (secret) fireEvent.change(document.querySelector("#jump-password")!, { target: { value: secret } });
    await act(async () => fireEvent.click(screen.getByText("connection.saveConnect")));
    const saved = (STABLE_SAVE.mock.calls[0]![0] as ConnectionProfile).jumpHost!;
    expect(saved.id === "jump-1").toBe(kept);
    if (secret) expect(onConnect.mock.calls[0]?.[3]?.jumpHost).toEqual(saved);
  });

  it("separates the bastion entry on plain Save and keeps it after the credential write fails", async () => {
    const jumpHost = { id: "jump-1", host: "relay.test", port: 22, user: "relay", authMethod: { type: "password" as const } };
    const onConnect = vi.fn();
    await renderExistingBastion(jumpHost, onConnect);
    // Like the store: the profile is persisted before the credential write fails.
    vi.mocked(STABLE_SAVE).mockImplementationOnce(async (saved: ConnectionProfile) => {
      currentMockProfiles = [saved];
      throw new ProfileCredentialWriteError("p-jump", "locked");
    });
    fireEvent.change(document.querySelector("#jump-host")!, { target: { value: "new-relay.test" } });
    fireEvent.change(document.querySelector("#jump-password")!, { target: { value: "fixture" } });
    await act(async () => fireEvent.click(screen.getByText("connection.save")));
    const persisted = currentMockProfiles[0]!.jumpHost!;
    expect(persisted.host).toBe("new-relay.test");
    expect(persisted.id).not.toBe("jump-1");

    await act(async () => fireEvent.click(screen.getByText("connection.saveConnect")));
    expect((STABLE_SAVE.mock.calls[1]![0] as ConnectionProfile).jumpHost).toEqual(persisted);
    expect(onConnect.mock.calls[0]?.[3]?.jumpHost).toEqual(persisted);
  });

  it("keeps the stored bastion entry when a failed save is undone in the form", async () => {
    const jumpHost = { id: "jump-1", host: "relay.test", port: 22, user: "relay", authMethod: { type: "password" as const } };
    await renderExistingBastion(jumpHost, vi.fn());
    vi.mocked(STABLE_SAVE).mockRejectedValueOnce(new Error("disk"));
    const host = document.querySelector("#jump-host")!;
    fireEvent.change(host, { target: { value: "new-relay.test" } });
    fireEvent.change(document.querySelector("#jump-password")!, { target: { value: "fixture" } });
    await act(async () => fireEvent.click(screen.getByText("connection.saveConnect")));
    fireEvent.change(host, { target: { value: "relay.test" } });
    await act(async () => fireEvent.click(screen.getByText("connection.saveConnect")));
    expect((STABLE_SAVE.mock.calls[1]![0] as ConnectionProfile).jumpHost).toEqual(jumpHost);
  });

  it("stores other users' secrets on Save & Connect", async () => {
    const onConnect = vi.fn();
    await fillAndRender(onConnect);
    fireEvent.click(screen.getByText("connection.addUser"));
    fireEvent.change(screen.getAllByLabelText("connection.username")[1]!, { target: { value: "other" } });
    fireEvent.change(screen.getAllByPlaceholderText("connection.passwordPlaceholder")[1]!, {
      target: { value: "  " },
    });
    await act(async () => fireEvent.click(screen.getByText("connection.saveConnect")));
    expect(onConnect).toHaveBeenCalledExactlyOnceWith("new-id", "pw", expect.any(String), {
      host: "10.0.0.1", port: 22, username: "dev", authMethod: { type: "password" },
    });
    const [, , targetId] = onConnect.mock.calls[0]!;
    const savedUsers = STABLE_SAVE.mock.calls[0]?.[0]?.users;
    const otherId = savedUsers.find((user: { username: string }) => user.username === "other").id;
    expect(otherId).not.toBe(targetId);
    expect(queuedCredentials()).toEqual([[{ userId: otherId, value: "  ", type: "password" }]]);
  });

  it("reports a failed store for another user, keeps values, and does not connect", async () => {
    const onConnect = vi.fn();
    const onClose = await fillAndRender(onConnect);
    fireEvent.click(screen.getByText("connection.addUser"));
    fireEvent.change(screen.getAllByLabelText("connection.username")[1]!, { target: { value: "other" } });
    fireEvent.change(screen.getAllByPlaceholderText("connection.passwordPlaceholder")[1]!, {
      target: { value: "other-value" },
    });
    STABLE_SAVE.mockRejectedValueOnce(new ProfileCredentialWriteError("new-id", new Error("disk")));
    await act(async () => fireEvent.click(screen.getByText("connection.saveConnect")));
    expect(queuedCredentials()).toEqual([[{ userId: expect.any(String), value: "other-value", type: "password" }]]);
    expect(onConnect).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole("alert")).toHaveTextContent(/^vault\.storeCredentialFailed$/);
    expect(screen.getAllByPlaceholderText("connection.passwordPlaceholder")[0]).toHaveValue("pw");
    expect(screen.getAllByPlaceholderText("connection.passwordPlaceholder")[1]).toHaveValue("other-value");
  });

  it.each([
    ["disk", "connection.saveFailed"],
    ["Vault is locked — unlock with master password first", "vault.unlockToContinue"],
  ])("shows a visible alert and preserves form values when saving fails: %s", async (message, key) => {
    const onConnect = vi.fn();
    const onClose = await fillAndRender(onConnect);
    STABLE_SAVE.mockRejectedValueOnce(new Error(message));
    await act(async () => fireEvent.click(screen.getByText("connection.saveConnect")));
    expect(screen.getByRole("alert")).toHaveTextContent(key);
    expect(screen.getByRole("alert")).toBeVisible();
    expect(screen.getByLabelText("connection.name")).toHaveValue("srv");
    expect(screen.getByPlaceholderText("connection.passwordPlaceholder")).toHaveValue("pw");
    expect(queuedCredentials()).toEqual([[]]);
    expect(onClose).not.toHaveBeenCalled();
    expect(onConnect).not.toHaveBeenCalled();
  });

  it("does not connect when the save fails or with plain save", async () => {
    const onConnect = vi.fn();
    await fillAndRender(onConnect);
    vi.mocked(STABLE_SAVE).mockRejectedValueOnce(new Error("disk"));
    await act(async () => {
      fireEvent.click(screen.getByText("connection.saveConnect"));
    });
    await act(async () => {
      fireEvent.click(screen.getByText("connection.save"));
    });
    expect(STABLE_SAVE).toHaveBeenCalledTimes(2);
    expect(onConnect).not.toHaveBeenCalled();
  });
});

// ─── Folder input ─────────────────────────────────────────────────────────────

describe("ConnectionDialog — folder field", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    // Reset to empty so tests that don't need edit-mode start clean
    currentMockProfiles = STABLE_PROFILES;
    mockTauriInvoke.mockImplementation((cmd: string) => {
      if (cmd === "list_ssh_keys") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });
  });

  it("renders a folder input in the Connection section", async () => {
    await act(async () => {
      render(<ConnectionDialog open onClose={vi.fn()} />);
    });

    // The folder input should be present (label key or input id)
    const folderInput = document.querySelector("#profile-folder");
    expect(folderInput).not.toBeNull();
  });

  it("folder value is empty for a new profile", async () => {
    await act(async () => {
      render(<ConnectionDialog open onClose={vi.fn()} />);
    });

    const folderInput =
      document.querySelector<HTMLInputElement>("#profile-folder");
    expect(folderInput).not.toBeNull();
    expect(folderInput?.value).toBe("");
  });

  it("typing a folder name updates the profile state and is saved", async () => {
    vi.mocked(STABLE_SAVE).mockResolvedValue("new-profile-id");

    // Re-mock the profile store with a save spy
    const { unmount } = await act(async () =>
      render(<ConnectionDialog open onClose={vi.fn()} />),
    );

    const folderInput =
      document.querySelector<HTMLInputElement>("#profile-folder");
    expect(folderInput).not.toBeNull();

    await act(async () => {
      if (folderInput)
        fireEvent.change(folderInput, { target: { value: "staging" } });
    });

    expect(folderInput?.value).toBe("staging");

    // Fill in required fields to pass validation
    await act(async () => {
      const nameInput =
        document.querySelector<HTMLInputElement>("#profile-name");
      const hostInput =
        document.querySelector<HTMLInputElement>("#profile-host");
      const userInput =
        document.querySelector<HTMLInputElement>(".cd-user-row-input");
      if (nameInput)
        fireEvent.change(nameInput, { target: { value: "My Server" } });
      if (hostInput)
        fireEvent.change(hostInput, { target: { value: "example.com" } });
      if (userInput)
        fireEvent.change(userInput, { target: { value: "admin" } });
    });

    const saveBtn = screen.getByText("connection.save");
    await act(async () => {
      fireEvent.click(saveBtn);
    });

    await waitFor(() => {
      expect(STABLE_SAVE).toHaveBeenCalledWith(
        expect.objectContaining({ folder: "staging" }),
        expect.objectContaining({ credentials: expect.any(Array) }),
      );
    });

    unmount();
  });

  it("loads existing folder value when editing a profile", async () => {
    // Inject a profile with folder: "production" into the mutable store variable.
    // The vi.mock closure above reads currentMockProfiles at call time, so the
    // dialog's useEffect will find this profile when it calls profiles.find().
    const EDIT_PROFILE_ID = "edit-profile-abc";
    currentMockProfiles = [
      {
        id: EDIT_PROFILE_ID,
        name: "Prod Server",
        host: "prod.example.com",
        port: 22,
        users: [
          {
            id: "user-1",
            username: "deploy",
            authMethod: { type: "password" },
            isDefault: true,
          },
        ],
        folder: "production",
        startupCommands: [],
        tunnels: [],
        createdAt: "2026-01-01T00:00:00.000Z",
        updatedAt: "2026-01-01T00:00:00.000Z",
      },
    ];

    await act(async () => {
      render(
        <ConnectionDialog
          open
          onClose={vi.fn()}
          editProfileId={EDIT_PROFILE_ID}
        />,
      );
    });

    // The dialog should have loaded the existing profile's folder value
    const folderInput =
      document.querySelector<HTMLInputElement>("#profile-folder");
    expect(folderInput).not.toBeNull();
    expect(folderInput?.value).toBe("production");
  });
});

// ─── Keygen button ────────────────────────────────────────────────────────────

describe("ConnectionDialog — Generate new key button", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    currentMockProfiles = STABLE_PROFILES;
    mockTauriInvoke.mockImplementation((cmd: string) => {
      if (cmd === "list_ssh_keys") return Promise.resolve(MOCK_KEYS);
      return Promise.resolve(undefined);
    });
  });

  it("shows a 'Generate new key' button when publicKey auth is selected", async () => {
    await renderDialogAndWaitForKeys();
    await switchToPublicKeyAuth();

    await waitFor(() => {
      expect(screen.getByTitle("connection.keygen.hint")).toBeInTheDocument();
    });
  });
});

// ─── Key file browse (native dialog) ────────────────────────────────────────────

describe("ConnectionDialog — browse for a private key file", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    currentMockProfiles = STABLE_PROFILES;
    mockTauriInvoke.mockImplementation((cmd: string) => {
      if (cmd === "list_ssh_keys") return Promise.resolve(MOCK_KEYS);
      return Promise.resolve(undefined);
    });
  });

  async function selectOther() {
    await renderDialogAndWaitForKeys();
    await switchToPublicKeyAuth();
    const select = await waitFor(() => screen.getByTestId("key-picker-select"));
    await act(async () => {
      fireEvent.change(select, { target: { value: "__other__" } });
    });
    return select as HTMLSelectElement;
  }

  it("reveals the manual row + Browse button when 'Other…' is picked, even with keys present", async () => {
    await selectOther();
    // Regression: previously the manual row stayed hidden because isOther was
    // false for an empty path, so picking "Other…" showed nothing.
    expect(screen.getByTitle("connection.browseKey")).toBeInTheDocument();
    expect(document.querySelector(".cd-key-picker-manual")).not.toBeNull();
  });

  it("clicking Browse opens the native dialog and sets the chosen path", async () => {
    mockOpenFileDialog.mockResolvedValue("/Users/dev/.ssh/custom_key");
    await selectOther();
    await act(async () => {
      fireEvent.click(screen.getByTitle("connection.browseKey"));
    });
    await waitFor(() => {
      const manual = document.querySelector<HTMLInputElement>(
        ".cd-key-picker-manual",
      );
      expect(manual?.value).toBe("/Users/dev/.ssh/custom_key");
    });
    expect(mockOpenFileDialog).toHaveBeenCalledTimes(1);
  });

  it("handles the dialog returning an array of paths", async () => {
    mockOpenFileDialog.mockResolvedValue(["/Users/dev/.ssh/arr_key"]);
    await selectOther();
    await act(async () => {
      fireEvent.click(screen.getByTitle("connection.browseKey"));
    });
    await waitFor(() => {
      const manual = document.querySelector<HTMLInputElement>(
        ".cd-key-picker-manual",
      );
      expect(manual?.value).toBe("/Users/dev/.ssh/arr_key");
    });
  });

  it("does nothing when the dialog is cancelled (null)", async () => {
    mockOpenFileDialog.mockResolvedValue(null);
    await selectOther();
    await act(async () => {
      fireEvent.click(screen.getByTitle("connection.browseKey"));
    });
    const manual = document.querySelector<HTMLInputElement>(
      ".cd-key-picker-manual",
    );
    expect(manual?.value).toBe("");
  });
});

// ─── Folder suggestions (datalist) ──────────────────────────────────────────────

describe("ConnectionDialog — existing folder suggestions", () => {
  function folderProfile(
    id: string,
    folder: string | undefined,
  ): import("../../lib/types").ConnectionProfile {
    return {
      id,
      name: id,
      host: "h",
      port: 22,
      users: [
        {
          id: `${id}-u`,
          username: "u",
          authMethod: { type: "password" },
          isDefault: true,
        },
      ],
      folder,
      startupCommands: [],
      tunnels: [],
      createdAt: "2026-01-01T00:00:00.000Z",
      updatedAt: "2026-01-01T00:00:00.000Z",
    };
  }

  beforeEach(() => {
    vi.clearAllMocks();
    mockTauriInvoke.mockImplementation((cmd: string) => {
      if (cmd === "list_ssh_keys") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });
  });

  it("offers existing folders as deduped, sorted datalist options", async () => {
    currentMockProfiles = [
      folderProfile("a", "Staging"),
      folderProfile("b", "Produccion"),
      folderProfile("c", "Staging"),
      folderProfile("d", undefined),
      folderProfile("e", "  "),
    ];
    await act(async () => {
      render(<ConnectionDialog open onClose={vi.fn()} />);
    });
    const list = document.querySelector("#profile-folder-list");
    expect(list).not.toBeNull();
    const values = Array.from(list!.querySelectorAll("option")).map((o) =>
      o.getAttribute("value"),
    );
    expect(values).toEqual(["Produccion", "Staging"]);
  });

  it("renders no datalist when no profiles have folders", async () => {
    currentMockProfiles = STABLE_PROFILES;
    await act(async () => {
      render(<ConnectionDialog open onClose={vi.fn()} />);
    });
    expect(document.querySelector("#profile-folder-list")).toBeNull();
  });
});

// ─── User card state lifecycle ─────────────────────────────────────────────────

describe("ConnectionDialog — user card state", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    currentMockProfiles = STABLE_PROFILES;
    mockTauriInvoke.mockImplementation((cmd: string) => {
      if (cmd === "list_ssh_keys") return Promise.resolve([]);
      return Promise.resolve(undefined);
    });
  });

  function passwordInput(index = 0): HTMLInputElement {
    const inputs = document.querySelectorAll<HTMLInputElement>(
      ".cd-user-row-password input",
    );
    const found = inputs[index];
    if (!found) throw new Error(`password input ${index} not found`);
    return found;
  }

  function usernameInput(index = 0): HTMLInputElement {
    const inputs = document.querySelectorAll<HTMLInputElement>(
      ".cd-user-row-username .cd-user-row-input",
    );
    const found = inputs[index];
    if (!found) throw new Error(`username input ${index} not found`);
    return found;
  }

  it("clears typed passwords when the dialog is closed and reopened", async () => {
    const { rerender } = await act(async () =>
      render(<ConnectionDialog open onClose={vi.fn()} />),
    );

    await act(async () => {
      fireEvent.change(passwordInput(), { target: { value: "secret" } });
    });
    expect(passwordInput().value).toBe("secret");

    await act(async () => {
      rerender(<ConnectionDialog open={false} onClose={vi.fn()} />);
    });
    await act(async () => {
      rerender(<ConnectionDialog open onClose={vi.fn()} />);
    });

    expect(passwordInput().value).toBe("");
  });

  it("keeps typed values when the profile list changes while open", async () => {
    const { rerender } = await act(async () =>
      render(<ConnectionDialog open onClose={vi.fn()} />),
    );

    await act(async () => {
      fireEvent.change(usernameInput(), { target: { value: "deploy" } });
      fireEvent.change(passwordInput(), { target: { value: "secret" } });
    });

    // A save from inside the dialog replaces the store's profiles array.
    currentMockProfiles = [];
    await act(async () => {
      rerender(<ConnectionDialog open onClose={vi.fn()} />);
    });

    expect(usernameInput().value).toBe("deploy");
    expect(passwordInput().value).toBe("secret");
  });

  it("drops the password of a removed user instead of orphaning it", async () => {
    await act(async () => {
      render(<ConnectionDialog open onClose={vi.fn()} />);
    });

    await act(async () => {
      fireEvent.click(screen.getByText("connection.addUser"));
    });

    await act(async () => {
      fireEvent.change(usernameInput(0), { target: { value: "first" } });
      fireEvent.change(usernameInput(1), { target: { value: "second" } });
      fireEvent.change(passwordInput(1), { target: { value: "second-pw" } });
    });

    await act(async () => {
      fireEvent.click(screen.getAllByTitle("connection.removeUser")[1]!);
    });

    // Re-adding a user must not resurrect the removed user's password.
    await act(async () => {
      fireEvent.click(screen.getByText("connection.addUser"));
    });
    expect(passwordInput(1).value).toBe("");

    await act(async () => {
      fireEvent.change(usernameInput(1), { target: { value: "third" } });
      fireEvent.change(document.querySelector("#profile-name")!, {
        target: { value: "My Server" },
      });
      fireEvent.change(document.querySelector("#profile-host")!, {
        target: { value: "example.com" },
      });
    });
    await act(async () => {
      fireEvent.click(screen.getByText("connection.save"));
    });

    await waitFor(() => expect(STABLE_SAVE).toHaveBeenCalled());
    expect(queuedCredentials()).toEqual([[]]);
  });

  it("exposes the auth method buttons as a segmented control", async () => {
    await act(async () => {
      render(<ConnectionDialog open onClose={vi.fn()} />);
    });

    const passwordBtn = screen.getByTitle("connection.password");
    const agentBtn = screen.getByTitle("connection.agent");

    expect(passwordBtn).toHaveAttribute("aria-pressed", "true");
    expect(agentBtn).toHaveAttribute("aria-pressed", "false");

    await act(async () => {
      fireEvent.click(agentBtn);
    });

    expect(screen.getByTitle("connection.agent")).toHaveAttribute(
      "aria-pressed",
      "true",
    );
    expect(screen.getByTitle("connection.password")).toHaveAttribute(
      "aria-pressed",
      "false",
    );
  });

  it("renders the username validation error inline", async () => {
    await act(async () => {
      render(<ConnectionDialog open onClose={vi.fn()} />);
    });

    await act(async () => {
      fireEvent.change(document.querySelector("#profile-name")!, {
        target: { value: "My Server" },
      });
      fireEvent.change(document.querySelector("#profile-host")!, {
        target: { value: "example.com" },
      });
    });
    await act(async () => {
      fireEvent.click(screen.getByText("connection.save"));
    });

    expect(
      document.querySelector(".cd-user-row .cd-field-error")?.textContent,
    ).toBe("connection.usernameRequired");
    expect(STABLE_SAVE).not.toHaveBeenCalled();
  });

  describe("Bastion / Jump Host (ProxyJump)", () => {
    it("validates bastion host and username when enabled and saves properly", async () => {
      await act(async () => {
        render(<ConnectionDialog open onClose={vi.fn()} />);
      });

      // Fill valid main profile fields
      await act(async () => {
        fireEvent.change(document.querySelector("#profile-name")!, {
          target: { value: "Protected Server" },
        });
        fireEvent.change(document.querySelector("#profile-host")!, {
          target: { value: "10.0.0.5" },
        });
        fireEvent.change(
          document.querySelector(".cd-user-row-username input")!,
          {
            target: { value: "ec2-user" },
          },
        );
      });

      // Enable jump host
      const jumpCheckbox = screen.getByLabelText("connection.jumpHostEnable");
      await act(async () => {
        fireEvent.click(jumpCheckbox);
      });

      // Attempt save without bastion host or user
      await act(async () => {
        fireEvent.click(screen.getByText("connection.save"));
      });

      expect(STABLE_SAVE).not.toHaveBeenCalled();

      // Enter jump host and user
      await act(async () => {
        fireEvent.change(document.querySelector("#jump-host")!, {
          target: { value: "bastion.corp.internal" },
        });
        fireEvent.change(document.querySelector("#jump-user")!, {
          target: { value: "bastion-admin" },
        });
      });

      await act(async () => {
        fireEvent.click(screen.getByText("connection.save"));
      });

      expect(STABLE_SAVE).toHaveBeenCalledWith(
        expect.objectContaining({
          name: "Protected Server",
          host: "10.0.0.5",
          jumpHost: expect.objectContaining({
            host: "bastion.corp.internal",
            user: "bastion-admin",
            port: 22,
          }),
        }),
        expect.objectContaining({ credentials: expect.any(Array) }),
      );
    });

    it("loads an existing profile with jumpHost configured", async () => {
      currentMockProfiles = [
        {
          id: "p-jump-1",
          name: "VPC Host",
          host: "192.168.1.100",
          port: 22,
          jumpHost: {
            id: "j-1",
            host: "jump.example.com",
            port: 2222,
            user: "jumpuser",
            authMethod: { type: "password" },
          },
          users: [
            {
              id: "u-1",
              username: "ubuntu",
              authMethod: { type: "password" },
              isDefault: true,
            },
          ],
          tunnels: [],
          createdAt: "2026-01-01T00:00:00Z",
          updatedAt: "2026-01-01T00:00:00Z",
        },
      ];

      await act(async () => {
        render(
          <ConnectionDialog open onClose={vi.fn()} editProfileId="p-jump-1" />,
        );
      });

      expect(
        screen.getByLabelText("connection.jumpHostEnable"),
      ).toBeChecked();
      expect(document.querySelector("#jump-host")).toHaveValue(
        "jump.example.com",
      );
      expect(document.querySelector("#jump-port")).toHaveValue(2222);
      expect(document.querySelector("#jump-user")).toHaveValue("jumpuser");
    });
  });

  describe("Environment Tagging", () => {
    beforeEach(() => {
      vi.clearAllMocks();
      currentMockProfiles = STABLE_PROFILES;
      mockTauriInvoke.mockImplementation((cmd: string) => {
        if (cmd === "list_ssh_keys") return Promise.resolve([]);
        return Promise.resolve(undefined);
      });
    });

    it("renders the environment dropdown with options: Development, Staging, Production", async () => {
      await renderDialogAndWaitForKeys();
      const select = document.querySelector<HTMLSelectElement>(
        "#profile-environment",
      );
      expect(select).not.toBeNull();

      const options = Array.from(select?.options ?? []).map((opt) => ({
        value: opt.value,
        label: opt.text,
      }));

      expect(options).toEqual([
        { value: "development", label: "Development" },
        { value: "staging", label: "Staging" },
        { value: "production", label: "Production" },
      ]);
    });

    it("defaults to 'development' on a new profile", async () => {
      await renderDialogAndWaitForKeys();
      const select = document.querySelector<HTMLSelectElement>(
        "#profile-environment",
      );
      expect(select?.value).toBe("development");
    });

    it("updates environment to 'staging' and saves in profile", async () => {
      await renderDialogAndWaitForKeys();
      const select = document.querySelector<HTMLSelectElement>(
        "#profile-environment",
      );
      expect(select).not.toBeNull();

      await act(async () => {
        fireEvent.change(select!, { target: { value: "staging" } });
      });
      expect(select?.value).toBe("staging");

      await act(async () => {
        const nameInput =
          document.querySelector<HTMLInputElement>("#profile-name");
        const hostInput =
          document.querySelector<HTMLInputElement>("#profile-host");
        const userInput =
          document.querySelector<HTMLInputElement>(".cd-user-row-input");
        if (nameInput)
          fireEvent.change(nameInput, { target: { value: "Staging Server" } });
        if (hostInput)
          fireEvent.change(hostInput, {
            target: { value: "staging.example.com" },
          });
        if (userInput)
          fireEvent.change(userInput, { target: { value: "deployer" } });
      });

      const saveBtn = screen.getByText("connection.save");
      await act(async () => {
        fireEvent.click(saveBtn);
      });

      await waitFor(() => {
        expect(STABLE_SAVE).toHaveBeenCalledWith(
          expect.objectContaining({
            name: "Staging Server",
            environment: "staging",
          }),
          expect.objectContaining({ credentials: expect.any(Array) }),
        );
      });
    });

    it("updates environment to 'production' and saves in profile", async () => {
      await renderDialogAndWaitForKeys();
      const select = document.querySelector<HTMLSelectElement>(
        "#profile-environment",
      );
      expect(select).not.toBeNull();

      await act(async () => {
        fireEvent.change(select!, { target: { value: "production" } });
      });
      expect(select?.value).toBe("production");

      await act(async () => {
        const nameInput =
          document.querySelector<HTMLInputElement>("#profile-name");
        const hostInput =
          document.querySelector<HTMLInputElement>("#profile-host");
        const userInput =
          document.querySelector<HTMLInputElement>(".cd-user-row-input");
        if (nameInput)
          fireEvent.change(nameInput, { target: { value: "Prod Server" } });
        if (hostInput)
          fireEvent.change(hostInput, {
            target: { value: "prod.example.com" },
          });
        if (userInput)
          fireEvent.change(userInput, { target: { value: "root" } });
      });

      const saveBtn = screen.getByText("connection.save");
      await act(async () => {
        fireEvent.click(saveBtn);
      });

      await waitFor(() => {
        expect(STABLE_SAVE).toHaveBeenCalledWith(
          expect.objectContaining({
            name: "Prod Server",
            environment: "production",
          }),
          expect.objectContaining({ credentials: expect.any(Array) }),
        );
      });
    });

    it("loads an existing profile with environment 'production'", async () => {
      currentMockProfiles = [
        {
          id: "p-env-prod",
          name: "Prod Database",
          host: "db.prod.internal",
          port: 22,
          environment: "production",
          users: [
            {
              id: "u-1",
              username: "admin",
              authMethod: { type: "password" },
              isDefault: true,
            },
          ],
          tunnels: [],
          createdAt: "2026-01-01T00:00:00Z",
          updatedAt: "2026-01-01T00:00:00Z",
        },
      ];

      await act(async () => {
        render(
          <ConnectionDialog
            open
            onClose={vi.fn()}
            editProfileId="p-env-prod"
          />,
        );
      });

      const select = document.querySelector<HTMLSelectElement>(
        "#profile-environment",
      );
      expect(select?.value).toBe("production");
    });

    it("loads an existing legacy profile without environment as 'development'", async () => {
      currentMockProfiles = [
        {
          id: "p-env-legacy",
          name: "Legacy Server",
          host: "legacy.example.com",
          port: 22,
          users: [
            {
              id: "u-1",
              username: "admin",
              authMethod: { type: "password" },
              isDefault: true,
            },
          ],
          tunnels: [],
          createdAt: "2026-01-01T00:00:00Z",
          updatedAt: "2026-01-01T00:00:00Z",
        },
      ];

      await act(async () => {
        render(
          <ConnectionDialog
            open
            onClose={vi.fn()}
            editProfileId="p-env-legacy"
          />,
        );
      });

      const select = document.querySelector<HTMLSelectElement>(
        "#profile-environment",
      );
      expect(select?.value).toBe("development");
    });
  });
});
