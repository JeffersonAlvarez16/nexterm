// features/terminal/ActiveTunnelBadge.tsx — Active SSH Port Forwarding badge & popover
//
// Displays active port forwarding tunnels for a session in a compact badge chip.
// Toggles a dropdown popover showing tunnel details, connection counts, and quick URL copying.

import { useState, useRef, useEffect, useMemo, useCallback } from "react";
import { useTunnelStore } from "../../stores/tunnelStore";
import type { TunnelInfo, TunnelType } from "../../lib/types";

export interface ActiveTunnelBadgeProps {
  sessionId: string;
}

/**
 * Resolves the URL for clipboard copying:
 * 0.0.0.0 or 127.0.0.1 are normalized to localhost.
 */
export function getTunnelCopyUrl(bindHost: string, bindPort: number): string {
  const host =
    bindHost === "0.0.0.0" || bindHost === "127.0.0.1" ? "localhost" : bindHost;
  return `http://${host}:${bindPort}`;
}

/**
 * Returns single letter type badge for tunnel type:
 * local -> L, remote -> R, dynamic -> D
 */
export function getTunnelTypeBadge(type: TunnelType): string {
  switch (type) {
    case "local":
      return "L";
    case "remote":
      return "R";
    case "dynamic":
      return "D";
    default:
      return "L";
  }
}

/**
 * Returns type badge title/label
 */
export function getTunnelTypeTitle(type: TunnelType): string {
  switch (type) {
    case "local":
      return "Local";
    case "remote":
      return "Remote";
    case "dynamic":
      return "Dynamic";
    default:
      return "Local";
  }
}

/**
 * Extracts active connections count from tunnel state or activeConnections property
 */
export function getTunnelActiveConnections(tunnel: TunnelInfo): number {
  if (typeof tunnel.state === "object" && "active" in tunnel.state) {
    return tunnel.state.active.connections;
  }
  return tunnel.activeConnections ?? 0;
}

