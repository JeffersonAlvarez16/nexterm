import { act, renderHook } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { tauriInvoke } from "../../lib/tauri";
import type { SearchResult } from "../../lib/types";
import { useSftp } from "./useSftp";
import { useSftpSearch } from "./useSftpSearch";

vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {} }));
const invoke = vi.mocked(tauriInvoke);

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
}
const match: SearchResult = {
  path: "/base/first.txt", fileName: "first.txt", fileType: "file", size: 1, relativePath: "first.txt",
};

function setup() {
  const pending = deferred<SearchResult[]>();
  invoke.mockReset().mockReturnValueOnce(pending.promise).mockResolvedValue([]);
  const hook = renderHook(({ session, workspaceKey }) => {
    const sftp = useSftp(session, { initialRemotePane: { path: "/base", history: [], historyIndex: -1 } });
    const search = useSftpSearch({
      sftp, workspaceKey, initialSearchMode: "search", initialSearchQuery: " first ",
    });
    return { sftp, search };
  }, { initialProps: { session: "session", workspaceKey: "workspace" } });
  act(() => { void hook.result.current.search.handleSearchSubmit(); });
  expect(invoke).toHaveBeenCalledWith("sftp_search", expect.objectContaining({
    sessionId: "session", basePath: "/base", query: "first",
  }));
  return { ...hook, pending };
}

it.each(["query", "mode", "clear", "directory", "workspace", "session"] as const)(
  "discards a running search when the %s changes",
  async (change) => {
    const { result, rerender, pending } = setup();
    const listing = deferred<void>();
    if (change === "directory") invoke.mockReturnValueOnce(listing.promise);
    await act(async () => {
      switch (change) {
        case "query": result.current.search.handleSearchQueryChange("second"); break;
        case "mode": result.current.search.handleSearchModeChange("filter"); break;
        case "clear": result.current.search.handleSearchClear(); break;
        case "directory": result.current.sftp.navigateRemote("/elsewhere"); break;
        case "workspace": rerender({ session: "session", workspaceKey: "other" }); break;
        case "session": rerender({ session: "reconnected", workspaceKey: "workspace" }); break;
      }
    });
    expect(result.current.search.searchLoading).toBe(false);
    await act(async () => {
      pending.resolve([match]);
      listing.resolve();
    });
    expect(result.current.search.searchResults).toEqual([]);
    expect(result.current.search.searchLoading).toBe(false);
  },
);

it("keeps a newer search pending until its own results arrive", async () => {
  const { result, pending } = setup();
  const second = deferred<SearchResult[]>();
  invoke.mockReturnValueOnce(second.promise);
  act(() => result.current.search.handleSearchQueryChange(" second "));
  act(() => { void result.current.search.handleSearchSubmit(); });
  await act(async () => pending.resolve([match]));
  expect(result.current.search.searchLoading).toBe(true);
  expect(result.current.search.searchResults).toEqual([]);

  const nextMatch = { ...match, fileName: "second.txt" };
  await act(async () => second.resolve([nextMatch]));
  expect(result.current.search.searchResults).toEqual([nextMatch]);
  expect(result.current.search.searchLoading).toBe(false);
});
