import { act, renderHook } from "@testing-library/react";
import { useEffect } from "react";
import { expect, it, vi } from "vitest";
import type { FileEntry } from "../../lib/types";
import { tauriInvoke } from "../../lib/tauri";
import { useSftp } from "./useSftp";

vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
const invoke = vi.mocked(tauriInvoke);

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
