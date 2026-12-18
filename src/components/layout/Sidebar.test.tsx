// Sidebar.test.tsx — passwords section entry and session list
//
// The password manager is a top-level section (independent of any SSH session),
// surfaced as a footer entry in the left sidebar that toggles a global view
// flag. Sessions whose transport died stay listed so they remain reachable.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import { save } from "@tauri-apps/plugin-dialog";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const sidebarStyles = ["globals.css", "shell.css"].map((file) =>
  readFileSync(resolve(process.cwd(), "src/styles", file), "utf8"),
);

// ── i18n mock ─────────────────────────────────────────────────────────────────
vi.mock("../../lib/i18n", () => ({
  useI18n: () => ({
    t: (k: string, params?: { username?: string; count?: number }) => {
      const labels: Record<string, string> = {
        "sidebar.passwords": "Passwords",
        "session.connected": "Connected",
        "session.disconnected": "Disconnected",
        "session.error": "Error",
      };
      if (k === "sidebar.exportSuccess") return `Exported ${params?.count} profiles`;
      return k === "sidebar.connectAs" ? `Connect as ${params?.username}` : labels[k] ?? k;
    },
  }),
}));

// ── Tauri dialog plugin (export/import) ────────────────────────────────────────
vi.mock("@tauri-apps/plugin-dialog", () => ({
  save: vi.fn(),
  open: vi.fn(),
}));

// ── profileStore mock ───────────────────────────────────────────────────────────
const mockLoadProfiles = vi.fn();
const mockExportProfiles = vi.fn();
let _profiles: ConnectionProfile[] = [];
vi.mock("../../stores/profileStore", () => ({
  useProfileStore: vi.fn(() => ({
    profiles: _profiles,
    loading: false,
    loadProfiles: mockLoadProfiles,
    deleteProfile: vi.fn(),
    reorderProfiles: vi.fn(),
    exportProfiles: mockExportProfiles,
    importProfiles: vi.fn(),
  })),
}));

// ── sessionStore mock ───────────────────────────────────────────────────────────
const mockSetActiveSession = vi.fn();
let _sessions = new Map<string, SessionEntry>();
let _activeSessionId: string | null = null;
vi.mock("../../stores/sessionStore", () => ({
  useSessionStore: vi.fn(() => ({
    sessions: _sessions,
    activeSessionId: _activeSessionId,
    setActiveSession: mockSetActiveSession,
  })),
}));

// ── workspaceStore mock (selector-aware) ────────────────────────────────────────
const mockSetPasswordsViewOpen = vi.fn();
const mockSetSidebarGroupOrder = vi.fn();
let _workspaceState: {
  passwordsViewOpen: boolean;
  setPasswordsViewOpen: typeof mockSetPasswordsViewOpen;
  sidebarGroupOrder: string[];
  setSidebarGroupOrder: typeof mockSetSidebarGroupOrder;
};
vi.mock("../../stores/workspaceStore", () => ({
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  useWorkspaceStore: vi.fn((selector?: (s: any) => any) =>
    typeof selector === "function"
      ? selector(_workspaceState)
      : _workspaceState,
  ),
}));

import { Sidebar } from "./Sidebar";
import type { SessionEntry } from "../../stores/sessionStore";
import type { ConnectionProfile } from "../../lib/types";

const noop = () => {};

const profile: ConnectionProfile = {
  id: "p1",
  name: "Prod box",
  host: "prod.example.com",
  port: 22,
  users: [
    {
      id: "u1",
      username: "deploy",
      isDefault: true,
      authMethod: { type: "password" },
    },
  ],
  tunnels: [],
  createdAt: "2026-01-01T00:00:00.000Z",
  updatedAt: "2026-01-01T00:00:00.000Z",
};

function session(
  id: string,
  state: SessionEntry["state"],
  username: string,
): SessionEntry {
  return {
    id,
    profileId: profile.id,
    profileName: profile.name,
    host: profile.host,
    userId: "u1",
    username,
    port: 22,
    connectedAt: Date.now(),
    state,
    terminals: [],
    activeTerminalId: null,
  };
}

