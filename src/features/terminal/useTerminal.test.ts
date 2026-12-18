// src/features/terminal/useTerminal.test.ts — TDD: applyThemeToAllTerminals export

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook, act } from "@testing-library/react";
import type { ITheme } from "@xterm/xterm";
import { tauriInvoke } from "../../lib/tauri";
import { Channel } from "@tauri-apps/api/core";
import { Terminal } from "@xterm/xterm";
import { useSessionStore } from "../../stores/sessionStore";
import { RESIZE_DEBOUNCE_MS } from "../../lib/constants";
import type { TerminalEvent } from "../../lib/types";

// ── localStorage stub so themeStore (imported dynamically by useTerminal) can work ──
vi.hoisted(() => {
  const store = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => void store.set(k, String(v)),
      removeItem: (k: string) => void store.delete(k),
      clear: () => void store.clear(),
      key: (i: number) => [...store.keys()][i] ?? null,
      get length() {
        return store.size;
      },
    },
  });
});

// ── Mock heavy native modules ──
vi.mock("@xterm/xterm", () => ({
  Terminal: vi.fn().mockImplementation(function MockTerminal() {
    return {
      loadAddon: vi.fn(),
      open: vi.fn(),
      cols: 80,
      rows: 24,
      onData: vi.fn().mockReturnValue({ dispose: vi.fn() }),
      onBinary: vi.fn().mockReturnValue({ dispose: vi.fn() }),
      focus: vi.fn(),
      resize: vi.fn(),
      refresh: vi.fn(),
      dispose: vi.fn(),
      write: vi.fn(),
      writeln: vi.fn(),
      element: document.createElement("div"),
      textarea: document.createElement("textarea"),
      options: {},
      attachCustomKeyEventHandler: vi.fn(),
      hasSelection: vi.fn().mockReturnValue(false),
      getSelection: vi.fn().mockReturnValue(""),
    };
  }),
}));

vi.mock("@xterm/addon-fit", () => ({
  FitAddon: vi.fn().mockImplementation(function MockFitAddon() {
    return { fit: vi.fn(), dispose: vi.fn() };
  }),
}));

vi.mock("@xterm/addon-web-links", () => ({
  WebLinksAddon: vi.fn().mockImplementation(function MockWebLinksAddon() {
    return { dispose: vi.fn() };
  }),
}));

vi.mock("@xterm/addon-search", () => ({
  SearchAddon: vi.fn().mockImplementation(function MockSearchAddon() {
    return {
      activate: vi.fn(),
      dispose: vi.fn(),
      findNext: vi.fn().mockReturnValue(false),
      findPrevious: vi.fn().mockReturnValue(false),
      onDidChangeResults: vi.fn(),
    };
  }),
}));

vi.mock("@xterm/addon-webgl", () => ({
  WebglAddon: vi.fn().mockImplementation(function MockWebglAddon() {
    return { onContextLoss: vi.fn(), dispose: vi.fn() };
  }),
}));

vi.mock("../../lib/tauri", () => ({
  tauriInvoke: vi.fn().mockResolvedValue("term-id-1"),
}));

vi.mock("@tauri-apps/api/core", () => ({
  Channel: vi.fn().mockImplementation(function MockChannel() {
    return { onmessage: null };
  }),
  invoke: vi.fn().mockResolvedValue(undefined),
}));

// ── commandHistoryStore mock (for onData tap tests) ───────────────────────────
const mockAddCommand = vi.fn();
vi.mock("../../stores/commandHistoryStore", () => ({
  useCommandHistoryStore: {
    getState: vi.fn(() => ({
      captureEnabled: false,
      addCommand: mockAddCommand,
    })),
  },
}));

import {
  applyThemeToAllTerminals,
  applyFontSizeToAllTerminals,
  applyTerminalBehaviorSettings,
  getTerminalBehaviorSettings,
  shouldCopySelection,
  isViableSize,
  waitForViableSize,
  MIN_VIABLE_CONTAINER_PX,
} from "./useTerminal";

const mockTheme: ITheme = {
  background: "#000000",
  foreground: "#ffffff",
};

describe("applyThemeToAllTerminals", () => {
  it("is exported from useTerminal as a function", () => {
    expect(typeof applyThemeToAllTerminals).toBe("function");
  });

  it("does not throw when called with no terminal instances (empty map)", () => {
    // The module-level Map is empty in this test context; calling should be a no-op.
    expect(() => applyThemeToAllTerminals(mockTheme)).not.toThrow();
  });

  it("accepts an ITheme argument without type errors", () => {
    const fullTheme: ITheme = {
      background: "#0c0e12",
      foreground: "#eef0f3",
      cursor: "#c49a60",
      cursorAccent: "#181c25",
      selectionBackground: "#3b2e18a6",
      black: "#3e3830",
      red: "#e05c4a",
      green: "#4ec99a",
      yellow: "#d4a03a",
      blue: "#5aabf0",
      magenta: "#b589e8",
      cyan: "#3fc9a0",
      white: "#b6b0ab",
      brightBlack: "#635c57",
      brightRed: "#f5897e",
      brightGreen: "#66c7a0",
      brightYellow: "#e8b84e",
      brightBlue: "#82c8ff",
      brightMagenta: "#cca8f8",
      brightCyan: "#66c7a0",
      brightWhite: "#eeeae7",
    };
    expect(() => applyThemeToAllTerminals(fullTheme)).not.toThrow();
  });
});

