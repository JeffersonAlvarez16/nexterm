// Sidebar.test.tsx — passwords section entry and session list
//
// The password manager is a top-level section (independent of any SSH session),
// surfaced as a footer entry in the left sidebar that toggles a global view
// flag. Sessions whose transport died stay listed so they remain reachable.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor, within } from "@testing-library/react";
import { open, save } from "@tauri-apps/plugin-dialog";

// ── i18n mock ─────────────────────────────────────────────────────────────────
vi.mock("../../lib/i18n", () => ({
  useI18n: () => ({
    t: (k: string, params?: { username?: string; count?: number }) => {
      const labels: Record<string, string> = {
        "sidebar.passwords": "Passwords",
        "sidebar.connected": "Connected",
        "sidebar.directory": "Directory",
        "sidebar.directSession": "Direct session",
        "session.authenticating": "Authenticating",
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
const mockDeleteProfile = vi.fn();
const mockToggleFavorite = vi.fn();
let reorderError: string | null;
const mockExportProfiles = vi.fn();
const mockImportProfiles = vi.fn();
let _profiles: ConnectionProfile[] = [];
vi.mock("../../stores/profileStore", () => ({
  useProfileStore: Object.assign(vi.fn(() => ({
    profiles: _profiles,
    loading: false,
    loadProfiles: mockLoadProfiles,
    deleteProfile: mockDeleteProfile,
    reorderError,
    reorderProfiles: vi.fn(),
    exportProfiles: mockExportProfiles,
    importProfiles: mockImportProfiles,
  })), { getState: () => ({ error: null }) }),
}));

// ── sessionStore mock ───────────────────────────────────────────────────────────
const mockSetActiveSession = vi.fn();
const mockRenameSession = vi.fn();
let _sessions = new Map<string, SessionEntry>();
let _activeSessionId: string | null = null;
vi.mock("../../stores/sessionStore", () => ({
  useSessionStore: vi.fn(() => ({
    sessions: _sessions,
    activeSessionId: _activeSessionId,
    setActiveSession: mockSetActiveSession,
    renameSession: mockRenameSession,
  })),
}));

// ── workspaceStore mock (selector-aware) ────────────────────────────────────────
const mockSetPasswordsViewOpen = vi.fn();
const mockSetSidebarGroupOrder = vi.fn();
let _workspaceState: {
  passwordsViewOpen: boolean;
  setPasswordsViewOpen: typeof mockSetPasswordsViewOpen;
  sidebarGroupOrder: string[];
  favoriteProfileIds: string[];
  toggleFavoriteProfile: typeof mockToggleFavorite;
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

it("keeps the directory connect picker and edit actions separate from profile expansion", () => {
  _profiles = [{
    ...profile,
    users: [...profile.users, { ...profile.users[0]!, id: "u2", username: "admin" }],
  }];
  const onConnect = vi.fn();
  const onEdit = vi.fn();
  renderSidebar(false, noop, onConnect, noop, onEdit);
  const directory = within(screen.getByRole("region", { name: "Directory" }));
  const disclosure = directory.getByRole("button", { name: "Prod box" });
  const connect = directory.getByRole("button", { name: "sidebar.connect" });
  const overflow = directory.getByRole("button", { name: "sidebar.overflow" });

  fireEvent.click(connect);
  expect(connect).toHaveAttribute("aria-expanded", "true");
  fireEvent.click(directory.getByRole("button", { name: "admin" }));
  expect(onConnect).toHaveBeenCalledExactlyOnceWith(profile.id, "u2");
  expect(connect).toHaveAttribute("aria-expanded", "false");
  expect(disclosure).toHaveAttribute("aria-expanded", "false");

  fireEvent.click(overflow);
  const edit = directory.getByRole("button", { name: "sidebar.edit" });
  edit.focus();
  fireEvent.keyDown(edit, { key: "Escape" });
  expect(overflow).toHaveFocus();
  expect(overflow).toHaveAttribute("aria-expanded", "false");

  fireEvent.click(overflow);
  fireEvent.click(directory.getByRole("button", { name: "sidebar.edit" }));
  expect(onEdit).toHaveBeenCalledExactlyOnceWith(profile.id);
  expect(overflow).toHaveAttribute("aria-expanded", "false");
  expect(disclosure).toHaveAttribute("aria-expanded", "false");
});

it("connects on double click without needing the hover button", () => {
  _profiles = [profile];
  const onConnect = vi.fn();
  renderSidebar(false, noop, onConnect);
  fireEvent.doubleClick(screen.getByTitle(new RegExp(profile.name + " ·")));
  expect(onConnect).toHaveBeenCalledExactlyOnceWith(profile.id);
});

function renderSidebar(collapsed = false, onNewProfile = noop, onConnect = noop, onDisconnect = noop, onEditProfile = noop) {
  return render(
    <Sidebar
      onConnect={onConnect}
      onDisconnect={onDisconnect}
      onNewProfile={onNewProfile}
      onEditProfile={onEditProfile}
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
  reorderError = null;
  _sessions = new Map();
  _activeSessionId = null;
  _workspaceState = {
    passwordsViewOpen: false,
    setPasswordsViewOpen: mockSetPasswordsViewOpen,
    sidebarGroupOrder: [],
    favoriteProfileIds: [],
    toggleFavoriteProfile: mockToggleFavorite,
    setSidebarGroupOrder: mockSetSidebarGroupOrder,
  };
});

it("offers session rename with a double-click and from the live row menu", () => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  _profiles = [profile];
  _sessions.set("s1", session("s1", "connected", "deploy"));
  renderSidebar();
  const row = within(screen.getByRole("region", { name: "Connected (1)" }));
  fireEvent.doubleClick(row.getByRole("button", { name: "Prod box › deploy" }));
  const input = screen.getByRole("textbox", { name: "session.name" });
  fireEvent.change(input, { target: { value: "Job review" } });
  fireEvent.keyDown(input, { key: "Enter" });
  expect(mockRenameSession).toHaveBeenCalledWith("s1", "Job review");
  fireEvent.click(row.getByRole("button", { name: "sidebar.overflow" }));
  fireEvent.click(row.getByRole("button", { name: "session.rename" }));
  fireEvent.keyDown(screen.getByRole("textbox", { name: "session.name" }), { key: "Escape" });
  expect(mockRenameSession).toHaveBeenCalledOnce();
});

it("offers a favorite from the row and menu and keeps pinned profiles in their folders", () => {
  _profiles = [profile];
  const view = renderSidebar();
  expect(screen.queryByRole("list", { name: "sidebar.favorites" })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "sidebar.favoriteProfile" }));
  expect(mockToggleFavorite).toHaveBeenCalledWith(profile.id);
  _workspaceState.favoriteProfileIds = [profile.id];
  view.rerender(<Sidebar onConnect={noop} onDisconnect={noop} onNewProfile={noop} onEditProfile={noop}
    connectingProfileId={null} connectError={null} onClearError={noop} collapsed={false} onToggleCollapsed={noop} />);
  const favorites = screen.getByRole("list", { name: "sidebar.favorites" });
  const folder = screen.getByRole("list", { name: "sidebar.group.production" });
  expect(favorites.compareDocumentPosition(folder) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(within(folder).getByText(profile.name)).toBeVisible();
  const row = within(favorites);
  expect(row.getByRole("button", { name: "sidebar.favoriteProfile" })).toHaveAttribute("aria-pressed", "true");
  fireEvent.click(row.getByRole("button", { name: "sidebar.overflow" }));
  fireEvent.click(row.getByRole("button", { name: "sidebar.removeFavorite" }));
  expect(mockToggleFavorite).toHaveBeenCalledTimes(2);
});

it("reports failed deletes and reorders in the sidebar and reloads after a failed delete", async () => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  _profiles = [profile];
  reorderError = "reorder failed";
  mockDeleteProfile.mockRejectedValue("delete failed");
  renderSidebar();
  expect(screen.getByRole("alert")).toHaveTextContent("reorder failed");
  fireEvent.click(screen.getByRole("button", { name: "sidebar.overflow" }));
  fireEvent.click(screen.getByRole("button", { name: "sidebar.delete" }));
  fireEvent.click(screen.getByRole("button", { name: "sidebar.deleteConfirmDelete" }));
  await waitFor(() => expect(screen.getAllByRole("alert").some((node) => node.textContent?.includes("delete failed"))).toBe(true));
  expect(mockLoadProfiles).toHaveBeenCalledTimes(2);
  expect(screen.getByText(profile.name)).toBeVisible();
});

it("explains known connection failures and leaves the original diagnostic available, without changing unknown errors", () => {
  const renderError = (connectError: string) => <Sidebar onConnect={noop} onDisconnect={noop}
    onNewProfile={noop} onEditProfile={noop} connectingProfileId={null} connectError={connectError}
    onClearError={noop} collapsed={false} onToggleCollapsed={noop} />;
  const cases = [
    ["AppError: Key error: Failed to decrypt key /fixtures/key: cryptographic error", "connection.errorPassphrase"],
    ["Authentication failed: Server rejected authentication for user 'demo'", "connection.errorLoginRejected"],
    ["Key error: Failed to read key file /fixtures/key: Permission denied", "connection.errorUnreadableKey"],
  ] as const;
  const view = render(renderError(cases[0][0]));
  for (const [error, label] of cases) {
    view.rerender(renderError(error));
    const alert = within(screen.getByRole("alert"));
    expect(alert.getByText(label)).toBeVisible();
    const details = alert.getByText(error).closest("details");
    expect(details).not.toHaveAttribute("open");
    expect(alert.getByText("connection.errorDetails").parentElement).toBe(details);
  }
  const unknown = "Authentication failed: Password or passphrase required";
  view.rerender(renderError(unknown));
  expect(screen.getByRole("alert")).toHaveTextContent(unknown);
  expect(screen.queryByText("connection.errorDetails")).not.toBeInTheDocument();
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

describe("Sidebar profile import", () => {
  it("shows partial import errors rather than reporting unqualified success", async () => {
    vi.mocked(open).mockResolvedValue("/import.json");
    mockImportProfiles.mockResolvedValue({
      imported: 1, skipped: 2, errors: ["Skipped invalid profile: 'fixture'"],
    });
    renderSidebar();
    fireEvent.click(screen.getByRole("button", { name: "sidebar.moreActions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "sidebar.import" }));
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("sidebar.importSuccess");
    expect(alert).toHaveTextContent("Skipped invalid profile: 'fixture'");
    expect(mockImportProfiles).toHaveBeenCalledExactlyOnceWith("/import.json");
  });

  it("tells the user to unlock the vault when unencrypted import contains credentials", async () => {
    vi.mocked(open).mockResolvedValue("/import.json");
    mockImportProfiles.mockRejectedValue(new Error("Vault is locked — unlock with master password first"));
    renderSidebar();
    fireEvent.click(screen.getByRole("button", { name: "sidebar.moreActions" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "sidebar.import" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("vault.unlockToContinue");
    expect(mockImportProfiles).toHaveBeenCalledExactlyOnceWith("/import.json");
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

  it("keeps disconnected credentials reachable without offering disconnect", () => {
    _sessions = new Map([["s1", session("s1", "disconnected", "deploy")]]);
    renderSidebar();
    expandProfile();

    const directory = screen.getByRole("region", { name: "Directory" });
    expect(within(directory).getByRole("button", { name: "deploy Disconnected" })).toBeInTheDocument();
    expect(within(directory).queryByRole("button", { name: "sidebar.disconnect" })).toBeNull();
  });
});

describe("Sidebar — live sessions and search", () => {
  const connectedSection = () => within(screen.getByRole("region", { name: /^Connected/ }));
  const directory = () => within(screen.getByRole("region", { name: "Directory" }));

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

  it("puts one row per live transport above the directory, including multiple sessions for one credential", () => {
    _profiles.push({ ...profile, id: "p2", name: "logs", users: [] });
    _sessions.set("s3", session("s3", "connecting", "deploy"));
    _sessions.set("s4", { ...session("s4", "authenticating", "service"), profileId: "p2" });
    _sessions.set("s5", session("s5", "disconnected", "offline"));
    _sessions.set("s6", session("s6", { error: { message: "failed" } }, "failed"));
    renderSidebar();

    expect(screen.getAllByRole("heading", { level: 2 }).map((heading) => heading.textContent))
      .toEqual(["Connected (4)", "Directory"]);
    const rows = connectedSection().getAllByRole("listitem");
    expect(rows).toHaveLength(4);
    expect(connectedSection().getAllByRole("button", { name: "Prod box › deploy" })).toHaveLength(2);
    expect(connectedSection().getByRole("button", { name: "logs › Direct session" }))
      .toHaveAccessibleDescription(/Authenticating/);
    for (const row of rows) expect(row.querySelectorAll(".lp-status-dot-live")).toHaveLength(1);
  });

  it("hides the connected section when there are only dead sessions", () => {
    _sessions = new Map([["s1", session("s1", "disconnected", "deploy")]]);
    renderSidebar();
    expect(screen.queryByRole("heading", { name: /^Connected/ })).not.toBeInTheDocument();
    expect(directory().getByRole("button", { name: "Prod box" })).toBeInTheDocument();
  });

  it("marks only the active live row, focuses another session, and disconnects without selecting again", () => {
    _activeSessionId = "s2";
    _workspaceState.passwordsViewOpen = true;
    const onDisconnect = vi.fn();
    renderSidebar(false, noop, noop, onDisconnect);

    const active = connectedSection().getByRole("button", { name: "Prod box › admin" });
    const other = connectedSection().getByRole("button", { name: "Prod box › deploy" });
    expect(active).toHaveAttribute("aria-current", "true");
    expect(active).toHaveAccessibleDescription(/admin@192\.0\.2\.1:2200.*42m/);
    expect(other).not.toHaveAttribute("aria-current");
    fireEvent.click(other);
    expect(mockSetPasswordsViewOpen).toHaveBeenCalledExactlyOnceWith(false);
    expect(mockSetActiveSession).toHaveBeenCalledExactlyOnceWith("s1");
    fireEvent.click(within(active.closest("li")!).getByRole("button", { name: "sidebar.disconnect" }));
    expect(onDisconnect).toHaveBeenCalledExactlyOnceWith("s2");
    expect(mockSetActiveSession).toHaveBeenCalledTimes(1);
  });

  it("leaves directory credentials collapsed and shows no directory status dots or elapsed times", () => {
    _activeSessionId = "s2";
    renderSidebar();
    const disclosure = directory().getByRole("button", { name: "Prod box" });
    expect(disclosure).toHaveAttribute("aria-expanded", "false");
    expect(directory().queryByRole("button", { name: "admin" })).not.toBeInTheDocument();
    fireEvent.click(disclosure);
    expect(disclosure).toHaveAttribute("aria-expanded", "true");
    expect(directory().getByRole("button", { name: "admin" })).toBeInTheDocument();
    const section = screen.getByRole("region", { name: "Directory" });
    expect(section.querySelector(".lp-status-dot, .indicator, .sidebar-tree-branch")).toBeNull();
    expect(within(section).queryByText(/17m|42m/)).not.toBeInTheDocument();
    expect(section.querySelector("[aria-current]")).toBeNull();
  });

  it.each([
    ["Prod box", ["deploy", "admin"]],
    ["deploy", ["deploy"]],
    ["prod.example.com", ["deploy", "admin"]],
    ["deploy@prod.example.com:22", ["deploy"]],
    ["admin@192.0.2.1:2200", ["admin"]],
    [":2200", ["admin"]],
    ["42m", ["admin"]],
  ] as const)("filters the directory and counts only live rows matching %s", (query, users) => {
    _profiles.push({ ...profile, id: "p2", name: "Other host", host: "other.example.com", users: [] });
    renderSidebar();
    fireEvent.change(screen.getByRole("textbox", { name: "sidebar.search" }), { target: { value: query } });

    expect(directory().getByRole("button", { name: "Prod box" })).toBeInTheDocument();
    expect(directory().queryByText("Other host")).not.toBeInTheDocument();
    expect(connectedSection().getByRole("heading", { name: `Connected (${users.length})` })).toBeInTheDocument();
    expect(connectedSection().getAllByRole("listitem")).toHaveLength(users.length);
    for (const user of users) {
      expect(connectedSection().getByRole("button", { name: `Prod box › ${user}` })).toBeInTheDocument();
    }
  });

  it("hides the connected section when the query matches only an idle credential", () => {
    _profiles = [{ ...profile, users: [...profile.users, { ...profile.users[0]!, id: "u2", username: "idle" }] }];
    renderSidebar();
    fireEvent.change(screen.getByRole("textbox", { name: "sidebar.search" }), { target: { value: "idle" } });
    expect(directory().getByRole("button", { name: "Prod box" })).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: /^Connected/ })).not.toBeInTheDocument();
  });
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
  it("shows a collapsible folder even when the directory has only one group", () => {
    _profiles = [{ ...profile, folder: "My Lab" }];
    renderSidebar();
    const folder = screen.getByRole("button", { name: /My Lab/ });
    expect(folder).toHaveTextContent("My Lab 1");
    expect(folder).toHaveAttribute("aria-expanded", "true");
    fireEvent.click(folder);
    expect(folder).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "Prod box" })).not.toBeInTheDocument();
  });

  it("opens matching folders during search without losing their previous collapsed state", () => {
    renderSidebar();
    fireEvent.click(productionHeader());
    const search = screen.getByRole("textbox", { name: "sidebar.search" });
    fireEvent.change(search, { target: { value: "deploy@prod.example.com" } });
    expect(productionHeader()).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByRole("button", { name: "Prod box" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Dev box" })).not.toBeInTheDocument();
    fireEvent.change(search, { target: { value: "" } });
    expect(productionHeader()).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("button", { name: "Prod box" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Dev box" })).toBeInTheDocument();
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
      "sidebar.group.production 1",
      "sidebar.group.development 1",
    ]);
  });

  it("renders groups in the persisted order", () => {
    _workspaceState.sidebarGroupOrder = ["development", "production"];
    renderSidebar();
    expect(groupLabels()).toEqual([
      "sidebar.group.development 1",
      "sidebar.group.production 1",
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
      "sidebar.group.development 1",
      "sidebar.group.production 1",
    ]);
  });
});
