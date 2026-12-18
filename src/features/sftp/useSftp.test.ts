import { act, renderHook } from "@testing-library/react";
import { useEffect } from "react";
import { expect, it, vi } from "vitest";
import type { FileEntry, TransferEvent } from "../../lib/types";
import { tauriInvoke } from "../../lib/tauri";
import { useTransferStore } from "../../stores/transferStore";
import { useSftp } from "./useSftp";
import type { CompactRemoteEntry } from "./listingEntries";
import { useSftpBootstrap } from "./useSftpPaneNavigation";

vi.mock("@tauri-apps/api/path", () => ({ homeDir: async () => "/local-home" }));

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn<typeof tauriInvoke>() }));
vi.mock("../../lib/tauri", () => ({
  tauriInvoke: async (...args: Parameters<typeof tauriInvoke>) => {
    const response = await invoke(...args);
    if (args[0] === "sftp_list_dir" && Array.isArray(response)) {
      const channel = args[1]?.onEntries as { onmessage: (message: object) => void };
      channel.onmessage({ type: "batch", entries: response });
    }
    return response;
  },
}));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {} }));

it("normalizes the remote navigation path and history, including root", async () => {
  invoke.mockReset().mockResolvedValue([]);
  const { result } = renderHook(() => useSftp("session"));
  await act(() => result.current.listRemoteDir("/home/fitbank//BUZZSRI/"));
  await act(() => result.current.listRemoteDir("///"));
  const listings = invoke.mock.calls.filter(([name]) => name === "sftp_list_dir");
  expect(listings.map(([, args]) => args?.path)).toEqual(["/home/fitbank/BUZZSRI", "/"]);
  expect(result.current.remotePane).toMatchObject({
    path: "/", history: ["/home/fitbank/BUZZSRI", "/"], loading: false, error: null,
  });
});

it("cancels a superseded remote listing even if its registration arrives late", async () => {
  const older = deferred<FileEntry[]>();
  const newest = deferred<FileEntry[]>();
  invoke.mockReset().mockImplementation(async (command, args) => {
    if (command === "sftp_list_dir") return args?.path === "/heavy" ? older.promise : newest.promise;
  });
  const { result } = renderHook(() => useSftp("session"));
  act(() => result.current.navigateRemote("/heavy"));
  const first = invoke.mock.calls[0]?.[1];
  expect(result.current.remotePane.loading).toBe(true);

  act(() => result.current.navigateRemote("/light"));
  const second = invoke.mock.calls[1]?.[1];
  expect(result.current.remotePane.loading).toBe(true);
  expect(invoke.mock.calls.map(([name]) => name)).toEqual(["sftp_list_dir", "sftp_list_dir"]);

  expect(first?.requestId).toEqual(expect.any(String));
  expect(second?.requestId).not.toBe(first?.requestId);
  act(() => (first?.onEntries as { onmessage: (value: { type: "ready" }) => void }).onmessage({ type: "ready" }));
  expect(invoke).toHaveBeenLastCalledWith("sftp_cancel_list_dir", {
    sessionId: "session", requestId: first?.requestId,
  });

  const stream = first?.onEntries as { onmessage: (message: object) => void };
  invoke.mockClear();
  act(() => stream.onmessage({ type: "batch", entries: [["old", 1, null, 0]], checkpoint: 4 }));
  expect(invoke).not.toHaveBeenCalled();
  expect(result.current.remotePreview).toMatchObject({ path: "/light", count: 0, entries: [] });
  await act(async () => newest.resolve([]));
  await act(async () => older.reject("stale error"));
  expect(result.current.remotePane).toEqual({
    path: "/light", entries: [], history: ["/light"], historyIndex: 0, loading: false, error: null,
  });
});

