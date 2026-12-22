// AppLayout.test.tsx — sidebar resize handle behaviour (Strict TDD)
//
// Verifies the LEFT sidebar is resizable by dragging its right edge:
//   - handle exists when the sidebar is expanded, absent when collapsed
//   - dragging updates the grid first column within clamp bounds
//   - the width persists to localStorage (key "nexterm.sidebar.width")

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

// Vitest stubs CSS imports (even ?raw) to empty strings, so read the real
// stylesheets from disk to assert the shell layout contract.
const globalsCss = readFileSync(resolve(process.cwd(), "src/styles/globals.css"), "utf8");
const shellCss = readFileSync(resolve(process.cwd(), "src/styles/shell.css"), "utf8");

// ── localStorage stub ─────────────────────────────────────────────────────────
const lsStore = vi.hoisted(() => {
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
  return store;
});

// ── jsdom pointer-capture shims ───────────────────────────────────────────────
// jsdom does not implement the Pointer Capture API; the resize handlers call it.
beforeEach(() => {
  if (!HTMLElement.prototype.setPointerCapture) {
    HTMLElement.prototype.setPointerCapture = vi.fn();
  }
  if (!HTMLElement.prototype.releasePointerCapture) {
    HTMLElement.prototype.releasePointerCapture = vi.fn();
  }
});

// ── child component mocks (not under test here) ───────────────────────────────
// The real Sidebar pulls in @dnd-kit, Tauri dialogs and several stores; mock it
// to a thin stub so this test exercises only AppLayout's resize logic.
vi.mock("./Sidebar", () => ({
  Sidebar: ({ collapsed, onToggleCollapsed }: {
    collapsed: boolean;
    onToggleCollapsed: () => void;
  }) => (
    <aside className="sidebar" data-testid="sidebar">
      <button onClick={onToggleCollapsed}>{collapsed ? "Expand" : "Collapse"} sidebar</button>
    </aside>
  ),
}));

vi.mock("./StatusBar", () => ({
  StatusBar: () => <footer className="statusbar" data-testid="status-bar" />,
}));

vi.mock("../../features/settings/SettingsDialog", () => ({ SettingsDialog: () => null }));
vi.mock("../../lib/tauri", () => ({
  tauriInvoke: vi.fn().mockRejectedValue(new Error("Desktop IPC unavailable in this test")),
}));

import {
  AppLayout,
  SIDEBAR_WIDTH_DEFAULT,
  SIDEBAR_WIDTH_MIN,
  SIDEBAR_WIDTH_MAX,
} from "./AppLayout";

const noop = () => {};

function renderLayout(children = <div data-testid="content" />) {
  return render(
    <AppLayout
      onConnect={noop}
      onDisconnect={noop}
      onNewProfile={noop}
      onEditProfile={noop}
      connectingProfileId={null}
      connectError={null}
      onClearError={noop}
      sidePanel={<div data-testid="session-tools" />}
    >
      {children}
    </AppLayout>,
  );
}

beforeEach(() => {
  lsStore.clear();
  vi.clearAllMocks();
});

it("provides a window drag region and separates session tools from the main panel", () => {
  const { container } = renderLayout();
  const dragRegion = container.querySelector("[data-tauri-drag-region]");
  const main = screen.getByRole("main");
  const status = screen.getByTestId("status-bar");
  const tools = screen.getByTestId("session-tools");

  expect(dragRegion).toBeInTheDocument();
  expect(dragRegion).toHaveAttribute("aria-hidden", "true");
  expect(main).toContainElement(screen.getByTestId("content"));
  expect(main.parentElement).toContainElement(status);
  expect(main.parentElement).not.toContainElement(tools);
});

