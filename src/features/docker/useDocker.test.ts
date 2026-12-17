// features/docker/useDocker.test.ts — TDD: docker hook lifecycle

import { describe, it, expect, vi, beforeEach } from "vitest";
import { renderHook, act } from "@testing-library/react";

// ── Mocks ─────────────────────────────────────────────────────────────────────

const { mockTauriInvoke } = vi.hoisted(() => ({
  mockTauriInvoke: vi.fn(),
}));

vi.mock("../../lib/tauri", () => ({
  tauriInvoke: mockTauriInvoke,
}));

// ── Store reset ───────────────────────────────────────────────────────────────

import { useDockerStore } from "../../stores/dockerStore";

function resetDockerStore() {
  useDockerStore.setState({
    containers: new Map(),
    availability: new Map(),
    loading: new Map(),
  });
}

// ── Hook import (after mocks) ──────────────────────────────────────────────────

import { useDocker } from "./useDocker";

const SESSION_ID = "test-session-docker-1";

function makeListResult(available = true) {
  return {
    containers: [
      {
        id: "abc123",
        names: "myapp",
        image: "nginx",
        state: "running",
        status: "Up 1h",
        ports: "",
      },
    ],
    dockerUnavailable: !available,
  };
}

describe("useDocker", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    resetDockerStore();
    mockTauriInvoke.mockResolvedValue(makeListResult());
  });

  it("calls docker_list_containers on mount", async () => {
    renderHook(() => useDocker(SESSION_ID));
    await act(async () => {});
    expect(mockTauriInvoke).toHaveBeenCalledWith(
      "docker_list_containers",
      expect.objectContaining({ sessionId: SESSION_ID }),
    );
  });

  it("populates store with containers after mount", async () => {
    renderHook(() => useDocker(SESSION_ID));
    await act(async () => {});
    const containers = useDockerStore.getState().containers.get(SESSION_ID);
    expect(containers).toHaveLength(1);
    expect(containers![0]!.id).toBe("abc123");
  });

  it("sets availability=true when docker is available", async () => {
    renderHook(() => useDocker(SESSION_ID));
    await act(async () => {});
    expect(useDockerStore.getState().availability.get(SESSION_ID)).toBe(true);
  });

  it("sets availability=false when dockerUnavailable=true", async () => {
    mockTauriInvoke.mockResolvedValue({
      containers: [],
      dockerUnavailable: true,
    });
    renderHook(() => useDocker(SESSION_ID));
    await act(async () => {});
    expect(useDockerStore.getState().availability.get(SESSION_ID)).toBe(false);
  });

  it("sets loading=false after fetch completes", async () => {
    renderHook(() => useDocker(SESSION_ID));
    await act(async () => {});
    expect(useDockerStore.getState().loading.get(SESSION_ID)).toBe(false);
  });

  it("does not call docker_list_containers when sessionId is empty", async () => {
    renderHook(() => useDocker(""));
    await act(async () => {});
    expect(mockTauriInvoke).not.toHaveBeenCalledWith(
      "docker_list_containers",
      expect.anything(),
    );
  });

  it("recovers polling when a closed panel's IPC never settles", async () => {
    vi.useFakeTimers();
    let finishRetired!: (value: ReturnType<typeof makeListResult>) => void;
    const retired = new Promise<ReturnType<typeof makeListResult>>((resolve) => {
      finishRetired = resolve;
    });
    mockTauriInvoke.mockReturnValueOnce(retired);
    const sessionId = "hung-docker";
    const first = renderHook(() => useDocker(sessionId));
    first.unmount();
    const second = renderHook(() => useDocker(sessionId));
    try {
      act(() => { void second.result.current.refresh(); });
      await act(async () => vi.advanceTimersByTimeAsync(10_000));
      expect(mockTauriInvoke).toHaveBeenCalledTimes(1);
      await act(async () => vi.advanceTimersByTimeAsync(590_000));
      expect(mockTauriInvoke.mock.calls.length).toBeGreaterThan(2);
      expect(useDockerStore.getState().containers.get(sessionId)).toEqual(makeListResult().containers);
      expect(useDockerStore.getState().loading.get(sessionId)).toBe(false);
      expect(second.result.current.error).toBeNull();

      await act(async () => finishRetired({ containers: [], dockerUnavailable: true }));
      expect(useDockerStore.getState().containers.get(sessionId)).toEqual(makeListResult().containers);
      expect(useDockerStore.getState().availability.get(sessionId)).toBe(true);
    } finally {
      second.unmount();
      await act(async () => finishRetired(makeListResult()));
      vi.useRealTimers();
    }
  });

  it("reports a timed-out active poll and ignores its late reply after recovery", async () => {
    vi.useFakeTimers();
    let finishExpired!: (value: ReturnType<typeof makeListResult>) => void;
    const { result, unmount } = renderHook(() => useDocker(SESSION_ID));
    try {
      await act(async () => vi.advanceTimersByTimeAsync(1));
      mockTauriInvoke.mockReturnValueOnce(new Promise((resolve) => { finishExpired = resolve; }));
      act(() => { void result.current.refresh(); });
      await act(async () => vi.advanceTimersByTimeAsync(30_000));
      expect(result.current.error).toBe("Docker container list request timed out");
      expect(useDockerStore.getState().loading.get(SESSION_ID)).toBe(false);

      await act(async () => vi.advanceTimersByTimeAsync(10_000));
      expect(result.current.error).toBeNull();
      await act(async () => finishExpired({ containers: [], dockerUnavailable: true }));
      expect(useDockerStore.getState().containers.get(SESSION_ID)).toEqual(makeListResult().containers);
      expect(useDockerStore.getState().availability.get(SESSION_ID)).toBe(true);
      expect(result.current.error).toBeNull();
    } finally {
      unmount();
      vi.useRealTimers();
    }
  });

  it("refresh re-fetches containers", async () => {
    const { result } = renderHook(() => useDocker(SESSION_ID));
    await act(async () => {});
    mockTauriInvoke.mockClear();
    await act(async () => {
      result.current.refresh();
    });
    await act(async () => {});
    expect(mockTauriInvoke).toHaveBeenCalledWith(
      "docker_list_containers",
      expect.objectContaining({ sessionId: SESSION_ID }),
    );
  });
});
