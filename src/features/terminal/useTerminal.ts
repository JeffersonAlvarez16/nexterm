// features/terminal/useTerminal.ts — Terminal session lifecycle hook
//
// Manages: xterm.js instance creation, Tauri Channel for output streaming,
// input forwarding, resize handling.

import { useCallback } from "react";
import { Terminal } from "@xterm/xterm";
import type { ITheme, IDisposable } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { SearchAddon } from "@xterm/addon-search";
import type { ISearchOptions } from "@xterm/addon-search";
import { WebglAddon } from "@xterm/addon-webgl";
import { Channel } from "@tauri-apps/api/core";
import { tauriInvoke } from "../../lib/tauri";
import {
  TERMINAL_FONT_FAMILY,
  TERMINAL_LINE_HEIGHT,
  RESIZE_DEBOUNCE_MS,
} from "../../lib/constants";
import { THEMES } from "../../lib/themes";
import type { SessionId, TerminalId, TerminalEvent } from "../../lib/types";
import {
  reduceLineBuffer,
  makeLineBufferState,
  type LineBufferState,
} from "../history/lineBufferReducer";
import { useCommandHistoryStore } from "../../stores/commandHistoryStore";
import { useSessionStore } from "../../stores/sessionStore";
import { useProfileStore } from "../../stores/profileStore";
import { usePaneLayoutStore } from "../../stores/paneLayoutStore";
import { getBroadcastTargets } from "./broadcastUtils";
import { isRiskyPaste, shouldWarnProductionPaste } from "./pasteSafety";
import { extractBufferText } from "./terminalExport";

/** Result of a search results update from the SearchAddon. */
export interface SearchResults {
  /** 0-based index of the active match (-1 = none / over threshold) */
  resultIndex: number;
  /** Total number of matches */
  resultCount: number;
}

interface TerminalInstance {
  terminal: Terminal;
  fitAddon: FitAddon;
  searchAddon: SearchAddon;
  terminalId: TerminalId;
  sessionId: SessionId;
  resizeObserver: ResizeObserver;
  reattachGeneration?: number;
  needsVisibleRefresh: boolean;
  webglPending: boolean;
  disposed: boolean;
  /** The DOM container the xterm.js instance was last attached to.
   *  Needed for re-attaching when React remounts the TerminalView
   *  component (e.g., on session switch). */
  container: HTMLDivElement;
  /** Callback registered by TerminalView to open the find-bar overlay.
   *  Called by attachCustomKeyEventHandler when Cmd/Ctrl+F is detected. */
  callbackOnOpenFindBar: (() => void) | null;
  /** Callback registered by TerminalView to handle a risky paste.
   *  Called by the native 'paste' listener when isRiskyPaste flags the clipboard
   *  text, so the same confirmation dialog used by right-click paste runs for
   *  keyboard (Cmd/Ctrl+V, Ctrl+Shift+V) and middle-click pastes too. */
  callbackOnPasteRequest: ((text: string) => void) | null;
  /** Callback registered by TerminalView to receive real-time match counts. */
  callbackOnSearchResults: ((r: SearchResults) => void) | null;
  /** Collected IDisposable subscriptions — disposed when the terminal closes. */
  disposables: IDisposable[];
  /**
   * Per-instance line buffer for the command-history tap.
   * Maintained across onData calls; reset on Ctrl-C/U or Enter-flush.
   * SECURITY: onData tap is guarded by captureEnabled in commandHistoryStore.
   */
  lineBuffer: LineBufferState;
}

// Module-level singleton: all useTerminal() hook instances share the same Map.
// This prevents instance duplication/leaks when TerminalView and TerminalTabs
// each call useTerminal() independently (Bug H3).
const terminalInstances = new Map<string, TerminalInstance>();

// ── Find-bar bridge ──────────────────────────────────────────────────────────

/** Register a callback that opens the find-bar for a specific terminal.
 *  Called by TerminalView after mounting (and after re-attach). */
export function registerFindBarOpener(
  terminalId: TerminalId,
  fn: () => void,
): void {
  const instance = terminalInstances.get(terminalId);
  if (instance) {
    instance.callbackOnOpenFindBar = fn;
  }
}

/** Unregister the find-bar opener callback (called on TerminalView unmount). */
export function unregisterFindBarOpener(terminalId: TerminalId): void {
  const instance = terminalInstances.get(terminalId);
  if (instance) {
    instance.callbackOnOpenFindBar = null;
  }
}

/** Register a callback that handles a risky paste for a specific terminal.
 *  The native 'paste' listener in openTerminal calls this with the clipboard
 *  text when isRiskyPaste flags it, so TerminalView can open the confirmation
 *  dialog. Called by TerminalView after mounting (and after re-attach). */
export function registerPasteHandler(
  terminalId: TerminalId,
  fn: (text: string) => void,
): void {
  const instance = terminalInstances.get(terminalId);
  if (instance) {
    instance.callbackOnPasteRequest = fn;
  }
}

/** Unregister the risky-paste handler callback (called on TerminalView unmount). */
export function unregisterPasteHandler(terminalId: TerminalId): void {
  const instance = terminalInstances.get(terminalId);
  if (instance) {
    instance.callbackOnPasteRequest = null;
  }
}

