// features/terminal/TerminalTabs.tsx — Multi-tab terminal management
//
// Shows tab bar for multiple terminal channels on the same session.
// Each tab wraps a TerminalView that stays alive when hidden (not destroyed).
//
// Rendering model (v2 — correct):
//   Panes are a VIEW over the existing session tabs.
//   - Single-pane (slots <= 1): render ALL tabs via TerminalView with isSplitPane=false.
//     Active tab is display:block, inactive tabs display:none. Pane layout is ignored.
//     This is IDENTICAL to pre-split behavior and restores multi-tab behavior.
//   - Multi-pane (slots >= 2): render PaneSplitView, each slot maps to one terminal.
//
// Split reconciliation:
//   - "+" new tab: adds a tab only (does NOT add a slot). Single-pane mode shows it.
//   - Split button: adds a new terminal + slot. Layout switches to multi-pane.
//   - Close TAB (× in tab bar): removes tab + if slot found → removes slot too.
//     When slots drop below 2, view returns to single-pane automatically.
//   - Close PANE (× on each pane): removes slot only (tab stays alive). Non-destructive.

import {
  useCallback,
  useEffect,
  useId,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from "react";
import { save } from "@tauri-apps/plugin-dialog";
import { writeTextFile } from "@tauri-apps/plugin-fs";
import { useSessionStore, type SessionEntry, type TerminalTab } from "../../stores/sessionStore";
import { useProfileStore } from "../../stores/profileStore";
import { useToastStore } from "../../stores/toastStore";
import { buildWorkspaceKey, useWorkspaceStore } from "../../stores/workspaceStore";
import {
  usePaneLayoutStore,
  MAX_PANE_COUNT,
} from "../../stores/paneLayoutStore";
import { PaneSplitView } from "./PaneSplitView";
import { TerminalView } from "./TerminalView";
import { SessionRenameDialog } from "./SessionRenameDialog";
import {
  useTerminal,
  clearTerminal,
  getTerminalBufferText,
  registerTerminalOutputListener,
  getTerminalDimensions,
} from "./useTerminal";
import { generateLogFilename } from "./terminalExport";
import { ActiveTunnelBadge } from "./ActiveTunnelBadge";
import { useSessionRecording } from "./useSessionRecording";
import { useI18n } from "../../lib/i18n";
import type { SessionId } from "../../lib/types";

interface TerminalTabsProps {
  sessionId: SessionId;
  onOpenSnippets?: () => void;
  /** Rendered at the far left of the unified chrome bar (session view switch). */
  viewSwitch?: ReactNode;
  /** Hides the terminal viewport while keeping the chrome bar visible, so the
   *  bar can stay mounted above the files/editor views. */
  viewsHidden?: boolean;
}

const COPY_FEEDBACK_MS = 1500;

function ConnectionElapsed({ connectedAt }: { connectedAt: number }) {
  const { t, locale } = useI18n();
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(timer);
  }, []);

  const seconds = Math.max(0, Math.floor((now - connectedAt) / 1000));
  const formatUnit = (value: number, unit: string) =>
    new Intl.NumberFormat(locale, { style: "unit", unit, unitDisplay: "narrow" }).format(value);
  const hours = Math.floor(seconds / 3600);
  const minutes = Math.floor(seconds / 60) % 60;
  const duration = [
    hours > 0 && formatUnit(hours, "hour"),
    minutes > 0 && formatUnit(minutes, "minute"),
    seconds < 60 && formatUnit(seconds, "second"),
  ].filter(Boolean).join(" ");
  return <span className="terminal-connection-elapsed">{t("terminal.connectionElapsed", { duration })}</span>;
}