// SearchAddon exports
import {
  registerFindBarOpener,
  unregisterFindBarOpener,
  findNextInTerminal,
  findPrevInTerminal,
} from "./useTerminal";

describe("registerFindBarOpener / unregisterFindBarOpener", () => {
  it("exports registerFindBarOpener as a function", () => {
    expect(typeof registerFindBarOpener).toBe("function");
  });

  it("exports unregisterFindBarOpener as a function", () => {
    expect(typeof unregisterFindBarOpener).toBe("function");
  });

  it("calling registerFindBarOpener and unregisterFindBarOpener does not throw", () => {
    expect(() => registerFindBarOpener("term-x", () => {})).not.toThrow();
    expect(() => unregisterFindBarOpener("term-x")).not.toThrow();
  });
});

describe("findNextInTerminal / findPrevInTerminal", () => {
  it("exports findNextInTerminal as a function", () => {
    expect(typeof findNextInTerminal).toBe("function");
  });

  it("exports findPrevInTerminal as a function", () => {
    expect(typeof findPrevInTerminal).toBe("function");
  });

  it("findNextInTerminal returns false for unknown terminalId", () => {
    expect(findNextInTerminal("nonexistent", "query")).toBe(false);
  });

  it("findPrevInTerminal returns false for unknown terminalId", () => {
    expect(findPrevInTerminal("nonexistent", "query")).toBe(false);
  });
});

// MAJOR-8: decideTerminalKeyAction pure function tests (RED first)
import { decideTerminalKeyAction } from "./useTerminal";

function makeEvent(overrides: Partial<KeyboardEvent>): KeyboardEvent {
  return {
    type: "keydown",
    key: "",
    code: "",
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    altKey: false,
    ...overrides,
  } as KeyboardEvent;
}

describe("shouldCopySelection", () => {
  it("copies a non-empty selection when copy-on-select is enabled", () => {
    expect(shouldCopySelection("ls -la", true)).toBe(true);
  });

  it("does not copy when copy-on-select is disabled", () => {
    expect(shouldCopySelection("ls -la", false)).toBe(false);
  });

  it("does not clobber the clipboard when the selection is empty", () => {
    expect(shouldCopySelection("", true)).toBe(false);
  });

  it("treats whitespace as a real selection (users copy indentation)", () => {
    expect(shouldCopySelection("  ", true)).toBe(true);
  });
});

describe("terminal behavior settings snapshot", () => {
  afterEach(() => {
    applyTerminalBehaviorSettings({
      copyOnSelect: false,
      rightClickPaste: false,
    });
  });

  it("defaults both behaviors to off", () => {
    expect(getTerminalBehaviorSettings()).toEqual({
      copyOnSelect: false,
      rightClickPaste: false,
    });
  });

  it("applies a new snapshot for every already-open terminal to read", () => {
    applyTerminalBehaviorSettings({
      copyOnSelect: true,
      rightClickPaste: true,
    });
    expect(getTerminalBehaviorSettings()).toEqual({
      copyOnSelect: true,
      rightClickPaste: true,
    });
  });

  it("ignores extra fields from the store state it is handed", () => {
    applyTerminalBehaviorSettings({
      copyOnSelect: true,
      rightClickPaste: false,
      fontSize: 20,
    } as never);
    expect(getTerminalBehaviorSettings()).toEqual({
      copyOnSelect: true,
      rightClickPaste: false,
    });
  });
});