/** Register a callback to receive real-time search result updates.
 *  The callback fires whenever the SearchAddon's result set changes.
 *  Called by TerminalView after mounting (and after re-attach). */
export function registerSearchResultsCallback(
  terminalId: TerminalId,
  fn: (r: SearchResults) => void,
): void {
  const instance = terminalInstances.get(terminalId);
  if (instance) {
    instance.callbackOnSearchResults = fn;
  }
}

/** Unregister the search results callback (called on TerminalView unmount or find-bar close). */
export function unregisterSearchResultsCallback(terminalId: TerminalId): void {
  const instance = terminalInstances.get(terminalId);
  if (instance) {
    instance.callbackOnSearchResults = null;
  }
}

/** Search forward in the terminal using the SearchAddon.
 *  Returns true if a match was found, false otherwise. */
export function findNextInTerminal(
  terminalId: TerminalId,
  query: string,
  opts?: ISearchOptions,
): boolean {
  const instance = terminalInstances.get(terminalId);
  if (!instance || instance.disposed || !query) return false;
  return instance.searchAddon.findNext(query, opts) ?? false;
}

/** Search backward in the terminal using the SearchAddon.
 *  Returns true if a match was found, false otherwise. */
export function findPrevInTerminal(
  terminalId: TerminalId,
  query: string,
  opts?: ISearchOptions,
): boolean {
  const instance = terminalInstances.get(terminalId);
  if (!instance || instance.disposed || !query) return false;
  return instance.searchAddon.findPrevious(query, opts) ?? false;
}

/** Clears the viewport and scrollback of a terminal, keeping the PTY untouched. */
export function clearTerminal(terminalId: TerminalId): void {
  const instance = terminalInstances.get(terminalId);
  if (!instance || instance.disposed) return;
  instance.terminal.clear();
}

/**
 * Extracts text from the buffer of a live terminal instance.
 * Returns null if the instance does not exist or is disposed.
 */
export function getTerminalBufferText(
  terminalId: TerminalId,
  stripAnsi?: boolean,
): string | null {
  const instance = terminalInstances.get(terminalId);
  if (!instance || instance.disposed) return null;
  return extractBufferText(instance.terminal, { stripAnsi });
}

export type TerminalOutputListener = (data: Uint8Array) => void;
const terminalOutputListeners = new Map<string, Set<TerminalOutputListener>>();

function _notifyOutputListeners(terminalId: TerminalId, bytes: Uint8Array): void {
  const listeners = terminalOutputListeners.get(terminalId);
  if (listeners && listeners.size > 0) {
    for (const listener of listeners) {
      try {
        listener(bytes);
      } catch {
        /* ignore listener error */
      }
    }
  }
}

/**
 * Registers a listener that receives raw terminal output chunks for a given terminal.
 * Returns an unsubscribe function.
 */
export function registerTerminalOutputListener(
  terminalId: TerminalId,
  listener: TerminalOutputListener,
): () => void {
  let listeners = terminalOutputListeners.get(terminalId);
  if (!listeners) {
    listeners = new Set();
    terminalOutputListeners.set(terminalId, listeners);
  }
  listeners.add(listener);
  return () => {
    listeners?.delete(listener);
    if (listeners?.size === 0) {
      terminalOutputListeners.delete(terminalId);
    }
  };
}

/**
 * Returns current terminal cols and rows if available.
 */
export function getTerminalDimensions(
  terminalId: TerminalId,
): { cols: number; rows: number } | null {
  const instance = terminalInstances.get(terminalId);
  if (!instance || instance.disposed) return null;
  return { cols: instance.terminal.cols, rows: instance.terminal.rows };
}

/**
 * Re-themes all live (non-disposed) terminal instances.
 *
 * Called by themeStore.applyThemeSideEffects when the user switches themes.
 * The terminalInstances Map stays private; this is the only export that touches it.
 * xterm v6 supports terminal.options.theme as a live setter (no dispose+recreate needed).
 */
export function applyThemeToAllTerminals(theme: ITheme): void {
  for (const instance of terminalInstances.values()) {
    if (!instance.disposed) {
      instance.terminal.options.theme = theme;
    }
  }
}

/**
 * Applies a new font size to all live (non-disposed) terminal instances.
 *
 * Called by terminalSettingsStore when the user zooms. Changing options.fontSize
 * alters the cell metrics, so each instance is re-fitted and the PTY is resized to
 * the recomputed cols/rows — otherwise the remote shell keeps the stale geometry
 * and line wrapping breaks.
 */
export function applyFontSizeToAllTerminals(fontSize: number): void {
  for (const instance of terminalInstances.values()) {
    if (instance.disposed) continue;
    instance.terminal.options.fontSize = fontSize;
    try {
      instance.fitAddon.fit();
      notifyPtySize(instance);
    } catch {
      // Terminal might be disposed or detached from the DOM
    }
  }
}

// ── Terminal behavior settings snapshot ─────────────────────────────────────

/** Mouse-driven terminal behaviors owned by terminalSettingsStore. */
export interface TerminalBehaviorSettings {
  copyOnSelect: boolean;
  rightClickPaste: boolean;
}

