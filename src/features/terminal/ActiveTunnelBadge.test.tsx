// features/terminal/ActiveTunnelBadge.test.tsx — Unit tests for ActiveTunnelBadge
//
// Tests rendering null when inactive, badge chip with counts, popover toggle,
// tunnel details presentation, clipboard copying with feedback, and Escape/outside dismissal.

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, fireEvent, act } from "@testing-library/react";
import {
  ActiveTunnelBadge,
  getTunnelCopyUrl,
  getTunnelTypeBadge,
  getTunnelTypeTitle,
  getTunnelActiveConnections,
} from "./ActiveTunnelBadge";
import { useTunnelStore } from "../../stores/tunnelStore";
import type { TunnelInfo } from "../../lib/types";

// ─── Test Fixtures ──────────────────────────────────────────────

function createMockTunnel(
  overrides?: Partial<TunnelInfo["config"]> & {
    state?: TunnelInfo["state"];
    bytesIn?: number;
    bytesOut?: number;
    activeConnections?: number;
  },
): TunnelInfo {
  const state = overrides && "state" in overrides ? overrides.state! : { active: { connections: 2 } };
  const bytesIn = overrides?.bytesIn ?? 1024;
  const bytesOut = overrides?.bytesOut ?? 2048;
  const activeConnections =
    overrides && "activeConnections" in overrides
      ? (overrides.activeConnections as number)
      : 2;

  const {
    state: _s,
    bytesIn: _bi,
    bytesOut: _bo,
    activeConnections: _ac,
    ...configOverrides
  } = overrides || {};

  return {
    config: {
      id: "tunnel-test-1",
      tunnelType: "local",
      bindHost: "127.0.0.1",
      bindPort: 8080,
      targetHost: "192.168.1.10",
      targetPort: 80,
      label: "Test App",
      ...configOverrides,
    },
    state,
    bytesIn,
    bytesOut,
    activeConnections,
  };
}

describe("ActiveTunnelBadge Helpers", () => {
  describe("getTunnelCopyUrl", () => {
    it("normalizes 0.0.0.0 to localhost", () => {
      expect(getTunnelCopyUrl("0.0.0.0", 3000)).toBe("http://localhost:3000");
    });

    it("normalizes 127.0.0.1 to localhost", () => {
      expect(getTunnelCopyUrl("127.0.0.1", 8080)).toBe("http://localhost:8080");
    });

    it("preserves other IP addresses", () => {
      expect(getTunnelCopyUrl("192.168.1.50", 80)).toBe("http://192.168.1.50:80");
    });

    it("preserves hostnames", () => {
      expect(getTunnelCopyUrl("internal.corp", 9000)).toBe("http://internal.corp:9000");
    });
  });

  describe("getTunnelTypeBadge & Title", () => {
    it("returns 'L' and 'Local' for local tunnels", () => {
      expect(getTunnelTypeBadge("local")).toBe("L");
      expect(getTunnelTypeTitle("local")).toBe("Local");
    });

    it("returns 'R' and 'Remote' for remote tunnels", () => {
      expect(getTunnelTypeBadge("remote")).toBe("R");
      expect(getTunnelTypeTitle("remote")).toBe("Remote");
    });

    it("returns 'D' and 'Dynamic' for dynamic tunnels", () => {
      expect(getTunnelTypeBadge("dynamic")).toBe("D");
      expect(getTunnelTypeTitle("dynamic")).toBe("Dynamic");
    });
  });

  describe("getTunnelActiveConnections", () => {
    it("extracts connection count from state.active.connections", () => {
      const tunnel = createMockTunnel({
        state: { active: { connections: 7 } },
        activeConnections: 0,
      });
      expect(getTunnelActiveConnections(tunnel)).toBe(7);
    });

    it("falls back to activeConnections property when state is not active object", () => {
      const tunnel = createMockTunnel({
        state: "stopped",
        activeConnections: 4,
      });
      expect(getTunnelActiveConnections(tunnel)).toBe(4);
    });

    it("returns 0 if no connection count is available", () => {
      const tunnel = createMockTunnel({
        state: "starting",
        activeConnections: undefined,
      });
      expect(getTunnelActiveConnections(tunnel)).toBe(0);
    });
  });
});