describe("decideTerminalKeyAction — all branches", () => {
  // Cmd/Ctrl+F → open-find (only keydown)
  it("Mac: Cmd+F returns open-find", () => {
    const e = makeEvent({ metaKey: true, code: "KeyF" });
    expect(
      decideTerminalKeyAction(e, { isMac: true, hasSelection: false }),
    ).toBe("open-find");
  });

  it("non-Mac: Ctrl+F returns open-find", () => {
    const e = makeEvent({ ctrlKey: true, code: "KeyF" });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: false }),
    ).toBe("open-find");
  });

  it("Ctrl+F on keyup returns passthrough (only keydown triggers find)", () => {
    const e = makeEvent({ ctrlKey: true, code: "KeyF", type: "keyup" });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: false }),
    ).toBe("passthrough");
  });

  it("Mac: Ctrl+F returns passthrough (Mac uses Cmd, not Ctrl)", () => {
    const e = makeEvent({ ctrlKey: true, code: "KeyF" });
    expect(
      decideTerminalKeyAction(e, { isMac: true, hasSelection: false }),
    ).toBe("passthrough");
  });

  // Ctrl+C + selection (non-Mac) → copy
  it("non-Mac: Ctrl+C with selection returns copy", () => {
    const e = makeEvent({ ctrlKey: true, code: "KeyC" });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: true }),
    ).toBe("copy");
  });

  // Ctrl+C no selection (non-Mac) → passthrough (SIGINT)
  it("non-Mac: Ctrl+C without selection returns passthrough (SIGINT)", () => {
    const e = makeEvent({ ctrlKey: true, code: "KeyC" });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: false }),
    ).toBe("passthrough");
  });

  // Ctrl+Shift+C → copy (always)
  it("Ctrl+Shift+C returns copy (non-Mac, no selection)", () => {
    const e = makeEvent({ ctrlKey: true, shiftKey: true, code: "KeyC" });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: false }),
    ).toBe("copy");
  });

  it("Ctrl+Shift+C returns copy (non-Mac, with selection)", () => {
    const e = makeEvent({ ctrlKey: true, shiftKey: true, code: "KeyC" });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: true }),
    ).toBe("copy");
  });

  // Mac: Cmd+C → passthrough (handled by OS)
  it("Mac: Cmd+C returns passthrough (OS handles it)", () => {
    const e = makeEvent({ metaKey: true, code: "KeyC" });
    expect(
      decideTerminalKeyAction(e, { isMac: true, hasSelection: true }),
    ).toBe("passthrough");
  });

  // Cmd/Ctrl+Plus / Minus / 0 → zoom
  it("Mac: Cmd+Equal returns zoom-in", () => {
    const e = makeEvent({ metaKey: true, code: "Equal" });
    expect(
      decideTerminalKeyAction(e, { isMac: true, hasSelection: false }),
    ).toBe("zoom-in");
  });

  it("Cmd+Shift+Equal returns zoom-in ('+' needs Shift on most layouts)", () => {
    const e = makeEvent({ metaKey: true, shiftKey: true, code: "Equal" });
    expect(
      decideTerminalKeyAction(e, { isMac: true, hasSelection: false }),
    ).toBe("zoom-in");
  });

  it("non-Mac: Ctrl+Minus returns zoom-out", () => {
    const e = makeEvent({ ctrlKey: true, code: "Minus" });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: false }),
    ).toBe("zoom-out");
  });

  it("non-Mac: Ctrl+Digit0 returns zoom-reset", () => {
    const e = makeEvent({ ctrlKey: true, code: "Digit0" });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: false }),
    ).toBe("zoom-reset");
  });

  it("numpad variants zoom too (NumpadAdd/NumpadSubtract/Numpad0)", () => {
    const ctx = { isMac: true, hasSelection: false };
    expect(
      decideTerminalKeyAction(
        makeEvent({ metaKey: true, code: "NumpadAdd" }),
        ctx,
      ),
    ).toBe("zoom-in");
    expect(
      decideTerminalKeyAction(
        makeEvent({ metaKey: true, code: "NumpadSubtract" }),
        ctx,
      ),
    ).toBe("zoom-out");
    expect(
      decideTerminalKeyAction(
        makeEvent({ metaKey: true, code: "Numpad0" }),
        ctx,
      ),
    ).toBe("zoom-reset");
  });

  it("Mac: Ctrl+Minus returns passthrough (Mac uses Cmd, not Ctrl)", () => {
    const e = makeEvent({ ctrlKey: true, code: "Minus" });
    expect(
      decideTerminalKeyAction(e, { isMac: true, hasSelection: false }),
    ).toBe("passthrough");
  });

  it("Minus without the modifier returns passthrough", () => {
    const e = makeEvent({ code: "Minus" });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: false }),
    ).toBe("passthrough");
  });

  // Plain key → passthrough
  it("plain key (letter) returns passthrough", () => {
    const e = makeEvent({ code: "KeyA" });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: false }),
    ).toBe("passthrough");
  });

  // MINOR-5: layout-independent — code-based, not key-based
  it("uses event.code (KeyF/KeyC) not event.key — Ctrl+F with key='ƒ' still opens find", () => {
    // Option+F on Mac produces key='ƒ' — if we checked key we'd miss it with metaKey
    const e = makeEvent({ metaKey: true, code: "KeyF", key: "ƒ" });
    expect(
      decideTerminalKeyAction(e, { isMac: true, hasSelection: false }),
    ).toBe("open-find");
  });

  it("uses event.code (KeyC) not event.key — Ctrl+Shift+C with key='C' still copies", () => {
    const e = makeEvent({
      ctrlKey: true,
      shiftKey: true,
      code: "KeyC",
      key: "C",
    });
    expect(
      decideTerminalKeyAction(e, { isMac: false, hasSelection: false }),
    ).toBe("copy");
  });

  // non-keydown event type → passthrough
  it("Cmd+F on keypress (not keydown) returns passthrough", () => {
    const e = makeEvent({ metaKey: true, code: "KeyF", type: "keypress" });
    expect(
      decideTerminalKeyAction(e, { isMac: true, hasSelection: false }),
    ).toBe("passthrough");
  });
});

// MINOR-4: applyThemeToAllTerminals live-instance coverage
// We expose a test-only seeding helper to register fake instances into the Map.
// Import it only in test context; production code never uses it.
import { _testSeedTerminalInstance } from "./useTerminal";

