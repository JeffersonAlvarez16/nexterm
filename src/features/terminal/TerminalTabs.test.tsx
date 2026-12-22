// TerminalTabs.test.tsx — TDD: Rules-of-Hooks violation fix
//
// Bug: `if (!session) return null` sits BEFORE all hooks → hook count changes
// on session removal → React throws "Rendered fewer hooks than expected".
//
// Fix: all hooks run unconditionally; early return moves to just before JSX.

import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, screen, act, fireEvent, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { installNativeDialog } from "../../test/nativeDialog";
import { useSessionStore } from "../../stores/sessionStore";
import { useProfileStore } from "../../stores/profileStore";
import { useToastStore } from "../../stores/toastStore";
import { useTunnelStore } from "../../stores/tunnelStore";
import { buildWorkspaceKey, useWorkspaceStore } from "../../stores/workspaceStore";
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
  useI18n: () => ({
    locale: "en",
    t: (key: string, params?: Record<string, string | number>) =>
      params ? `${key}: ${Object.values(params).join(", ")}` : key,
  }),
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
    session.terminals.push({ id: "term-2", label: "Terminal 2", sessionId: session.id, reactKey: "rk-2" });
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

      const viewSwitch = screen.getByRole("radiogroup", { name: "view.label" });
      expect(getComputedStyle(viewSwitch).height).toBe("28px");
      expect(getComputedStyle(viewSwitch).borderRadius).toBe("8px");
      expect(getComputedStyle(viewSwitch).borderTopWidth).toBe("1px");
      for (const view of ["terminal", "files", "editor"]) {
        const label = `view.${view}`;
        const button = within(viewSwitch).getByRole("radio", { name: label, checked: view === "files" });
        const icon = button.querySelector("svg");
        expect(button).toHaveAttribute("title", label);
        const caption = within(button).getByText(label);
        expect(caption).toBeVisible();
        expect(caption).toHaveClass("session-view-toggle-label");
        expect(icon).toHaveAttribute("width", "16");
        expect(icon).toHaveAttribute("height", "16");
        expect(icon).toHaveAttribute("stroke-width", "1.75");
        expect(icon).toHaveAttribute("aria-hidden", "true");
      }
      // jsdom does not apply media queries; verify that compact mode hides only
      // the label while the accessible name and native tooltip stay on the radio.
      expect(globalsCss).toMatch(/@media \(max-width: 1100px\)\s*\{[^}]*\.session-view-toggle-label\s*\{\s*display: none;/);
      const tab = screen.getByRole("tab", { name: "Terminal 1", selected: true });
      const inactiveTab = screen.getByRole("tab", { name: "Terminal 2", selected: false });
      expect(tab).toHaveTextContent("Terminal 1");
      expect(getComputedStyle(tab).height).toBe("28px");
      expect(getComputedStyle(tab).borderRadius).toBe("6px");
      expect(getComputedStyle(tab).fontSize).toBe("12.5px");
      expect(getComputedStyle(tab).paddingInline).toBe("10px");
      expect(getComputedStyle(tab.querySelector(".terminal-tab-close")!).opacity).toBe("1");
      expect(getComputedStyle(inactiveTab.querySelector(".terminal-tab-close")!).opacity).toBe("0");
      const rightControls = document.querySelector<HTMLElement>(".terminal-tabbar-info")!;
      const actions = rightControls.querySelector(".terminal-tabbar-actions")!;
      expect(getComputedStyle(rightControls).gap).toBe("8px");
      const divider = actions.nextElementSibling!;
      expect(divider).toHaveAttribute("aria-hidden", "true");
      expect(getComputedStyle(divider).width).toBe("1px");
      for (const label of ["terminal.newTab", "terminal.splitHorizontal", "terminal.moreActions"]) {
        const control = within(rightControls).getByRole("button", { name: label });
        const icon = control.querySelector("svg");
        expect(control).toBeVisible();
        expect(control).toHaveAttribute("title", label);
        expect(getComputedStyle(control).width).toBe("28px");
        expect(getComputedStyle(control).height).toBe("28px");
        expect(icon).toHaveAttribute("width", "16");
        expect(icon).toHaveAttribute("height", "16");
        expect(icon).toHaveAttribute("aria-hidden", "true");
      }
      const profileStyle = getComputedStyle(screen.getByText("Test Server"));
      const targetStyle = getComputedStyle(screen.getByText("admin@192.168.1.1:22"));
      expect(parseFloat(profileStyle.minWidth)).toBe(0);
      expect(profileStyle.textOverflow).toBe("ellipsis");
      expect(targetStyle.flexShrink).toBe("0");
      expect(targetStyle.whiteSpace).toBe("nowrap");
      const summary = within(rightControls).getByRole("button", { name: /^terminal\.connectionDetails/ });
      expect(getComputedStyle(summary).height).toBe("28px");
      expect(getComputedStyle(summary).flexDirection).toBe("row");
      expect(getComputedStyle(summary).alignItems).toBe("center");
      for (const control of [within(viewSwitch).getByRole("radio", { checked: true }), tab, summary]) {
        expect(getComputedStyle(control).pointerEvents).toBe("auto");
        expect(control.closest("[data-tauri-drag-region]")).toBeNull();
      }
      for (const gap of [viewSwitch, rightControls, divider, summary.closest(".terminal-tabbar")!]) {
        expect(getComputedStyle(gap).pointerEvents).toBe("none");
      }
      fireEvent.click(summary);
      expect(getComputedStyle(screen.getByRole("dialog")).pointerEvents).toBe("auto");
      for (const viewport of screen.getAllByTestId("terminal-view")) {
        expect(viewport).not.toBeVisible();
      }
      expect(globalsCss).toMatch(/\.session-view-toggle-btn\[aria-checked="true"\]\s*\{[^}]*background-color: var\(--bg-raised-2\)/);
      expect(globalsCss).toMatch(/\.terminal-tab-active\s*\{[^}]*background-color: var\(--bg-raised\)/);
      expect(globalsCss).toMatch(/\.terminal-tab::after\s*\{[^}]*bottom: 0;[^}]*height: 2px;[^}]*background-color: var\(--accent\)/);
      expect(globalsCss).toMatch(/\.terminal-toolbar-icon:not\(:disabled\):active,[^{]*\{[^}]*background-color: var\(--bg-raised-2\)/);
      for (const control of ["session-view-toggle-btn", "terminal-tab", "terminal-toolbar-icon", "terminal-connection-pill"]) {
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

  it("renames the session from the tab bar without changing the terminal tab or profile name", () => {
    installNativeDialog();
    render(<TerminalTabs sessionId="sid-r" />);
    const openRename = () => {
      fireEvent.click(screen.getByRole("button", { name: "terminal.moreActions" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "session.rename" }));
      return screen.getByRole("textbox", { name: "session.name" });
    };
    const input = openRename();
    fireEvent.change(input, { target: { value: "Other work" } });
    fireEvent.keyDown(input, { key: "Enter" });
    expect(screen.getByRole("button", { name: /terminal.connectionDetails: Other work/ })).toBeVisible();
    expect(getTabLabel()).toBe("Terminal 1");
    const cancel = openRename();
    fireEvent.change(cancel, { target: { value: "Discard" } });
    fireEvent.keyDown(cancel, { key: "Escape" });
    expect(screen.getByRole("button", { name: /terminal.connectionDetails: Other work/ })).toBeVisible();
    const clear = openRename();
    fireEvent.change(clear, { target: { value: "  " } });
    fireEvent.keyDown(clear, { key: "Enter" });
    expect(screen.getByRole("button", { name: /terminal.connectionDetails: Test Server/ })).toBeVisible();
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
  const profileName = "Certification — East Coast workspace";
  const target = "admin@192.168.1.1:22";
  const connectedAt = Date.UTC(2026, 0, 2, 12);

  beforeEach(() => {
    resetStore();
    vi.clearAllMocks();
    useSessionStore.getState().addSession({ ...makeSession(sessionId), profileName, connectedAt });
    const workspaceKey = buildWorkspaceKey("profile-1", "user-1");
    useWorkspaceStore.getState().setMainView(workspaceKey, "terminal");
    function Chrome() {
      const mainView = useWorkspaceStore((s) => s.workspaces[workspaceKey]?.mainView ?? "terminal");
      return <TerminalTabs sessionId={sessionId} viewSwitch={
        <SessionViewToggle workspaceKey={workspaceKey} mainView={mainView} />
      } />;
    }
    render(<Chrome />);
  });

  afterEach(() => {
    useSessionStore.getState().removeSession(sessionId);
    resetStore();
  });

  const pill = () => screen.getByRole("button", { name: /^terminal\.connectionDetails/ });
  const details = () => screen.getByRole("dialog", { name: "terminal.connectionDetails" });

  it("shows the dot, profile and full target inline, with status in the tooltip and accessible name", () => {
    vi.useFakeTimers();
    vi.setSystemTime(connectedAt + 29_000);
    try {
      const trigger = pill();
      expect(trigger).toHaveAccessibleName(`terminal.connectionDetails: ${profileName}, ${target}, session.connected`);
      expect(trigger).toHaveAttribute("title", `${profileName}\n${target}\nsession.connected`);
      expect(trigger.textContent).toBe(`${profileName}·${target}`);
      expect(trigger.querySelector("[data-status='connected']")).toHaveAttribute("aria-hidden", "true");
      expect(within(trigger).getByText(profileName)).toBeVisible();
      expect(within(trigger).getByText("·")).toHaveAttribute("aria-hidden", "true");
      expect(within(trigger).getByText(target)).toBeVisible();
      expect(trigger).toHaveAttribute("aria-expanded", "false");
      expect(screen.queryByText(/^\d+\s*[smh](?:\s*\d+\s*m)?$/)).not.toBeInTheDocument();

      fireEvent.click(trigger);
      const dialog = details();
      expect(trigger).toHaveAttribute("aria-expanded", "true");
      expect(trigger).toHaveAttribute("aria-controls", dialog.id);
      expect(dialog).toHaveFocus();
      for (const [label, value] of [
        ["terminal.connectionProfile", profileName],
        ["connection.username", "admin"],
        ["connection.host", "192.168.1.1"],
        ["connection.port", "22"],
      ] as const) {
        expect(within(dialog).getByText(label).nextElementSibling).toHaveTextContent(value);
      }
      expect(within(dialog).getByText("terminal.connectionSince").nextElementSibling?.querySelector("time"))
        .toHaveAttribute("datetime", new Date(connectedAt).toISOString());
      expect(within(dialog).getByText(/^terminal\.connectionElapsed: 29\s*s$/)).toBeVisible();
      act(() => vi.advanceTimersByTime(1000));
      expect(within(dialog).getByText(/^terminal\.connectionElapsed: 30\s*s$/)).toBeVisible();
      expect(navigator.clipboard.writeText).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it.each([
    ["connected", "session.connected"],
    ["connecting", "session.connecting"],
    ["authenticating", "session.connecting"],
    ["disconnected", "session.disconnected"],
    [{ error: { message: "Transport closed" } }, "session.disconnected"],
  ] as const)("shows the correct status for %j", (state, label) => {
    act(() => useSessionStore.getState().updateSessionState(sessionId, state));
    const status = label === "session.connected" ? "connected" : label === "session.connecting" ? "connecting" : "disconnected";
    expect(pill().querySelector(".terminal-connection-dot")).toHaveAttribute("data-status", status);
    expect(pill()).toHaveAttribute("title", `${profileName}\n${target}\n${label}`);
    expect(pill()).toHaveAccessibleName(`terminal.connectionDetails: ${profileName}, ${target}, ${label}`);
    fireEvent.click(pill());
    expect(within(details()).queryByRole("button", { name: "terminal.connectionOpenFiles" }) !== null)
      .toBe(state === "connected");
  });

  it("copies the same SSH target only from the quick action and keeps the pill readable", async () => {
    vi.useFakeTimers();
    try {
      fireEvent.click(pill());
      const dialog = details();
      await act(async () => {
        fireEvent.click(within(dialog).getByRole("button", { name: "terminal.copyHost" }));
      });
      expect(navigator.clipboard.writeText).toHaveBeenCalledExactlyOnceWith(target);
      expect(within(dialog).getByRole("status")).toHaveTextContent("terminal.copied");
      expect(within(pill()).getByText(target)).toBeVisible();
      act(() => vi.advanceTimersByTime(1500));
      expect(within(dialog).getByRole("status")).toBeEmptyDOMElement();
    } finally {
      vi.useRealTimers();
    }
  });

  it("opens the workspace's Files view through the quick action", () => {
    expect(screen.getByRole("radio", { name: "view.terminal", checked: true })).toBeVisible();
    fireEvent.click(pill());
    fireEvent.click(within(details()).getByRole("button", { name: "terminal.connectionOpenFiles" }));
    expect(screen.getByRole("radio", { name: "view.files", checked: true })).toBeVisible();
    expect(pill()).toHaveAttribute("aria-expanded", "false");
    expect(pill()).toHaveFocus();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("dismisses details on Escape and on an outside click", async () => {
    const user = userEvent.setup();
    const trigger = pill();
    trigger.focus();
    await user.keyboard("{Enter}");
    expect(details()).toHaveFocus();
    await user.tab();
    expect(within(details()).getByRole("button", { name: "terminal.copyHost" })).toHaveFocus();
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
    await user.keyboard("{Space}");
    await user.click(screen.getByRole("tab", { name: "Terminal 1" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(trigger).toHaveAttribute("aria-expanded", "false");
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
    expect(pill()).not.toHaveAttribute("title", expect.stringContaining(sessionId));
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