// Snapshot rather than a direct store read: the mouseup/contextmenu handlers run
// synchronously inside a DOM event, and design decision D4 forbids this module from
// importing terminalSettingsStore at module-eval time. openTerminal seeds the snapshot
// and subscribes once, so toggling a setting applies live to every terminal.
let behaviorSettings: TerminalBehaviorSettings = {
  copyOnSelect: false,
  rightClickPaste: false,
};
let behaviorSubscribed = false;

/** Current mouse-behavior settings for every live terminal. */
export function getTerminalBehaviorSettings(): TerminalBehaviorSettings {
  return behaviorSettings;
}

/** Replaces the live snapshot read by the mouseup and contextmenu handlers. */
export function applyTerminalBehaviorSettings(
  next: TerminalBehaviorSettings,
): void {
  behaviorSettings = {
    copyOnSelect: next.copyOnSelect,
    rightClickPaste: next.rightClickPaste,
  };
}

/** Copy-on-select fires only when the feature is enabled and the settled selection
 *  is non-empty — a click that clears the selection must not wipe the clipboard. */
export function shouldCopySelection(
  selection: string,
  copyOnSelect: boolean,
): boolean {
  return copyOnSelect && selection.length > 0;
}

// ── Key handler ─────────────────────────────────────────────────────────────

/** Possible outcomes of the terminal custom key event handler. */
export type TerminalKeyAction =
  | "open-find"
  | "copy"
  | "zoom-in"
  | "zoom-out"
  | "zoom-reset"
  | "passthrough";

/**
 * Pure function that decides what action to take for a keyboard event.
 *
 * Using event.code (layout-independent) rather than event.key (layout-dependent)
 * prevents misses when the OS or input method alters the produced key character
 * (e.g., Option+F on macOS produces key="ƒ" but code="KeyF" is stable).
 *
 * Rules:
 * - Only acts on "keydown" — keyup/keypress are always passthrough.
 * - Cmd/Ctrl+F  → "open-find"
 * - Cmd/Ctrl+Plus / Minus / 0 → "zoom-in" / "zoom-out" / "zoom-reset"
 * - Ctrl+Shift+C → "copy" (always, any platform)
 * - Ctrl+C + selection (non-Mac) → "copy"   (block SIGINT)
 * - Ctrl+C no selection (non-Mac) → "passthrough" (let SIGINT through)
 * - Mac Cmd+C → "passthrough" (macOS handles it outside the terminal)
 * - Everything else → "passthrough"
 */
export function decideTerminalKeyAction(
  event: KeyboardEvent,
  ctx: { isMac: boolean; hasSelection: boolean },
): TerminalKeyAction {
  if (event.type !== "keydown") return "passthrough";

  const { isMac, hasSelection } = ctx;
  const mod = isMac ? event.metaKey : event.ctrlKey;

  // Cmd/Ctrl+F → open find-bar (no Shift)
  if (mod && !event.shiftKey && event.code === "KeyF") {
    return "open-find";
  }

  // Cmd/Ctrl+Plus / Minus / 0 → font-size zoom.
  // Shift is tolerated because "+" requires it on most keyboard layouts.
  if (mod) {
    if (event.code === "Equal" || event.code === "NumpadAdd") return "zoom-in";
    if (event.code === "Minus" || event.code === "NumpadSubtract")
      return "zoom-out";
    if (event.code === "Digit0" || event.code === "Numpad0")
      return "zoom-reset";
  }

  // Ctrl+Shift+C → always copy
  if (event.ctrlKey && event.shiftKey && event.code === "KeyC") {
    return "copy";
  }

  // Ctrl+C (non-Mac, no Shift) → copy if there is a selection, else SIGINT
  if (!isMac && event.ctrlKey && !event.shiftKey && event.code === "KeyC") {
    return hasSelection ? "copy" : "passthrough";
  }

  return "passthrough";
}

// -- Container size viability ------------------------------------------------

/** Smallest container edge (px) that can yield a usable terminal geometry. */
export const MIN_VIABLE_CONTAINER_PX = 50;

/** Frame budget for the pre-open layout wait (~2s at 60fps). */
export const VIABLE_SIZE_MAX_ATTEMPTS = 120;

/**
 * Whether a measured container is large enough to fit a terminal against.
 *
 * FitAddon reads getComputedStyle(container).width. While the container has no
 * layout box that returns the *specified* value, and .terminal-container is
 * declared width:100%/height:100%, so parseInt("100%") yields 100px and the fit
 * lands at ~10 columns. A real floor keeps that measurement out of the PTY.
 */
export function isViableSize(width: number, height: number): boolean {
  return width >= MIN_VIABLE_CONTAINER_PX && height >= MIN_VIABLE_CONTAINER_PX;
}

function hasViableContainer(container: HTMLElement): boolean {
  return isViableSize(container.offsetWidth, container.offsetHeight);
}

function nextFrame(): Promise<void> {
  return new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
}

/**
 * Polls `measure` until it reports a viable size, the attempt budget runs out,
 * or `abort` reports that the container will never be laid out.
 */
export async function waitForViableSize(
  measure: () => { width: number; height: number },
  options: {
    maxAttempts?: number;
    wait?: () => Promise<void>;
    abort?: () => boolean;
  } = {},
): Promise<boolean> {
  const maxAttempts = options.maxAttempts ?? VIABLE_SIZE_MAX_ATTEMPTS;
  const wait = options.wait ?? nextFrame;
  for (let attempt = 0; attempt < maxAttempts; attempt++) {
    const { width, height } = measure();
    if (isViableSize(width, height)) return true;
    if (options.abort?.()) return false;
    await wait();
  }
  const last = measure();
  return isViableSize(last.width, last.height);
}