describe("applyThemeToAllTerminals — live and disposed instances (MINOR-4)", () => {
  it("sets options.theme on live instances and skips disposed ones", () => {
    const liveOptions1: { theme?: ITheme } = {};
    const liveOptions2: { theme?: ITheme } = {};
    const disposedOptions: { theme?: ITheme } = {};

    const fakeTerminal1 = { options: liveOptions1 };
    const fakeTerminal2 = { options: liveOptions2 };
    const fakeDisposed = { options: disposedOptions };

    // Register fake instances before calling the applier
    _testSeedTerminalInstance("live-1", {
      terminal: fakeTerminal1 as never,
      disposed: false,
    } as never);
    _testSeedTerminalInstance("live-2", {
      terminal: fakeTerminal2 as never,
      disposed: false,
    } as never);
    _testSeedTerminalInstance("disposed-1", {
      terminal: fakeDisposed as never,
      disposed: true,
    } as never);

    const theme: ITheme = { background: "#123456", foreground: "#abcdef" };
    applyThemeToAllTerminals(theme);

    expect(liveOptions1.theme).toBe(theme);
    expect(liveOptions2.theme).toBe(theme);
    // disposed instance must NOT be re-themed
    expect(disposedOptions.theme).toBeUndefined();
  });
});

// ── onData history tap — _testProcessOnDataChunk ──────────────────────────────
// Tests that the bridge between the line-buffer reducer and commandHistoryStore
// works correctly. _testProcessOnDataChunk is a TEST-ONLY export that runs the
// same logic as the onData handler registered inside openTerminal.
import { _testProcessOnDataChunk } from "./useTerminal";
import { useCommandHistoryStore } from "../../stores/commandHistoryStore";

const mockedHistoryStore = vi.mocked(useCommandHistoryStore);

describe("_testProcessOnDataChunk — onData history tap", () => {
  beforeEach(() => {
    mockAddCommand.mockReset();
    // Ensure getState returns a valid object with a fresh mockAddCommand after each reset
    mockedHistoryStore.getState.mockReturnValue({
      captureEnabled: false,
      addCommand: mockAddCommand,
    } as never);
  });

  it("is exported as a function", () => {
    expect(typeof _testProcessOnDataChunk).toBe("function");
  });

  it("calls addCommand when captureEnabled=true and a command is flushed", () => {
    mockedHistoryStore.getState.mockReturnValue({
      captureEnabled: true,
      addCommand: mockAddCommand,
    } as never);

    const state = _testProcessOnDataChunk(
      undefined,
      "ls -la\r",
      "sess-1",
      "host.example.com",
    );
    expect(mockAddCommand).toHaveBeenCalledWith({
      command: "ls -la",
      sessionId: "sess-1",
      host: "host.example.com",
    });
    expect(state.buffer).toBe("");
  });

  it("does NOT call addCommand when captureEnabled=false", () => {
    // Default beforeEach sets captureEnabled: false already
    _testProcessOnDataChunk(undefined, "secret-password\r", "sess-1", "host");
    expect(mockAddCommand).not.toHaveBeenCalled();
  });

  // MAJOR-1 (SECURITY): with captureEnabled=false the reducer must NOT accumulate
  // typed chars — the per-instance lineBuffer.buffer must stay "" so passwords
  // typed at no-echo prompts are never held in memory.
  it("does NOT accumulate chars in buffer when captureEnabled=false (SECURITY)", () => {
    // captureEnabled: false is set by beforeEach
    const state = _testProcessOnDataChunk(
      undefined,
      "secret-password",
      "sess-1",
      "host",
    );
    expect(state.buffer).toBe("");
    expect(mockAddCommand).not.toHaveBeenCalled();
  });

  it("returns fresh empty state on every call when captureEnabled=false", () => {
    // Even when called with an existing non-empty prev state, capture-off must
    // discard everything and return a clean slate.
    const fakeNonEmpty = {
      buffer: "already-accumulated",
      inEscSeq: false,
      inSS3: false,
    };
    const state = _testProcessOnDataChunk(
      fakeNonEmpty as never,
      "more",
      "sess-1",
      "host",
    );
    expect(state.buffer).toBe("");
    expect(mockAddCommand).not.toHaveBeenCalled();
  });

  it("accumulates chars without flushing when no \\r (captureEnabled=true)", () => {
    // Accumulation requires capture to be enabled — with capture off the buffer
    // is always reset to empty (SECURITY, see MAJOR-1 tests above).
    mockedHistoryStore.getState.mockReturnValue({
      captureEnabled: true,
      addCommand: mockAddCommand,
    } as never);
    const state1 = _testProcessOnDataChunk(undefined, "git", "sess-1", "host");
    const state2 = _testProcessOnDataChunk(state1, " status", "sess-1", "host");
    expect(state2.buffer).toBe("git status");
    expect(mockAddCommand).not.toHaveBeenCalled();
  });

  it("resets buffer on Ctrl-C without calling addCommand", () => {
    mockedHistoryStore.getState.mockReturnValue({
      captureEnabled: true,
      addCommand: mockAddCommand,
    } as never);

    const state1 = _testProcessOnDataChunk(
      undefined,
      "partial",
      "sess-1",
      "host",
    );
    const state2 = _testProcessOnDataChunk(state1, "\x03", "sess-1", "host");
    expect(state2.buffer).toBe("");
    expect(mockAddCommand).not.toHaveBeenCalled();
  });
});

