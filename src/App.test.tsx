import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import App from "./App";
import { I18nProvider } from "./lib/i18n";
import { useRemoteEditStore } from "./stores/remoteEditStore";
import { useSessionStore } from "./stores/sessionStore";
import { useWorkspaceStore } from "./stores/workspaceStore";
import { installNativeDialog } from "./test/nativeDialog";

const mocks = vi.hoisted(() => ({ receive: new Map<string, (event: { payload: unknown }) => void>(), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async (name: string, cb: (event: { payload: unknown }) => void) => {
  mocks.receive.set(name, cb);
  return () => mocks.receive.delete(name);
} }));
vi.mock("./lib/tauri", async (original) => ({ ...await original<typeof import("./lib/tauri")>(), tauriInvoke: mocks.invoke }));

it("adopts a phone session from the backend on event and after reload without activating it", async () => {
  mocks.invoke.mockClear();
  const row = { id: "phone", profileId: "build", profileName: "Build box", host: "build.example:22", port: 22, userId: "deploy", username: "deploy", state: "connected", terminalCount: 0, hasSftp: false, tunnelCount: 0 };
  let rows: object[] = [];
  mocks.invoke.mockImplementation(async (cmd: string) => {
    if (cmd === "vault_status") return { exists: true, unlocked: false };
    if (cmd === "list_sessions") return rows;
    return null;
  });
  const desk = { ...row, state: "connected" as const, id: "desktop", connectedAt: 0, terminals: [], activeTerminalId: null };
  const preview = { sessionId: desk.id, commands: ["echo desktop"] };
  useSessionStore.setState({ sessions: new Map([[desk.id, desk]]), activeSessionId: desk.id, startupPreview: preview });
  const previous = useWorkspaceStore.getState().openSessions;
  let mounted: { unmount: () => void } | undefined;
  try {
    await act(async () => { mounted = render(<App />, { wrapper: I18nProvider }); });
    rows = [row];
    await act(async () => mocks.receive.get("remote-session-changed")?.({ payload: [row.id, true] }));
    expect(useSessionStore.getState().sessions.get(row.id)).toMatchObject({ id: row.id, profileId: row.profileId, state: "connected", terminals: [] });
    expect(useSessionStore.getState().activeSessionId).toBe(desk.id);
    expect(useSessionStore.getState().startupPreview).toBe(preview);
    expect(useWorkspaceStore.getState().openSessions).toEqual(previous);
    mounted?.unmount();
    useSessionStore.setState({ sessions: new Map(), activeSessionId: null, startupPreview: null });
    await act(async () => { mounted = render(<App />, { wrapper: I18nProvider }); });
    expect(useSessionStore.getState().sessions.get(row.id)?.state).toBe("connected");
    expect(useSessionStore.getState().activeSessionId).toBeNull();
    expect(useSessionStore.getState().startupPreview).toBeNull();
    expect(mocks.invoke).not.toHaveBeenCalledWith("connect", expect.anything());
  } finally {
    mounted?.unmount();
    useSessionStore.setState({ sessions: new Map(), activeSessionId: null, startupPreview: null });
  }
});

it("can review and cancel a quit with the vault locked and a live SSH session without exposing its details", async () => {
  installNativeDialog();
  mocks.invoke.mockImplementation(async (command: string) => command === "vault_status" ? { exists: true, unlocked: false } : null);
  const request = { id: "quit-locked", kind: "quit" };
  useSessionStore.setState({ sessions: new Map([["session", { id: "session", profileId: "profile", profileName: "private-profile", host: "private-host", username: "private-user", userId: "user", port: 22, state: "connected", terminals: [], activeTerminalId: null, connectedAt: 0 }]]) });
  useRemoteEditStore.setState({ sessions: { edit: { id: "edit", sessionId: "session", remotePath: "/private-path", localPath: "/private-local", fileName: "private-file", dirty: true, syncing: false, lastKnownMtime: null } } });
  try {
    await act(async () => { render(<App />, { wrapper: I18nProvider }); });
    act(() => mocks.receive.get("app-exit-state")?.({ payload: { sequence: 1, unknownWork: false, writing: false, snapshot: { request, phase: "review", reports: [], native: false }, restartFailure: null } }));
    const dialog = screen.getByRole("dialog", { name: "Close NexTerm?" });
    expect(dialog).not.toHaveTextContent(/private-/);
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(mocks.invoke).toHaveBeenCalledWith("app_answer_exit", { requestId: request.id, allow: false });
    expect(useRemoteEditStore.getState().sessions.edit?.dirty).toBe(true);
  } finally {
    useSessionStore.setState({ sessions: new Map() });
    useRemoteEditStore.setState({ sessions: {} });
  }
});
