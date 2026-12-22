// useGlobalShortcuts.test.ts — global keyboard shortcuts
//
// Covers session switching (mod+1..9, mod+shift+[ / ]) and the sidebar search
// focus event (mod+shift+k), including the terminal-focus exemption.

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook } from "@testing-library/react";

const mockSetActiveSession = vi.fn();
let mockState: {
  sessions: Map<string, unknown>;
  activeSessionId: string | null;
  setActiveSession: typeof mockSetActiveSession;
};

vi.mock("../stores/sessionStore", () => ({
  useSessionStore: { getState: () => mockState },
}));

import {
  useGlobalShortcuts,
  FOCUS_SEARCH_EVENT,
  QUICK_SWITCHER_EVENT,
} from "./useGlobalShortcuts";

function press(
  code: string,
  options: { shiftKey?: boolean; target?: Element } = {},
) {
  const event = new KeyboardEvent("keydown", {
    code,
    metaKey: true,
    ctrlKey: true,
    shiftKey: options.shiftKey ?? false,
    bubbles: true,
    cancelable: true,
  });
  (options.target ?? window).dispatchEvent(event);
  return event;
}

beforeEach(() => {
  vi.clearAllMocks();
  mockState = {
    sessions: new Map([
      ["s1", {}],
      ["s2", {}],
      ["s3", {}],
    ]),
    activeSessionId: "s1",
    setActiveSession: mockSetActiveSession,
  };
});

afterEach(() => {
  document.body.innerHTML = "";
});

describe("useGlobalShortcuts — session switching", () => {
  it("mod+2 activates the second session", () => {
    renderHook(() => useGlobalShortcuts());
    const event = press("Digit2");
    expect(mockSetActiveSession).toHaveBeenCalledWith("s2");
    expect(event.defaultPrevented).toBe(true);
  });

  it("mod+9 with fewer sessions does nothing", () => {
    renderHook(() => useGlobalShortcuts());
    const event = press("Digit9");
    expect(mockSetActiveSession).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
  });

  it("mod+shift+] moves to the next session", () => {
    renderHook(() => useGlobalShortcuts());
    press("BracketRight", { shiftKey: true });
    expect(mockSetActiveSession).toHaveBeenCalledWith("s2");
  });

  it("mod+shift+[ wraps around to the last session", () => {
    renderHook(() => useGlobalShortcuts());
    press("BracketLeft", { shiftKey: true });
    expect(mockSetActiveSession).toHaveBeenCalledWith("s3");
  });

  it("switches sessions even while a terminal has focus", () => {
    const terminal = document.createElement("div");
    terminal.className = "xterm";
    const textarea = document.createElement("textarea");
    terminal.appendChild(textarea);
    document.body.appendChild(terminal);

    renderHook(() => useGlobalShortcuts());
    press("Digit3", { target: textarea });
    expect(mockSetActiveSession).toHaveBeenCalledWith("s3");
  });

  it("stops listening after unmount", () => {
    const { unmount } = renderHook(() => useGlobalShortcuts());
    unmount();
    press("Digit2");
    expect(mockSetActiveSession).not.toHaveBeenCalled();
  });
});

describe("useGlobalShortcuts — sidebar search focus", () => {
  it("mod+shift+k dispatches the focus-search event", () => {
    const listener = vi.fn();
    window.addEventListener(FOCUS_SEARCH_EVENT, listener);
    renderHook(() => useGlobalShortcuts());

    const event = press("KeyK", { shiftKey: true });

    expect(listener).toHaveBeenCalledTimes(1);
    expect(event.defaultPrevented).toBe(true);
    window.removeEventListener(FOCUS_SEARCH_EVENT, listener);
  });

  it("mod+shift+k is left to xterm while a terminal has focus", () => {
    const terminal = document.createElement("div");
    terminal.className = "xterm";
    const textarea = document.createElement("textarea");
    terminal.appendChild(textarea);
    document.body.appendChild(terminal);

    const listener = vi.fn();
    window.addEventListener(FOCUS_SEARCH_EVENT, listener);
    renderHook(() => useGlobalShortcuts());

    const event = press("KeyK", { target: textarea, shiftKey: true });

    expect(listener).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
    window.removeEventListener(FOCUS_SEARCH_EVENT, listener);
  });
});