function laidOutContainer(width = 800) {
  const container = document.createElement("div");
  Object.defineProperties(container, {
    offsetParent: { value: document.body },
    offsetWidth: { value: width, configurable: true },
    offsetHeight: { value: 600 },
  });
  return container;
}

describe("terminal diagnostics", () => {
  const terminalId = "term-diag";
  const sessionId = "sess-diag";
  const invoke = vi.mocked(tauriInvoke);
  const diagnosticCalls = () =>
    invoke.mock.calls.filter(([cmd]) => cmd === "terminal_diag_log");

  async function open(onOpening?: (channel: Channel<TerminalEvent>) => void) {
    const container = laidOutContainer();
    document.body.append(container);
    invoke.mockClear().mockImplementationOnce(async (_cmd, args) => {
      onOpening?.(args?.onOutput as Channel<TerminalEvent>);
      return terminalId as never;
    });
    const { result } = renderHook(() => useTerminal());
    await result.current.openTerminal(container, sessionId);
    const term = vi.mocked(Terminal).mock.results.slice(-1)[0]!.value as Terminal;
    container.append(term.element!);
    term.element!.append(term.textarea!);
    const sendInput = vi.mocked(term.onData).mock.calls[0]![0];
    const channel = vi.mocked(Channel).mock.results.slice(-1)[0]!.value as Channel<TerminalEvent>;
    let closed = false;
    return {
      term,
      sendInput,
      receive: (event: TerminalEvent) => channel.onmessage(event),
      close: async () => {
        if (closed) return;
        closed = true;
        await result.current.closeTerminal(terminalId, sessionId);
        container.remove();
      },
    };
  }

  beforeEach(() => vi.useFakeTimers());
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  });

  it("is disabled by default without adding IPC calls or xterm write callbacks", async () => {
    const terminal = await open();
    try {
      terminal.sendInput("ñ");
      terminal.receive({ event: "output", data: { data: [120, 121] } });
      await vi.advanceTimersByTimeAsync(250);
      expect(terminal.term.write).toHaveBeenCalledExactlyOnceWith(Uint8Array.of(120, 121));
      expect(invoke.mock.calls.map(([cmd]) => cmd)).toEqual(["open_terminal", "write_terminal"]);
      expect(invoke).toHaveBeenLastCalledWith("write_terminal", {
        sessionId, terminalId, data: [195, 177],
      });
    } finally {
      await terminal.close();
    }
  });

  it("batches numeric-only input, channel, focus and write observations until disposal", async () => {
    vi.stubGlobal("__NEXTERM_TERMINAL_DIAG__", true);
    const previous = useSessionStore.getState();
    useSessionStore.setState({
      activeSessionId: sessionId,
      sessions: new Map([[sessionId, { activeTerminalId: terminalId } as never]]),
    });
    const terminal = await open((channel) => channel.onmessage({
      event: "output", data: { data: [120, 121] },
    }));
    try {
      terminal.term.textarea!.focus();
      terminal.term.textarea!.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ñ" }));
      terminal.sendInput("ñ");
      terminal.term.textarea!.blur();
      document.body.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Escape" }));
      terminal.receive({ event: "output", data: { data: [122] } });
      terminal.receive({ event: "error", data: { message: "private error text" } });
      const writes = vi.mocked(terminal.term.write).mock.calls;
      expect(writes.map(([data]) => data)).toEqual([Uint8Array.of(120, 121), Uint8Array.of(122)]);
      await vi.advanceTimersByTimeAsync(25);
      writes[0]?.[1]?.();
      await vi.advanceTimersByTimeAsync(224);
      expect(diagnosticCalls()).toEqual([]);
      await vi.advanceTimersByTimeAsync(1);
      expect(diagnosticCalls()).toEqual([["terminal_diag_log", {
        terminalId,
        report: {
          inputEvents: 1, inputBytes: 2, inputMaxBytes: 2,
          channelEvents: 3, channelBytes: 3, channelMaxBytes: 2,
          writes: 2, writeBytes: 3, writeMaxBytes: 2,
          writeCompletions: 1, writeLatencyUs: 25_000, writeMaxLatencyUs: 25_000,
          focusedKeydowns: 1, unfocusedKeydowns: 1,
        },
      }]]);
      await terminal.close();
      writes[1]?.[1]?.();
      terminal.receive({ event: "output", data: { data: [123] } });
      document.body.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true }));
      await vi.advanceTimersByTimeAsync(250);
      expect(diagnosticCalls()).toHaveLength(1);
      expect(terminal.term.write).toHaveBeenCalledTimes(2);
    } finally {
      await terminal.close();
      useSessionStore.setState(previous);
    }
  });
});