it.each([false, true])("pins New beside Passwords when collapsed=%s", (collapsed) => {
  const onNewProfile = vi.fn();
  renderSidebar(collapsed, onNewProfile);
  const footer = screen.getByRole("button", { name: "Passwords" }).parentElement!;
  const newProfile = within(footer).getByRole("button", { name: "sidebar.newProfile" });

  fireEvent.click(newProfile);
  expect(onNewProfile).toHaveBeenCalledOnce();
});

it("expands an offline profile to show its credential and connects as that user", () => {
  _profiles = [profile];
  const onConnect = vi.fn();
  renderSidebar(false, noop, onConnect);
  const disclosure = screen.getByRole("button", { name: /^Prod box/ });
  expect(disclosure).toHaveAttribute("aria-expanded", "false");
  expect(screen.queryByRole("button", { name: "Connect as deploy" })).not.toBeInTheDocument();

  fireEvent.click(disclosure);
  expect(disclosure).toHaveAttribute("aria-expanded", "true");
  fireEvent.click(screen.getByRole("button", { name: "Connect as deploy" }));
  expect(onConnect).toHaveBeenCalledExactlyOnceWith(profile.id, "u1");

  fireEvent.click(disclosure);
  expect(screen.queryByRole("button", { name: "Connect as deploy" })).not.toBeInTheDocument();
});

function renderSidebar(collapsed = false, onNewProfile = noop, onConnect = noop) {
  return render(
    <Sidebar
      onConnect={onConnect}
      onDisconnect={noop}
      onNewProfile={onNewProfile}
      onEditProfile={noop}
      connectingProfileId={null}
      connectError={null}
      onClearError={noop}
      collapsed={collapsed}
      onToggleCollapsed={noop}
    />,
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  _profiles = [];
  _sessions = new Map();
  _activeSessionId = null;
  _workspaceState = {
    passwordsViewOpen: false,
    setPasswordsViewOpen: mockSetPasswordsViewOpen,
    sidebarGroupOrder: [],
    setSidebarGroupOrder: mockSetSidebarGroupOrder,
  };
});

