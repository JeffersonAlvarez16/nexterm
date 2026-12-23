import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { installNativeDialog } from "../../test/nativeDialog";
import { useRemoteEditStore } from "../../stores/remoteEditStore";
import { RemoteEditCoordinator } from "../sftp/RemoteEditCoordinator";
import { AppExitCoordinator } from "./AppExitCoordinator";
import { useAppExit } from "./exitModel";

const mocks = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn(), ino: 1 }));

vi.mock("../../lib/tauri", () => ({ tauriInvoke: mocks.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: mocks.listen }));
vi.mock("@tauri-apps/plugin-fs", () => ({
  stat: async () => ({ mtime: new Date(1000), size: 3, ino: mocks.ino, birthtime: null, dev: 1 }),
  readTextFile: vi.fn(),
}));

afterEach(() => {
  cleanup();
  mocks.ino = 1;
  useAppExit.setState({ snapshot: null });
  useRemoteEditStore.setState({ sessions: {}, promptSessionId: null });
  vi.useRealTimers();
  vi.resetAllMocks();
});

it.each([
  { locked: false, changed: true },
  { locked: true, changed: true },
  { locked: false, changed: false },
  { locked: true, changed: false },
])("asks only about an external save the poll has not seen: %o", async ({ locked, changed }) => {
  vi.useFakeTimers();
  installNativeDialog();
  mocks.listen.mockResolvedValue(() => {});
  let hash = "abc";
  mocks.invoke.mockImplementation(async command => command === "edit_temp_file_sha256" ? hash : null);
  useRemoteEditStore.getState().upsertSession({
    id: "edit", sessionId: crypto.randomUUID(), remotePath: "/report.txt",
    localPath: "/tmp/nexterm/report.txt", fileName: "report.txt",
    dirty: false, syncing: false, lastKnownMtime: null,
  });
  const tree = (hidePoller: boolean) => <I18nProvider>
    {!hidePoller && <RemoteEditCoordinator />}
    <AppExitCoordinator />
  </I18nProvider>;
  const app = render(tree(false));
  await act(async () => vi.advanceTimersByTimeAsync(1500));
  // The vault screen replaces the component that polls.
  if (locked) app.rerender(tree(true));
  if (changed) hash = "xyz";
  await act(async () => vi.advanceTimersByTimeAsync(locked ? 3000 : 100));

  await act(async () => {
    mocks.listen.mock.calls[0]![1]({ payload: {
      sequence: 1, unknownWork: false, writing: false, restartFailure: null,
      snapshot: { request: { id: crypto.randomUUID(), kind: "quit" }, phase: "review", native: false, reports: [] },
    } });
  });

  const approved = expect.objectContaining({ allow: true });
  if (changed) {
    expect(mocks.invoke).not.toHaveBeenCalledWith("app_answer_exit", approved);
    expect(screen.getByRole("button", { name: "Continue to quit" })).toBeVisible();
  } else {
    expect(mocks.invoke).toHaveBeenCalledWith("app_answer_exit", approved);
  }
});

it("asks when the editor replaces a file while another one is still being read", async () => {
  vi.useFakeTimers();
  installNativeDialog();
  mocks.listen.mockResolvedValue(() => {});
  let delay = 0;
  mocks.invoke.mockImplementation(async command => {
    if (command !== "edit_temp_file_sha256") return null;
    if (delay) await new Promise(resolve => setTimeout(resolve, delay));
    return "abc";
  });
  for (const id of ["a", "b"]) useRemoteEditStore.getState().upsertSession({
    id, sessionId: "s", remotePath: `/${id}`, localPath: `/tmp/nexterm/${id}`, fileName: id,
    dirty: false, syncing: false, lastKnownMtime: null,
  });
  const tree = (poller: boolean) => <I18nProvider>{poller && <RemoteEditCoordinator />}<AppExitCoordinator /></I18nProvider>;
  const app = render(tree(true));
  await act(async () => vi.advanceTimersByTimeAsync(1500));
  app.rerender(tree(false));
  delay = 300;
  await act(async () => {
    mocks.listen.mock.calls[0]![1]({ payload: {
      sequence: 1, unknownWork: false, writing: false, restartFailure: null,
      snapshot: { request: { id: crypto.randomUUID(), kind: "quit" }, phase: "review", native: false, reports: [] },
    } });
    await vi.advanceTimersByTimeAsync(150);
    mocks.ino = 2; // Saved by replacing the file; the hash in progress is the old one.
    await vi.advanceTimersByTimeAsync(400);
  });
  expect(mocks.invoke).not.toHaveBeenCalledWith("app_answer_exit", expect.objectContaining({ allow: true }));
  expect(screen.getByRole("button", { name: "Continue to quit" })).toBeVisible();
});
