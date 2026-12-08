// features/docker/useDocker.ts — Docker container management hook
//
// Lifecycle:
//   - On mount (and when sessionId changes): call docker_list_containers
//   - Populates dockerStore with containers and availability state
//   - Exposes refresh() for manual re-fetch
//   - Optional 10s poll while the panel is open
//
// Poll is stateless — no background Rust task. Each poll is a new
// docker_list_containers one-shot call.

import { useCallback, useLayoutEffect, useRef, useState } from "react";

import { tauriInvoke } from "../../lib/tauri";
import { useDockerStore } from "../../stores/dockerStore";
import type { ContainerRow } from "../../stores/dockerStore";

// ─── Response shape from docker_list_containers ───────────────────────────────

interface ListContainersResult {
  containers: ContainerRow[];
  dockerUnavailable: boolean;
}

// ─── Constants ────────────────────────────────────────────────────────────────

/** Slow poll interval (ms) while the panel is open. */
const POLL_INTERVAL_MS = 10_000;

// Give the backend command time to report its own timeout first.
const LIST_TIMEOUT_MS = 30_000;

// IPC cannot be aborted. Keep a single live poll per session until it
// settles or times out; a reply after the deadline is ignored.
const sessionRequests = new Map<string, Promise<void>>();

// ─── Hook ─────────────────────────────────────────────────────────────────────

/**
 * Load and optionally poll Docker container data for a session.
 *
 * Call from DockerPanel. The hook:
 *   - Fetches on mount
 *   - Sets dockerStore containers + availability
 *   - Polls every 10 s while mounted
 *   - Cleans up on unmount
 *
 * @param sessionId - Active session ID. Pass empty string to skip.
 */
export function useDocker(sessionId: string) {
  const setContainers = useDockerStore((s) => s.setContainers);
  const setAvailability = useDockerStore((s) => s.setAvailability);
  const setLoading = useDockerStore((s) => s.setLoading);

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
      let timer: ReturnType<typeof setTimeout> | undefined;
      try {
        const result = await Promise.race([
          tauriInvoke<ListContainersResult>("docker_list_containers", { sessionId }),
          new Promise<never>((_, reject) => {
            timer = setTimeout(() => reject("Docker container list request timed out"), LIST_TIMEOUT_MS);
          }),
        ]);

        if (!active) return;
        setError(null);

        if (result.dockerUnavailable) {
          setAvailability(sessionId, false);
          setContainers(sessionId, []);
        } else {
          setAvailability(sessionId, true);
          setContainers(sessionId, result.containers);
        }
      } catch (err) {
        if (active) setError(String(err));
      } finally {
        clearTimeout(timer);
      }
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
  }, [sessionId, setContainers, setAvailability, setLoading]);

  return { refresh, error };
}
