// TerminalView.test.tsx — TDD: find-bar integration, right-click paste

import { describe, it, expect, vi, beforeEach, afterEach, beforeAll } from "vitest";
import { StrictMode } from "react";
import {
  render,
  screen,
  act,
  fireEvent,
  waitFor,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useSessionStore } from "../../stores/sessionStore";
import { useProfileStore } from "../../stores/profileStore";

// ── Global stubs (ResizeObserver, localStorage) ─────────────────────────────
vi.hoisted(() => {
  // ResizeObserver is not available in jsdom
  globalThis.ResizeObserver = class MockResizeObserver {
    observe = vi.fn();
    unobserve = vi.fn();
    disconnect = vi.fn();
    constructor(_callback: ResizeObserverCallback) {}
  };
});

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

// jsdom does not implement the native <dialog> modal API.
beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function close() {
    this.open = false;
  };
});

// ── Mocks ────────────────────────────────────────────────────────────────────

vi.mock("../../lib/tauri", () => ({
  tauriInvoke: vi.fn(async (cmd: string, args?: { sessionId?: string }) =>
    cmd === "open_terminal" ? `term-${args?.sessionId}` : undefined,
  ),
}));

vi.mock("@tauri-apps/api/core", () => {
  class MockChannel {
    onmessage = null;
  }
  return { Channel: MockChannel, invoke: vi.fn().mockResolvedValue(undefined) };
});

vi.mock("@xterm/xterm", () => {
  class MockTerminal {
    loadAddon = vi.fn();
    open = vi.fn((container: HTMLElement) => container.append(this.element));
    cols = 80;
    rows = 24;
    onData = vi.fn();
    onBinary = vi.fn();
    onSelectionChange = vi.fn();
    focus = vi.fn();
    dispose = vi.fn(() => this.element.remove());
    write = vi.fn();
    writeln = vi.fn();
    element = document.createElement("div");
    options = {};
    hasSelection = vi.fn().mockReturnValue(false);
    getSelection = vi.fn().mockReturnValue("");
    attachCustomKeyEventHandler = vi.fn();
  }
  return { Terminal: MockTerminal };
});

vi.mock("@xterm/addon-fit", () => {
  class MockFitAddon {
    fit = vi.fn();
    dispose = vi.fn();
  }
  return { FitAddon: MockFitAddon };
});

vi.mock("@xterm/addon-web-links", () => {
  class MockWebLinksAddon {
    dispose = vi.fn();
  }
  return { WebLinksAddon: MockWebLinksAddon };
});

vi.mock("@xterm/addon-search", () => {
  class MockSearchAddon {
    activate = vi.fn();
    dispose = vi.fn();
    findNext = vi.fn().mockReturnValue(false);
    findPrevious = vi.fn().mockReturnValue(false);
    onDidChangeResults = vi.fn().mockReturnValue({ dispose: vi.fn() });
  }
  return { SearchAddon: MockSearchAddon };
});

// Mock FindBar so we can check it renders without real DOM complexity
vi.mock("./FindBar", () => ({
  FindBar: ({ query, onClose }: { query: string; onClose: () => void }) => (
    <div data-testid="find-bar" data-query={query}>
      <button data-testid="find-bar-close" onClick={onClose}>
        close
      </button>
    </div>
  ),
}));

vi.mock("../../lib/i18n", () => ({
  useI18n: () => ({ t: (k: string) => k }),
}));

// Mock navigator.clipboard
const mockClipboardReadText = vi.fn().mockResolvedValue("pasted text");
beforeEach(() => {
  vi.mocked(tauriInvoke).mockReset();
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: vi.fn().mockResolvedValue(undefined),
      readText: mockClipboardReadText,
    },
  });
});

import { TerminalView } from "./TerminalView";
import { tauriInvoke } from "../../lib/tauri";
import {
  applyTerminalBehaviorSettings,
  registerFindBarOpener,
  _testGetFindBarOpener,
} from "./useTerminal";