/** A hidden container has no offsetParent, so waiting for layout is pointless. */
function waitForViableContainer(container: HTMLElement): Promise<boolean> {
  return waitForViableSize(
    () => ({ width: container.offsetWidth, height: container.offsetHeight }),
    { abort: () => container.offsetParent === null },
  );
}

/**
 * Re-fits a terminal and pushes the resulting geometry to its PTY.
 *
 * Both sides must move together: fitting locally without calling resize_terminal
 * leaves the remote shell wrapping at the stale column count.
 */
function fitAndNotifyPty(instance: TerminalInstance): void {
  if (instance.disposed) return;
  const { terminal, container } = instance;
  if (!hasViableContainer(container)) {
    instance.needsVisibleRefresh = true;
    return;
  }
  try {
    // A same-size resize lets xterm measure cells missed while hidden, even
    // before its IntersectionObserver runs. FitAddon needs those metrics.
    if (instance.needsVisibleRefresh) terminal.resize(terminal.cols, terminal.rows);
    instance.fitAddon.fit();
    loadWebglIfPending(instance);
    notifyPtySize(instance);
    if (instance.needsVisibleRefresh) {
      terminal.refresh(0, terminal.rows - 1);
      instance.needsVisibleRefresh = false;
    }
  } catch {
    // Terminal might be disposed or detached from the DOM
  }
}

/** Called once, after term.open(), when the terminal has a usable layout. */
function loadWebglIfPending(instance: TerminalInstance): void {
  if (!instance.webglPending) return;
  instance.webglPending = false;
  try {
    const addon = new WebglAddon();
    addon.onContextLoss(() => addon.dispose());
    instance.terminal.loadAddon(addon);
    instance.disposables.push(addon);
  } catch {
    // WebGL2 unavailable (headless, blocked GPU): keep xterm's DOM renderer.
  }
}

function notifyPtySize({ sessionId, terminalId, terminal }: TerminalInstance): void {
  void tauriInvoke<void>("resize_terminal", {
    sessionId,
    terminalId,
    cols: terminal.cols,
    rows: terminal.rows,
  }).catch((error) => {
    console.error("[terminal] resize_terminal failed:", terminalId, error);
  });
}

export function writeTerminalInput(
  sessionId: SessionId,
  terminalId: TerminalId,
  data: number[],
): Promise<void> {
  return tauriInvoke<void>("write_terminal", { sessionId, terminalId, data }).catch((error) => {
    console.error("[terminal] write_terminal failed:", terminalId, error);
  });
}

function isApplePlatform() {
  return /Mac|iPhone|iPad|iPod/.test(window.navigator.platform);
}

/** Runs a zoom action against the persisted terminal settings store.
 *  The store is imported lazily for the same reason themeStore is (design decision
 *  D4): stores depend on this module, never the other way round at module-eval time. */
function runZoomAction(action: "zoom-in" | "zoom-out" | "zoom-reset"): void {
  void import("../../stores/terminalSettingsStore").then(
    ({ useTerminalSettingsStore }) => {
      const settings = useTerminalSettingsStore.getState();
      if (action === "zoom-in") settings.increaseFontSize();
      else if (action === "zoom-out") settings.decreaseFontSize();
      else settings.resetFontSize();
    },
  );
}

const DIAG_REPORT_INTERVAL_MS = 250;

function emptyDiagnosticReport() {
  return {
    inputEvents: 0, inputBytes: 0, inputMaxBytes: 0,
    channelEvents: 0, channelBytes: 0, channelMaxBytes: 0,
    writes: 0, writeBytes: 0, writeMaxBytes: 0,
    writeCompletions: 0, writeLatencyUs: 0, writeMaxLatencyUs: 0,
    focusedKeydowns: 0, unfocusedKeydowns: 0,
  };
}

