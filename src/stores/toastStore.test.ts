// stores/toastStore.test.ts — Auto-dismiss, stack cap and timer cancellation.

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import {
  useToastStore,
  MAX_TOASTS,
  DEFAULT_TOAST_MS,
  ERROR_TOAST_MS,
} from "./toastStore";

beforeEach(() => {
  vi.useFakeTimers();
  useToastStore.setState({ toasts: [] });
});

afterEach(() => {
  vi.clearAllTimers();
  vi.useRealTimers();
});

describe("toastStore", () => {
  it("auto-dismisses an info toast after the default delay", () => {
    useToastStore.getState().showToast("info", "Restoring sessions");
    expect(useToastStore.getState().toasts).toHaveLength(1);

    vi.advanceTimersByTime(DEFAULT_TOAST_MS - 1);
    expect(useToastStore.getState().toasts).toHaveLength(1);

    vi.advanceTimersByTime(1);
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });

  it("keeps error toasts visible longer than the default delay", () => {
    useToastStore.getState().showToast("error", "Reconnect failed");

    vi.advanceTimersByTime(DEFAULT_TOAST_MS);
    expect(useToastStore.getState().toasts).toHaveLength(1);

    vi.advanceTimersByTime(ERROR_TOAST_MS - DEFAULT_TOAST_MS);
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });

  it("honors an explicit duration override", () => {
    useToastStore.getState().showToast("info", "quick", { durationMs: 100 });

    vi.advanceTimersByTime(100);
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });

  it("caps the stack at MAX_TOASTS and drops the oldest", () => {
    for (let i = 0; i < MAX_TOASTS + 2; i++) {
      useToastStore.getState().showToast("info", `toast ${i}`);
    }

    const { toasts } = useToastStore.getState();
    expect(toasts).toHaveLength(MAX_TOASTS);
    expect(toasts.map((toast) => toast.message)).toEqual([
      "toast 2",
      "toast 3",
      "toast 4",
      "toast 5",
      "toast 6",
    ]);
    // The dropped toasts' timers must not survive the eviction.
    expect(vi.getTimerCount()).toBe(MAX_TOASTS);
  });

  it("counts persistent notices toward the same cap and evicts the oldest regardless of kind", () => {
    for (let i = 0; i <= MAX_TOASTS; i++) {
      useToastStore.getState().showToast("error", `persistent ${i}`, { persistent: true });
    }
    useToastStore.getState().showToast("info", "newest");
    const { toasts } = useToastStore.getState();
    expect(toasts).toHaveLength(MAX_TOASTS);
    expect(toasts[0]?.message).toBe("persistent 2");
    expect(toasts[toasts.length - 1]?.message).toBe("newest");
  });

  it("cancels the pending timer when dismissed manually", () => {
    const id = useToastStore.getState().showToast("info", "manual");
    expect(vi.getTimerCount()).toBe(1);

    useToastStore.getState().dismissToast(id);
    expect(useToastStore.getState().toasts).toHaveLength(0);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("returns distinct ids and removes only the dismissed toast", () => {
    const first = useToastStore.getState().showToast("info", "first");
    const second = useToastStore.getState().showToast("success", "second");
    expect(first).not.toBe(second);

    useToastStore.getState().dismissToast(first);
    const { toasts } = useToastStore.getState();
    expect(toasts.map((toast) => toast.id)).toEqual([second]);
  });
});
