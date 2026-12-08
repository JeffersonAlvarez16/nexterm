import { beforeAll, afterEach, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { SettingsDialog } from "../settings/SettingsDialog";
import { useSessionStore, type SessionEntry } from "../../stores/sessionStore";
import { RemoteSettings } from "./RemoteSettings";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(), isTauri: () => true }));
vi.mock("../terminal/useTerminal", () => ({
  applyThemeToAllTerminals: vi.fn(),
  applyFontSizeToAllTerminals: vi.fn(),
}));
vi.mock("../../lib/i18n", () => ({
  useI18n: () => ({ t: (key: string) => key, locale: "en", setLocale: vi.fn() }),
}));

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
});
afterEach(() => {
  useSessionStore.setState({ sessions: new Map() });
  vi.unstubAllEnvs();
  vi.resetAllMocks();
});

it("only mounts the experimental remote controls when selected in development", () => {
  vi.stubEnv("VITE_EXPERIMENTAL_REMOTE", "1");
  vi.stubEnv("DEV", false);
  render(<SettingsDialog open onClose={() => {}} />);
  expect(screen.getByText("settings.theme")).toBeInTheDocument();
  expect(screen.queryByText("remote.title")).not.toBeInTheDocument();
  expect(invoke).not.toHaveBeenCalled();
});

it("sets a share for the selected device and connected session only", async () => {
  const session: SessionEntry = {
    id: "s1", profileId: "p1", profileName: "Box", host: "box.test", port: 22,
    userId: "u1", username: "user", connectedAt: 1, state: "connected",
    terminals: [], activeTerminalId: null,
  };
  useSessionStore.setState({ sessions: new Map([
    [session.id, session], ["s2", { ...session, id: "s2", state: "disconnected" }],
  ]) });
  const mock = vi.mocked(invoke).mockImplementation(async cmd => cmd === "remote_status" ? {
    enabled: true, unlocked: true, invite: null, pending: null,
    devices: [{ id: "d1", name: "Tablet", connected: true }],
  } : undefined);
  render(<RemoteSettings />);
  const share = await screen.findByRole("combobox");
  expect(share).toHaveValue("none");
  fireEvent.change(share, { target: { value: "terminal" } });
  await waitFor(() => expect(mock).toHaveBeenCalledWith("remote_share_session", {
    device: "d1", session: "s1", terminal: true,
  }));
});

it("approves with the entered comparison code, denies, and revokes via local IPC", async () => {
  vi.stubEnv("DEV", true);
  vi.stubEnv("VITE_EXPERIMENTAL_REMOTE", "1");
  let pending: { id: string; name: string; code: string } | null = {
    id: "invite-1", name: "Phone", code: "731092",
  };
  const devices = [{ id: "device-1", name: "Tablet", connected: true }];
  const mock = vi.mocked(invoke).mockImplementation(async (cmd, args) => {
    if (cmd === "remote_status") return { enabled: true, unlocked: true, invite: null, pending, devices: [...devices] };
    if (cmd === "remote_pair_decide") {
      pending = args && "code" in args ? { id: "invite-2", name: "Other phone", code: "296292" } : null;
    }
    if (cmd === "remote_revoke") devices.length = 0;
    return undefined;
  });
  render(<SettingsDialog open onClose={() => {}} />);
  expect(await screen.findByText("remote.title")).toBeInTheDocument();
  expect(await screen.findByText("731092")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "remote.approve" })).toBeDisabled();
  fireEvent.change(screen.getByLabelText("remote.codeInput"), { target: { value: "731092" } });
  fireEvent.click(screen.getByRole("button", { name: "remote.approve" }));
  await waitFor(() => expect(mock).toHaveBeenCalledWith("remote_pair_decide", { id: "invite-1", code: "731092", name: "Phone" }));
  expect(await screen.findByText("296292")).toBeInTheDocument();
  await waitFor(() => expect(screen.getByRole("button", { name: "remote.deny" })).toBeEnabled());
  fireEvent.click(screen.getByRole("button", { name: "remote.deny" }));
  await waitFor(() => expect(mock).toHaveBeenCalledWith("remote_pair_decide", { id: "invite-2" }));
  await waitFor(() => expect(screen.getByRole("button", { name: "remote.revoke" })).toBeEnabled());
  fireEvent.click(screen.getByRole("button", { name: "remote.revoke" }));
  await waitFor(() => expect(mock).toHaveBeenCalledWith("remote_revoke", { id: "device-1" }));
  await waitFor(() => expect(screen.queryByText("Tablet")).not.toBeInTheDocument());
});