function createTerminalDiagnostics(term: Terminal, sessionId: SessionId) {
  let report = emptyDiagnosticReport();
  let terminalId: TerminalId | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;
  let pending = false;

  const flush = () => {
    clearTimeout(timer);
    timer = undefined;
    if (!terminalId || !pending) return;
    // The command accepts only numeric metrics and the terminal UUID.
    void tauriInvoke<void>("terminal_diag_log", { terminalId, report }).catch(() => {});
    report = emptyDiagnosticReport();
    pending = false;
  };
  const schedule = () => {
    pending = true;
    if (terminalId && timer === undefined) {
      timer = setTimeout(flush, DIAG_REPORT_INTERVAL_MS);
    }
  };
  // Observe focus loss even when xterm itself does not receive a keydown.
  // Attribute unfocused keydowns only to the selected, attached terminal.
  const onKeydown = () => {
    if (!term.element?.isConnected) return;
    if (term.textarea && document.activeElement === term.textarea) {
      report.focusedKeydowns++;
    } else {
      const { activeSessionId, sessions } = useSessionStore.getState();
      if (activeSessionId !== sessionId || sessions.get(sessionId)?.activeTerminalId !== terminalId) return;
      report.unfocusedKeydowns++;
    }
    schedule();
  };

  return {
    start(id: TerminalId) {
      terminalId = id;
      document.addEventListener("keydown", onKeydown, true);
      if (pending) schedule();
    },
    input(length: number) {
      report.inputEvents++;
      report.inputBytes += length;
      report.inputMaxBytes = Math.max(report.inputMaxBytes, length);
      schedule();
    },
    received(length: number) {
      report.channelEvents++;
      report.channelBytes += length;
      report.channelMaxBytes = Math.max(report.channelMaxBytes, length);
      schedule();
    },
    write(bytes: Uint8Array) {
      report.writes++;
      report.writeBytes += bytes.length;
      report.writeMaxBytes = Math.max(report.writeMaxBytes, bytes.length);
      schedule();
      const start = performance.now();
      term.write(bytes, () => {
        if (disposed) return;
        const elapsedUs = Math.round((performance.now() - start) * 1000);
        report.writeCompletions++;
        report.writeLatencyUs += elapsedUs;
        report.writeMaxLatencyUs = Math.max(report.writeMaxLatencyUs, elapsedUs);
        schedule();
      });
    },
    dispose() {
      disposed = true;
      document.removeEventListener("keydown", onKeydown, true);
      flush();
    },
  };
}