describe("shell layout styles", () => {
  // jsdom does not perform layout; check the production cascade and containment.
  function withShellStyles(assert: () => void) {
    const styles = [globalsCss, shellCss].map((css) => {
      const style = document.createElement("style");
      style.textContent = css;
      return style;
    });
    document.head.append(...styles);
    try {
      assert();
    } finally {
      styles.forEach((style) => style.remove());
    }
  }

  it("lets the session shrink above the status bar without clipping the window header", () => {
    withShellStyles(() => {
      renderLayout(<div className="session-view" data-testid="session" />);
      const main = screen.getByRole("main");
      const session = screen.getByTestId("session");
      const status = screen.getByTestId("status-bar");

      expect(session.parentElement).toBe(main);
      expect(main.nextElementSibling).toBe(status);
      expect(getComputedStyle(main).minHeight).toBe("0px");
      expect(getComputedStyle(status).flexShrink).toBe("0");
      expect(getComputedStyle(session).overflow).toBe("visible");
      expect(getComputedStyle(session).minHeight).toBe("0px");
    });
  });

  it("uses the same sidebar track for the main panel and toolbar, bounded by the traffic lights", () => {
    withShellStyles(() => {
      const { container } = renderLayout(<div className="terminal-tabbar" />);
      const layout = container.querySelector<HTMLElement>(".app-layout")!;
      const workspace = screen.getByRole("main").closest(".shell-workspace")!;
      const sidebar = screen.getByTestId("sidebar");
      const handle = screen.getByRole("separator", { name: "Resize sidebar" });

      expect(getComputedStyle(sidebar).gridRow).toBe("2");
      expect(getComputedStyle(workspace).gridArea).toBe("2 / 2");
      expect(shellCss).toMatch(/\.app-layout\s*\{[^}]*grid-template-columns:\s*var\(--sidebar-width\) minmax\(0, 1fr\)/);
      expect(shellCss).toMatch(/\.shell-main-panel \.terminal-tabbar\s*\{[^}]*max\(var\(--shell-traffic-inset\), calc\(var\(--sidebar-width\) \+ 2 \* var\(--shell-gap\)\)\)/);

      fireEvent.keyDown(handle, { key: "ArrowRight" });
      expect(layout.style.getPropertyValue("--sidebar-width")).toBe("316px");
      fireEvent.click(screen.getByRole("button", { name: "Collapse sidebar" }));
      expect(layout.style.getPropertyValue("--sidebar-width")).toBe("");
      // jsdom exposes the alias verbatim in computed custom property values.
      const collapsedStyles = getComputedStyle(layout);
      expect(collapsedStyles.getPropertyValue("--sidebar-width").trim()).toBe("var(--sidebar-collapsed-width)");
      expect(collapsedStyles.getPropertyValue("--sidebar-collapsed-width").trim()).toBe("54px");
      expect(localStorage.getItem("nexterm.sidebar.width")).toBe("316");
      fireEvent.click(screen.getByRole("button", { name: "Expand sidebar" }));
      expect(layout.style.getPropertyValue("--sidebar-width")).toBe("316px");
    });
  });

  it("passes header gaps through to the native drag surface without disabling tab controls", () => {
    withShellStyles(() => {
      const { container } = renderLayout(
        <div className="terminal-tabbar" data-testid="toolbar">
          <div className="terminal-tabbar-viewswitch">
            <button>Files</button>
          </div>
          <div className="terminal-tabbar-scroll" role="tablist">
            <div role="tab"><span data-testid="tab-label">Terminal</span></div>
          </div>
          <div className="terminal-tabbar-info" data-testid="right-controls">
            <button>More actions</button>
          </div>
        </div>,
      );
      const drag = container.querySelector(".shell-drag-region")!;
      const toolbar = screen.getByTestId("toolbar");
      const tabLabel = screen.getByTestId("tab-label");
      const files = screen.getByRole("button", { name: "Files" });
      const more = screen.getByRole("button", { name: "More actions" });

      expect(drag).toBeEmptyDOMElement();
      expect(drag).toHaveAttribute("data-tauri-drag-region");
      expect(getComputedStyle(drag).pointerEvents).toBe("auto");
      expect(shellCss).toMatch(/\.shell-drag-region\s*\{[^}]*inset:\s*0 0 auto var\(--shell-traffic-inset\)/);
      expect(getComputedStyle(toolbar).pointerEvents).toBe("none");
      expect(getComputedStyle(screen.getByRole("tablist")).pointerEvents).toBe("none");
      expect(getComputedStyle(screen.getByTestId("right-controls")).pointerEvents).toBe("none");
      for (const control of [files, tabLabel, more]) {
        expect(control.closest("[data-tauri-drag-region]")).toBeNull();
        expect(getComputedStyle(control).pointerEvents).toBe("auto");
      }
    });
  });
});