function ConnectionSummary({ session }: { session: SessionEntry }) {
  const { t, locale } = useI18n();
  const id = useId();
  const [open, setOpen] = useState(false);
  const [copyFeedback, setCopyFeedback] = useState<"terminal.copied" | "terminal.connectionCopyFailed" | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const feedbackTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  // SessionEntry.host stores the connected endpoint, including its port.
  const portSuffix = `:${session.port}`;
  const host = session.host.endsWith(portSuffix) ? session.host.slice(0, -portSuffix.length) : session.host;
  const address = host.includes(":") && !host.startsWith("[") ? `[${host}]` : host;
  const target = `${session.username}@${address}${portSuffix}`;
  const status = session.state === "connected" ? "connected"
    : session.state === "connecting" || session.state === "authenticating" ? "connecting"
    : "disconnected";
  const statusLabel = t(`session.${status}`);
  const detailsLabel = t("terminal.connectionDetails");
  const name = session.displayName ?? session.profileName;
  const connectedAt = session.connectedAt > 0 ? new Date(session.connectedAt) : null;

  const closeAndRestoreFocus = useCallback(() => {
    setOpen(false);
    triggerRef.current?.focus({ preventScroll: true });
  }, []);

  useEffect(() => {
    if (!open) return;
    dialogRef.current?.focus({ preventScroll: true });
    function dismissOutside(event: PointerEvent) {
      if (!rootRef.current?.contains(event.target as Node)) setOpen(false);
    }
    function dismissOnEscape(event: globalThis.KeyboardEvent) {
      if (event.key === "Escape" && !event.defaultPrevented) {
        event.preventDefault();
        closeAndRestoreFocus();
      }
    }
    document.addEventListener("pointerdown", dismissOutside);
    document.addEventListener("keydown", dismissOnEscape);
    return () => {
      document.removeEventListener("pointerdown", dismissOutside);
      document.removeEventListener("keydown", dismissOnEscape);
      if (feedbackTimer.current !== null) clearTimeout(feedbackTimer.current);
    };
  }, [open, closeAndRestoreFocus]);

  async function copyHost() {
    const dialog = dialogRef.current;
    let feedback: NonNullable<typeof copyFeedback>;
    try {
      // Keep the same clipboard value as the previous host chip.
      await navigator.clipboard.writeText(`${session.username}@${session.host}`);
      feedback = "terminal.copied";
    } catch {
      feedback = "terminal.connectionCopyFailed";
    }
    if (!dialog || dialogRef.current !== dialog) return;
    setCopyFeedback(feedback);
    if (feedbackTimer.current !== null) clearTimeout(feedbackTimer.current);
    feedbackTimer.current = setTimeout(() => setCopyFeedback(null), COPY_FEEDBACK_MS);
  }

  return (
    <div
      className="terminal-connection"
      ref={rootRef}
      onBlur={(event) => {
        if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setOpen(false);
      }}
    >
      <button
        type="button"
        className="terminal-connection-pill"
        ref={triggerRef}
        onClick={() => {
          setCopyFeedback(null);
          setOpen(!open);
        }}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? id : undefined}
        aria-label={`${detailsLabel}: ${name}, ${target}, ${statusLabel}`}
        title={`${name}\n${target}\n${statusLabel}`}
      >
        <span className="terminal-connection-dot" data-status={status} aria-hidden="true" />
        <span className="terminal-connection-profile">{name}</span>
        <span className="terminal-connection-separator" aria-hidden="true">·</span>
        <span className="terminal-connection-target">{target}</span>
      </button>
      {open && (
        <div
          role="dialog"
          aria-labelledby={`${id}-title`}
          id={id}
          tabIndex={-1}
          className="terminal-connection-popover"
          ref={dialogRef}
        >
          <h2 id={`${id}-title`}>{detailsLabel}</h2>
          <dl>
            {session.displayName && <><dt>{t("session.name")}</dt><dd>{session.displayName}</dd></>}
            <dt>{t("terminal.connectionProfile")}</dt><dd>{session.profileName}</dd>
            <dt>{t("connection.username")}</dt><dd>{session.username}</dd>
            <dt>{t("connection.host")}</dt><dd>{host}</dd>
            <dt>{t("connection.port")}</dt><dd>{session.port}</dd>
            {connectedAt && (
              <>
                <dt>{t("terminal.connectionSince")}</dt>
                <dd>
                  <time dateTime={connectedAt.toISOString()}>
                    {connectedAt.toLocaleString(locale, { dateStyle: "medium", timeStyle: "short" })}
                  </time>
                  {status === "connected" && <ConnectionElapsed connectedAt={session.connectedAt} />}
                </dd>
              </>
            )}
          </dl>
          <div className="terminal-connection-actions">
            <button type="button" className="terminal-tabbar-menu-item" onClick={() => void copyHost()}>
              {t("terminal.copyHost")}
            </button>
            {status === "connected" && (
              <button
                type="button"
                className="terminal-tabbar-menu-item"
                onClick={() => {
                  const key = buildWorkspaceKey(session.profileId, session.userId);
                  useWorkspaceStore.getState().setMainView(key, "files");
                  closeAndRestoreFocus();
                }}
              >
                {t("terminal.connectionOpenFiles")}
              </button>
            )}
            <span role="status" className="terminal-connection-feedback">{copyFeedback && t(copyFeedback)}</span>
          </div>
        </div>
      )}
    </div>
  );
}