export function useTerminal() {
  const openTerminal = useCallback(
    async (
      container: HTMLDivElement,
      sessionId: SessionId,
    ): Promise<TerminalId> => {
      // Lazy runtime import avoids a module-level cycle: themeStore imports this
      // module for applyThemeToAllTerminals; this module reads themeStore only
      // at call time (never at module evaluation). ESM safe. If the bundler warns,
      // the fallback is parseStoredThemeId(localStorage.getItem("nexterm-theme")).
      const { useThemeStore } = await import("../../stores/themeStore");
      const initialThemeId = useThemeStore.getState().themeId;

      const { useTerminalSettingsStore } = await import(
        "../../stores/terminalSettingsStore"
      );
      const initialFontSize = useTerminalSettingsStore.getState().fontSize;

      applyTerminalBehaviorSettings(useTerminalSettingsStore.getState());
      if (!behaviorSubscribed) {
        behaviorSubscribed = true;
        useTerminalSettingsStore.subscribe(applyTerminalBehaviorSettings);
      }

      // Create xterm.js Terminal
      const term = new Terminal({
        fontFamily: TERMINAL_FONT_FAMILY,
        fontSize: initialFontSize,
        lineHeight: TERMINAL_LINE_HEIGHT,
        theme: THEMES[initialThemeId].terminalTheme,
        cursorBlink: true,
        cursorStyle: "block",
        allowProposedApi: true,
        macOptionIsMeta: isApplePlatform(),
        scrollback: 10000,
        // a11y: enable xterm's screen-reader mode so it maintains an ARIA live
        // region mirroring terminal output. Without this the terminal surface is
        // invisible to assistive technology (the canvas/WebGL renderer has no
        // accessible text). See TerminalView for the container's accessible name.
        screenReaderMode: true,
      });

      let fitAddon: FitAddon;
      let searchAddon: SearchAddon;
      let terminalId: TerminalId;
      let assignedTerminalId: TerminalId | null = null;
      let onOutput: Channel<TerminalEvent> | undefined;
      let diagnostics: ReturnType<typeof createTerminalDiagnostics> | undefined;
      let fittedOnOpen = false;
      try {
        fitAddon = new FitAddon();
        term.loadAddon(fitAddon);
        term.loadAddon(new WebLinksAddon());
        searchAddon = new SearchAddon();
        term.loadAddon(searchAddon);

        // Wait until the container has been laid out (split panes and inactive
        // tabs can mount at 0x0). Without this guard WebGL initialises at 0x0 and
        // the fit is computed from the container's *specified* percentage size.
        await waitForViableContainer(container);

        term.open(container);
        // Keep xterm's 80x24 default when there is no usable layout box.
        fittedOnOpen = hasViableContainer(container);
        if (fittedOnOpen) fitAddon.fit();

        // Injected by Tauri at startup only when diagnostics were requested.
        if ((window as Window & { __NEXTERM_TERMINAL_DIAG__?: boolean }).__NEXTERM_TERMINAL_DIAG__ === true) {
          diagnostics = createTerminalDiagnostics(term, sessionId);
        }

        // Create Tauri Channel for streaming terminal output.
        onOutput = new Channel<TerminalEvent>();
        onOutput.onmessage = (message) => {
          diagnostics?.received(message.event === "output" ? message.data.data.length : 0);
          if (message.event === "output") {
            const bytes = new Uint8Array(message.data.data);
            if (diagnostics) diagnostics.write(bytes);
            else term.write(bytes);
            if (assignedTerminalId) {
              _notifyOutputListeners(assignedTerminalId, bytes);
            }
          } else if (message.event === "closed") {
            term.writeln(
              `\r\n\x1b[33m[Session closed: ${message.data.reason}]\x1b[0m`,
            );
          } else if (message.event === "error") {
            term.writeln(`\r\n\x1b[31m[Error: ${message.data.message}]\x1b[0m`);
          }
        };

        terminalId = await tauriInvoke<TerminalId>("open_terminal", {
          sessionId,
          cols: term.cols,
          rows: term.rows,
          onOutput,
        });
        assignedTerminalId = terminalId;
        diagnostics?.start(terminalId);
      } catch (error) {
        if (onOutput) onOutput.onmessage = () => {};
        diagnostics?.dispose();
        term.dispose();
        throw error;
      }

      // Forward keystrokes to Rust + command-history tap
      term.onData((data) => {
        // Command history tap: process chunk through line buffer reducer.
        // The store's addCommand guards behind captureEnabled — early-returns
        // when capture is OFF, so no history is recorded unless user opted in.
        // SECURITY: We do NOT attempt password-prompt detection (unreliable at
        // the JS layer). The user controls capture via the History panel toggle.
        const inst = terminalInstances.get(terminalId);
        if (inst) {
          const { host } = _getSessionHost(sessionId);
          inst.lineBuffer = _processOnDataChunk(
            inst.lineBuffer,
            data,
            sessionId,
            host,
          );
        }

        const bytes = Array.from(new TextEncoder().encode(data));
        diagnostics?.input(bytes.length);
        void writeTerminalInput(sessionId, terminalId, bytes);

        // Broadcast fan-out: mirror keystrokes to all other live panes.
        // Reads store at call time (not captured at open time) so toggle changes
        // take effect immediately without reopening the terminal.
        // SAFETY: source is excluded by getBroadcastTargets — no double-write.
        _broadcastFanOut(sessionId, terminalId, bytes);
      });

      // Handle binary data (e.g., from paste)
      term.onBinary((data) => {
        const bytes = new Uint8Array(data.length);
        for (let i = 0; i < data.length; i++) {
          bytes[i] = data.charCodeAt(i);
        }
        const payload = Array.from(bytes);
        void writeTerminalInput(sessionId, terminalId, payload);

        // Broadcast fan-out for paste (onBinary) — same logic as onData.
        // Critical: paste MUST get the same fan-out or pasted content is
        // sent to the source pane only. getBroadcastTargets guarantees no
        // double-write to source.
        _broadcastFanOut(sessionId, terminalId, payload);
      });

      // Resize handler with debounce
      let resizeTimeout: ReturnType<typeof setTimeout> | null = null;
      const resizeObserver = new ResizeObserver(() => {
        const inst = terminalInstances.get(terminalId);
        if (!inst) return;
        const generation = inst.reattachGeneration;
        if (resizeTimeout) clearTimeout(resizeTimeout);
        if (!hasViableContainer(inst.container)) {
          // Remember the hidden state even if the view returns before the debounce.
          inst.needsVisibleRefresh = true;
          resizeTimeout = null;
          return;
        }
        resizeTimeout = setTimeout(() => {
          resizeTimeout = null;
          if (inst.reattachGeneration === generation) fitAndNotifyPty(inst);
        }, RESIZE_DEBOUNCE_MS);
      });
      resizeObserver.observe(container);

      // Custom key event handler — uses decideTerminalKeyAction pure function.
      term.attachCustomKeyEventHandler((event: KeyboardEvent) => {
        const isMac = isApplePlatform();
        const hasSelection = term.hasSelection();
        const action = decideTerminalKeyAction(event, { isMac, hasSelection });

        if (action === "open-find") {
          const inst = terminalInstances.get(terminalId);
          inst?.callbackOnOpenFindBar?.();
          return false; // block key from reaching shell
        }

        if (action === "copy") {
          const selection = term.getSelection();
          if (selection) {
            void navigator.clipboard.writeText(selection);
          }
          return false; // block
        }

        if (
          action === "zoom-in" ||
          action === "zoom-out" ||
          action === "zoom-reset"
        ) {
          runZoomAction(action);
          return false; // block key from reaching shell
        }

        return true; // passthrough to shell
      });

      // Copy-on-select: copy when the selection is SETTLED (mouseup), not on every
      // change event. Firing on every onSelectionChange spams the clipboard mid-drag.
      const handleMouseUp = () => {
        const selection = term.getSelection();
        if (shouldCopySelection(selection, behaviorSettings.copyOnSelect)) {
          void navigator.clipboard.writeText(selection);
        }
      };

      // Collect disposables so they are cleaned up when the terminal is closed.
      const disposables: IDisposable[] = [];
      if (diagnostics) {
        disposables.push({ dispose: () => {
          if (onOutput) onOutput.onmessage = () => {};
          diagnostics.dispose();
        } });
      }

      // Subscribe to search results — fires when onDidChangeResults is triggered.
      // Requires decorations to be set in search options (guaranteed by buildSearchOptions).
      const resultsDisposable = searchAddon.onDidChangeResults((e) => {
        const inst = terminalInstances.get(terminalId);
        if (inst?.callbackOnSearchResults) {
          inst.callbackOnSearchResults({
            resultIndex: e.resultIndex,
            resultCount: e.resultCount,
          });
        }
      });
      disposables.push(resultsDisposable);

      // Track the mouseup listener for cleanup
      const mouseUpDisposable: IDisposable = {
        dispose: () => {
          term.element?.removeEventListener("mouseup", handleMouseUp);
        },
      };
      disposables.push(mouseUpDisposable);

      // Attach mouseup AFTER term.open() so term.element exists
      term.element?.addEventListener("mouseup", handleMouseUp);

      // Pastejacking guard for ALL paste gestures handled by xterm.js.
      // Keyboard paste (Cmd/Ctrl+V, Ctrl+Shift+V) and Linux middle-click paste
      // are processed internally by xterm and would otherwise flow straight to
      // onData/onBinary → write_terminal with no isRiskyPaste check. xterm reads
      // the clipboard via a native 'paste' event on its helper textarea, so we
      // intercept that event here: when the clipboard text is risky (embedded
      // newline / control char that could auto-execute multiple commands), we
      // preventDefault to stop xterm from forwarding it and hand the text to the
      // confirmation flow registered by TerminalView. Safe single-line pastes
      // are left untouched so xterm's normal paste path keeps working.
      const handlePaste = (event: ClipboardEvent) => {
        const text = event.clipboardData?.getData("text") ?? "";
        if (!text) return;
        const session = useSessionStore.getState().sessions.get(sessionId);
        const profile = session
          ? useProfileStore
              .getState()
              .profiles.find((p) => p.id === session.profileId)
          : undefined;
        const environment = profile?.environment;
        if (!isRiskyPaste(text) && !shouldWarnProductionPaste(environment, text))
          return; // safe → let xterm handle it
        event.preventDefault();
        event.stopPropagation();
        const inst = terminalInstances.get(terminalId);
        inst?.callbackOnPasteRequest?.(text);
      };
      // Track the paste listener for cleanup
      const pasteDisposable: IDisposable = {
        dispose: () => {
          term.element?.removeEventListener("paste", handlePaste, true);
        },
      };
      disposables.push(pasteDisposable);

      // Capture phase so we intercept before xterm's own paste handler runs.
      term.element?.addEventListener("paste", handlePaste, true);

      const viableNow = hasViableContainer(container);
      const instance: TerminalInstance = {
        terminal: term,
        fitAddon,
        searchAddon,
        terminalId,
        sessionId,
        resizeObserver,
        needsVisibleRefresh: !fittedOnOpen || !viableNow,
        webglPending: true,
        disposed: false,
        container,
        callbackOnOpenFindBar: null,
        callbackOnPasteRequest: null,
        callbackOnSearchResults: null,
        disposables,
        lineBuffer: makeLineBufferState(),
      };
      terminalInstances.set(terminalId, instance);
      if (viableNow) {
        if (fittedOnOpen) loadWebglIfPending(instance);
        else fitAndNotifyPty(instance);
      }

      // Focus the terminal
      term.focus();

      return terminalId;
    },
    [],
  );

  const closeTerminal = useCallback(
    async (terminalId: TerminalId, sessionId: SessionId) => {
      const instance = terminalInstances.get(terminalId);
      if (instance && !instance.disposed) {
        instance.disposed = true;
        instance.resizeObserver.disconnect();
        // Dispose all tracked IDisposable subscriptions before terminal.dispose()
        for (const d of instance.disposables) {
          try {
            d.dispose();
          } catch {
            /* ignore */
          }
        }
        instance.terminal.dispose();
        terminalInstances.delete(terminalId);
        terminalOutputListeners.delete(terminalId);
      }

      try {
        await tauriInvoke<void>("close_terminal", {
          sessionId,
          terminalId,
        });
      } catch {
        // Session might already be disconnected
      }
    },
    [],
  );

  const getTerminal = useCallback((terminalId: TerminalId) => {
    return terminalInstances.get(terminalId)?.terminal ?? null;
  }, []);

  const focusTerminal = useCallback((terminalId: TerminalId) => {
    const instance = terminalInstances.get(terminalId);
    if (instance && !instance.disposed) {
      instance.terminal.focus();
      // A terminal opened while hidden was sized from a container with no layout
      // box, so becoming visible must resize the PTY too, not just xterm.
      fitAndNotifyPty(instance);
    }
  }, []);

  /** Re-attach an existing xterm.js instance to a new DOM container.
   *
   *  When the user switches sessions, React unmounts the old TerminalView and
   *  mounts a new one (different `key`). The xterm.js Terminal is still alive
   *  in `terminalInstances` (receiving data from Rust via Channel), but its DOM
   *  was destroyed with the old container. This function moves the terminal's
   *  DOM subtree into the new container and reconnects the ResizeObserver so
   *  the terminal renders correctly without re-creating the PTY session. */
  const reattachTerminal = useCallback(
    async (terminalId: TerminalId, newContainer: HTMLDivElement) => {
      const instance = terminalInstances.get(terminalId);
      if (!instance || instance.disposed) return false;

      const termElement = instance.terminal.element;
      if (!termElement) return false;

      const generation = (instance.reattachGeneration ?? 0) + 1;
      instance.reattachGeneration = generation;
      instance.resizeObserver.disconnect();

      // Move xterm.js DOM into the new container
      newContainer.appendChild(termElement);
      instance.container = newContainer;

      // Only the latest live attachment can resume resizing after layout.
      await waitForViableContainer(newContainer);
      if (
        instance.disposed ||
        instance.reattachGeneration !== generation ||
        !newContainer.isConnected
      ) {
        return false;
      }

      fitAndNotifyPty(instance);
      instance.resizeObserver.observe(newContainer);

      return true;
    },
    [],
  );

  // Dispose all terminals for a specific session (e.g., on disconnect).
  // Unlike the previous per-hook cleanup, this targets only the given session's
  // instances, not the entire shared Map.
  const disposeSessionTerminals = useCallback((sessionId: SessionId) => {
    for (const [id, instance] of terminalInstances) {
      if (instance.sessionId === sessionId && !instance.disposed) {
        instance.disposed = true;
        instance.resizeObserver.disconnect();
        // Dispose all tracked IDisposable subscriptions before terminal.dispose()
        for (const d of instance.disposables) {
          try {
            d.dispose();
          } catch {
            /* ignore */
          }
        }
        instance.terminal.dispose();
        terminalInstances.delete(id);
        terminalOutputListeners.delete(id);
      }
    }
  }, []);

  return {
    openTerminal,
    closeTerminal,
    getTerminal,
    focusTerminal,
    reattachTerminal,
    disposeSessionTerminals,
  };
}

