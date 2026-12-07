import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { readTextFile, stat } from "@tauri-apps/plugin-fs";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import { useRemoteEditStore } from "../../stores/remoteEditStore";
import { RemoteEditCoordinator } from "./RemoteEditCoordinator";

vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {} }));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ onCloseRequested: async () => vi.fn() }),
}));
vi.mock("@tauri-apps/plugin-fs", () => ({ readTextFile: vi.fn(), stat: vi.fn() }));

const invoke = vi.mocked(tauriInvoke);
const file = {
  id: "edit",
  sessionId: "session",
  remotePath: "/server/report.txt",
  localPath: "/tmp/report.txt",
  fileName: "report.txt",
  dirty: false,
  syncing: false,
  lastKnownMtime: null,
};

function metadata(mtime: number, size = 42, ino = 1) {
  vi.mocked(stat).mockResolvedValue({
    mtime: new Date(mtime), size, ino, birthtime: null, dev: 1,
  } as Awaited<ReturnType<typeof stat>>);
}

function setup(dirty = false) {
  const store = useRemoteEditStore.getState();
  store.upsertSession({ ...file, dirty });
  if (dirty) store.setPromptSessionId(file.id);
  render(<I18nProvider><RemoteEditCoordinator /></I18nProvider>);
}

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
});

beforeEach(() => {
  vi.useFakeTimers();
  vi.resetAllMocks();
  metadata(1000);
  localStorage.setItem("locale", "en");
});

afterEach(() => {
  cleanup();
  useRemoteEditStore.getState().removeSession(file.id);
  vi.useRealTimers();
});

it.each([
  ["older modification time", 999, 42, 1],
  ["equal modification time with different size", 1000, 43, 1],
  ["equal modification time and size after replacement", 1000, 42, 2],
] as const)("detects an external edit with %s", async (_, mtime, size, ino) => {
  setup();
  await act(async () => vi.advanceTimersByTimeAsync(1500));
  expect(screen.queryByRole("button", { name: "Upload changes" })).toBeNull();
  metadata(mtime, size, ino);
  await act(async () => vi.advanceTimersByTimeAsync(1500));
  expect(screen.getByRole("button", { name: "Upload changes" })).toBeEnabled();
});

it("keeps changes made during upload available for a second sync", async () => {
  setup(true);
  let completeUpload!: () => void;
  invoke.mockImplementationOnce(() => new Promise<void>((resolve) => { completeUpload = resolve; }));
  invoke.mockResolvedValueOnce(undefined);

  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Upload changes" })));
  expect(screen.getByRole("button", { name: "Uploading report.txt..." })).toBeDisabled();
  expect(invoke).toHaveBeenCalledWith("sftp_upload", expect.objectContaining({
    localPath: file.localPath,
    remotePath: file.remotePath,
  }));
  metadata(1000, 43);
  await act(async () => completeUpload());

  const retry = screen.getByRole("button", { name: "Upload changes" });
  expect(retry).toBeEnabled();
  await act(async () => fireEvent.click(retry));
  expect(invoke.mock.calls.map(([command]) => command)).toEqual(["sftp_upload", "sftp_upload"]);
  expect(screen.queryByRole("button", { name: "Upload changes" })).toBeNull();
});

it("discards the current edit but detects the next external save", async () => {
  setup(true);
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Discard" })));
  await act(async () => vi.advanceTimersByTimeAsync(1500));
  expect(screen.queryByRole("button", { name: "Upload changes" })).toBeNull();
  expect(invoke).not.toHaveBeenCalled();

  metadata(1001);
  await act(async () => vi.advanceTimersByTimeAsync(1500));
  expect(screen.getByRole("button", { name: "Upload changes" })).toBeEnabled();
});

it("shows an upload error without discarding pending changes", async () => {
  setup(true);
  invoke.mockRejectedValueOnce(new Error("upload disconnected"));
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Upload changes" })));
  expect(screen.getByText("upload disconnected")).toBeVisible();
  expect(screen.getByRole("button", { name: "Upload changes" })).toBeEnabled();
});

it("reads the remote path over IPC and renders the real diff", async () => {
  setup(true);
  vi.mocked(readTextFile).mockResolvedValue("edited");
  invoke.mockResolvedValue({ content: "original" });
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Review Diff" })));

  expect(readTextFile).toHaveBeenCalledExactlyOnceWith(file.localPath);
  expect(invoke).toHaveBeenCalledExactlyOnceWith("sftp_read_file", {
    sessionId: file.sessionId,
    remotePath: file.remotePath,
    maxLines: null,
  });
  expect(screen.getByText("original")).toBeVisible();
  expect(screen.getByText("edited")).toBeVisible();
});

it.each(["local", "remote"])("shows %s read failures instead of a diff against empty text", async (side) => {
  setup(true);
  vi.mocked(readTextFile).mockResolvedValue("edited");
  invoke.mockResolvedValue({ content: "original" });
  if (side === "local") vi.mocked(readTextFile).mockRejectedValueOnce(new Error("file unavailable"));
  else invoke.mockRejectedValueOnce(new Error("file unavailable"));

  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Review Diff" })));
  expect(screen.getByText("file unavailable")).toBeVisible();
  expect(screen.queryByTestId("diff-modal")).toBeNull();
  expect(screen.getByRole("button", { name: "Upload changes" })).toBeEnabled();
});
