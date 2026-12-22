// components/layout/AppLayout.tsx — Main application layout with sidebar + content

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
  type Ref,
} from "react";
import { SettingsDialog } from "../../features/settings/SettingsDialog";
import { AgentsSettings } from "../../features/agents/AgentsSettings";
import { useI18n } from "../../lib/i18n";
import { readPreference, writePreference } from "../../lib/preferenceStorage";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { tauriInvoke } from "../../lib/tauri";
import type { AgentRegistry } from "../../lib/types";
import { Sidebar } from "./Sidebar";
import { StatusBar } from "./StatusBar";
import { AgentsButton } from "./sidebar/AgentsButton";
import { SettingsButton } from "./sidebar/SettingsButton";

interface AppLayoutProps {
  children: ReactNode;
  sidePanel?: ReactNode;
  onConnect: (profileId: string, userId?: string) => void;
  onDisconnect: (sessionId: string) => void;
  onNewProfile: () => void;
  onEditProfile: (profileId: string) => void;
  connectingProfileId: string | null;
  connectError: string | null;
  onClearError: () => void;
  onStartTour?: () => void;
}

const SIDEBAR_COLLAPSED_STORAGE_KEY = "nexterm.sidebar.collapsed";
const SIDEBAR_WIDTH_STORAGE_KEY = "nexterm.sidebar.width";

// Resizable left sidebar bounds (px). Exported for tests.
export const SIDEBAR_WIDTH_DEFAULT = 300;
export const SIDEBAR_WIDTH_MIN = 220;
export const SIDEBAR_WIDTH_MAX = 520;

const clampSidebarWidth = (px: number) =>
  Math.min(SIDEBAR_WIDTH_MAX, Math.max(SIDEBAR_WIDTH_MIN, px));

function readStoredSidebarWidth(): number {
  if (typeof window === "undefined") return SIDEBAR_WIDTH_DEFAULT;
  const raw = readPreference(SIDEBAR_WIDTH_STORAGE_KEY);
  const n = raw ? Number(raw) : NaN;
  // Ignore missing, non-numeric, or out-of-range persisted values.
  if (!Number.isFinite(n) || n < SIDEBAR_WIDTH_MIN || n > SIDEBAR_WIDTH_MAX) {
    return SIDEBAR_WIDTH_DEFAULT;
  }
  return n;
}

function AgentsScreen({ headingRef, onAccessChanged }: {
  headingRef: Ref<HTMLHeadingElement>;
  onAccessChanged: () => void;
}) {
  const { t } = useI18n();
  return (
    <section className="agents-page" aria-labelledby="agents-page-title">
      <h1 id="agents-page-title" ref={headingRef} tabIndex={-1}>{t("agents.title")}</h1>
      <AgentsSettings onAccessChanged={onAccessChanged} />
    </section>
  );
}