// ── Command history onData tap helpers ───────────────────────────────────────

/**
 * Looks up the host string for a session from the session store.
 * Returns empty string if the session is not found (safe fallback).
 */
function _getSessionHost(sessionId: SessionId): { host: string } {
  const session = useSessionStore.getState().sessions.get(sessionId);
  return { host: session?.host ?? "" };
}

/**
 * Core logic for the onData history tap.
 * Processes a raw xterm onData chunk through the line-buffer reducer.
 * When a command is flushed, calls commandHistoryStore.addCommand IF
 * captureEnabled is true (the store guards this internally).
 *
 * @param prevState  - Previous LineBufferState (undefined = fresh start)
 * @param chunk      - Raw xterm onData string
 * @param sessionId  - Active session id (for store entry)
 * @param host       - Remote host (for store entry)
 * @returns           - Next LineBufferState
 */
function _processOnDataChunk(
  prevState: LineBufferState | undefined,
  chunk: string,
  sessionId: string,
  host: string,
): LineBufferState {
  const prev = prevState ?? makeLineBufferState();

  // SECURITY: early return when capture is disabled — do NOT run the reducer
  // and do NOT accumulate any chars. Return a fresh empty state so that typed
  // characters (including passwords at no-echo prompts) are never held in
  // memory. Re-enabling capture starts from a clean slate. Keystrokes are
  // still forwarded to write_terminal by the caller — this tap never affects
  // normal terminal I/O.
  const { captureEnabled, addCommand } = useCommandHistoryStore.getState();
  if (!captureEnabled) {
    return makeLineBufferState();
  }

  const next = reduceLineBuffer(prev, chunk);

  if (next.flushed !== undefined) {
    addCommand({
      command: next.flushed,
      sessionId,
      host,
    });
  }

  return next;
}

