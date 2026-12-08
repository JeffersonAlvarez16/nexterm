// features/proxmox/useProxmox.ts — Proxmox LXC + QEMU VM management hook
//
// Lifecycle:
//   - On mount (and when sessionId changes): call proxmox_list_lxc AND proxmox_list_vms
//   - Populates proxmoxStore with containers, vms, and availability state
//   - Exposes refresh() for manual re-fetch (refreshes both LXC and VMs)
//   - Polls every 10 s while the panel is open
//
// Poll is stateless — no background Rust task. Each poll is a new
// one-shot call. Mirrors useDocker exactly.

import { useCallback, useLayoutEffect, useRef, useState } from "react";

import { tauriInvoke } from "../../lib/tauri";
import { useProxmoxStore } from "../../stores/proxmoxStore";
import type { LxcRow, VmRow } from "../../stores/proxmoxStore";

// ─── Response shapes ──────────────────────────────────────────────────────────

interface ListLxcResult {
  containers: LxcRow[];
  pctUnavailable: boolean;
}

interface ListVmsResult {
  vms: VmRow[];
  qmUnavailable: boolean;
}

// ─── Constants ────────────────────────────────────────────────────────────────

/** Slow poll interval (ms) while the panel is open. */
const POLL_INTERVAL_MS = 10_000;

// Give the backend commands time to report their own timeouts first.
const LIST_TIMEOUT_MS = 30_000;

// IPC cannot be aborted. Keep a single live poll per session until it
// settles or times out; a reply after the deadline is ignored.
const sessionRequests = new Map<string, Promise<void>>();

async function withListTimeout<T>(request: Promise<T>, label: string): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    return await Promise.race([
      request,
      new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject(`Proxmox ${label} list request timed out`), LIST_TIMEOUT_MS);
      }),
    ]);
  } finally {
    clearTimeout(timer);
  }
}

// ─── Hook ─────────────────────────────────────────────────────────────────────

/**
 * Load and optionally poll Proxmox LXC + VM data for a session.
 *
 * Call from ProxmoxPanel. The hook:
 *   - Fetches both proxmox_list_lxc and proxmox_list_vms on mount
 *   - Sets proxmoxStore containers, vms, availability, and vmAvailability
 *   - Polls every 10 s while mounted
 *   - Cleans up on unmount
 *
 * @param sessionId - Active session ID. Pass empty string to skip.
 */
export function useProxmox(sessionId: string) {
  const setLxc = useProxmoxStore((s) => s.setLxc);
  const setVms = useProxmoxStore((s) => s.setVms);
  const setAvailability = useProxmoxStore((s) => s.setAvailability);
  const setVmAvailability = useProxmoxStore((s) => s.setVmAvailability);
  const setLoading = useProxmoxStore((s) => s.setLoading);

  const [error, setError] = useState<string | null>(null);
  const refreshRef = useRef<{ sessionId: string; run: () => Promise<void> } | null>(null);

  const refresh = useCallback(() => {
    const current = refreshRef.current;
    if (current?.sessionId === sessionId) return current.run();
    return Promise.resolve();
  }, [sessionId]);

  useLayoutEffect(() => {
    setError(null);
    if (!sessionId) return;

    let active = true;
    let inFlight: Promise<void> | undefined;
    let queuedRefresh: Promise<void> | undefined;

    async function fetchData() {
      // Fetch LXC containers and QEMU VMs in parallel.
      const [lxcResult, vmResult] = await Promise.allSettled([
        withListTimeout(tauriInvoke<ListLxcResult>("proxmox_list_lxc", { sessionId }), "LXC"),
        withListTimeout(tauriInvoke<ListVmsResult>("proxmox_list_vms", { sessionId }), "VM"),
      ]);

      if (!active) return;
      const errors: string[] = [];

      // LXC result
      if (lxcResult.status === "fulfilled") {
        if (lxcResult.value.pctUnavailable) {
          setAvailability(sessionId, false);
          setLxc(sessionId, []);
        } else {
          setAvailability(sessionId, true);
          setLxc(sessionId, lxcResult.value.containers);
        }
      } else {
        errors.push(String(lxcResult.reason));
      }

      // VM result
      if (vmResult.status === "fulfilled") {
        if (vmResult.value.qmUnavailable) {
          setVmAvailability(sessionId, false);
          setVms(sessionId, []);
        } else {
          setVmAvailability(sessionId, true);
          setVms(sessionId, vmResult.value.vms);
        }
      } else {
        errors.push(String(vmResult.reason));
      }
      setError(errors.length > 0 ? errors.join("; ") : null);
    }

    function fetchWhenIdle(): Promise<void> {
      if (!active) return Promise.resolve();
      const pending = sessionRequests.get(sessionId);
      if (pending) return pending.then(fetchWhenIdle);

      const request = fetchData().finally(() => { sessionRequests.delete(sessionId); });
      sessionRequests.set(sessionId, request);
      return request;
    }

    function poll() {
      if (!active || inFlight) return inFlight;
      setLoading(sessionId, true);
      inFlight = fetchWhenIdle().finally(() => {
        inFlight = undefined;
        if (active) setLoading(sessionId, false);
      });
      return inFlight;
    }

    refreshRef.current = {
      sessionId,
      run: () => {
        if (!inFlight) return poll() ?? Promise.resolve();
        // A lifecycle action may request newer data than the active poll has.
        // Coalesce such refreshes into one follow-up instead of overlapping.
        queuedRefresh ??= inFlight.then(() => {
          queuedRefresh = undefined;
          return poll();
        });
        return queuedRefresh;
      },
    };

    void poll();
    const timer = setInterval(poll, POLL_INTERVAL_MS);

    return () => {
      active = false;
      refreshRef.current = null;
      clearInterval(timer);
      if (inFlight) setLoading(sessionId, false);
    };
  }, [sessionId, setLxc, setVms, setAvailability, setVmAvailability, setLoading]);

  return { refresh, error };
}
