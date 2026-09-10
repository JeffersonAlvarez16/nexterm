// stores/toastStore.ts — Ephemeral toast notifications (Zustand, NOT persisted)

import { create } from "zustand";

export type ToastKind = "info" | "success" | "error";

export interface Toast {
  id: string;
  kind: ToastKind;
  message: string;
  createdAt: number;
}

export interface ToastOptions {
  /** Overrides the kind-based auto-dismiss delay. */
  durationMs?: number;
}

export const MAX_TOASTS = 5;
export const DEFAULT_TOAST_MS = 5000;
export const ERROR_TOAST_MS = 8000;

interface ToastStoreState {
  toasts: Toast[];
  showToast: (kind: ToastKind, message: string, opts?: ToastOptions) => string;
  dismissToast: (id: string) => void;
}

// Timers live outside store state: they are side-effect handles, not UI data,
// and must survive re-renders without triggering subscriber updates.
const timers = new Map<string, ReturnType<typeof setTimeout>>();

function cancelTimer(id: string): void {
  const handle = timers.get(id);
  if (handle !== undefined) {
    clearTimeout(handle);
    timers.delete(id);
  }
}

let nextToastId = 0;

export const useToastStore = create<ToastStoreState>()((set, get) => ({
  toasts: [],

  showToast: (kind, message, opts) => {
    const id = `toast-${++nextToastId}`;
    const toast: Toast = { id, kind, message, createdAt: Date.now() };

    set((state) => {
      const next = [...state.toasts, toast];
      while (next.length > MAX_TOASTS) {
        const dropped = next.shift();
        if (dropped) cancelTimer(dropped.id);
      }
      return { toasts: next };
    });

    const duration =
      opts?.durationMs ??
      (kind === "error" ? ERROR_TOAST_MS : DEFAULT_TOAST_MS);
    timers.set(
      id,
      setTimeout(() => {
        get().dismissToast(id);
      }, duration),
    );

    return id;
  },

  dismissToast: (id) => {
    cancelTimer(id);
    set((state) => {
      const next = state.toasts.filter((toast) => toast.id !== id);
      return next.length === state.toasts.length ? state : { toasts: next };
    });
  },
}));