/**
 * TEST-ONLY helper — seeds a fake TerminalInstance into the module-level Map
 * so unit tests can verify applyThemeToAllTerminals behaves correctly on live
 * and disposed instances without standing up a real xterm.js environment.
 *
 * This export is guarded by the module-level Map being private; calling it in
 * production is a no-op for callers who don't import it explicitly.
 */
export function _testSeedTerminalInstance(
  id: string,
  instance: TerminalInstance,
): void {
  terminalInstances.set(id, instance);
}

/**
 * TEST-ONLY helper — retrieves the callbackOnOpenFindBar stored for a terminal.
 * Allows tests to drive the find-bar open state by invoking the actual React
 * state-setter that TerminalView registered via registerFindBarOpener.
 */
export function _testGetFindBarOpener(
  terminalId: TerminalId,
): (() => void) | null {
  return terminalInstances.get(terminalId)?.callbackOnOpenFindBar ?? null;
}

/**
 * Broadcast fan-out helper.
 *
 * Reads the paneLayoutStore and sessionStore at call time to get the current
 * broadcastEnabled state and session connection state. This deliberately avoids
 * closure-capture so toggling broadcast takes effect on the very next keystroke.
 *
 * SAFETY INVARIANTS (enforced here and by getBroadcastTargets):
 * 1. Source pane is never written a second time (excluded by getBroadcastTargets).
 * 2. Pending slots (null or "pending-*" terminalIds) are excluded.
 * 3. Only fires when session is "connected" string state.
 * 4. A write failure is logged independently for each PTY without blocking fan-out.
 */
function _broadcastFanOut(
  sessionId: SessionId,
  sourceTerminalId: TerminalId,
  bytes: number[],
): void {
  const layout = usePaneLayoutStore.getState().layouts[sessionId];
  if (!layout?.broadcastEnabled) return;

  const session = useSessionStore.getState().sessions.get(sessionId);
  const sessionState = session?.state ?? "disconnected";

  const targets = getBroadcastTargets(
    layout.slots,
    sourceTerminalId,
    sessionState,
  );
  for (const targetId of targets) {
    void writeTerminalInput(sessionId, targetId, bytes);
  }
}

/**
 * TEST-ONLY helper — exposes _processOnDataChunk for unit testing the
 * onData history tap logic without going through the full openTerminal flow.
 */
export function _testProcessOnDataChunk(
  prevState: LineBufferState | undefined,
  chunk: string,
  sessionId: string,
  host: string,
): LineBufferState {
  return _processOnDataChunk(prevState, chunk, sessionId, host);
}
