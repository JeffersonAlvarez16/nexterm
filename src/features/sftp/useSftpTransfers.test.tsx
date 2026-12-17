import { act, renderHook, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Toaster } from "../../components/ui/Toaster";
import { I18nProvider } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import type { FileEntry } from "../../lib/types";
import { useToastStore } from "../../stores/toastStore";
import { useSftp } from "./useSftp";
import { useSftpConflicts } from "./useSftpConflicts";
import { useSftpTransfers } from "./useSftpTransfers";

vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {} }));
const invoke = vi.mocked(tauriInvoke);

const entry = (pane: "local" | "remote", name: string, fileType: FileEntry["fileType"] = "file"): FileEntry => ({
  path: `/${pane}/${name}`,
  name,
  fileType,
  size: 42,
  modified: 0,
  permissions: 0,
  permissionsStr: "",
  accessed: null,
  owner: null,
  group: null,
});

function wrapper({ children }: { children: ReactNode }) {
  return <I18nProvider>{children}<Toaster /></I18nProvider>;
}

async function setup(local: FileEntry[] = [], remote: FileEntry[] = []) {
  const { result } = renderHook(() => {
    const sftp = useSftp("session");
    const conflicts = useSftpConflicts("session");
    return {
      sftp,
      conflicts,
      transfers: useSftpTransfers({
        sftp,
        sessionId: "session",
        conflicts,
        localSelected: new Set(local.map(({ path }) => path)),
        remoteSelected: new Set(remote.map(({ path }) => path)),
      }),
    };
  }, { wrapper });
  invoke.mockResolvedValueOnce(local).mockImplementationOnce(async (_command, args) => {
    const channel = args?.onEntries as { onmessage: (message: object) => void };
    channel.onmessage({ type: "batch", entries: remote });
  });
  await act(async () => {
    await result.current.sftp.listLocalDir("/local");
    await result.current.sftp.listRemoteDir("/remote");
  });
  invoke.mockClear();
  return result;
}

beforeEach(() => {
  localStorage.setItem("locale", "en");
  const { toasts, dismissToast } = useToastStore.getState();
  for (const toast of toasts) dismissToast(toast.id);
  invoke.mockReset();
  invoke.mockResolvedValue(null);
});

