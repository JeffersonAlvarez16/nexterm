import { beforeAll, afterEach, expect, it, vi } from "vitest";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { invoke } from "@tauri-apps/api/core";
import { SettingsDialog } from "../settings/SettingsDialog";
import { useSessionStore, type SessionEntry } from "../../stores/sessionStore";
import { RemoteSettings } from "./RemoteSettings";
import { TerminalApprovalDialog } from "./TerminalApprovalDialog";
import { listen } from "@tauri-apps/api/event";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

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

it("can disable remote access while the vault is locked without permitting enrollment", async () => {
  let enabled = true;
  const mock = vi.mocked(invoke).mockImplementation(async cmd => {
    if (cmd === "disable_remote_access") enabled = false;
    return cmd === "remote_status" ? {
      enabled, unlocked: false, invite: null, pending: null,
      devices: [{ id: "d1", name: "Phone", connected: enabled }],
    } : undefined;
  });
  render(<RemoteSettings />);
  const toggle = await screen.findByRole("checkbox", { name: "remote.toggle" });
  await waitFor(() => expect(toggle).toBeChecked());
  expect(toggle).toBeEnabled();
  expect(screen.getByRole("button", { name: "remote.pair" })).toBeDisabled();
  expect(screen.getByRole("button", { name: "remote.revoke" })).toBeEnabled();
  fireEvent.click(toggle);
  await waitFor(() => expect(mock).toHaveBeenCalledWith("disable_remote_access"));
  await waitFor(() => expect(toggle).not.toBeChecked());
  expect(toggle).toBeDisabled();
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
  await waitFor(() => expect(share).toBeEnabled());
  expect(screen.getByRole("option", { name: "remote.shareFiles" })).toBeInTheDocument();
  fireEvent.change(share, { target: { value: "files" } });
  await waitFor(() => expect(mock).toHaveBeenCalledWith("remote_share_session", {
    device: "d1", session: "s1", terminal: false, sftp: true,
  }));
});

it("toggles upload independently of read for the selected device", async () => {
  const session: SessionEntry = {
    id: "s1", profileId: "p1", profileName: "Box", host: "box.test", port: 22,
    userId: "u1", username: "user", connectedAt: 1, state: "connected",
    terminals: [], activeTerminalId: null,
  };
  useSessionStore.setState({ sessions: new Map([[session.id, session]]) });
  const mock = vi.mocked(invoke).mockImplementation(async cmd => cmd === "remote_status" ? {
    enabled: true, unlocked: true, invite: null, pending: null,
    devices: [{ id: "d1", name: "Tablet", connected: true }, { id: "d2", name: "Phone", connected: true }],
    shares: [{ device: "d1", session: "s1", terminal: false, sftp: true },
      { device: "d2", session: "s1", terminal: true, sftpWrite: true }],
  } : undefined);
  render(<RemoteSettings />);
  const tabletRow = (await screen.findByText("Tablet")).closest("li")!;
  const phoneRow = screen.getByText("Phone").closest("li")!;
  const tablet = within(tabletRow).getByRole("checkbox", { name: "remote.shareUpload" });
  const phone = within(phoneRow).getByRole("checkbox", { name: "remote.shareUpload" });
  expect(tablet).not.toBeChecked();
  expect(phone).toBeChecked();
  fireEvent.click(tablet);
  await waitFor(() => expect(mock).toHaveBeenCalledWith("remote_share_session", {
    device: "d1", session: "s1", terminal: false, sftp: true, sftpWrite: true,
  }));
  await waitFor(() => expect(phone).toBeEnabled());
  fireEvent.click(phone);
  await waitFor(() => expect(mock).toHaveBeenCalledWith("remote_share_session", {
    device: "d2", session: "s1", terminal: true, sftp: false, sftpWrite: false,
  }));
});