function renderTerminalView(props?: { active?: boolean }) {
  return render(
    <TerminalView
      sessionId="sess-1"
      terminalId={null}
      onTerminalOpened={vi.fn()}
      active={props?.active ?? true}
    />,
  );
}

describe("TerminalView — find-bar integration", () => {
  afterEach(() => {
    vi.clearAllMocks();
  });

  it("renders without the find-bar by default", async () => {
    renderTerminalView();
    await act(async () => {});
    expect(screen.queryByTestId("find-bar")).toBeNull();
  });

  it("shows the find-bar when the registered opener callback is invoked", async () => {
    const onTerminalOpened = vi.fn();
    render(
      <TerminalView
        sessionId="sess-opener"
        terminalId={null}
        onTerminalOpened={onTerminalOpened}
        active={true}
      />,
    );

    // Wait for openTerminal to complete and register a terminalId
    await waitFor(() => expect(onTerminalOpened).toHaveBeenCalled());
    const termId: string = onTerminalOpened.mock.calls[0]?.[0] as string;

    // Confirm find-bar is not visible before the opener fires
    expect(screen.queryByTestId("find-bar")).toBeNull();

    // Retrieve the actual React setState-based opener that TerminalView registered
    const opener = _testGetFindBarOpener(termId);
    expect(opener).not.toBeNull();

    // Invoke the opener — this drives the actual find-bar open state
    act(() => {
      opener?.();
    });

    // Find-bar should now be visible
    expect(screen.getByTestId("find-bar")).toBeTruthy();
  });

  it("closes the find-bar when onClose is called", async () => {
    const onTerminalOpened = vi.fn();
    render(
      <TerminalView
        sessionId="sess-close"
        terminalId={null}
        onTerminalOpened={onTerminalOpened}
        active={true}
      />,
    );

    await waitFor(() => expect(onTerminalOpened).toHaveBeenCalled());
    const termId: string = onTerminalOpened.mock.calls[0]?.[0] as string;

    // Open the find-bar
    const opener = _testGetFindBarOpener(termId);
    act(() => {
      opener?.();
    });
    expect(screen.getByTestId("find-bar")).toBeTruthy();

    // Close it via the close button
    act(() => {
      screen.getByTestId("find-bar-close").click();
    });
    expect(screen.queryByTestId("find-bar")).toBeNull();
  });
});

describe("TerminalView — opener registration lifecycle", () => {
  afterEach(() => {
    vi.clearAllMocks();
  });

  it("registers an opener callback after mount that is non-null", async () => {
    const onTerminalOpened = vi.fn();
    render(
      <TerminalView
        sessionId="sess-reg"
        terminalId={null}
        onTerminalOpened={onTerminalOpened}
        active={true}
      />,
    );
    await waitFor(() => expect(onTerminalOpened).toHaveBeenCalled());
    const termId: string = onTerminalOpened.mock.calls[0]?.[0] as string;

    // The opener slot must be populated by TerminalView via registerFindBarOpener
    expect(_testGetFindBarOpener(termId)).toBeTypeOf("function");
  });

  it("re-registering with a different callback replaces the previous one (no-throw)", async () => {
    const onTerminalOpened = vi.fn();
    render(
      <TerminalView
        sessionId="sess-rereg"
        terminalId={null}
        onTerminalOpened={onTerminalOpened}
        active={true}
      />,
    );
    await waitFor(() => expect(onTerminalOpened).toHaveBeenCalled());
    const termId: string = onTerminalOpened.mock.calls[0]?.[0] as string;

    const newFn = vi.fn();
    expect(() => registerFindBarOpener(termId, newFn)).not.toThrow();
    expect(_testGetFindBarOpener(termId)).toBe(newFn);
  });
});