describe("SFTP transfers", () => {
  it.each([
    ["uploadEntry", "local", "file", "sftp_remote_exists", "sftp_upload", "upload"],
    ["uploadEntry", "local", "directory", "sftp_remote_exists", "sftp_upload_folder", "upload"],
    ["downloadEntry", "remote", "file", "local_stat", "sftp_download", "download"],
    ["downloadEntry", "remote", "directory", "sftp_check_conflicts", "sftp_download_folder", "download"],
  ] as const)("aborts %s (%s %s) and shows a failed conflict check", async (action, pane, type, check, transfer, direction) => {
    const result = await setup();
    invoke.mockImplementation(async (command) => {
      if (command === check) throw new Error("verification denied");
      return null;
    });
    await act(async () => result.current.transfers[action](entry(pane, "report", type)));

    const commands = invoke.mock.calls.map(([command]) => command);
    expect(commands).toContain(check);
    expect(commands).not.toContain(transfer);
    expect(screen.getByRole("status").textContent).toContain(`Failed to ${direction} report: verification denied`);
  });

  it.each([
    ["uploadEntry", "local", "sftp_upload"],
    ["downloadEntry", "remote", "sftp_download"],
  ] as const)("preserves %s when the destination is verified free", async (action, pane, transfer) => {
    const result = await setup();
    await act(async () => result.current.transfers[action](entry(pane, "report")));
    expect(invoke).toHaveBeenCalledWith(transfer, expect.objectContaining({
      localPath: "/local/report",
      remotePath: "/remote/report",
    }));
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("joins uploads at remote root with a single slash", async () => {
    const result = await setup();
    await act(() => result.current.sftp.listRemoteDir("///"));
    await act(async () => result.current.transfers.uploadEntry(entry("local", "invoice.txt")));
    expect(invoke).toHaveBeenCalledWith("sftp_remote_exists", expect.objectContaining({ path: "/invoice.txt" }));
    expect(invoke).toHaveBeenCalledWith("sftp_upload", expect.objectContaining({ remotePath: "/invoice.txt" }));
  });

  it("passes the same prepared plan from a folder's conflict check to the transfer", async () => {
    const result = await setup();
    const folder = entry("remote", "report", "directory");
    invoke.mockResolvedValueOnce([{
      remotePath: "/remote/report/file", localPath: "/local/report/file",
      incomingSize: 42, existingSize: 12, existingModified: 0,
    }]);
    await act(async () => result.current.transfers.downloadEntry(folder));
    const planId = invoke.mock.calls[0]?.[1]?.planId;
    expect(invoke.mock.calls).toEqual([["sftp_check_conflicts", {
      sessionId: "session", remotePath: "/remote/report", localPath: "/local/report",
      planId: expect.any(String),
    }]]);
    await act(async () => result.current.conflicts.resolveDialog("skip_all"));
    expect(invoke).toHaveBeenLastCalledWith("sftp_download_folder", {
      sessionId: "session", remotePath: "/remote/report", localPath: "/local/report",
      conflictPolicy: "skip", planId, onProgress: expect.any(Object),
    });
  });

  it("keeps Overwrite All inside its own batch when downloads overlap", async () => {
    const selected = [entry("remote", "selected-1"), entry("remote", "selected-2")];
    const dropped = [entry("remote", "dropped-1"), entry("remote", "dropped-2")];
    const result = await setup([], selected);
    invoke.mockImplementation(async (command) => command === "local_stat" ? { size: 1, modified: 0 } : null);

    await act(async () => {
      result.current.transfers.downloadSelected();
      result.current.transfers.handleLocalDrop(dropped);
    });
    expect(result.current.conflicts.conflictDialog?.fileName).toBe("selected-1");
    await act(async () => result.current.conflicts.resolveDialog("overwrite_all"));
    expect(result.current.conflicts.conflictDialog?.fileName).toBe("dropped-1");
    await act(async () => result.current.conflicts.resolveDialog("skip"));
    expect(result.current.conflicts.conflictDialog?.fileName).toBe("dropped-2");
    await act(async () => result.current.conflicts.resolveDialog("skip"));

    const paths = invoke.mock.calls.filter(([cmd]) => cmd === "sftp_download").map(([, args]) => args?.remotePath);
    expect(paths).toEqual(["/remote/selected-1", "/remote/selected-2"]);
    expect(result.current.conflicts.conflictDialog).toBeNull();
  });

  it.each([
    ["uploadSelected", "local", "sftp_upload", "upload"],
    ["downloadSelected", "remote", "sftp_download", "download"],
    ["handleRemoteDrop", "local", "sftp_upload", "upload"],
    ["handleLocalDrop", "remote", "sftp_download", "download"],
  ] as const)("surfaces every failed file and keeps transferring via %s", async (action, pane, transfer, direction) => {
    const failures = Array.from({ length: 6 }, (_, i) => entry(pane, `failed-${i}`));
    const entries = [...failures, entry(pane, "success")];
    const result = await setup(pane === "local" ? entries : [], pane === "remote" ? entries : []);
    invoke.mockImplementation(async (command, args) => {
      if (command === transfer && String(args?.localPath).includes("failed")) {
        throw new Error("server refused transfer");
      }
      return null;
    });

    await act(async () => result.current.transfers[action](entries));

    expect(invoke).toHaveBeenCalledWith(transfer, expect.objectContaining({
      localPath: "/local/success",
      remotePath: "/remote/success",
    }));
    const notices = screen.queryAllByRole("status").map((node) => node.textContent).join(" ");
    for (const file of failures) {
      expect(notices).toContain(`Failed to ${direction} ${file.name}: server refused transfer`);
    }
    expect(notices).not.toContain("success");
  });
});