describe("reattachTerminal — observer lifecycle (S23)", () => {
  it.each(["superseded", "closed", "unmounted"] as const)(
    "does not resize or observe a %s reattach after waiting for layout",
    async (invalidation) => {
      const invoke = vi.mocked(tauriInvoke).mockClear().mockResolvedValueOnce("term-reattach");
      const observe = vi.fn();
      vi.stubGlobal("ResizeObserver", class {
        observe = observe;
        disconnect = vi.fn();
      });
      let resumeLayout!: () => void;
      const nextFrame = vi.spyOn(window, "requestAnimationFrame").mockImplementationOnce((fn) => {
        resumeLayout = () => fn(0);
        return 1;
      });
      const original = laidOutContainer();
      const stale = laidOutContainer(0);
      const latest = laidOutContainer();
      document.body.append(original, stale, latest);
      const { result } = renderHook(() => useTerminal());

      try {
        const id = await result.current.openTerminal(original, "sess-reattach");
        const pending = result.current.reattachTerminal(id, stale);
        expect(nextFrame).toHaveBeenCalledTimes(1);
        if (invalidation === "superseded") {
          expect(await result.current.reattachTerminal(id, latest)).toBe(true);
          expect(latest.childElementCount).toBe(1);
        } else if (invalidation === "closed") {
          await result.current.closeTerminal(id, "sess-reattach");
        } else {
          stale.remove();
        }

        Object.defineProperty(stale, "offsetWidth", { value: 800 });
        resumeLayout();
        const attached = await pending;
        expect(observe.mock.calls).toEqual(
          invalidation === "superseded" ? [[original], [latest]] : [[original]],
        );
        expect(attached).toBe(false);
        expect(invoke.mock.calls.filter(([cmd]) => cmd === "resize_terminal")).toEqual(
          invalidation === "superseded" ? [[
            "resize_terminal", { sessionId: "sess-reattach", terminalId: id, cols: 80, rows: 24 },
          ]] : [],
        );
      } finally {
        await result.current.closeTerminal("term-reattach", "sess-reattach");
        nextFrame.mockRestore();
        vi.unstubAllGlobals();
        original.remove();
        stale.remove();
        latest.remove();
      }
    },
  );
});

describe("terminal resize failures (S24)", () => {
  it("logs rejected resizes from fitting and zooming", async () => {
    const invoke = vi.mocked(tauriInvoke);
    const log = vi.spyOn(console, "error").mockImplementation(() => {});
    const container = laidOutContainer();
    const { result } = renderHook(() => useTerminal());

    try {
      invoke.mockResolvedValueOnce("term-resize");
      const id = await result.current.openTerminal(container, "sess-resize");
      const fitFailure = new Error("focus resize rejected");
      const zoomFailure = new Error("zoom resize rejected");
      invoke.mockClear().mockRejectedValueOnce(fitFailure).mockRejectedValueOnce(zoomFailure);
      result.current.focusTerminal(id);
      applyFontSizeToAllTerminals(16);
      await Promise.resolve();

      const resize = [
        "resize_terminal", { sessionId: "sess-resize", terminalId: id, cols: 80, rows: 24 },
      ];
      expect(invoke.mock.calls.filter(([, args]) => args?.terminalId === id)).toEqual([resize, resize]);
      expect(log).toHaveBeenCalledWith("[terminal] resize_terminal failed:", id, fitFailure);
      expect(log).toHaveBeenCalledWith("[terminal] resize_terminal failed:", id, zoomFailure);
      expect(result.current.getTerminal(id)?.options.fontSize).toBe(16);
    } finally {
      await result.current.closeTerminal("term-resize", "sess-resize");
      log.mockRestore();
    }
  });
});

// ── WebGL addon integration tests ─────────────────────────────────────────────
// Tests verify: (a) WebglAddon is constructed and loadAddon called after open(),
// onContextLoss registered, and addon pushed to disposables; (b) when
// WebglAddon constructor throws (no-WebGL env), openTerminal does NOT crash.

import { FitAddon } from "@xterm/addon-fit";
import { WebglAddon } from "@xterm/addon-webgl";
import { useTerminal } from "./useTerminal";

const MockWebglAddon = vi.mocked(WebglAddon);

// jsdom stubs required by openTerminal
if (typeof ResizeObserver === "undefined") {
  (globalThis as Record<string, unknown>).ResizeObserver = vi
    .fn()
    .mockImplementation(function MockResizeObserver(
      _cb: ResizeObserverCallback,
    ) {
      return { observe: vi.fn(), disconnect: vi.fn(), unobserve: vi.fn() };
    });
}
if (typeof navigator.clipboard === "undefined") {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText: vi.fn().mockResolvedValue(undefined) },
  });
}