describe("TerminalView — risky-paste confirmation focus", () => {
  afterEach(() => {
    applyTerminalBehaviorSettings({
      copyOnSelect: false,
      rightClickPaste: false,
    });
    mockClipboardReadText.mockResolvedValue("pasted text");
    vi.clearAllMocks();
  });

  it("autofocuses Confirm and submits a multiline paste with Enter", async () => {
    applyTerminalBehaviorSettings({
      copyOnSelect: false,
      rightClickPaste: true,
    });
    const paste = "echo first\necho second";
    mockClipboardReadText.mockResolvedValue(paste);
    const onTerminalOpened = vi.fn();
    const { container } = render(
      <TerminalView
        sessionId="sess-paste-focus"
        terminalId={null}
        onTerminalOpened={onTerminalOpened}
        active
      />,
    );

    await waitFor(() => expect(onTerminalOpened).toHaveBeenCalled());
    fireEvent.contextMenu(container.querySelector(".terminal-wrapper")!);

    const confirm = await screen.findByRole("button", {
      name: "terminal.paste.confirm",
    });
    expect(confirm).toHaveAttribute("data-autofocus", "true");
    expect(confirm).toHaveFocus();

    const user = userEvent.setup();
    await user.keyboard("{Enter}");

    await waitFor(() =>
      expect(tauriInvoke).toHaveBeenCalledWith("write_terminal", {
        sessionId: "sess-paste-focus",
        terminalId: "term-sess-paste-focus",
        data: Array.from(new TextEncoder().encode(paste)),
      }),
    );
  });
});

describe("TerminalView — failed paste writes (S24)", () => {
  afterEach(() => {
    applyTerminalBehaviorSettings({ copyOnSelect: false, rightClickPaste: false });
    mockClipboardReadText.mockResolvedValue("pasted text");
  });

  it.each(["single line", "multiple\nlines"])("logs a failed right-click paste: %s", async (paste) => {
    applyTerminalBehaviorSettings({ copyOnSelect: false, rightClickPaste: true });
    mockClipboardReadText.mockResolvedValue(paste);
    const onOpened = vi.fn();
    const { container } = render(
      <TerminalView sessionId="sess-paste-failure" terminalId={null} onTerminalOpened={onOpened} active />,
    );
    await waitFor(() => expect(onOpened).toHaveBeenCalledWith("term-sess-paste-failure"));
    const invoke = vi.mocked(tauriInvoke);
    const error = new Error("paste write rejected");
    invoke.mockClear().mockRejectedValueOnce(error);
    const log = vi.spyOn(console, "error").mockImplementation(() => {});

    try {
      fireEvent.contextMenu(container.querySelector(".terminal-wrapper")!);
      if (paste.includes("\n")) {
        await userEvent.click(await screen.findByRole("button", { name: "terminal.paste.confirm" }));
      }
      await waitFor(() => expect(invoke.mock.calls).toEqual([[
        "write_terminal", {
          sessionId: "sess-paste-failure", terminalId: "term-sess-paste-failure",
          data: Array.from(new TextEncoder().encode(paste)),
        },
      ]]));
      expect(log).toHaveBeenCalledWith("[terminal] write_terminal failed:", "term-sess-paste-failure", error);
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    } finally {
      log.mockRestore();
    }
  });
});

describe("TerminalView — wrapper structure", () => {
  it("renders a terminal-wrapper element", async () => {
    const { container } = renderTerminalView();
    await act(async () => {});
    expect(container.querySelector(".terminal-wrapper")).not.toBeNull();
  });

  it("renders the terminal-container inside the wrapper", async () => {
    const { container } = renderTerminalView();
    await act(async () => {});
    expect(container.querySelector(".terminal-container")).not.toBeNull();
  });
});