describe("Sidebar profile export", () => {
  beforeEach(() => {
    HTMLDialogElement.prototype.showModal = function () { this.open = true; };
    HTMLDialogElement.prototype.close = function () { this.open = false; };
  });

  function startExport() {
    _profiles = [profile];
    vi.mocked(save).mockResolvedValue("/export.json");
    renderSidebar();
    fireEvent.click(screen.getByRole("button", { name: "sidebar.moreActions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "sidebar.export" }));
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "sidebar.export" }));
  }

  it("shows a permissions warning in the export dialog after a successful save", async () => {
    mockExportProfiles.mockResolvedValue({ count: 1, permissionsWarning: true });
    startExport();

    const warning = await screen.findByText("sidebar.exportDialog.permissionsWarning");
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByRole("status")).toContainElement(warning);
    expect(within(dialog).getByText("Exported 1 profiles")).toBeVisible();
    expect(within(dialog).queryByRole("button", { name: "sidebar.export" })).toBeNull();
    expect(mockExportProfiles).toHaveBeenCalledExactlyOnceWith("/export.json", false, undefined);
    fireEvent.click(within(dialog).getByRole("button", { name: "general.close" }));
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("still closes the dialog and shows the success banner after a hardened export", async () => {
    mockExportProfiles.mockResolvedValue({ count: 1, permissionsWarning: false });
    startExport();

    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(screen.getByText(/Exported 1 profiles$/)).toBeVisible();
    expect(screen.queryByText("sidebar.exportDialog.permissionsWarning")).toBeNull();
  });
});

describe("Sidebar — passwords section entry (expanded)", () => {
  it("renders a Passwords entry in the footer", () => {
    renderSidebar();
    expect(
      screen.getByRole("button", { name: "Passwords" }),
    ).toBeInTheDocument();
  });

  it("clicking the entry opens the passwords view via the global setter", () => {
    renderSidebar();
    fireEvent.click(screen.getByRole("button", { name: "Passwords" }));
    expect(mockSetPasswordsViewOpen).toHaveBeenCalledWith(true);
  });

  it("entry has aria-pressed=false when the view is closed", () => {
    renderSidebar();
    expect(screen.getByRole("button", { name: "Passwords" })).toHaveAttribute(
      "aria-pressed",
      "false",
    );
  });

  it("entry reflects the open view via aria-pressed and toggles it closed", () => {
    _workspaceState.passwordsViewOpen = true;
    renderSidebar();
    const btn = screen.getByRole("button", { name: "Passwords" });
    expect(btn).toHaveAttribute("aria-pressed", "true");
    fireEvent.click(btn);
    expect(mockSetPasswordsViewOpen).toHaveBeenCalledWith(false);
  });
});

describe("Sidebar — dead sessions stay listed", () => {
  beforeEach(() => {
    _profiles = [profile];
  });

  function expandProfile() {
    fireEvent.click(screen.getByText("Prod box"));
  }

  it("renders a disconnected session row with the dead state marker", () => {
    _sessions = new Map([["s1", session("s1", "disconnected", "deploy")]]);
    renderSidebar();
    expandProfile();

    const row = screen
      .getByText("Disconnected")
      .closest(".sidebar-nested-session");
    expect(row).toHaveClass("sidebar-nested-session-dead");
    expect(screen.getByText("deploy")).toBeInTheDocument();
    expect(row).toHaveAttribute("title", "deploy@prod.example.com:22");
  });

  it("renders a failed session row as dead too", () => {
    _sessions = new Map([
      [
        "s1",
        session("s1", { error: { message: "connection reset" } }, "deploy"),
      ],
    ]);
    renderSidebar();
    expandProfile();

    const row = screen.getByText("Error").closest(".sidebar-nested-session");
    expect(row).toHaveClass("sidebar-nested-session-dead");
  });

  it("clicking a dead session row activates it", () => {
    _sessions = new Map([["s1", session("s1", "disconnected", "deploy")]]);
    renderSidebar();
    expandProfile();

    fireEvent.click(screen.getByText("Disconnected"));
    expect(mockSetActiveSession).toHaveBeenCalledWith("s1");
  });

  it("omits the disconnect button on a dead row but keeps it on a live one", () => {
    _sessions = new Map([
      ["s1", session("s1", "disconnected", "deploy")],
      ["s2", session("s2", "connected", "admin")],
    ]);
    // A live session auto-expands the profile, so no click is needed here.
    renderSidebar();

    const deadRow = screen
      .getByText("Disconnected")
      .closest(".sidebar-nested-session");
    const liveRow = screen
      .getByText("admin")
      .closest(".sidebar-nested-session");
    expect(screen.queryByText("Connected")).toBeNull();
    expect(liveRow).toHaveAttribute("title", "admin@prod.example.com:22");
    expect(
      liveRow?.querySelector(".sidebar-nested-session-elapsed"),
    ).not.toBeNull();
    expect(
      deadRow?.querySelector(".sidebar-nested-session-elapsed"),
    ).toBeNull();
    expect(deadRow?.querySelector(".sidebar-nested-disconnect-btn")).toBeNull();
    expect(
      liveRow?.querySelector(".sidebar-nested-disconnect-btn"),
    ).not.toBeNull();
  });
});

describe("Sidebar — connection details", () => {
  beforeEach(() => {
    _profiles = [profile];
    _sessions = new Map([
      ["s1", { ...session("s1", "connected", "deploy"), connectedAt: Date.now() - 17 * 60_000 }],
      ["s2", {
        ...session("s2", "connected", "admin"),
        host: "192.0.2.1",
        port: 2200,
        connectedAt: Date.now() - 42 * 60_000,
      }],
    ]);
  });

  // Use the real stylesheets; Vitest stubs stylesheet imports.
  function withSidebarStyles(assert: () => void) {
    const styles = sidebarStyles.map((css) => {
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

  it("hides inactive details at rest without removing their accessible descriptions", () => {
    withSidebarStyles(() => {
      renderSidebar();
      const disclosure = screen.getByRole("button", { name: /^Prod box/ });
      expect(within(disclosure).getByText("deploy@prod.example.com:22")).not.toBeVisible();
      expect(screen.getByText("17m", { selector: ".lp-elapsed" })).not.toBeVisible();
      expect(disclosure).toHaveAccessibleDescription("deploy@prod.example.com:22 · 17m");

      const inactive = screen.getByRole("button", { name: /^admin/ });
      expect(inactive).toBeVisible();
      expect(within(inactive).getByText("@192.0.2.1:2200")).not.toBeVisible();
      expect(within(inactive).getByText("42m")).not.toBeVisible();
      expect(inactive).toHaveAccessibleDescription("admin@192.0.2.1:2200 · 42m");
    });
  });

  it("keeps the active session details visible when expanded or represented by its profile", () => {
    _activeSessionId = "s2";
    withSidebarStyles(() => {
      renderSidebar();
      const active = screen.getByRole("button", { name: /^admin/ });
      expect(active).toHaveAttribute("aria-current", "true");
      expect(within(active).getByText("@192.0.2.1:2200")).toBeVisible();
      expect(within(active).getByText("42m")).toBeVisible();
      expect(within(screen.getByRole("button", { name: /^deploy/ })).getByText("17m")).not.toBeVisible();

      const disclosure = screen.getByRole("button", { name: /^Prod box/ });
      fireEvent.click(disclosure);
      expect(disclosure).toHaveAttribute("aria-expanded", "false");
      expect(within(disclosure).getByText("deploy@prod.example.com:22")).toBeVisible();
      expect(screen.getByText("42m")).toBeVisible();
    });
  });

  it.each(["session", "profile"])("reveals details only in the focused %s row", (row) => {
    renderSidebar();
    const inactive = screen.getByRole("button", { name: /^admin/ });
    const disclosure = screen.getByRole("button", { name: /^Prod box/ });
    const sessionDetails = [
      within(inactive).getByText("@192.0.2.1:2200"),
      within(inactive).getByText("42m"),
    ];
    const profileDetails = [
      within(disclosure).getByText("deploy@prod.example.com:22"),
      screen.getByText("17m", { selector: ".lp-elapsed" }),
    ];
    const [focused, visible, hidden] = row === "session"
      ? [inactive, sessionDetails, profileDetails] as const
      : [disclosure, profileDetails, sessionDetails] as const;

    // Set focus before applying the cascade: jsdom caches computed styles across
    // focus changes, so exercise the two focus targets on separate fresh DOMs.
    focused.focus();
    expect(focused).toHaveFocus();
    withSidebarStyles(() => {
      visible.forEach((detail) => expect(detail).toBeVisible());
      hidden.forEach((detail) => expect(detail).not.toBeVisible());
    });
  });

  it.each(["Prod box", "deploy", "prod.example.com", "deploy@prod.example.com:22", "admin@192.0.2.1:2200", ":2200", "42m"])(
    "finds the profile with search query %s even when its details are hidden",
    (query) => {
      _profiles.push({ ...profile, id: "p2", name: "Other host", host: "other.example.com", users: [] });
      renderSidebar();
      const search = screen.getByRole("textbox", { name: "sidebar.search" });
      fireEvent.change(search, { target: { value: query } });
      expect(screen.getByRole("button", { name: /^Prod box/ })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: /^Other host/ })).not.toBeInTheDocument();
    },
  );
});

describe("Sidebar — actions overflow menu", () => {
  function openMenu() {
    fireEvent.click(
      screen.getByRole("button", { name: "sidebar.moreActions" }),
    );
  }

  it("keeps the menu closed until the overflow button is pressed", () => {
    renderSidebar();
    const btn = screen.getByRole("button", { name: "sidebar.moreActions" });
    expect(btn).toHaveAttribute("aria-haspopup", "menu");
    expect(btn).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("opens a menu holding the import and export actions", () => {
    renderSidebar();
    openMenu();

    expect(screen.getByRole("menu")).toBeInTheDocument();
    expect(
      screen.getByRole("menuitem", { name: "sidebar.import" }),
    ).toBeInTheDocument();
    expect(
      screen.getByRole("menuitem", { name: "sidebar.export" }),
    ).toBeInTheDocument();
  });

  it("closes the menu on Escape", () => {
    renderSidebar();
    openMenu();
    expect(screen.getByRole("menu")).toBeInTheDocument();

    fireEvent.keyDown(document, { key: "Escape" });
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("closes the menu when clicking outside it", () => {
    renderSidebar();
    openMenu();

    fireEvent.mouseDown(document.body);
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("keeps a single prominent New action outside the menu", () => {
    renderSidebar();
    expect(screen.getAllByRole("button", { name: "sidebar.newProfile" })).toHaveLength(1);
    expect(screen.queryByText("sidebar.import")).toBeNull();
    expect(screen.queryByText("sidebar.export")).toBeNull();
  });
});

describe("Sidebar — group collapse", () => {
  const devProfile: ConnectionProfile = {
    ...profile,
    id: "p2",
    name: "Dev box",
    host: "dev.example.com",
  };

  beforeEach(() => {
    _profiles = [profile, devProfile];
  });

  function productionHeader() {
    return screen.getByRole("button", { name: /sidebar\.group\.production/ });
  }

  it("renders an expanded group header per group", () => {
    renderSidebar();
    expect(productionHeader()).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("Prod box")).toBeInTheDocument();
    expect(screen.getByText("Dev box")).toBeInTheDocument();
  });

  it("hides only the rows of the collapsed group", () => {
    renderSidebar();
    fireEvent.click(productionHeader());

    expect(productionHeader()).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByText("Prod box")).toBeNull();
    expect(screen.getByText("Dev box")).toBeInTheDocument();
  });

  it("restores the rows when the group is expanded again", () => {
    renderSidebar();
    fireEvent.click(productionHeader());
    fireEvent.click(productionHeader());

    expect(screen.getByText("Prod box")).toBeInTheDocument();
  });
});

describe("Sidebar — passwords section entry (collapsed rail)", () => {
  it("renders a Passwords rail button when collapsed", () => {
    renderSidebar(true);
    expect(
      screen.getByRole("button", { name: "Passwords" }),
    ).toBeInTheDocument();
  });

  it("clicking the collapsed rail button opens the passwords view", () => {
    renderSidebar(true);
    fireEvent.click(screen.getByRole("button", { name: "Passwords" }));
    expect(mockSetPasswordsViewOpen).toHaveBeenCalledWith(true);
  });
});

describe("Sidebar — persisted group order", () => {
  const devProfile: ConnectionProfile = {
    ...profile,
    id: "p2",
    name: "Dev box",
    host: "dev.example.com",
  };

  function groupLabels() {
    return screen
      .getAllByRole("button", { name: /sidebar\.group\./ })
      .map((btn) => btn.textContent);
  }

  beforeEach(() => {
    _profiles = [profile, devProfile];
  });

  it("renders groups in their natural order when nothing is persisted", () => {
    renderSidebar();
    expect(groupLabels()).toEqual([
      "▼sidebar.group.production1",
      "▼sidebar.group.development1",
    ]);
  });

  it("renders groups in the persisted order", () => {
    _workspaceState.sidebarGroupOrder = ["development", "production"];
    renderSidebar();
    expect(groupLabels()).toEqual([
      "▼sidebar.group.development1",
      "▼sidebar.group.production1",
    ]);
  });

  it("ignores persisted keys that no longer have a group", () => {
    _workspaceState.sidebarGroupOrder = [
      "staging",
      "development",
      "production",
    ];
    renderSidebar();
    expect(groupLabels()).toEqual([
      "▼sidebar.group.development1",
      "▼sidebar.group.production1",
    ]);
  });
});