it.each([false, true])("shows the upload path, size and overwrite choice (%s)", async overwrite => {
  vi.mocked(listen).mockResolvedValue(() => {});
  vi.mocked(invoke).mockImplementation(async cmd => cmd === "remote_status" ? {
    devices: [{ id: "phone", name: "My phone" }],
    terminalApprovals: [{
      id: "upload", device: "phone", sessionLabel: "Production box",
      upload: { path: "/target/report", size: "9007199254741001", overwrite },
    }],
  } : undefined);
  render(<TerminalApprovalDialog />);
  expect(await screen.findByRole("dialog", { name: "remote.uploadApprovalTitle" })).toBeInTheDocument();
  expect(screen.getByText("/target/report")).toBeInTheDocument();
  expect(screen.getByText("9007199254741001")).toBeInTheDocument();
  expect(screen.getByText(overwrite ? "remote.uploadOverwriteYes" : "remote.uploadOverwriteNo")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "remote.approve" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("remote_terminal_decide", { id: "upload", approve: true }));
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

it("prompts outside settings and decides each request independently", async () => {
  const pending = [
    { id: "one", device: "phone", sessionLabel: "Production box" },
    { id: "two", device: "phone", sessionLabel: "Unclassified box", downloadPath: "/target/example" },
  ];
  const status = {
    devices: [{ id: "phone", name: "My phone" }],
    terminalApprovals: [] as typeof pending,
  };
  const unlisten = vi.fn();
  let changed: (() => void) | undefined;
  vi.mocked(listen).mockImplementation(async (event, handler, options) => {
    expect(event).toBe("remote-terminal-approvals-changed");
    expect(options?.target).toEqual({ kind: "WebviewWindow", label: "main" });
    changed = () => handler({ event, id: 0, payload: undefined });
    return unlisten;
  });
  vi.mocked(invoke).mockImplementation(async (cmd, args) => {
    if (cmd === "remote_status") return { ...status, terminalApprovals: [...status.terminalApprovals] };
    if (cmd === "remote_terminal_decide") {
      status.terminalApprovals = status.terminalApprovals.filter(row => row.id !== (args && "id" in args ? args.id : undefined));
      changed?.();
    }
    return undefined;
  });
  const view = render(<TerminalApprovalDialog />);
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("remote_status"));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  status.terminalApprovals = pending;
  await act(async () => { changed?.(); });
  expect(await screen.findByText("Production box")).toBeInTheDocument();
  expect(screen.getByText("My phone")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "remote.approve" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("remote_terminal_decide", { id: "one", approve: true }));
  expect(await screen.findByText("Unclassified box")).toBeInTheDocument();
  expect(screen.getByRole("dialog", { name: "remote.downloadApprovalTitle" })).toBeInTheDocument();
  expect(screen.getByText("/target/example")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "remote.deny" }));
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("remote_terminal_decide", { id: "two", approve: false }));
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  status.terminalApprovals = [{ id: "three", device: "phone", sessionLabel: "Canceled box" }];
  await act(async () => { changed?.(); });
  expect(await screen.findByText("Canceled box")).toBeInTheDocument();
  status.terminalApprovals = [];
  await act(async () => { changed?.(); });
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  expect(vi.mocked(invoke).mock.calls.filter(([cmd]) => cmd === "remote_terminal_decide")).toHaveLength(2);
  view.unmount();
  expect(unlisten).toHaveBeenCalledOnce();
});

it("lists active phone terminals and closes exactly the selected one", async () => {
  const openedAt = 1700000000000;
  let terminals = [
    { id: "one", device: "d1", sessionLabel: "One", openedAt },
    { id: "two", device: "d1", sessionLabel: "Two", openedAt },
  ];
  vi.mocked(invoke).mockImplementation(async (cmd, args) => {
    if (cmd === "remote_status") return {
      enabled: true, unlocked: true, invite: null, pending: null, terminals,
      devices: [{ id: "d1", name: "Tablet", connected: true }],
    };
    if (cmd === "remote_terminal_close") terminals = terminals.filter(row => row.id !== (args && "id" in args ? args.id : undefined));
    return undefined;
  });
  render(<RemoteSettings />);
  const row = (await screen.findByText("One")).closest("li")!;
  expect(row).toHaveTextContent("Tablet");
  expect(row.querySelector("time")).toHaveAttribute("datetime", new Date(openedAt).toISOString());
  fireEvent.click(row.querySelector("button")!);
  await waitFor(() => expect(invoke).toHaveBeenCalledWith("remote_terminal_close", { id: "one" }));
  await waitFor(() => expect(screen.queryByText("One")).not.toBeInTheDocument());
  expect(screen.getByText("Two")).toBeInTheDocument();
});
