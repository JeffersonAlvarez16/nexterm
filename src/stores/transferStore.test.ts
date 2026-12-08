import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { tauriInvoke } from "../lib/tauri";
import { useToastStore } from "./toastStore";
import { useTransferStore } from "./transferStore";

vi.mock("../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
const invoke = vi.mocked(tauriInvoke);

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
}
const store = useTransferStore.getState;
const id = "transfer";
const active = { id, status: "active", fileName: "file", bytesTransferred: 2, totalBytes: 5, direction: "download" } as const;

beforeEach(() => {
  invoke.mockReset();
  store().addTransfer(active);
});

afterEach(() => {
  store().removeTransfer(id);
  for (const toast of useToastStore.getState().toasts) {
    useToastStore.getState().dismissToast(toast.id);
  }
});

it("reports a cancellation failure without marking the transfer cancelled", async () => {
  invoke.mockRejectedValueOnce("Transfer not found");
  await store().cancelTransfer(id, "session");
  expect(store().transfers.get(id)).toEqual(active);
  expect(store().activeCount()).toBe(1);
  expect(store().overallProgress()).toBe(40);
  expect(useToastStore.getState().toasts).toMatchObject([
    { kind: "error", message: "Transfer not found" },
  ]);
});

it.each(["completed", "failed"] as const)("does not replace a %s transfer when cancellation settles late", async (status) => {
  const cancel = deferred<void>();
  invoke.mockReturnValueOnce(cancel.promise);
  const done = store().cancelTransfer(id, "session");
  if (status === "completed") store().completeTransfer(id);
  else store().failTransfer(id, "transfer failed");
  cancel.resolve();
  await done;
  expect(store().transfers.get(id)).toEqual(status === "completed"
    ? { ...active, status, bytesTransferred: 5 }
    : { ...active, status, error: "transfer failed" });
  expect(store().activeCount()).toBe(0);
  expect(useToastStore.getState().toasts).toEqual([]);
});

it("marks a successfully cancelled transfer cancelled when its notification arrives first", async () => {
  const cancel = deferred<void>();
  invoke.mockReturnValueOnce(cancel.promise);
  const done = store().cancelTransfer(id, "session");
  store().failTransfer(id, "Transfer cancelled");
  cancel.resolve();
  await done;

  expect(invoke).toHaveBeenCalledExactlyOnceWith("sftp_cancel_transfer", { transferId: id, sessionId: "session" });
  expect(store().transfers.get(id)).toEqual({ ...active, status: "cancelled" });
  expect(store().activeCount()).toBe(0);
  expect(store().overallProgress()).toBe(0);
  expect(useToastStore.getState().toasts).toEqual([]);
});

it("keeps the failure notification when cancellation is rejected", async () => {
  const cancel = deferred<void>();
  invoke.mockReturnValueOnce(cancel.promise);
  const done = store().cancelTransfer(id, "session");
  store().failTransfer(id, "Transfer cancelled");
  cancel.reject("Transfer not found");
  await done;

  expect(store().transfers.get(id)).toEqual({ ...active, status: "failed", error: "Transfer cancelled" });
  expect(store().activeCount()).toBe(0);
  expect(store().overallProgress()).toBe(0);
  expect(useToastStore.getState().toasts).toEqual([]);
});

it("marks an active transfer cancelled and ignores later transfer events", async () => {
  invoke.mockResolvedValueOnce(undefined);
  await store().cancelTransfer(id, "session");
  expect(invoke).toHaveBeenCalledWith("sftp_cancel_transfer", { transferId: id, sessionId: "session" });
  expect(store().transfers.get(id)).toEqual({ ...active, status: "cancelled" });
  store().updateProgress(id, 5, 5);
  store().failTransfer(id, "transfer cancelled by backend");
  store().completeTransfer(id);
  expect(store().transfers.get(id)).toEqual({ ...active, status: "cancelled" });
  expect(store().activeCount()).toBe(0);
  expect(useToastStore.getState().toasts).toEqual([]);
});