describe("TerminalView — screen-reader accessibility", () => {
  it("gives the terminal container an accessible name via aria-label", async () => {
    const { container } = renderTerminalView();
    await act(async () => {});
    const termContainer = container.querySelector(".terminal-container");
    expect(termContainer).not.toBeNull();
    // useI18n is mocked to echo the key, so the label resolves to the key string.
    expect(termContainer).toHaveAttribute("aria-label", "terminal.ariaLabel");
  });

  it("exposes the terminal container as an application role for assistive tech", async () => {
    const { container } = renderTerminalView();
    await act(async () => {});
    const termContainer = container.querySelector(".terminal-container");
    expect(termContainer).toHaveAttribute("role", "application");
  });

  it("renders a polite live region for connection status announcements", async () => {
    const { container } = renderTerminalView();
    await act(async () => {});
    const status = container.querySelector('[role="status"]');
    expect(status).not.toBeNull();
    expect(status).toHaveAttribute("aria-live", "polite");
    // Visually hidden so it only reaches assistive technology.
    expect(status).toHaveClass("sr-only");
  });
});

describe("TerminalView — pending terminalId initialization", () => {
  it("initializes a pending tab once even when Strict Mode replays effects", async () => {
    const onOpened = vi.fn();
    render(
      <StrictMode>
        <TerminalView
          sessionId="sess-pending"
          terminalId="pending-abc-123"
          onTerminalOpened={onOpened}
          active={true}
        />
      </StrictMode>,
    );
    await waitFor(() => expect(onOpened).toHaveBeenCalledWith("term-sess-pending"));
    expect(onOpened).toHaveBeenCalledTimes(1);
  });

  it("closes and disposes a terminal that finishes opening after unmount (S21)", async () => {
    const invoke = vi.mocked(tauriInvoke);
    let finishOpen!: (id: string) => void;
    const pending = new Promise<string>((resolve) => { finishOpen = resolve; });
    invoke.mockClear().mockReturnValueOnce(pending);
    const onOpened = vi.fn();
    const { unmount } = render(
      <TerminalView sessionId="sess-late" terminalId={null} onTerminalOpened={onOpened} active />,
    );
    const container = screen.getByRole("application");
    await waitFor(() => expect(invoke).toHaveBeenCalledWith(
      "open_terminal", expect.objectContaining({ sessionId: "sess-late" }),
    ));
    expect(container.childElementCount).toBe(1);

    unmount();
    await act(async () => finishOpen("term-orphan"));

    expect(invoke.mock.calls).toEqual([
      ["open_terminal", expect.objectContaining({ sessionId: "sess-late" })],
      ["close_terminal", { sessionId: "sess-late", terminalId: "term-orphan" }],
    ]);
    expect(container).toBeEmptyDOMElement();
    expect(onOpened).not.toHaveBeenCalled();
  });

  it("disposes a failed open, shows the error and allows retrying the same tab (S22)", async () => {
    const invoke = vi.mocked(tauriInvoke);
    let rejectOpen!: (error: Error) => void;
    const pendingOpen = new Promise<string>((_resolve, reject) => {
      rejectOpen = reject;
    });
    invoke.mockClear()
      .mockReturnValueOnce(pendingOpen)
      .mockResolvedValueOnce("term-retried");
    const onOpened = vi.fn();
    render(
      <TerminalView sessionId="sess-retry" terminalId={null} onTerminalOpened={onOpened} active />,
    );
    await waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));
    const container = screen.getByRole("application");
    expect(container.childElementCount).toBe(1);

    // Flush the rejection's React update before checking the alert.
    await act(async () => rejectOpen(new Error("PTY unavailable")));

    expect(container).toBeEmptyDOMElement();
    expect(screen.getByRole("alert")).toHaveTextContent("terminal.status.error: PTY unavailable");
    expect(onOpened).not.toHaveBeenCalled();

    await userEvent.click(screen.getByRole("button", { name: "sftp.retry" }));
    await waitFor(() => expect(onOpened).toHaveBeenCalledWith("term-retried"));
    expect(onOpened).toHaveBeenCalledTimes(1);
    expect(invoke.mock.calls).toEqual([
      ["open_terminal", expect.objectContaining({ sessionId: "sess-retry" })],
      ["open_terminal", expect.objectContaining({ sessionId: "sess-retry" })],
    ]);
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(container.childElementCount).toBe(1);
  });
});

