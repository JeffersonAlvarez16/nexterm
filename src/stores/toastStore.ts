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
  retryConnection?: () => Promise<void>;
  dedupeKey?: string;
}

export interface ToastOptions {
  /** Overrides the kind-based auto-dismiss delay. */
  durationMs?: number;
  /** Do not expire automatically; the stack cap still applies. */
  persistent?: boolean;
  diagnostic?: string;
  retryConnection?: () => Promise<void>;
  /** Replace this notice in place by identity, then move it to newest. */
  dedupeKey?: string;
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
    const duplicate = opts?.dedupeKey === undefined ? undefined : get().toasts.find(
      (entry) => entry.kind === kind && entry.dedupeKey === opts.dedupeKey,
    );
    const id = duplicate?.id ?? `toast-${++nextToastId}`;
    if (duplicate) cancelTimer(id);
    const toast: Toast = {
      id, kind, message, createdAt: Date.now(),
      ...(opts?.persistent ? { persistent: true } : {}),
      ...(opts?.diagnostic ? { diagnostic: opts.diagnostic } : {}),
      ...(opts?.retryConnection ? { retryConnection: opts.retryConnection } : {}),
      ...(opts?.dedupeKey !== undefined ? { dedupeKey: opts.dedupeKey } : {}),
    };

    set((state) => {
      const next = [...state.toasts.filter((entry) => entry.id !== id), toast];
      for (const dropped of next.splice(0, Math.max(0, next.length - MAX_TOASTS))) {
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