function ToolbarIcon({ kind }: { kind: "add" | "split-horizontal" | "split-vertical" | "more" }) {
  return (
    <svg
      width="16"
      height="16"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.75"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {kind === "add" ? (
        <path d="M12 5v14M5 12h14" />
      ) : kind === "more" ? (
        <path d="M5 12h.1m6.9 0h.1m6.9 0h.1" strokeWidth="2.75" />
      ) : (
        <>
          <rect x="3" y="4" width="18" height="16" rx="3" />
          <path d={kind === "split-horizontal" ? "M12 4v16" : "M3 12h18"} />
        </>
      )}
    </svg>
  );
}

export function TerminalTabs({
  sessionId,
  onOpenSnippets,
  viewSwitch,
  viewsHidden = false,
}: TerminalTabsProps) {
  const { t } = useI18n();
  const {
    sessions,
    addTerminalTab,
    removeTerminalTab,
    replaceTerminalTab,
    renameTerminalTab,
    setActiveTerminal,
  } = useSessionStore();
  const { closeTerminal } = useTerminal();
  const {
    openLayout,
    removeLayout,
    splitSlot,
    closeSlot,
    assignTerminal,
    focusSlot,
    setDirection,
    toggleBroadcast,
    layouts: paneLayouts,
  } = usePaneLayoutStore();

  // Read session — may be undefined after disconnect/session-switch.
  // ALL hooks must run unconditionally before any early return so the
  // hook count stays stable across renders (Rules of Hooks).
  const session = sessions.get(sessionId);

  // Null-safe derived values — used by hooks below
  const terminals = session?.terminals ?? [];
  const activeTerminalId = session?.activeTerminalId;
  const paneLayout = paneLayouts[sessionId];
  const paneCount = paneLayout?.slots.length ?? 0;

  // Overflow menu holding the secondary bar actions.
  const [overflowOpen, setOverflowOpen] = useState(false);
  const [renameId, setRenameId] = useState<SessionId | null>(null);
  const renameSession = useSessionStore((state) => state.renameSession);
  const overflowRef = useRef<HTMLDivElement>(null);
  const overflowTriggerRef = useRef<HTMLButtonElement>(null);

  const profile = useProfileStore((s) =>
    s.profiles.find((p) => p.id === session?.profileId),
  );
  const environment = profile?.environment;

  const handleClearTerminal = useCallback(() => {
    if (!activeTerminalId || activeTerminalId.startsWith("pending-")) return;
    clearTerminal(activeTerminalId);
  }, [activeTerminalId]);

  const handleExportLog = useCallback(async () => {
    if (!activeTerminalId || activeTerminalId.startsWith("pending-")) {
      useToastStore.getState().showToast("info", t("terminal.exportLogEmpty"));
      return;
    }
    const bufferText = getTerminalBufferText(activeTerminalId, true);
    if (!bufferText || !bufferText.trim()) {
      useToastStore.getState().showToast("info", t("terminal.exportLogEmpty"));
      return;
    }

    const defaultFilename = generateLogFilename({
      host: session?.host,
      username: session?.username,
    });

    try {
      const filePath = await save({
        defaultPath: defaultFilename,
        filters: [{ name: "Log files", extensions: ["log", "txt"] }],
      });

      if (!filePath) return;

      await writeTextFile(filePath, bufferText);
      useToastStore
        .getState()
        .showToast("success", t("terminal.exportLogSuccess"));
    } catch {
      try {
        await navigator.clipboard.writeText(bufferText);
        useToastStore
          .getState()
          .showToast("info", t("terminal.exportLogCopied"));
      } catch {
        useToastStore
          .getState()
          .showToast("error", t("terminal.exportLogError"));
      }
    }
  }, [activeTerminalId, session?.host, session?.username, t]);

  const {
    isRecording,
    formattedDuration,
    startRecording,
    recordOutput,
    stopRecording,
    exportRecording,
  } = useSessionRecording({
    host: session?.host,
    username: session?.username,
  });

  // Pipe active terminal output into session recorder when recording is active
  useEffect(() => {
    if (
      !isRecording ||
      !activeTerminalId ||
      activeTerminalId.startsWith("pending-")
    ) {
      return;
    }
    return registerTerminalOutputListener(activeTerminalId, (bytes) => {
      recordOutput(bytes);
    });
  }, [isRecording, activeTerminalId, recordOutput]);

  const handleToggleRecording = useCallback(async () => {
    if (isRecording) {
      stopRecording();
      try {
        const result = await exportRecording({
          host: session?.host,
          username: session?.username,
        });
        if (result.success) {
          useToastStore
            .getState()
            .showToast("success", t("terminal.recordingSaved"));
        } else if (!result.canceled) {
          useToastStore
            .getState()
            .showToast("error", t("terminal.recordingError"));
        }
      } catch {
        useToastStore
          .getState()
          .showToast("error", t("terminal.recordingError"));
      }
    } else {
      if (!activeTerminalId || activeTerminalId.startsWith("pending-")) {
        useToastStore
          .getState()
          .showToast("info", t("terminal.exportLogEmpty"));
        return;
      }
      const dims = getTerminalDimensions(activeTerminalId);
      startRecording(
        dims?.cols ?? 80,
        dims?.rows ?? 24,
        `NexTerm - ${session?.host ?? "Session"}`,
      );
      useToastStore
        .getState()
        .showToast("info", t("terminal.recordingStarted"));
    }
  }, [
    isRecording,
    stopRecording,
    exportRecording,
    session?.host,
    session?.username,
    activeTerminalId,
    startRecording,
    t,
  ]);

  // Overflow menu dismissal — mirrors the sidebar's menu pattern.
  useEffect(() => {
    if (!overflowOpen) return;
    function onPointerDown(e: MouseEvent) {
      if (!overflowRef.current?.contains(e.target as Node)) {
        setOverflowOpen(false);
      }
    }
    function onKeyDown(e: globalThis.KeyboardEvent) {
      if (e.key === "Escape") {
        setOverflowOpen(false);
        overflowTriggerRef.current?.focus();
      }
    }
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [overflowOpen]);

  // Derive next label number from existing labels to avoid gaps
  const getNextTerminalNumber = useCallback((): number => {
    const existingNumbers = terminals
      .map((t) => {
        const match = t.label.match(/^Terminal\s+(\d+)$/);
        return match?.[1] ? parseInt(match[1], 10) : 0;
      })
      .filter((n) => n > 0);
    return existingNumbers.length > 0 ? Math.max(...existingNumbers) + 1 : 1;
  }, [terminals]);

  // Auto-create the first pending tab when session has no terminals.
  // This replaces the old `showInitialTerminal` pattern which rendered
  // a TerminalView outside the `terminals.map(...)` — that TerminalView
  // would immediately unmount when onTerminalOpened added a tab to the store,
  // destroying the xterm.js DOM container and leaving the screen blank.
  const autoCreatedRef = useRef<string | null>(null);
  useEffect(() => {
    if (!session) return;
    if (terminals.length === 0 && autoCreatedRef.current !== sessionId) {
      autoCreatedRef.current = sessionId;
      const stableKey = crypto.randomUUID();
      const pendingId = `pending-${stableKey}`;
      addTerminalTab(sessionId, {
        id: pendingId,
        label: "Terminal 1",
        sessionId,
        reactKey: stableKey,
      });
    }
  }, [session, terminals.length, sessionId, addTerminalTab]);

  // Initialize pane layout once the first terminal is present.
  // This runs after the auto-create effect above, so by the time we look up
  // terminals[0] it will be the pending tab that was just added.
  useEffect(() => {
    if (!session) return;
    const firstTab = terminals[0];
    if (!firstTab) return;
    if (paneLayouts[sessionId]) return; // already initialized

    // Use the current terminalId (or null for pending tabs — assignTerminal
    // will update it when the xterm opens via the onTerminalOpened callback).
    const initialTerminalId = firstTab.id.startsWith("pending-")
      ? null
      : firstTab.id;
    openLayout(sessionId, initialTerminalId ?? firstTab.id);
  }, [session, terminals, sessionId, paneLayouts, openLayout]);

  // Remove the pane layout when this component unmounts (session closed / navigated away)
  useEffect(() => {
    return () => {
      removeLayout(sessionId);
    };
  }, [sessionId, removeLayout]);

  const handleNewTab = useCallback(async () => {
    const nextNum = getNextTerminalNumber();
    const stableKey = crypto.randomUUID();
    const pendingId = `pending-${stableKey}`;
    addTerminalTab(sessionId, {
      id: pendingId,
      label: `Terminal ${nextNum}`,
      sessionId,
      reactKey: stableKey,
    });
  }, [sessionId, addTerminalTab, getNextTerminalNumber]);

  const handleCloseTab = useCallback(
    async (tab: TerminalTab) => {
      if (!tab.id.startsWith("pending-")) {
        await closeTerminal(tab.id, sessionId);
      }
      removeTerminalTab(sessionId, tab.id);
      // If this tab was assigned to a pane slot, remove that slot too.
      // This keeps the pane layout and tab list in sync.
      // When slots drop below 2 the view returns to single-pane mode automatically.
      const currentLayout = usePaneLayoutStore.getState().layouts[sessionId];
      if (currentLayout) {
        const matchingSlot = currentLayout.slots.find(
          (s) => s.terminalId === tab.id,
        );
        if (matchingSlot && currentLayout.slots.length > 1) {
          closeSlot(sessionId, matchingSlot.id);
        }
      }
    },
    [sessionId, closeTerminal, removeTerminalTab, closeSlot],
  );

  // Split the active pane: add a new pending tab AND a new pane slot.
  const handleSplit = useCallback(async () => {
    const currentLayout = usePaneLayoutStore.getState().layouts[sessionId];
    if (!currentLayout) return;
    if (currentLayout.slots.length >= MAX_PANE_COUNT) return;

    // Find the focused slot to split after
    const focusedSlotId = currentLayout.focusedSlotId;

    // Add a new pending terminal tab (mirrors handleNewTab)
    const nextNum = getNextTerminalNumber();
    const stableKey = crypto.randomUUID();
    const pendingId = `pending-${stableKey}`;
    addTerminalTab(sessionId, {
      id: pendingId,
      label: `Terminal ${nextNum}`,
      sessionId,
      reactKey: stableKey,
    });

    // Add a new pane slot in the layout
    splitSlot(sessionId, focusedSlotId);

    // Link the pending tab to the new slot (the last slot after split)
    // assignTerminal will be called again when the real terminal opens via
    // PaneSplitView's onTerminalOpened → but we pre-link with pending so
    // PaneSplitView can render the TerminalView immediately
    const newLayout = usePaneLayoutStore.getState().layouts[sessionId];
    if (newLayout) {
      const lastSlot = newLayout.slots[newLayout.slots.length - 1];
      if (lastSlot) {
        assignTerminal(sessionId, lastSlot.id, pendingId);
        focusSlot(sessionId, lastSlot.id);
      }
    }
  }, [
    sessionId,
    addTerminalTab,
    splitSlot,
    assignTerminal,
    focusSlot,
    getNextTerminalNumber,
  ]);

  // Close a pane slot (non-destructive: removes the slot from the split view,
  // keeps the terminal tab alive and reachable from the tab bar).
  // When slots drop below 2, the view returns to single-pane mode automatically.
  const handleClosePane = useCallback(
    (slotId: string) => {
      const currentLayout = usePaneLayoutStore.getState().layouts[sessionId];
      if (!currentLayout) return;
      if (currentLayout.slots.length <= 1) return; // never remove the last slot
      closeSlot(sessionId, slotId);
    },
    [sessionId, closeSlot],
  );

  // Toggle split direction between horizontal and vertical.
  const handleDirectionToggle = useCallback(() => {
    const currentLayout = usePaneLayoutStore.getState().layouts[sessionId];
    if (!currentLayout) return;
    const next =
      currentLayout.direction === "horizontal" ? "vertical" : "horizontal";
    setDirection(sessionId, next);
  }, [sessionId, setDirection]);

  // When a terminal opens via PaneSplitView, sync the slot's terminalId with the
  // real (non-pending) ID. Also handle the tab replacement (M3 fix pattern).
  const handlePaneSplitTerminalOpened = useCallback(
    (slotId: string, realId: string) => {
      // Find the pending tab that corresponds to this slot
      const currentLayout = usePaneLayoutStore.getState().layouts[sessionId];
      const slot = currentLayout?.slots.find((s) => s.id === slotId);
      const sessionTerminals = sessions.get(sessionId)?.terminals ?? [];
      const pendingTab =
        (slot?.terminalId?.startsWith("pending-")
          ? sessionTerminals.find((t) => t.id === slot.terminalId)
          : null) ??
        sessionTerminals.find((t) => t.id.startsWith("pending-"));

      if (pendingTab) {
        replaceTerminalTab(sessionId, pendingTab.id, {
          id: realId,
          label: pendingTab.label,
          sessionId,
          reactKey: pendingTab.reactKey,
        });
      }
      assignTerminal(sessionId, slotId, realId);
    },
    [sessionId, replaceTerminalTab, assignTerminal, sessions],
  );

  // Inline tab rename: `editingTabId` is the tab currently shown as a text input.
  const [editingTabId, setEditingTabId] = useState<string | null>(null);
  const [draftLabel, setDraftLabel] = useState("");
  // Escape unmounts the input, which can still emit a blur — this flag makes the
  // resulting commit a no-op so cancelling never writes the discarded draft.
  const cancelledRenameRef = useRef(false);

  const startRename = useCallback((tab: TerminalTab) => {
    cancelledRenameRef.current = false;
    setEditingTabId(tab.id);
    setDraftLabel(tab.label);
  }, []);

  const commitRename = useCallback(() => {
    if (cancelledRenameRef.current) {
      cancelledRenameRef.current = false;
      return;
    }
    if (!editingTabId) return;
    renameTerminalTab(sessionId, editingTabId, draftLabel);
    setEditingTabId(null);
  }, [editingTabId, draftLabel, sessionId, renameTerminalTab]);

  const cancelRename = useCallback(() => {
    cancelledRenameRef.current = true;
    setEditingTabId(null);
  }, []);

  const tabBarRef = useRef<HTMLDivElement>(null);
  // Roving-tabindex refs so keyboard navigation can move DOM focus.
  // Declared before the early return to keep the hook order stable.
  const tabRefs = useRef<(HTMLDivElement | null)[]>([]);

  // WAI-ARIA tabs keyboard pattern: ArrowLeft/Right move (no wrap),
  // Home → first, End → last. Selection follows focus to match click behavior.
  // Defined as a hook-free closure after the refs so it captures current values.
  const handleTabKeyDown = useCallback(
    (e: KeyboardEvent, index: number) => {
      const move = (target: number) => {
        const tab = terminals[target];
        if (!tab) return;
        e.preventDefault();
        setActiveTerminal(sessionId, tab.id);
        tabRefs.current[target]?.focus();
      };
      switch (e.key) {
        case "ArrowRight":
          move(Math.min(index + 1, terminals.length - 1));
          break;
        case "ArrowLeft":
          move(Math.max(index - 1, 0));
          break;
        case "Home":
          move(0);
          break;
        case "End":
          move(terminals.length - 1);
          break;
      }
    },
    [terminals, sessionId, setActiveTerminal],
  );

  // All hooks have run — safe to early-return now
  if (!session) return null;

  return (
    <div className="terminal-tabs">
      {/* Unified chrome bar: view switch + tabs + connection info + actions */}
      <div className="terminal-tabbar" ref={tabBarRef}>
        {viewSwitch && (
          <div className="terminal-tabbar-viewswitch">{viewSwitch}</div>
        )}
        <div className="terminal-tabbar-scroll" role="tablist">
          {terminals.map((tab, i) => {
            const isActive = tab.id === activeTerminalId;
            return (
              <div
                key={tab.reactKey}
                ref={(el) => {
                  tabRefs.current[i] = el;
                }}
                role="tab"
                aria-selected={isActive}
                aria-label={tab.label}
                aria-keyshortcuts="F2"
                tabIndex={isActive ? 0 : -1}
                className={`terminal-tab ${isActive ? "terminal-tab-active" : ""}`}
                onClick={() => setActiveTerminal(sessionId, tab.id)}
                onKeyDown={(e) => {
                  if (e.key === "F2") {
                    e.preventDefault();
                    setRenameId(sessionId);
                  } else handleTabKeyDown(e, i);
                }}
              >
                {editingTabId === tab.id ? (
                  <input
                    className="terminal-tab-rename"
                    aria-label={t("terminal.renameTab")}
                    value={draftLabel}
                    autoFocus
                    onFocus={(e) => e.currentTarget.select()}
                    onChange={(e) => setDraftLabel(e.target.value)}
                    onBlur={commitRename}
                    onClick={(e) => e.stopPropagation()}
                    onKeyDown={(e) => {
                      e.stopPropagation();
                      if (e.key === "Enter") commitRename();
                      else if (e.key === "Escape") cancelRename();
                    }}
                  />
                ) : (
                  <span
                    className="terminal-tab-label"
                    onDoubleClick={() => startRename(tab)}
                  >
                    {tab.label}
                  </span>
                )}
                <button
                  type="button"
                  className="terminal-tab-close"
                  aria-label={t("terminal.closeTab")}
                  onClick={(e) => {
                    e.stopPropagation();
                    void handleCloseTab(tab);
                  }}
                  title={t("terminal.closeTab")}
                >
                  ×
                </button>
              </div>
            );
          })}
        </div>
        {/* Right-aligned terminal actions and connection controls. */}
        <div className="terminal-tabbar-info">
          <div className="terminal-tabbar-actions">
            <button
              type="button"
              className="terminal-toolbar-icon terminal-tab-new"
              onClick={() => void handleNewTab()}
              title={t("terminal.newTab")}
              aria-label={t("terminal.newTab")}
            >
              <ToolbarIcon kind="add" />
            </button>
            <button
              type="button"
              className="terminal-toolbar-icon terminal-tab-split"
              onClick={() => void handleSplit()}
              title={t("terminal.splitHorizontal")}
              disabled={paneCount >= MAX_PANE_COUNT}
              aria-label={t("terminal.splitHorizontal")}
            >
              <ToolbarIcon kind="split-horizontal" />
            </button>
            {paneCount >= 2 && (
              <button
                type="button"
                className="terminal-toolbar-icon terminal-tab-split-direction"
                onClick={handleDirectionToggle}
                title={
                  paneLayout?.direction === "horizontal"
                    ? t("terminal.splitVertical")
                    : t("terminal.splitHorizontal")
                }
                aria-label={
                  paneLayout?.direction === "horizontal"
                    ? t("terminal.splitVertical")
                    : t("terminal.splitHorizontal")
                }
              >
                <ToolbarIcon kind={paneLayout?.direction === "horizontal" ? "split-vertical" : "split-horizontal"} />
              </button>
            )}
            {paneCount >= 2 && (
              <button
                type="button"
                className="terminal-tab-broadcast"
                onClick={() => toggleBroadcast(sessionId)}
                aria-pressed={paneLayout?.broadcastEnabled ?? false}
                title={
                  paneLayout?.broadcastEnabled
                    ? t("terminal.broadcastAriaOn")
                    : t("terminal.broadcastAriaOff")
                }
                aria-label={
                  paneLayout?.broadcastEnabled
                    ? t("terminal.broadcastAriaOn")
                    : t("terminal.broadcastAriaOff")
                }
              >
                {paneLayout?.broadcastEnabled
                  ? t("terminal.broadcastToggleOn")
                  : t("terminal.broadcastToggleOff")}
              </button>
            )}
          </div>
          <span className="terminal-tabbar-divider" aria-hidden="true" />
          {environment && (
            <span
              className={`terminal-env-badge terminal-env-badge-${environment} ${
                environment === "production" ? "terminal-env-badge-prod" : ""
              }`}
              title={
                environment === "production"
                  ? t("terminal.envProduction")
                  : environment === "staging"
                    ? t("terminal.envStaging")
                    : t("terminal.envDevelopment")
              }
            >
              {environment === "production"
                ? "PROD"
                : environment === "staging"
                  ? "STAGE"
                  : "DEV"}
            </span>
          )}
          <ActiveTunnelBadge sessionId={sessionId} />
          {isRecording && (
            <button
              type="button"
              className="terminal-rec-badge"
              onClick={handleToggleRecording}
              title={t("terminal.stopRecording")}
              aria-label={t("terminal.stopRecording")}
            >
              <span className="terminal-rec-dot" />
              <span>REC {formattedDuration}</span>
            </button>
          )}
          <ConnectionSummary key={sessionId} session={session} />
          <div className="terminal-tabbar-overflow" ref={overflowRef}>
            <button
              type="button"
              ref={overflowTriggerRef}
              className="terminal-toolbar-icon terminal-infobar-action"
              onClick={() => setOverflowOpen((v) => !v)}
              aria-haspopup="menu"
              aria-expanded={overflowOpen}
              title={t("terminal.moreActions")}
              aria-label={t("terminal.moreActions")}
            >
              <ToolbarIcon kind="more" />
            </button>
            {overflowOpen && (
              <div className="terminal-tabbar-menu" role="menu">
                <button type="button" role="menuitem" className="terminal-tabbar-menu-item"
                  onClick={() => {
                    overflowTriggerRef.current?.focus();
                    setOverflowOpen(false);
                    setRenameId(sessionId);
                  }}>
                  {t("session.rename")}
                </button>
                {onOpenSnippets && (
                  <button
                    type="button"
                    role="menuitem"
                    className="terminal-tabbar-menu-item"
                    onClick={() => {
                      setOverflowOpen(false);
                      onOpenSnippets();
                    }}
                  >
                    {t("snippets.openSnippets")}
                  </button>
                )}
                <button
                  type="button"
                  role="menuitem"
                  className="terminal-tabbar-menu-item"
                  onClick={() => {
                    setOverflowOpen(false);
                    void handleToggleRecording();
                  }}
                >
                  {isRecording
                    ? `${t("terminal.stopRecording")} (${formattedDuration})`
                    : t("terminal.startRecording")}
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="terminal-tabbar-menu-item"
                  onClick={() => {
                    setOverflowOpen(false);
                    void handleExportLog();
                  }}
                >
                  {t("terminal.exportLog")}
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="terminal-tabbar-menu-item"
                  onClick={() => {
                    setOverflowOpen(false);
                    handleClearTerminal();
                  }}
                >
                  {t("terminal.clearTerminal")}
                </button>
              </div>
            )}
          </div>
        </div>
      </div>

      <SessionRenameDialog
        session={renameId === sessionId ? session : undefined}
        onClose={() => setRenameId(null)}
        onRename={renameSession}
      />

      {/* Terminal views — rendering mode depends on split state:
          - Single-pane (slots <= 1 OR no layout): render ALL tabs via TerminalView
            with isSplitPane=false → display:block/none active/inactive toggle.
            This is IDENTICAL to pre-split behavior. The pane layout is IGNORED.
          - Multi-pane (slots >= 2): render PaneSplitView over the slots.
            Each slot maps to one TerminalView with isSplitPane=true. */}
      <div
        className="terminal-views"
        style={viewsHidden ? { display: "none" } : undefined}
      >
        {terminals.length === 0 ? (
          <div className="terminal-empty">
            <span className="terminal-empty-icon">&#9002;</span>
            <span>{t("terminal.noTerminal")}</span>
          </div>
        ) : paneCount >= 2 ? (
          <PaneSplitView
            sessionId={sessionId}
            onTerminalOpened={handlePaneSplitTerminalOpened}
            onClosePane={handleClosePane}
          />
        ) : (
          // Single-pane mode: render all tabs, show only the active one.
          // This preserves the multi-tab display:block/none behavior exactly
          // and is NOT affected by the pane layout store at all.
          terminals.map((tab) => {
            const isActive = tab.id === activeTerminalId;
            return (
              <TerminalView
                key={tab.reactKey}
                sessionId={sessionId}
                terminalId={tab.id.startsWith("pending-") ? null : tab.id}
                onTerminalOpened={(realId) => {
                  // Replace the pending tab entry with the real one
                  if (tab.id.startsWith("pending-")) {
                    replaceTerminalTab(sessionId, tab.id, {
                      id: realId,
                      label: tab.label,
                      sessionId,
                      reactKey: tab.reactKey,
                    });
                  }
                  // Keep the pane layout slot[0] in sync with the first real terminal
                  const currentLayout =
                    usePaneLayoutStore.getState().layouts[sessionId];
                  if (currentLayout) {
                    const pendingSlot = currentLayout.slots.find(
                      (s) => s.terminalId === tab.id || s.terminalId === null,
                    );
                    if (pendingSlot) {
                      assignTerminal(sessionId, pendingSlot.id, realId);
                    }
                  }
                  setActiveTerminal(sessionId, realId);
                }}
                active={isActive}
                isSplitPane={false}
                reactKey={tab.reactKey}
              />
            );
          })
        )}
      </div>
    </div>
  );
}