describe("TerminalView — production dangerous command paste safety", () => {
  afterEach(() => {
    applyTerminalBehaviorSettings({
      copyOnSelect: false,
      rightClickPaste: false,
    });
    mockClipboardReadText.mockResolvedValue("pasted text");
    useSessionStore.setState({ sessions: new Map() });
    useProfileStore.setState({ profiles: [] });
    vi.clearAllMocks();
  });

  it("warns when pasting dangerous command on production server", async () => {
    applyTerminalBehaviorSettings({
      copyOnSelect: false,
      rightClickPaste: true,
    });
    const sessionId = "sess-prod-danger";
    const profileId = "prof-prod";

    useSessionStore.setState({
      sessions: new Map([
        [
          sessionId,
          {
            id: sessionId,
            profileId,
            profileName: "Production Node",
            host: "prod.example.com",
            userId: "root",
            username: "root",
            port: 22,
            connectedAt: Date.now(),
            state: "connected",
            terminals: [],
            activeTerminalId: null,
          },
        ],
      ]),
    });

    useProfileStore.setState({
      profiles: [
        {
          id: profileId,
          name: "Production Node",
          host: "prod.example.com",
          port: 22,
          users: [],
          tunnels: [],
          createdAt: new Date().toISOString(),
          updatedAt: new Date().toISOString(),
          environment: "production",
        },
      ],
    });

    const paste = "rm -rf /";
    mockClipboardReadText.mockResolvedValue(paste);
    const onTerminalOpened = vi.fn();
    const { container } = render(
      <TerminalView
        sessionId={sessionId}
        terminalId={null}
        onTerminalOpened={onTerminalOpened}
        active
      />,
    );

    await waitFor(() => expect(onTerminalOpened).toHaveBeenCalled());
    fireEvent.contextMenu(container.querySelector(".terminal-wrapper")!);

    // Should show dangerous production warning title
    const dialogTitle = await screen.findByText(
      "terminal.paste.dangerousProdTitle",
    );
    expect(dialogTitle).toBeInTheDocument();
    expect(
      screen.getByText("terminal.paste.dangerousProdMessage"),
    ).toBeInTheDocument();
  });

  it("does not warn on single-line safe command when environment is development", async () => {
    applyTerminalBehaviorSettings({
      copyOnSelect: false,
      rightClickPaste: true,
    });
    const sessionId = "sess-dev-safe";
    const profileId = "prof-dev";

    useSessionStore.setState({
      sessions: new Map([
        [
          sessionId,
          {
            id: sessionId,
            profileId,
            profileName: "Dev Node",
            host: "dev.example.com",
            userId: "dev",
            username: "dev",
            port: 22,
            connectedAt: Date.now(),
            state: "connected",
            terminals: [],
            activeTerminalId: null,
          },
        ],
      ]),
    });

    useProfileStore.setState({
      profiles: [
        {
          id: profileId,
          name: "Dev Node",
          host: "dev.example.com",
          port: 22,
          users: [],
          tunnels: [],
          createdAt: new Date().toISOString(),
          updatedAt: new Date().toISOString(),
          environment: "development",
        },
      ],
    });

    const paste = "echo hello";
    mockClipboardReadText.mockResolvedValue(paste);
    const onTerminalOpened = vi.fn();
    const { container } = render(
      <TerminalView
        sessionId={sessionId}
        terminalId={null}
        onTerminalOpened={onTerminalOpened}
        active
      />,
    );

    await waitFor(() => expect(onTerminalOpened).toHaveBeenCalled());
    fireEvent.contextMenu(container.querySelector(".terminal-wrapper")!);

    // Should write directly without dialog
    await waitFor(() =>
      expect(tauriInvoke).toHaveBeenCalledWith("write_terminal", {
        sessionId,
        terminalId: `term-${sessionId}`,
        data: Array.from(new TextEncoder().encode(paste)),
      }),
    );
    expect(screen.queryByText("terminal.paste.confirmTitle")).toBeNull();
  });
});