describe("ActiveTunnelBadge Component", () => {
  const sessionId = "session-123";
  const mockWriteText = vi.fn().mockResolvedValue(undefined);
  const originalClipboard = navigator.clipboard;

  beforeEach(() => {
    vi.clearAllMocks();
    useTunnelStore.setState({ tunnels: new Map() });

    Object.defineProperty(navigator, "clipboard", {
      value: {
        writeText: mockWriteText,
      },
      writable: true,
      configurable: true,
    });
  });

  afterEach(() => {
    Object.defineProperty(navigator, "clipboard", {
      value: originalClipboard,
      writable: true,
      configurable: true,
    });
  });

  it("renders null when no tunnels exist for the sessionId", () => {
    const { container } = render(<ActiveTunnelBadge sessionId={sessionId} />);
    expect(container.firstChild).toBeNull();
  });

  it("renders null when tunnels exist but none are active (stopped or starting)", () => {
    const stoppedTunnel = createMockTunnel({
      id: "t-stopped",
      state: "stopped",
    });
    const startingTunnel = createMockTunnel({
      id: "t-starting",
      state: "starting",
    });

    useTunnelStore.getState().setTunnels(sessionId, [stoppedTunnel, startingTunnel]);

    const { container } = render(<ActiveTunnelBadge sessionId={sessionId} />);
    expect(container.firstChild).toBeNull();
  });

  it("renders null when tunnels exist for another session only", () => {
    const activeTunnel = createMockTunnel({ id: "t-other" });
    useTunnelStore.getState().setTunnels("other-session", [activeTunnel]);

    const { container } = render(<ActiveTunnelBadge sessionId={sessionId} />);
    expect(container.firstChild).toBeNull();
  });

  it("renders badge chip with count when active tunnels exist in store", () => {
    const activeTunnel = createMockTunnel({ id: "t-1" });
    useTunnelStore.getState().setTunnels(sessionId, [activeTunnel]);

    render(<ActiveTunnelBadge sessionId={sessionId} />);

    const badge = screen.getByRole("button", { name: /1 tunnel/i });
    expect(badge).toBeInTheDocument();
    expect(badge).toHaveTextContent("⇋");
    expect(badge).toHaveTextContent("1 tunnel");
    expect(badge).toHaveAttribute("title", "1 active tunnel");
    expect(badge).toHaveAttribute("aria-expanded", "false");
  });

  it("renders plural 'tunnels' when multiple active tunnels exist", () => {
    const tunnel1 = createMockTunnel({ id: "t-1", bindPort: 8080 });
    const tunnel2 = createMockTunnel({ id: "t-2", bindPort: 9000 });
    useTunnelStore.getState().setTunnels(sessionId, [tunnel1, tunnel2]);

    render(<ActiveTunnelBadge sessionId={sessionId} />);

    const badge = screen.getByRole("button", { name: /2 tunnels/i });
    expect(badge).toBeInTheDocument();
    expect(badge).toHaveTextContent("2 tunnels");
    expect(badge).toHaveAttribute("title", "2 active tunnels");
  });

  it("clicking badge toggles popover open and closed", () => {
    const activeTunnel = createMockTunnel({ id: "t-1" });
    useTunnelStore.getState().setTunnels(sessionId, [activeTunnel]);

    render(<ActiveTunnelBadge sessionId={sessionId} />);

    const badge = screen.getByRole("button", { name: /1 tunnel/i });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    // Open popover
    fireEvent.click(badge);
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(badge).toHaveAttribute("aria-expanded", "true");

    // Close popover on second click
    fireEvent.click(badge);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(badge).toHaveAttribute("aria-expanded", "false");
  });

  it("popover displays tunnel details including type, mapping, and connection count", () => {
    const localTunnel = createMockTunnel({
      id: "t-local",
      tunnelType: "local",
      bindHost: "127.0.0.1",
      bindPort: 8080,
      targetHost: "192.168.1.10",
      targetPort: 80,
      label: "Frontend Dev",
      state: { active: { connections: 3 } },
    });

    const remoteTunnel = createMockTunnel({
      id: "t-remote",
      tunnelType: "remote",
      bindHost: "0.0.0.0",
      bindPort: 9000,
      targetHost: "localhost",
      targetPort: 3000,
      label: "Webhook Ingress",
      state: { active: { connections: 1 } },
    });

    useTunnelStore.getState().setTunnels(sessionId, [localTunnel, remoteTunnel]);

    render(<ActiveTunnelBadge sessionId={sessionId} />);

    // Open popover
    fireEvent.click(screen.getByRole("button", { name: /2 tunnels/i }));

    const popover = screen.getByRole("dialog");
    expect(popover).toBeInTheDocument();

    // Check type badges: 'L' and 'R'
    expect(screen.getByText("L")).toBeInTheDocument();
    expect(screen.getByText("R")).toBeInTheDocument();

    // Check labels
    expect(screen.getByText("Frontend Dev")).toBeInTheDocument();
    expect(screen.getByText("Webhook Ingress")).toBeInTheDocument();

    // Check mappings
    expect(screen.getByText("127.0.0.1:8080 → 192.168.1.10:80")).toBeInTheDocument();
    expect(screen.getByText("0.0.0.0:9000 → localhost:3000")).toBeInTheDocument();

    // Check connection counts
    expect(screen.getByText("3 connections")).toBeInTheDocument();
    expect(screen.getByText("1 connection")).toBeInTheDocument();
  });

  it("displays 'D' and handles dynamic tunnel mapping", () => {
    const dynamicTunnel = createMockTunnel({
      id: "t-dynamic",
      tunnelType: "dynamic",
      bindHost: "127.0.0.1",
      bindPort: 1080,
      targetHost: "",
      targetPort: 0,
      label: "SOCKS5 Proxy",
      state: { active: { connections: 0 } },
    });

    useTunnelStore.getState().setTunnels(sessionId, [dynamicTunnel]);

    render(<ActiveTunnelBadge sessionId={sessionId} />);
    fireEvent.click(screen.getByRole("button", { name: /1 tunnel/i }));

    expect(screen.getByText("D")).toBeInTheDocument();
    expect(screen.getByText("127.0.0.1:1080 → SOCKS5")).toBeInTheDocument();
    expect(screen.getByText("0 connections")).toBeInTheDocument();
  });

  it("clicking Copy URL copies normalized URL to clipboard and shows feedback", async () => {
    const localTunnel = createMockTunnel({
      id: "t-copy-test",
      bindHost: "127.0.0.1",
      bindPort: 8080,
    });

    useTunnelStore.getState().setTunnels(sessionId, [localTunnel]);

    render(<ActiveTunnelBadge sessionId={sessionId} />);

    // Open popover
    fireEvent.click(screen.getByRole("button", { name: /1 tunnel/i }));

    const copyBtn = screen.getByRole("button", { name: /copy url/i });
    expect(copyBtn).toBeInTheDocument();
    expect(screen.getByText("Copy URL")).toBeInTheDocument();

    // Click Copy URL
    await act(async () => {
      fireEvent.click(copyBtn);
    });

    // Verify clipboard was called with normalized URL (127.0.0.1 -> localhost)
    expect(mockWriteText).toHaveBeenCalledWith("http://localhost:8080");

    // Verify temporary copied feedback is displayed
    expect(screen.getByText("Copied!")).toBeInTheDocument();
    expect(screen.getByText("✓")).toBeInTheDocument();
  });

  it("copies 0.0.0.0 host as localhost to clipboard", async () => {
    const localTunnel = createMockTunnel({
      id: "t-zero-host",
      bindHost: "0.0.0.0",
      bindPort: 5173,
    });

    useTunnelStore.getState().setTunnels(sessionId, [localTunnel]);

    render(<ActiveTunnelBadge sessionId={sessionId} />);
    fireEvent.click(screen.getByRole("button", { name: /1 tunnel/i }));

    const copyBtn = screen.getByRole("button", { name: /copy url/i });

    await act(async () => {
      fireEvent.click(copyBtn);
    });

    expect(mockWriteText).toHaveBeenCalledWith("http://localhost:5173");
    expect(screen.getByText("Copied!")).toBeInTheDocument();
  });

  it("Escape key closes popover", () => {
    const activeTunnel = createMockTunnel({ id: "t-esc" });
    useTunnelStore.getState().setTunnels(sessionId, [activeTunnel]);

    render(<ActiveTunnelBadge sessionId={sessionId} />);

    const badge = screen.getByRole("button", { name: /1 tunnel/i });
    fireEvent.click(badge);
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    // Press Escape
    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(badge).toHaveAttribute("aria-expanded", "false");
  });

  it("clicking outside closes popover", () => {
    const activeTunnel = createMockTunnel({ id: "t-outside" });
    useTunnelStore.getState().setTunnels(sessionId, [activeTunnel]);

    render(
      <div>
        <div data-testid="outside-area">Outside</div>
        <ActiveTunnelBadge sessionId={sessionId} />
      </div>,
    );

    // Open popover
    fireEvent.click(screen.getByRole("button", { name: /1 tunnel/i }));
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    // Click outside
    fireEvent.mouseDown(screen.getByTestId("outside-area"));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("clicking inside popover does not close it", () => {
    const activeTunnel = createMockTunnel({ id: "t-inside" });
    useTunnelStore.getState().setTunnels(sessionId, [activeTunnel]);

    render(<ActiveTunnelBadge sessionId={sessionId} />);

    // Open popover
    fireEvent.click(screen.getByRole("button", { name: /1 tunnel/i }));
    const popover = screen.getByRole("dialog");
    expect(popover).toBeInTheDocument();

    // Click inside popover
    fireEvent.mouseDown(popover);
    expect(screen.getByRole("dialog")).toBeInTheDocument();
  });
});