export function AppLayout({
  children,
  sidePanel,
  onConnect,
  onDisconnect,
  onNewProfile,
  onEditProfile,
  connectingProfileId,
  connectError,
  onClearError,
  onStartTour,
}: AppLayoutProps) {
  const [sidebarCollapsed, setSidebarCollapsed] = useState(() => {
    if (typeof window === "undefined") return false;
    return readPreference(SIDEBAR_COLLAPSED_STORAGE_KEY) === "true";
  });
  const [sidebarWidth, setSidebarWidth] = useState(readStoredSidebarWidth);
  const [resizing, setResizing] = useState(false);
  const dragRef = useRef<{ startX: number; startWidth: number } | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const openSettings = () => setSettingsOpen(true);
  const agentsOpen = useWorkspaceStore((s) => s.agentsViewOpen);
  const setAgentsOpen = useWorkspaceStore((s) => s.setAgentsViewOpen);
  const agentsHeading = useRef<HTMLHeadingElement>(null);
  const [agentsEnabled, setAgentsEnabled] = useState(false);

  function navigateAgents(open: boolean) {
    if (document.querySelector("dialog.agent-approval[open]")) return;
    setSettingsOpen(false);
    setAgentsOpen(open);
    if (open && agentsOpen) agentsHeading.current?.focus();
  }

  useLayoutEffect(() => {
    if (!settingsOpen) agentsHeading.current?.focus();
  }, [agentsOpen, settingsOpen]);
  const accessRevision = useRef(0);

  const refreshAgentAccess = useCallback(() => {
    const revision = ++accessRevision.current;
    // Omitting the optional enabled argument reads status without changing it.
    void tauriInvoke<Pick<AgentRegistry, "enabled" | "kill_switch">>("agent_access_enabled").then(
      ({ enabled, kill_switch }) => {
        if (revision === accessRevision.current) setAgentsEnabled(enabled && !kill_switch);
      },
      () => { if (revision === accessRevision.current) setAgentsEnabled(false); },
    );
  }, []);

  useEffect(() => {
    refreshAgentAccess();
    return () => { accessRevision.current++; };
  }, [refreshAgentAccess]);

  useEffect(() => {
    writePreference(SIDEBAR_COLLAPSED_STORAGE_KEY, String(sidebarCollapsed));
  }, [sidebarCollapsed]);

  useEffect(() => {
    writePreference(SIDEBAR_WIDTH_STORAGE_KEY, String(sidebarWidth));
  }, [sidebarWidth]);

  const handleResizePointerDown = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      e.preventDefault();
      dragRef.current = { startX: e.clientX, startWidth: sidebarWidth };
      setResizing(true);
      e.currentTarget.setPointerCapture(e.pointerId);
    },
    [sidebarWidth],
  );

  const handleResizePointerMove = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const drag = dragRef.current;
      if (!drag) return;
      setSidebarWidth(
        clampSidebarWidth(drag.startWidth + (e.clientX - drag.startX)),
      );
    },
    [],
  );

  const endResize = useCallback((e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragRef.current) return;
    dragRef.current = null;
    setResizing(false);
    try {
      e.currentTarget.releasePointerCapture(e.pointerId);
    } catch {
      // pointer was never captured (e.g. jsdom) — ignore
    }
  }, []);

  const handleResizeKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLDivElement>) => {
      if (e.key === "ArrowLeft") {
        e.preventDefault();
        setSidebarWidth((w) => clampSidebarWidth(w - 16));
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        setSidebarWidth((w) => clampSidebarWidth(w + 16));
      }
    },
    [],
  );

  return (
    <div
      className={`app-layout ${sidebarCollapsed ? "app-layout-sidebar-collapsed" : ""}`}
      // One track width drives the grid, resize handle, and session toolbar.
      style={
        sidebarCollapsed
          ? undefined
          : ({ "--sidebar-width": `${sidebarWidth}px` } as CSSProperties)
      }
    >
      <div className="shell-drag-region" data-tauri-drag-region aria-hidden="true" />
      <Sidebar
        onConnect={onConnect}
        onDisconnect={onDisconnect}
        onNewProfile={onNewProfile}
        onEditProfile={onEditProfile}
        connectingProfileId={connectingProfileId}
        connectError={connectError}
        onClearError={onClearError}
        collapsed={sidebarCollapsed}
        onToggleCollapsed={() => setSidebarCollapsed((prev) => !prev)}
        agentsAction={<AgentsButton compact={sidebarCollapsed} enabled={agentsEnabled} active={agentsOpen}
          onOpen={() => navigateAgents(!agentsOpen)} />}
        settingsAction={<SettingsButton compact={sidebarCollapsed} onOpen={openSettings} />}
      />
      {!sidebarCollapsed && (
        <div
          className={`sidebar-resize-handle ${resizing ? "sidebar-resize-handle-active" : ""}`}
          role="separator"
          aria-label="Resize sidebar"
          aria-orientation="vertical"
          aria-valuenow={sidebarWidth}
          aria-valuemin={SIDEBAR_WIDTH_MIN}
          aria-valuemax={SIDEBAR_WIDTH_MAX}
          tabIndex={0}
          onPointerDown={handleResizePointerDown}
          onPointerMove={handleResizePointerMove}
          onPointerUp={endResize}
          onPointerCancel={endResize}
          onKeyDown={handleResizeKeyDown}
        />
      )}
      <div className="shell-workspace">
        <div className="shell-main-panel">
          <main className={agentsOpen ? "app-content app-content-agents" : "app-content"}>
            {children}
            {agentsOpen && <AgentsScreen headingRef={agentsHeading} onAccessChanged={refreshAgentAccess} />}
          </main>
          <StatusBar onStartTour={onStartTour} onOpenSettings={openSettings} />
        </div>
        {!agentsOpen && sidePanel}
      </div>
      <SettingsDialog open={settingsOpen} onClose={() => setSettingsOpen(false)}
        onOpenAgents={() => navigateAgents(true)} />
    </div>
  );
}