it("blocks all app navigation shortcuts under an ARIA modal, but not a hidden overlay", () => {
  const focus = vi.fn();
  const switcher = vi.fn();
  window.addEventListener(FOCUS_SEARCH_EVENT, focus);
  window.addEventListener(QUICK_SWITCHER_EVENT, switcher);
  try {
    renderHook(() => useGlobalShortcuts());
    const overlay = document.createElement("div");
    overlay.setAttribute("role", "alertdialog");
    overlay.setAttribute("aria-modal", "true");
    overlay.setAttribute("aria-label", "Critical update");
    document.body.append(overlay);
    for (const code of ["KeyK", "KeyP", "Digit2"]) press(code);
    press("KeyK", { shiftKey: true });
    press("BracketRight", { shiftKey: true });
    expect(switcher).not.toHaveBeenCalled();
    expect(focus).not.toHaveBeenCalled();
    expect(mockSetActiveSession).not.toHaveBeenCalled();
    overlay.style.display = "none";
    for (const code of ["KeyK", "KeyP", "Digit2"]) press(code);
    press("KeyK", { shiftKey: true });
    expect(switcher).toHaveBeenCalledTimes(2);
    expect(focus).toHaveBeenCalledOnce();
    expect(mockSetActiveSession).toHaveBeenCalledWith("s2");
  } finally {
    window.removeEventListener(FOCUS_SEARCH_EVENT, focus);
    window.removeEventListener(QUICK_SWITCHER_EVENT, switcher);
  }
});

describe("useGlobalShortcuts — quick switcher", () => {
  it("mod+k opens from a terminal but both switcher shortcuts are inert under a modal", () => {
    const terminal = document.createElement("textarea");
    terminal.className = "xterm";
    document.body.append(terminal);
    const listener = vi.fn();
    window.addEventListener(QUICK_SWITCHER_EVENT, listener);
    try {
      renderHook(() => useGlobalShortcuts());
      expect(press("KeyK", { target: terminal }).defaultPrevented).toBe(true);
      expect(listener).toHaveBeenCalledTimes(1);
      const modal = document.createElement("dialog");
      modal.open = true;
      document.body.append(modal);
      expect(press("KeyK", { target: modal }).defaultPrevented).toBe(false);
      expect(press("KeyP", { target: modal }).defaultPrevented).toBe(false);
      expect(listener).toHaveBeenCalledTimes(1);
    } finally {
      window.removeEventListener(QUICK_SWITCHER_EVENT, listener);
    }
  });

  it("mod+p dispatches the quick-switcher event", () => {
    const listener = vi.fn();
    window.addEventListener(QUICK_SWITCHER_EVENT, listener);
    renderHook(() => useGlobalShortcuts());

    const event = press("KeyP");

    expect(listener).toHaveBeenCalledTimes(1);
    expect(event.defaultPrevented).toBe(true);
    window.removeEventListener(QUICK_SWITCHER_EVENT, listener);
  });

  it("mod+p still opens the palette while a terminal has focus", () => {
    const terminal = document.createElement("div");
    terminal.className = "xterm";
    const textarea = document.createElement("textarea");
    terminal.appendChild(textarea);
    document.body.appendChild(terminal);

    const listener = vi.fn();
    window.addEventListener(QUICK_SWITCHER_EVENT, listener);
    renderHook(() => useGlobalShortcuts());

    const event = press("KeyP", { target: textarea });

    expect(listener).toHaveBeenCalledTimes(1);
    expect(event.defaultPrevented).toBe(true);
    window.removeEventListener(QUICK_SWITCHER_EVENT, listener);
  });

  it("mod+shift+p is left alone", () => {
    const listener = vi.fn();
    window.addEventListener(QUICK_SWITCHER_EVENT, listener);
    renderHook(() => useGlobalShortcuts());

    const event = press("KeyP", { shiftKey: true });

    expect(listener).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
    window.removeEventListener(QUICK_SWITCHER_EVENT, listener);
  });
});

describe("useGlobalShortcuts — non-shortcut keys", () => {
  it("ignores keys without the platform modifier", () => {
    renderHook(() => useGlobalShortcuts());
    window.dispatchEvent(
      new KeyboardEvent("keydown", { code: "Digit2", cancelable: true }),
    );
    expect(mockSetActiveSession).not.toHaveBeenCalled();
  });

  it("does nothing while disabled", () => {
    renderHook(() => useGlobalShortcuts(false));
    press("Digit2");
    expect(mockSetActiveSession).not.toHaveBeenCalled();
  });

  it("leaves the terminal zoom-reset shortcut alone", () => {
    renderHook(() => useGlobalShortcuts());
    const event = press("Digit0");
    expect(mockSetActiveSession).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(false);
  });
});
