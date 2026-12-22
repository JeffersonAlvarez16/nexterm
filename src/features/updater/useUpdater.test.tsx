import { act, renderHook } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { check, type DownloadEvent } from "@tauri-apps/plugin-updater";
import { tauriInvoke } from "../../lib/tauri";
import { useUpdateStore } from "../../stores/updateStore";
import { useUpdater } from "./useUpdater";

vi.mock("@tauri-apps/plugin-updater", () => ({ check: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {} }));
vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));

it("only downloads into a guarded restart request and never installs from the webview", async () => {
  useUpdateStore.getState().reset();
  const install = vi.fn();
  const downloadAndInstall = vi.fn();
  vi.mocked(check).mockResolvedValue({ rid: 31, version: "2.0.0", install, downloadAndInstall } as unknown as NonNullable<Awaited<ReturnType<typeof check>>>);
  const invoke = vi.mocked(tauriInvoke);
  invoke.mockImplementation(async (command, args) => {
    expect(command).toBe("app_prepare_update");
    expect(args?.rid).toBe(31);
    const channel = args?.onProgress as { onmessage: (event: DownloadEvent) => void };
    channel.onmessage({ event: "Started", data: { contentLength: 20 } });
    channel.onmessage({ event: "Progress", data: { chunkLength: 20 } });
    channel.onmessage({ event: "Finished" });
    return { id: "restart-fixture", kind: "restart" };
  });
  const { result } = renderHook(useUpdater);
  await act(async () => result.current.checkForUpdate());
  await act(async () => result.current.downloadAndInstall());
  expect(invoke).toHaveBeenCalledOnce();
  expect(useUpdateStore.getState().progress?.percentage).toBe(100);
  expect(install).not.toHaveBeenCalled();
  expect(downloadAndInstall).not.toHaveBeenCalled();
});