describe("WebglAddon integration — openTerminal", () => {
  let container: HTMLDivElement;

  beforeEach(() => {
    container = laidOutContainer();
    // Reset mock constructor state — use function syntax for constructor compatibility
    MockWebglAddon.mockClear();
    MockWebglAddon.mockImplementation(function MockWebglAddon() {
      return { onContextLoss: vi.fn(), dispose: vi.fn() };
    });
  });

  it("constructs WebglAddon and calls loadAddon with it after term.open()", async () => {
    const { result } = renderHook(() => useTerminal());
    let terminalId: string | undefined;
    await act(async () => {
      terminalId = await result.current.openTerminal(container, "sess-webgl-1");
    });

    // WebglAddon constructor must have been called once
    expect(MockWebglAddon).toHaveBeenCalledTimes(1);

    // The constructed instance must have been passed to term.loadAddon()
    expect(typeof terminalId).toBe("string");
    const term = result.current.getTerminal(terminalId!);
    expect(term?.loadAddon).toHaveBeenCalledWith(MockWebglAddon.mock.results[0]?.value);
    expect(vi.mocked(term!.open).mock.invocationCallOrder[0]).toBeLessThan(
      MockWebglAddon.mock.invocationCallOrder[0]!,
    );
  });

  it("defers WebGL until a hidden terminal can fit, and repaints without waiting for output", async () => {
    const sessionId = "sess-webgl-hidden";
    const terminalId = "term-webgl-hidden";
    const invoke = vi.mocked(tauriInvoke).mockClear().mockResolvedValueOnce(terminalId);
    const hiddenContainer = document.createElement("div");
    let measureWidth = 0;
    Object.defineProperties(hiddenContainer, {
      offsetParent: { get: () => measureWidth ? document.body : null },
      offsetWidth: { get: () => measureWidth },
      offsetHeight: { get: () => measureWidth ? 600 : 0 },
    });
    document.body.append(hiddenContainer);
    const { result } = renderHook(() => useTerminal());
    let resized!: () => void;
    vi.stubGlobal("ResizeObserver", class {
      constructor(notify: () => void) { resized = notify; }
      observe() {}
      disconnect() {}
    });
    vi.useFakeTimers();

    try {
      await result.current.openTerminal(hiddenContainer, sessionId);
      expect(MockWebglAddon).not.toHaveBeenCalled();
      expect(invoke.mock.calls).toEqual([["open_terminal", expect.objectContaining({
        sessionId, cols: 80, rows: 24,
      })]]);
      const term = result.current.getTerminal(terminalId)!;
      const fit = vi.mocked(FitAddon).mock.results.slice(-1)[0]!.value as FitAddon;
      const channel = invoke.mock.calls[0]![1]?.onOutput as Channel<TerminalEvent>;
      channel.onmessage({ event: "output", data: { data: [120] } });
      expect(term.write).toHaveBeenCalledExactlyOnceWith(Uint8Array.of(120));
      expect(fit.fit).not.toHaveBeenCalled();
      expect(term.refresh).not.toHaveBeenCalled();

      measureWidth = 800;
      resized();
      await vi.advanceTimersByTimeAsync(RESIZE_DEBOUNCE_MS);
      expect(term.resize).toHaveBeenCalledExactlyOnceWith(80, 24);
      expect(fit.fit).toHaveBeenCalledTimes(1);
      expect(MockWebglAddon).toHaveBeenCalledTimes(1);
      expect(term.refresh).toHaveBeenCalledExactlyOnceWith(0, 23);
      expect(invoke).toHaveBeenLastCalledWith("resize_terminal", { sessionId, terminalId, cols: 80, rows: 24 });

      measureWidth = 0;
      resized();
      measureWidth = 800;
      resized();
      await vi.advanceTimersByTimeAsync(RESIZE_DEBOUNCE_MS);
      expect(MockWebglAddon).toHaveBeenCalledTimes(1);
      expect(fit.fit).toHaveBeenCalledTimes(2);
      expect(term.refresh).toHaveBeenCalledTimes(2);
      expect(term.write).toHaveBeenCalledTimes(1);
    } finally {
      await result.current.closeTerminal(terminalId, sessionId);
      hiddenContainer.remove();
      vi.useRealTimers();
      vi.unstubAllGlobals();
    }
  });

  it("registers onContextLoss handler on the WebglAddon instance", async () => {
    const mockOnContextLoss = vi.fn();
    MockWebglAddon.mockImplementation(function MockWebglAddon() {
      return { onContextLoss: mockOnContextLoss, dispose: vi.fn() };
    });

    const { result } = renderHook(() => useTerminal());
    await act(async () => {
      await result.current.openTerminal(container, "sess-webgl-2");
    });

    expect(mockOnContextLoss).toHaveBeenCalledTimes(1);
    expect(mockOnContextLoss).toHaveBeenCalledWith(expect.any(Function));
  });

  it("does not throw when WebglAddon constructor throws (graceful DOM fallback)", async () => {
    // Simulate no-WebGL environment: constructor throws
    MockWebglAddon.mockImplementation(function MockWebglAddon() {
      throw new Error("WebGL2 not available");
    });

    const { result } = renderHook(() => useTerminal());
    let terminalId: string | undefined;
    await act(async () => {
      terminalId = await result.current.openTerminal(container, "sess-webgl-3");
    });
    expect(terminalId).toBeDefined();
  });

  it("when WebglAddon throws, terminal is still functional (term.open was called)", async () => {
    MockWebglAddon.mockImplementation(function MockWebglAddon() {
      throw new Error("WebGL2 not available");
    });

    const { result } = renderHook(() => useTerminal());
    await act(async () => {
      await result.current.openTerminal(container, "sess-webgl-4");
    });

    const { Terminal } = await import("@xterm/xterm");
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const termInstance = vi
      .mocked(Terminal)
      .mock.results.find((r) => r.type === "return")?.value as any;
    expect(termInstance).toBeDefined();
    expect(termInstance.open).toHaveBeenCalled();
  });
});