it("bootstraps each pane once and does not relist when either path changes", async () => {
  invoke.mockReset().mockImplementation(async (command) => command === "sftp_open" ? "/remote-home" : []);
  const { result } = renderHook(() => {
    const sftp = useSftp("session");
    useSftpBootstrap(sftp, undefined);
    return sftp;
  });
  await act(async () => {});
  expect(result.current.remotePane.path).toBe("/remote-home");
  expect(result.current.localPane.path).toBe("/local-home");
  await act(() => result.current.listRemoteDir("/next"));
  const listings = invoke.mock.calls.filter(([name]) => name.endsWith("list_dir") || name === "list_local_dir");
  expect(listings.map(([name, args]) => [name, args?.path])).toEqual([
    ["sftp_list_dir", "/remote-home"], ["list_local_dir", "/local-home"],
    ["sftp_list_dir", "/next"],
  ]);
});

it("previews a 75k-entry stream without committing or copying the whole listing on every batch", async () => {
  const done = deferred<void>();
  invoke.mockReset().mockImplementation(async (command) => command === "sftp_list_dir" ? done.promise : undefined);
  const { result } = renderHook(() => useSftp("session"));
  act(() => result.current.navigateRemote("/heavy"));
  type Row = [string, number, number | null, number];
  type Stream = { onmessage: (value: { type: "batch"; entries: Row[]; checkpoint?: number }) => void };
  const stream = invoke.mock.calls[0]?.[1]?.onEntries as Stream;
  expect(stream).toBeDefined();
  const batch = (start: number, count: number) => Array.from({ length: count }, (_, i): Row =>
    [`FACTURA${start + i}.txt`, 1, null, 0],
  );
  const first = batch(0, 128);
  act(() => stream.onmessage({ type: "batch", entries: first }));
  expect(result.current.remotePreview).toMatchObject({ path: "/heavy", count: 128 });
  const preview = result.current.remotePreview?.entries;
  expect(preview).toHaveLength(128);
  expect(result.current.remotePane).toMatchObject({ path: "", entries: [], loading: true });

  const total = 75_123;
  act(() => {
    for (let start = 128; start < total; start += 1_024) {
      stream.onmessage({ type: "batch", entries: batch(start, Math.min(total - start, 1_024)) });
    }
    stream.onmessage({ type: "batch", entries: [], checkpoint: 1 });
  });
  expect(result.current.remotePreview?.entries).toBe(preview);
  expect(result.current.remotePreview?.count).toBe(total);
  expect(invoke).toHaveBeenLastCalledWith("sftp_list_dir_ack", {
    sessionId: "session", requestId: expect.any(String), checkpoint: 1,
  });
  await act(async () => done.resolve());
  expect(result.current.remotePane.entries).toHaveLength(total);
  expect(result.current.remotePane.entries[0]).toBe(first[0]);
  expect(result.current.remotePane.entries[total - 1]).toEqual([`FACTURA${total - 1}.txt`, 1, null, 0]);
  expect(result.current.remotePane).toMatchObject({ path: "/heavy", loading: false, error: null });
  expect(result.current.remotePreview).toBeNull();
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
}

it("ignores initialization and directory responses from the previous session", async () => {
  const oldHome = deferred<string>();
  const oldRemote = deferred<FileEntry[]>();
  const oldLocal = deferred<FileEntry[]>();
  invoke.mockReset()
    .mockReturnValueOnce(oldHome.promise)
    .mockReturnValueOnce(oldRemote.promise)
    .mockReturnValueOnce(oldLocal.promise)
    .mockResolvedValueOnce("/new-home");
  const { result, rerender } = renderHook(({ id }) => useSftp(id), {
    initialProps: { id: "old" },
  });
  act(() => {
    void result.current.initSftp();
    result.current.navigateRemote("/old-remote");
    result.current.navigateLocal("/old-local");
  });
  rerender({ id: "new" });
  await act(() => result.current.initSftp());
  await act(async () => {
    oldHome.resolve("/old-home");
    oldRemote.resolve([]);
    oldLocal.reject("old local error");
  });
  expect(result.current.remoteHome).toBe("/new-home");
  expect(result.current.sftpInitialized).toBe(true);
  expect(result.current.initError).toBeNull();
  for (const pane of [result.current.remotePane, result.current.localPane]) {
    expect(pane).toEqual({
      path: "", entries: [], loading: false, error: null, history: [], historyIndex: -1,
    });
  }
});

it("does not expose the previous session's initialized pane to consumers of the new session", async () => {
  invoke.mockReset().mockResolvedValueOnce("/old-home").mockResolvedValue([]);
  const visible = vi.fn();
  const { result, rerender } = renderHook(({ id }) => {
    const sftp = useSftp(id);
    useEffect(() => {
      visible(id, sftp.sftpInitialized, sftp.remotePane.path);
    }, [id, sftp.sftpInitialized, sftp.remotePane.path]);
    return sftp;
  }, { initialProps: { id: "old" } });
  await act(() => result.current.initSftp());
  await act(async () => result.current.navigateRemote("/old-path"));
  visible.mockClear();

  rerender({ id: "new" });
  expect(visible).toHaveBeenCalledWith("new", false, "");
  expect(visible).not.toHaveBeenCalledWith("new", true, "/old-path");
});

it("does not navigate back to a stale path when a directory mutation finishes", async () => {
  const mutation = deferred<void>();
  invoke.mockReset().mockResolvedValue([]);
  const { result } = renderHook(() => useSftp("session"));
  await act(async () => result.current.navigateRemote("/before"));
  invoke.mockReturnValueOnce(mutation.promise);
  act(() => { void result.current.mkdirRemote("/before/folder"); });
  await act(async () => result.current.navigateRemote("/after"));
  await act(async () => mutation.resolve(undefined));

  expect(result.current.remotePane).toMatchObject({
    path: "/after", history: ["/before", "/after"], historyIndex: 1, error: null,
  });
});

it("refreshes after both same-directory mutations and ignores the older refresh", async () => {
  const finishB = deferred<void>();
  const olderListing = deferred<CompactRemoteEntry[]>();
  const entries: CompactRemoteEntry[] = [];
  const addFolder = (path: string) => entries.push([path.split("/").pop()!, 0, null, 0, 1]);
  let listings = 0;
  invoke.mockReset().mockImplementation(async (command, args) => {
    if (command === "sftp_list_dir") {
      return ++listings === 2 ? olderListing.promise : [...entries];
    }
    const path = String(args?.path);
    if (path === "/parent/b") await finishB.promise;
    addFolder(path);
  });
  const { result } = renderHook(() => useSftp("session"));
  await act(() => result.current.listRemoteDir("/parent"));
  act(() => { void result.current.mkdirRemote("/parent/b"); });
  await act(() => result.current.mkdirRemote("/parent/a"));
  expect(result.current.remotePane.loading).toBe(true);
  const olderEntries = [...entries];

  await act(async () => finishB.resolve(undefined));
  expect(result.current.remotePane).toEqual({
    path: "/parent", entries, loading: false, error: null,
    history: ["/parent"], historyIndex: 0,
  });
  expect(result.current.remotePane.entries.map(([name]) => name)).toEqual(["a", "b"]);
  expect(invoke.mock.calls.filter(([command]) => command === "sftp_list_dir")).toEqual(
    Array.from({ length: 3 }, () => ["sftp_list_dir", expect.objectContaining({ sessionId: "session", path: "/parent" })]),
  );

  await act(async () => olderListing.resolve(olderEntries));
  expect(result.current.remotePane.entries.map(([name]) => name)).toEqual(["a", "b"]);
});

it.each([
  ["deleteRemote", "sftp_delete", "remote", "/remote/source", false],
  ["renameRemote", "sftp_rename", "remote", "/remote/source", "/remote/destination"],
  ["uploadFile", "sftp_upload", "remote", "/local/source", "/remote/destination"],
  ["uploadFolder", "sftp_upload_folder", "remote", "/local/source", "/remote/destination"],
  ["downloadFile", "sftp_download", "local", "/remote/source", "/local/destination"],
  ["downloadFolder", "sftp_download_folder", "local", "/remote/source", "/local/destination"],
] as const)("%s still refreshes only its destination pane without changing history", async (...row) => {
  const [operation, command, pane, source, target] = row;
  const list = pane === "local" ? "list_local_dir" : "sftp_list_dir";
  const path = `/${pane}`;
  const listArgs = pane === "local" ? { path } : { path, sessionId: "session" };
  invoke.mockReset().mockResolvedValue([]);
  const { result } = renderHook(() => useSftp("session"));
  await act(() => pane === "local" ? result.current.listLocalDir(path) : result.current.listRemoteDir(path));
  invoke.mockClear();

  await act(async () => {
    if (operation === "deleteRemote") {
      await result.current.deleteRemote(source, target);
    } else {
      await result.current[operation](source, target);
    }
    const [, args] = invoke.mock.calls[0]!;
    const channel = args?.onProgress as { onmessage: (event: TransferEvent) => void } | undefined;
    channel?.onmessage({ event: "completed", data: { transferId: "test-transfer" } });
  });

  expect(invoke.mock.calls.map(([name]) => name)).toEqual([command, list]);
  expect(invoke).toHaveBeenLastCalledWith(list, expect.objectContaining(listArgs));
  expect(result.current[`${pane}Pane`]).toEqual({
    path, entries: [], loading: false, error: null, history: [path], historyIndex: 0,
  });
});

it("updates transfer progress without re-rendering the SFTP panes", async () => {
  invoke.mockReset().mockResolvedValue(undefined);
  const render = vi.fn();
  const { result } = renderHook(() => {
    render();
    return useSftp("session");
  });
  await act(() => result.current.downloadFile("/remote/file", "/local/file"));
  const [, args] = invoke.mock.calls[0]!;
  const channel = args?.onProgress as { onmessage: (event: TransferEvent) => void };
  const transferId = "transfer-with-progress";
  act(() => channel.onmessage({ event: "started", data: {
    transferId, fileName: "file", direction: "download", totalBytes: 100,
  } }));
  render.mockClear();
  try {
    act(() => channel.onmessage({ event: "progress", data: { transferId, bytesTransferred: 20, totalBytes: 100 } }));
    expect(useTransferStore.getState().transfers.get(transferId)?.bytesTransferred).toBe(20);
    expect(render).not.toHaveBeenCalled();
  } finally {
    act(() => useTransferStore.getState().removeTransfer(transferId));
  }
});

it.each(["remote", "local"] as const)("keeps the newest %s directory when responses finish out of order", async (pane) => {
  const older = deferred<FileEntry[]>();
  const newest = deferred<FileEntry[]>();
  invoke.mockReset().mockReturnValueOnce(older.promise).mockReturnValueOnce(newest.promise);
  const { result } = renderHook(() => useSftp("session"));
  const navigate = pane === "remote" ? result.current.navigateRemote : result.current.navigateLocal;
  act(() => {
    navigate("/older");
    navigate("/newest");
  });
  await act(async () => newest.resolve([]));
  await act(async () => older.resolve([]));
  expect(result.current[`${pane}Pane`]).toEqual({
    path: "/newest", entries: [], loading: false, error: null,
    history: ["/newest"], historyIndex: 0,
  });
});

it.each(["Remote", "Local"] as const)("commits %s history only when back or forward succeeds", async (side) => {
  invoke.mockReset().mockResolvedValue([]);
  const { result } = renderHook(() => useSftp("session"));
  const pane = side === "Remote" ? "remotePane" : "localPane";
  for (const path of ["/first", "/second"]) {
    await act(async () => result.current[`navigate${side}`](path));
  }
  const back = deferred<FileEntry[]>();
  invoke.mockReturnValueOnce(back.promise);
  act(() => result.current[`go${side}Back`]());
  expect(result.current[pane]).toMatchObject({ path: "/second", historyIndex: 1, loading: true });
  await act(async () => back.reject("back failed"));
  expect(result.current[pane]).toMatchObject({
    path: "/second", history: ["/first", "/second"], historyIndex: 1, loading: false, error: "back failed",
  });

  await act(async () => result.current[`go${side}Back`]());
  invoke.mockRejectedValueOnce("forward failed");
  await act(async () => result.current[`go${side}Forward`]());
  expect(result.current[pane]).toMatchObject({
    path: "/first", history: ["/first", "/second"], historyIndex: 0, loading: false, error: "forward failed",
  });

  await act(async () => result.current[`go${side}Forward`]());
  await act(async () => result.current[`refresh${side}`]());
  expect(result.current[pane]).toEqual({
    path: "/second", entries: [], loading: false, error: null,
    history: ["/first", "/second"], historyIndex: 1,
  });
});
