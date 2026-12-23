import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import App from "./App";
import { I18nProvider } from "./lib/i18n";
import { useRemoteEditStore } from "./stores/remoteEditStore";
import { useSessionStore } from "./stores/sessionStore";
import { installNativeDialog } from "./test/nativeDialog";

const mocks = vi.hoisted(() => ({ receive: new Map<string, (event: { payload: unknown }) => void>(), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async (name: string, cb: (event: { payload: unknown }) => void) => {
  mocks.receive.set(name, cb);
  return () => mocks.receive.delete(name);
} }));
vi.mock("./lib/tauri", async (original) => ({ ...await original<typeof import("./lib/tauri")>(), tauriInvoke: mocks.invoke }));

it("can review and cancel a quit with the vault locked and a live SSH session without exposing its details", async () => {
  installNativeDialog();
  mocks.invoke.mockImplementation(async (command: string) => command === "vault_status" ? { exists: true, unlocked: false } : null);
  const request = { id: "quit-locked", kind: "quit" };
  useSessionStore.setState({ sessions: new Map([["session", { id: "session", profileId: "profile", profileName: "private-profile", host: "private-host", username: "private-user", userId: "user", port: 22, state: "connected", terminals: [], activeTerminalId: null, connectedAt: 0 }]]) });
  useRemoteEditStore.setState({ sessions: { edit: { id: "edit", sessionId: "session", remotePath: "/private-path", localPath: "/private-local", fileName: "private-file", dirty: true, syncing: false, lastKnownMtime: null } } });
  try {
    await act(async () => { render(<App />, { wrapper: I18nProvider }); });
    act(() => mocks.receive.get("app-exit-state")?.({ payload: { sequence: 1, backendWork: true, liveSessions: true, snapshot: { request, phase: "review", reports: [], native: false }, restartFailure: null } }));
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
