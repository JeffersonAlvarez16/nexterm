// TerminalTabs.test.tsx — TDD: Rules-of-Hooks violation fix
//
// Bug: `if (!session) return null` sits BEFORE all hooks → hook count changes
// on session removal → React throws "Rendered fewer hooks than expected".
//
// Fix: all hooks run unconditionally; early return moves to just before JSX.

import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, act, fireEvent } from "@testing-library/react";
import { useSessionStore } from "../../stores/sessionStore";
import { useProfileStore } from "../../stores/profileStore";
import { useToastStore } from "../../stores/toastStore";
import { useTunnelStore } from "../../stores/tunnelStore";
import type { SessionEntry } from "../../stores/sessionStore";

// ─── Mocks ───────────────────────────────────────────────────────────────────

// Mock tauri — TerminalTabs → useTerminal → tauriInvoke
vi.mock("../../lib/tauri", () => ({
  tauriInvoke: vi.fn().mockResolvedValue(undefined),
}));

// Mock @tauri-apps/api/core (Channel, etc.)
vi.mock("@tauri-apps/api/core", () => ({
  Channel: vi.fn().mockImplementation(() => ({
    onmessage: null,
  })),
  invoke: vi.fn().mockResolvedValue(undefined),
}));

// Mock xterm — heavy native module, not needed in unit tests
vi.mock("@xterm/xterm", () => ({
  Terminal: vi.fn().mockImplementation(() => ({
    loadAddon: vi.fn(),
    open: vi.fn(),
    fit: vi.fn(),
    cols: 80,
    rows: 24,
    onData: vi.fn(),
    onBinary: vi.fn(),
    focus: vi.fn(),
    dispose: vi.fn(),
    write: vi.fn(),
    writeln: vi.fn(),
    element: document.createElement("div"),
  })),
}));

vi.mock("@xterm/addon-fit", () => ({
  FitAddon: vi.fn().mockImplementation(() => ({
    fit: vi.fn(),
    dispose: vi.fn(),
  })),
}));

vi.mock("@xterm/addon-web-links", () => ({
  WebLinksAddon: vi.fn().mockImplementation(() => ({
    dispose: vi.fn(),
  })),
}));

vi.mock("@xterm/addon-search", () => ({
  SearchAddon: vi.fn().mockImplementation(() => ({
    activate: vi.fn(),
    dispose: vi.fn(),
    findNext: vi.fn().mockReturnValue(false),
    findPrevious: vi.fn().mockReturnValue(false),
    onDidChangeResults: vi.fn(),
  })),
}));

vi.mock("@xterm/addon-webgl", () => ({
  WebglAddon: vi.fn().mockImplementation(() => ({
    onContextLoss: vi.fn(),
    dispose: vi.fn(),
  })),
}));

// Mock TerminalView — we only care about TerminalTabs rendering the shell
vi.mock("./TerminalView", () => ({
  TerminalView: ({ active }: { active: boolean }) => (
    <div data-testid="terminal-view" data-active={active} />
  ),
}));

// Mock i18n
vi.mock("../../lib/i18n", () => ({
  useI18n: () => ({ t: (k: string) => k }),
}));

// Spy on useTerminal helpers while keeping the rest of the hook real
const { mockClearTerminal, mockGetTerminalBufferText } = vi.hoisted(() => ({
  mockClearTerminal: vi.fn(),
  mockGetTerminalBufferText: vi.fn(),
}));
vi.mock("./useTerminal", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./useTerminal")>();
  return {
    ...actual,
    clearTerminal: mockClearTerminal,
    getTerminalBufferText: mockGetTerminalBufferText,
  };
});

