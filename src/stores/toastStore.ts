// stores/toastStore.ts — Ephemeral toast notifications (Zustand, NOT persisted)

import { create } from "zustand";

export type ToastKind = "info" | "success" | "error";

export interface Toast {
  id: string;
  kind: ToastKind;
  message: string;
  createdAt: number;
  persistent?: boolean;
  diagnostic?: string;
}

export interface ToastOptions {
  /** Overrides the kind-based auto-dismiss delay. */
  durationMs?: number;
  /** Keep the notification reachable until explicitly dismissed. */
  persistent?: boolean;
  diagnostic?: string;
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
    const toast: Toast = {
      id, kind, message, createdAt: Date.now(),
      ...(opts?.persistent ? { persistent: true } : {}),
      ...(opts?.diagnostic ? { diagnostic: opts.diagnostic } : {}),
    };

    set((state) => {
      const next = [...state.toasts, toast];
      const transient = next.filter((entry) => !entry.persistent);
      for (const dropped of transient.slice(0, Math.max(0, transient.length - MAX_TOASTS))) {
        next.splice(next.indexOf(dropped), 1);
        cancelTimer(dropped.id);
      }
      return { toasts: next };
    });

    if (toast.persistent) return id;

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