describe("AppLayout — sidebar resize handle", () => {
  it("renders the resize handle when the sidebar is expanded", () => {
    renderLayout();
    expect(
      screen.getByRole("separator", { name: "Resize sidebar" }),
    ).toBeInTheDocument();
  });

  it("drives the grid first column from the default width on first render", () => {
    const { container } = renderLayout();
    const layout = container.querySelector(".app-layout") as HTMLElement;
    expect(layout.style.getPropertyValue("--sidebar-width")).toBe(
      `${SIDEBAR_WIDTH_DEFAULT}px`,
    );
  });

  it("dragging the handle to the right grows the sidebar width within clamp bounds", () => {
    const { container } = renderLayout();
    const layout = container.querySelector(".app-layout") as HTMLElement;
    const handle = screen.getByRole("separator", { name: "Resize sidebar" });

    fireEvent.pointerDown(handle, { pointerId: 1, clientX: 300 });
    fireEvent.pointerMove(handle, { pointerId: 1, clientX: 360 });
    fireEvent.pointerUp(handle, { pointerId: 1, clientX: 360 });

    // 300 default + 60 delta = 360, inside [220, 520]
    expect(layout.style.getPropertyValue("--sidebar-width")).toBe("360px");
  });

  it("clamps the width to the maximum when dragged far right", () => {
    const { container } = renderLayout();
    const layout = container.querySelector(".app-layout") as HTMLElement;
    const handle = screen.getByRole("separator", { name: "Resize sidebar" });

    fireEvent.pointerDown(handle, { pointerId: 1, clientX: 300 });
    fireEvent.pointerMove(handle, { pointerId: 1, clientX: 2000 });
    fireEvent.pointerUp(handle, { pointerId: 1, clientX: 2000 });

    expect(layout.style.getPropertyValue("--sidebar-width")).toBe(`${SIDEBAR_WIDTH_MAX}px`);
  });

  it("clamps the width to the minimum when dragged far left", () => {
    const { container } = renderLayout();
    const layout = container.querySelector(".app-layout") as HTMLElement;
    const handle = screen.getByRole("separator", { name: "Resize sidebar" });

    fireEvent.pointerDown(handle, { pointerId: 1, clientX: 300 });
    fireEvent.pointerMove(handle, { pointerId: 1, clientX: -2000 });
    fireEvent.pointerUp(handle, { pointerId: 1, clientX: -2000 });

    expect(layout.style.getPropertyValue("--sidebar-width")).toBe(`${SIDEBAR_WIDTH_MIN}px`);
  });

  it("persists the new width to localStorage after a drag", () => {
    renderLayout();
    const handle = screen.getByRole("separator", { name: "Resize sidebar" });

    fireEvent.pointerDown(handle, { pointerId: 1, clientX: 300 });
    fireEvent.pointerMove(handle, { pointerId: 1, clientX: 350 });
    fireEvent.pointerUp(handle, { pointerId: 1, clientX: 350 });

    expect(localStorage.getItem("nexterm.sidebar.width")).toBe("350");
  });

  it("uses the default sidebar width when preference storage is blocked", () => {
    const read = vi.spyOn(localStorage, "getItem").mockImplementation(() => { throw new Error("blocked"); });
    const write = vi.spyOn(localStorage, "setItem").mockImplementation(() => { throw new Error("blocked"); });
    try {
      renderLayout();
      expect(screen.getByRole("separator", { name: "Resize sidebar" })).toHaveAttribute("aria-valuenow", "300");
    } finally {
      read.mockRestore();
      write.mockRestore();
    }
  });

  it("restores the persisted width on mount", () => {
    localStorage.setItem("nexterm.sidebar.width", "420");
    const { container } = renderLayout();
    const layout = container.querySelector(".app-layout") as HTMLElement;
    expect(layout.style.getPropertyValue("--sidebar-width")).toBe("420px");
  });

  it("ignores out-of-range persisted widths and falls back to the default", () => {
    localStorage.setItem("nexterm.sidebar.width", "99999");
    const { container } = renderLayout();
    const layout = container.querySelector(".app-layout") as HTMLElement;
    expect(layout.style.getPropertyValue("--sidebar-width")).toBe(
      `${SIDEBAR_WIDTH_DEFAULT}px`,
    );
  });

  it("hides the resize handle and clears the inline grid width when collapsed", () => {
    localStorage.setItem("nexterm.sidebar.collapsed", "true");
    const { container } = renderLayout();
    const layout = container.querySelector(".app-layout") as HTMLElement;

    expect(
      screen.queryByRole("separator", { name: "Resize sidebar" }),
    ).not.toBeInTheDocument();
    // Collapsed must defer to the CSS var, not the persisted px width.
    expect(layout.style.getPropertyValue("--sidebar-width")).toBe("");
  });
});

it("never hides the connect button behind hover", () => {
  for (const css of [globalsCss, shellCss]) {
    const hiding = [...css.matchAll(/([^{}]+)\{[^{}]*opacity:\s*0;[^{}]*\}/g)].map(([, selector]) => selector);
    expect(hiding.filter((selector) => selector?.includes(".lp-action-btn-connect"))).toEqual([]);
  }
});