export function ActiveTunnelBadge({ sessionId }: ActiveTunnelBadgeProps) {
  const [isOpen, setIsOpen] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);

  // Subscribe to tunnels for this session from tunnelStore
  const sessionTunnelsMap = useTunnelStore(
    useCallback(
      (state) => {
        if (!state) return undefined;
        if (state.tunnels && typeof state.tunnels.get === "function") {
          return state.tunnels.get(sessionId);
        }
        if (typeof state.tunnelList === "function") {
          const list = state.tunnelList(sessionId);
          const map = new Map<string, TunnelInfo>();
          for (const item of list) {
            map.set(item.config.id, item);
          }
          return map;
        }
        return undefined;
      },
      [sessionId],
    ),
  );

  // Filter only active tunnels
  const activeTunnels = useMemo(() => {
    if (!sessionTunnelsMap) return [];
    const active: TunnelInfo[] = [];
    for (const tunnel of sessionTunnelsMap.values()) {
      if (typeof tunnel.state === "object" && "active" in tunnel.state) {
        active.push(tunnel);
      }
    }
    return active;
  }, [sessionTunnelsMap]);

  // Close popover when sessionId changes
  useEffect(() => {
    setIsOpen(false);
  }, [sessionId]);

  // Handle outside click and Escape key dismissal
  useEffect(() => {
    if (!isOpen) return;

    function onPointerDown(e: MouseEvent) {
      if (
        containerRef.current &&
        !containerRef.current.contains(e.target as Node)
      ) {
        setIsOpen(false);
      }
    }

    function onKeyDown(e: KeyboardEvent) {
      if (e.key === "Escape") {
        setIsOpen(false);
        triggerRef.current?.focus();
      }
    }

    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [isOpen]);

  // Clear copied feedback after 2 seconds
  useEffect(() => {
    if (!copiedId) return;
    const timer = setTimeout(() => {
      setCopiedId(null);
    }, 2000);
    return () => clearTimeout(timer);
  }, [copiedId]);

  const handleCopyUrl = async (
    tunnelId: string,
    bindHost: string,
    bindPort: number,
  ) => {
    const url = getTunnelCopyUrl(bindHost, bindPort);
    try {
      if (
        typeof navigator !== "undefined" &&
        navigator.clipboard &&
        typeof navigator.clipboard.writeText === "function"
      ) {
        await navigator.clipboard.writeText(url);
      }
    } catch {
      // Ignore clipboard write restrictions in test/headless environments
    }
    setCopiedId(tunnelId);
  };

  // If no active tunnels exist for this session, render nothing
  if (activeTunnels.length === 0) {
    return null;
  }

  const count = activeTunnels.length;
  const countLabel = `${count} ${count === 1 ? "tunnel" : "tunnels"}`;
  const badgeTitle = `${count} active ${count === 1 ? "tunnel" : "tunnels"}`;

  return (
    <div
      ref={containerRef}
      className="active-tunnel-badge-container"
      data-testid="active-tunnel-badge-container"
    >
      <button
        ref={triggerRef}
        type="button"
        className={`active-tunnel-badge-btn ${isOpen ? "active" : ""}`}
        onClick={() => setIsOpen((prev) => !prev)}
        aria-expanded={isOpen}
        aria-haspopup="dialog"
        title={badgeTitle}
        data-testid="active-tunnel-badge"
      >
        <span className="active-tunnel-badge-icon">⇋</span>
        <span className="active-tunnel-badge-count">{countLabel}</span>
      </button>

      {isOpen && (
        <div
          className="active-tunnel-popover"
          role="dialog"
          aria-label="Active Tunnels"
          data-testid="active-tunnel-popover"
        >
          <div className="active-tunnel-popover-header">
            <span className="active-tunnel-popover-title">Active Tunnels</span>
            <span className="active-tunnel-popover-count">{count}</span>
          </div>

          <ul className="active-tunnel-list" role="list">
            {activeTunnels.map((tunnel) => {
              const { config } = tunnel;
              const typeLetter = getTunnelTypeBadge(config.tunnelType);
              const typeTitle = getTunnelTypeTitle(config.tunnelType);
              const connections = getTunnelActiveConnections(tunnel);
              const isCopied = copiedId === config.id;

              // Format mapping: bindHost:bindPort → targetHost:targetPort
              const targetDisplay =
                config.tunnelType === "dynamic" && !config.targetHost
                  ? "SOCKS5"
                  : `${config.targetHost}:${config.targetPort}`;
              const mapping = `${config.bindHost}:${config.bindPort} → ${targetDisplay}`;

              return (
                <li
                  key={config.id}
                  className="active-tunnel-item"
                  data-testid="active-tunnel-item"
                >
                  <div className="active-tunnel-item-main">
                    <span
                      className={`active-tunnel-type-badge active-tunnel-type-${config.tunnelType}`}
                      title={typeTitle}
                      aria-label={typeTitle}
                      data-testid="active-tunnel-type-badge"
                    >
                      {typeLetter}
                    </span>
                    <div className="active-tunnel-details">
                      {config.label && (
                        <span className="active-tunnel-label">
                          {config.label}
                        </span>
                      )}
                      <span
                        className="active-tunnel-mapping"
                        data-testid="active-tunnel-mapping"
                      >
                        {mapping}
                      </span>
                      <span
                        className="active-tunnel-connections"
                        data-testid="active-tunnel-connections"
                        title={`${connections} active ${connections === 1 ? "connection" : "connections"}`}
                      >
                        <span
                          className="active-tunnel-conn-indicator"
                          aria-hidden="true"
                        />
                        {connections}{" "}
                        {connections === 1 ? "connection" : "connections"}
                      </span>
                    </div>
                  </div>

                  <button
                    type="button"
                    className={`active-tunnel-copy-btn ${isCopied ? "copied" : ""}`}
                    onClick={() =>
                      handleCopyUrl(config.id, config.bindHost, config.bindPort)
                    }
                    title={isCopied ? "Copied!" : "Copy URL"}
                    aria-label={isCopied ? "Copied!" : "Copy URL"}
                    data-testid="active-tunnel-copy-btn"
                  >
                    {isCopied ? (
                      <>
                        <span
                          className="active-tunnel-copy-check"
                          aria-hidden="true"
                        >
                          ✓
                        </span>
                        <span className="active-tunnel-copy-text">Copied!</span>
                      </>
                    ) : (
                      <span className="active-tunnel-copy-text">Copy URL</span>
                    )}
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      )}
    </div>
  );
}