const { mockSave } = vi.hoisted(() => ({
  mockSave: vi.fn(),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({
  save: mockSave,
}));

const { mockWriteTextFile } = vi.hoisted(() => ({
  mockWriteTextFile: vi.fn(),
}));
vi.mock("@tauri-apps/plugin-fs", () => ({
  writeTextFile: mockWriteTextFile,
}));

// Mock clipboard — jsdom does not implement it.
Object.defineProperty(navigator, "clipboard", {
  configurable: true,
  value: { writeText: vi.fn().mockResolvedValue(undefined) },
});

// ─── Helpers ─────────────────────────────────────────────────────────────────

function makeSession(id: string): SessionEntry {
  return {
    id,
    profileId: "profile-1",
    profileName: "Test Server",
    host: "192.168.1.1:22",
    userId: "user-1",
    username: "admin",
    port: 22,
    connectedAt: Date.now() - 5000,
    state: "connected",
    terminals: [
      {
        id: "term-1",
        label: "Terminal 1",
        sessionId: id,
        reactKey: "rk-1",
      },
    ],
    activeTerminalId: "term-1",
  };
}

function makeProfile(
  overrides: Partial<import("../../lib/types").ConnectionProfile> = {},
): import("../../lib/types").ConnectionProfile {
  return {
    id: "profile-1",
    name: "Test Box",
    host: "192.168.1.1",
    port: 22,
    users: [],
    tunnels: [],
    createdAt: new Date().toISOString(),
    updatedAt: new Date().toISOString(),
    ...overrides,
  };
}

// ─── Import TerminalTabs AFTER mocks ─────────────────────────────────────────
// eslint-disable-next-line import/first
import { TerminalTabs } from "./TerminalTabs";
import { SessionViewToggle } from "./SessionViewToggle";

// ─── Store reset helper ───────────────────────────────────────────────────────
function resetStore() {
  useSessionStore.setState({
    sessions: new Map(),
    activeSessionId: null,
  });
}

// ─── Tests ───────────────────────────────────────────────────────────────────

describe("TerminalTabs — Rules-of-Hooks fix", () => {
  beforeEach(() => {
    resetStore();
  });

  afterEach(() => {
    resetStore();
  });

  it("renders the tab bar when a session is present", () => {
    const session = makeSession("sid-1");
    useSessionStore.setState({
      sessions: new Map([["sid-1", session]]),
      activeSessionId: "sid-1",
    });

    render(<TerminalTabs sessionId="sid-1" />);

    // Tab bar should be present
    expect(document.querySelector(".terminal-tabbar")).not.toBeNull();

    // Connection info bar shows host
    expect(screen.getByText(/admin@192\.168\.1\.1/)).toBeInTheDocument();

    // TerminalView rendered for the tab
    expect(screen.getAllByTestId("terminal-view").length).toBeGreaterThan(0);
  });

  it("keeps the three view controls and the selected tab legible when the viewport is hidden", async () => {
    const session = makeSession("sid-1");
    useSessionStore.setState({ sessions: new Map([[session.id, session]]) });
    const globalsCss = readFileSync(resolve(process.cwd(), "src/styles/globals.css"), "utf8");
    const shellCss = readFileSync(resolve(process.cwd(), "src/styles/shell.css"), "utf8");
    const style = document.createElement("style");
    style.textContent = `${globalsCss}\n${shellCss}`;
    document.head.append(style);
    try {
      await act(async () => {
        render(
          <div className="shell-main-panel">
            <TerminalTabs
              sessionId={session.id}
              viewsHidden
              viewSwitch={<SessionViewToggle workspaceKey="profile-1:user-1" mainView="files" />}
            />
          </div>,
        );
      });

      for (const view of ["terminal", "files", "editor"]) {
        const label = `view.${view}`;
        const button = screen.getByRole("button", { name: label, pressed: view === "files" });
        const icon = button.querySelector("svg");
        expect(button).toHaveAttribute("title", label);
        expect(getComputedStyle(button).width).toBe("28px");
        expect(getComputedStyle(button).height).toBe("28px");
        expect(icon).toHaveAttribute("width", "16");
        expect(icon).toHaveAttribute("height", "16");
        expect(icon).toHaveAttribute("stroke-width", "1.75");
        expect(icon).toHaveAttribute("aria-hidden", "true");
      }
      const tab = screen.getByRole("tab", { name: "Terminal 1", selected: true });
      expect(tab).toHaveTextContent("Terminal 1");
      expect(getComputedStyle(tab).height).toBe("28px");
      expect(screen.getByRole("button", { name: "terminal.moreActions" })).toBeVisible();
      expect(screen.getByTestId("terminal-view")).not.toBeVisible();
      expect(globalsCss).toMatch(/\.session-view-toggle-btn-active\s*\{\s*background-color: var\(--accent-wash\);\s*color: var\(--accent\);\s*\}/);
      expect(shellCss).toMatch(/\.shell-main-panel \.terminal-tab-active\s*\{[^}]*background: var\(--accent-wash\)/);
      for (const control of ["session-view-toggle-btn", "terminal-tab"]) {
        expect(globalsCss).toMatch(new RegExp(`\\.${control}:focus-visible\\s*\\{\\s*outline: 2px solid var\\(--focus-ring\\)`));
      }
    } finally {
      style.remove();
    }
  });

  it("returns null without throwing when session is deleted (hooks-violation fix)", () => {
    const session = makeSession("sid-2");
    useSessionStore.setState({
      sessions: new Map([["sid-2", session]]),
      activeSessionId: "sid-2",
    });

    const { rerender, container } = render(<TerminalTabs sessionId="sid-2" />);
    expect(container.querySelector(".terminal-tabs")).not.toBeNull();

    // Remove the session from the store — before the fix this triggers
    // "Rendered fewer hooks than expected" because the early return cut the
    // hook chain.
    act(() => {
      useSessionStore.setState({
        sessions: new Map(),
        activeSessionId: null,
      });
    });

    // Rerender with the same sessionId (now invalid) — MUST NOT throw.
    expect(() => rerender(<TerminalTabs sessionId="sid-2" />)).not.toThrow();

    // And the component should render nothing (null)
    expect(container.querySelector(".terminal-tabs")).toBeNull();
  });

  it("shows the new-tab button when a session exists", () => {
    const session = makeSession("sid-3");
    useSessionStore.setState({
      sessions: new Map([["sid-3", session]]),
      activeSessionId: "sid-3",
    });

    render(<TerminalTabs sessionId="sid-3" />);
    const newTabBtn = document.querySelector(".terminal-tab-new");
    expect(newTabBtn).not.toBeNull();
  });
});

describe("TerminalTabs — inline tab rename", () => {
  beforeEach(() => {
    resetStore();
    const session = makeSession("sid-r");
    useSessionStore.setState({
      sessions: new Map([["sid-r", session]]),
      activeSessionId: "sid-r",
    });
  });

  afterEach(() => {
    resetStore();
  });

  const getTabLabel = () =>
    useSessionStore.getState().sessions.get("sid-r")!.terminals[0]!.label;

  function openRenameInput() {
    render(<TerminalTabs sessionId="sid-r" />);
    const label = document.querySelector(".terminal-tab-label")!;
    act(() => {
      label.dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    });
    return document.querySelector<HTMLInputElement>(".terminal-tab-rename")!;
  }

  it("double-click swaps the label for an input seeded with the current name", () => {
    const input = openRenameInput();
    expect(input).not.toBeNull();
    expect(input.value).toBe("Terminal 1");
  });

  it("Enter commits the new label to the store", () => {
    const input = openRenameInput();
    act(() => {
      fireEvent.change(input, { target: { value: "deploy box" } });
      fireEvent.keyDown(input, { key: "Enter" });
    });
    expect(getTabLabel()).toBe("deploy box");
    expect(document.querySelector(".terminal-tab-rename")).toBeNull();
  });

  it("Escape cancels and keeps the previous label", () => {
    const input = openRenameInput();
    act(() => {
      fireEvent.change(input, { target: { value: "ignored" } });
      fireEvent.keyDown(input, { key: "Escape" });
    });
    expect(getTabLabel()).toBe("Terminal 1");
    expect(document.querySelector(".terminal-tab-rename")).toBeNull();
  });

  it("blur commits the draft", () => {
    const input = openRenameInput();
    act(() => {
      fireEvent.change(input, { target: { value: "logs" } });
      fireEvent.blur(input);
    });
    expect(getTabLabel()).toBe("logs");
  });
});

describe("TerminalTabs — info bar", () => {
  const sessionId = "281ddd80-1111-2222-3333-444444444444";

  beforeEach(() => {
    resetStore();
    vi.clearAllMocks();
    useSessionStore.setState({
      sessions: new Map([[sessionId, makeSession(sessionId)]]),
      activeSessionId: sessionId,
    });
    render(<TerminalTabs sessionId={sessionId} />);
  });

  afterEach(() => {
    resetStore();
  });

  const chip = () =>
    document.querySelector<HTMLButtonElement>(".terminal-infobar-chip")!;

  it("copies user@host to the clipboard when the host chip is clicked", () => {
    act(() => {
      fireEvent.click(chip());
    });
    expect(navigator.clipboard.writeText).toHaveBeenCalledWith(
      "admin@192.168.1.1:22",
    );
  });

  it("shows the copied label and reverts it after the feedback delay", () => {
    vi.useFakeTimers();
    try {
      act(() => {
        fireEvent.click(chip());
      });
      expect(chip().textContent).toContain("terminal.copied");

      act(() => {
        vi.advanceTimersByTime(1500);
      });
      expect(chip().textContent).toContain("admin@192.168.1.1:22");
      expect(chip().textContent).not.toContain("terminal.copied");
    } finally {
      vi.useRealTimers();
    }
  });

  it("clears the active terminal from the overflow menu", () => {
    // Clear moved into the bar's overflow menu, so it takes two steps now.
    act(() => {
      fireEvent.click(
        document.querySelector<HTMLButtonElement>(".terminal-infobar-action")!,
      );
    });
    act(() => {
      fireEvent.click(
        screen.getByRole("menuitem", { name: "terminal.clearTerminal" }),
      );
    });
    expect(mockClearTerminal).toHaveBeenCalledWith("term-1");
  });

  it("closes the overflow menu on Escape", () => {
    act(() => {
      fireEvent.click(
        document.querySelector<HTMLButtonElement>(".terminal-infobar-action")!,
      );
    });
    expect(screen.getByRole("menu")).toBeInTheDocument();
    act(() => {
      fireEvent.keyDown(document, { key: "Escape" });
    });
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("keeps the session id out of the visible text", () => {
    expect(screen.queryByText(/281ddd80/)).toBeNull();
    expect(chip().getAttribute("title")).toContain(sessionId);
  });
});

describe("TerminalTabs — Environment Tagging", () => {
  const sessionId = "env-session-id";

  beforeEach(() => {
    resetStore();
    vi.clearAllMocks();
    useSessionStore.setState({
      sessions: new Map([[sessionId, makeSession(sessionId)]]),
      activeSessionId: sessionId,
    });
  });

  it("renders PROD badge when profile environment is production", () => {
    useProfileStore.setState({
      profiles: [makeProfile({ name: "Prod Box", environment: "production" })],
    });

    render(<TerminalTabs sessionId={sessionId} />);
    const badge = document.querySelector(".terminal-env-badge-production");
    expect(badge).not.toBeNull();
    expect(badge?.textContent).toBe("PROD");
  });

  it("renders STAGE badge when profile environment is staging", () => {
    useProfileStore.setState({
      profiles: [makeProfile({ name: "Staging Box", environment: "staging" })],
    });

    render(<TerminalTabs sessionId={sessionId} />);
    const badge = document.querySelector(".terminal-env-badge-staging");
    expect(badge).not.toBeNull();
    expect(badge?.textContent).toBe("STAGE");
  });

  it("renders DEV badge when profile environment is development", () => {
    useProfileStore.setState({
      profiles: [makeProfile({ name: "Dev Box", environment: "development" })],
    });

    render(<TerminalTabs sessionId={sessionId} />);
    const badge = document.querySelector(".terminal-env-badge-development");
    expect(badge).not.toBeNull();
    expect(badge?.textContent).toBe("DEV");
  });

  it("does not render badge when environment is undefined", () => {
    useProfileStore.setState({
      profiles: [makeProfile({ name: "Plain Box" })],
    });

    render(<TerminalTabs sessionId={sessionId} />);
    expect(document.querySelector(".terminal-env-badge")).toBeNull();
  });
});

describe("TerminalTabs — Terminal Log Export", () => {
  const sessionId = "export-session-id";

  beforeEach(() => {
    resetStore();
    vi.clearAllMocks();
    useSessionStore.setState({
      sessions: new Map([[sessionId, makeSession(sessionId)]]),
      activeSessionId: sessionId,
    });
  });

  it("exports terminal buffer to file on click", async () => {
    mockGetTerminalBufferText.mockReturnValue("line 1\nline 2\nline 3");
    mockSave.mockResolvedValue("/path/to/exported.log");
    mockWriteTextFile.mockResolvedValue(undefined);

    render(<TerminalTabs sessionId={sessionId} />);

    act(() => {
      fireEvent.click(
        document.querySelector<HTMLButtonElement>(".terminal-infobar-action")!,
      );
    });

    const exportBtn = screen.getByRole("menuitem", {
      name: "terminal.exportLog",
    });
    expect(exportBtn).toBeInTheDocument();

    await act(async () => {
      fireEvent.click(exportBtn);
    });

    expect(mockGetTerminalBufferText).toHaveBeenCalledWith("term-1", true);
    expect(mockSave).toHaveBeenCalled();
    expect(mockWriteTextFile).toHaveBeenCalledWith(
      "/path/to/exported.log",
      "line 1\nline 2\nline 3",
    );
  });

  it("warns when terminal buffer is empty", async () => {
    mockGetTerminalBufferText.mockReturnValue("");
    const showToastSpy = vi.spyOn(useToastStore.getState(), "showToast");

    render(<TerminalTabs sessionId={sessionId} />);

    act(() => {
      fireEvent.click(
        document.querySelector<HTMLButtonElement>(".terminal-infobar-action")!,
      );
    });

    await act(async () => {
      fireEvent.click(
        screen.getByRole("menuitem", { name: "terminal.exportLog" }),
      );
    });

    expect(showToastSpy).toHaveBeenCalledWith("info", "terminal.exportLogEmpty");
    expect(mockSave).not.toHaveBeenCalled();
  });

  it("renders active tunnel badge when tunnels are active for session", () => {
    useTunnelStore.getState().addTunnel(sessionId, {
      config: {
        id: "tun-1",
        tunnelType: "local",
        bindHost: "127.0.0.1",
        bindPort: 8080,
        targetHost: "localhost",
        targetPort: 3000,
      },
      state: { active: { connections: 1 } },
      bytesIn: 100,
      bytesOut: 200,
      activeConnections: 1,
    });

    render(<TerminalTabs sessionId={sessionId} />);

    const badge = screen.getByRole("button", { name: /1 tunnel/i });
    expect(badge).toBeInTheDocument();

    useTunnelStore.getState().clearTunnels(sessionId);
  });

  it("toggles session recording and displays rec badge", async () => {
    render(<TerminalTabs sessionId={sessionId} />);

    // Open overflow menu
    act(() => {
      fireEvent.click(
        document.querySelector<HTMLButtonElement>(".terminal-infobar-action")!,
      );
    });

    const recordMenuItem = screen.getByRole("menuitem", {
      name: "terminal.startRecording",
    });
    expect(recordMenuItem).toBeInTheDocument();

    // Start recording
    await act(async () => {
      fireEvent.click(recordMenuItem);
    });

    // Recording badge is visible in the toolbar
    const recBadge = screen.getByRole("button", {
      name: "terminal.stopRecording",
    });
    expect(recBadge).toBeInTheDocument();
    expect(recBadge).toHaveTextContent("REC");
  });
});