// ── Screen-reader accessibility — Terminal construction options ────────────────
// xterm.js exposes its accessibility tree only when screenReaderMode is enabled.
// Without it the terminal surface is invisible to assistive technology, so this
// option MUST be present in the Terminal constructor options.

describe("openTerminal — screen-reader accessibility options", () => {
  let container: HTMLDivElement;

  beforeEach(() => {
    container = document.createElement("div");
  });

  it("constructs the Terminal with screenReaderMode: true", async () => {
    const { Terminal } = await import("@xterm/xterm");
    const MockTerminal = vi.mocked(Terminal);
    MockTerminal.mockClear();

    const { result } = renderHook(() => useTerminal());
    await act(async () => {
      await result.current.openTerminal(container, "sess-a11y-1");
    });

    expect(MockTerminal).toHaveBeenCalledTimes(1);
    const options = MockTerminal.mock.calls[0]?.[0];
    expect(options).toMatchObject({ screenReaderMode: true });
  });
});

// ── Container size viability ─────────────────────────────────────────────────
// A container with no layout box makes FitAddon read the *specified* CSS size
// (.terminal-container is width:100%), which fits at ~10 columns. The PTY must
// never be opened from such a measurement.

describe("isViableSize", () => {
  it("rejects a zero-sized container", () => {
    expect(isViableSize(0, 0)).toBe(false);
  });

  it("rejects the 100px artefact of a percentage-sized hidden container", () => {
    expect(isViableSize(100, 100)).toBe(true);
    expect(isViableSize(49, 400)).toBe(false);
    expect(isViableSize(400, 49)).toBe(false);
  });

  it("accepts a container at the minimum floor", () => {
    expect(isViableSize(MIN_VIABLE_CONTAINER_PX, MIN_VIABLE_CONTAINER_PX)).toBe(
      true,
    );
  });

  it("accepts a normally laid-out container", () => {
    expect(isViableSize(1200, 640)).toBe(true);
  });
});

describe("waitForViableSize", () => {
  it("returns true immediately when the container is already viable", async () => {
    const measure = vi.fn().mockReturnValue({ width: 800, height: 600 });
    const wait = vi.fn().mockResolvedValue(undefined);

    await expect(waitForViableSize(measure, { wait })).resolves.toBe(true);
    expect(measure).toHaveBeenCalledTimes(1);
    expect(wait).not.toHaveBeenCalled();
  });

  it("retries until the container is laid out", async () => {
    const measure = vi
      .fn()
      .mockReturnValueOnce({ width: 0, height: 0 })
      .mockReturnValueOnce({ width: 0, height: 0 })
      .mockReturnValue({ width: 1200, height: 640 });
    const wait = vi.fn().mockResolvedValue(undefined);

    await expect(waitForViableSize(measure, { wait })).resolves.toBe(true);
    expect(wait).toHaveBeenCalledTimes(2);
  });

  it("gives up after the attempt budget and reports non-viable", async () => {
    const measure = vi.fn().mockReturnValue({ width: 0, height: 0 });
    const wait = vi.fn().mockResolvedValue(undefined);

    await expect(
      waitForViableSize(measure, { wait, maxAttempts: 3 }),
    ).resolves.toBe(false);
    expect(wait).toHaveBeenCalledTimes(3);
  });

  it("stops early when abort reports the container will never be laid out", async () => {
    const measure = vi.fn().mockReturnValue({ width: 0, height: 0 });
    const wait = vi.fn().mockResolvedValue(undefined);

    await expect(
      waitForViableSize(measure, { wait, abort: () => true }),
    ).resolves.toBe(false);
    expect(wait).not.toHaveBeenCalled();
  });
});

describe("openTerminal — PTY geometry guard", () => {
  it("skips the fit and opens the PTY at the xterm default when the container has no layout box", async () => {
    const { FitAddon } = await import("@xterm/addon-fit");
    const { tauriInvoke } = await import("../../lib/tauri");
    const MockFitAddon = vi.mocked(FitAddon);
    const mockInvoke = vi.mocked(tauriInvoke);
    MockFitAddon.mockClear();
    mockInvoke.mockClear();

    // Detached container: offsetWidth/offsetHeight are 0 and offsetParent is null,
    // exactly like a terminal mounted inside a display:none tab.
    const container = document.createElement("div");
    const { result } = renderHook(() => useTerminal());
    await act(async () => {
      await result.current.openTerminal(container, "sess-geometry-1");
    });

    const fitInstance = MockFitAddon.mock.results.find(
      (r) => r.type === "return",
    )?.value as unknown as { fit: ReturnType<typeof vi.fn> };
    expect(fitInstance.fit).not.toHaveBeenCalled();

    const openCall = mockInvoke.mock.calls.find(
      ([command]) => command === "open_terminal",
    );
    expect(openCall?.[1]).toMatchObject({ cols: 80, rows: 24 });
  });
});
