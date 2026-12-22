import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import userEvent from "@testing-library/user-event";
import { AgentApprovalDialog } from "../../features/agents/AgentApprovalDialog";
import { I18nProvider } from "../../lib/i18n";
import { AppLayout } from "./AppLayout";
import { useWorkspaceStore } from "../../stores/workspaceStore";

function renderLayout() {
  return render(<AppLayout onConnect={vi.fn()} onDisconnect={vi.fn()} onNewProfile={vi.fn()}
    onEditProfile={vi.fn()} connectingProfileId={null} connectError={null} onClearError={vi.fn()}>
    <div>Workspace</div>
  </AppLayout>, { wrapper: I18nProvider });
}

const { invoke, listen } = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen }));
vi.mock("../../lib/tauri", () => ({ tauriInvoke: invoke }));
vi.mock("../../features/terminal/useTerminal", () => ({
  applyThemeToAllTerminals: vi.fn(),
  applyFontSizeToAllTerminals: vi.fn(),
}));

beforeEach(() => {
  listen.mockReset().mockResolvedValue(() => {});
  localStorage.setItem("locale", "es");
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
});

afterEach(() => {
  cleanup();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
  useWorkspaceStore.getState().setAgentsViewOpen(false);
  localStorage.clear();
});

it("opens Agents directly in either sidebar layout, reflects effective access, and keeps the Settings entry", async () => {
  let registry = { enabled: true, kill_switch: false, agents: [] };
  invoke.mockImplementation(async (command, args) => {
    switch (command) {
      case "load_profiles": return [];
      case "agent_list": return registry;
      case "agent_access_enabled":
        if (args?.enabled !== undefined) registry = { ...registry, enabled: args.enabled };
        return registry;
      case "agents_kill_switch": registry = { ...registry, kill_switch: args.on }; return;
      default: throw new Error(`Unexpected IPC: ${command}`);
    }
  });
  renderLayout();

  const agents = () => screen.getByRole("button", { name: "Agentes" });
  expect(agents()).toHaveAttribute("title", "Agentes");
  await waitFor(() => expect(agents()).toHaveAccessibleDescription("Acceso de agentes activado"));
  fireEvent.click(agents());
  const main = within(screen.getByRole("main"));
  const heading = () => main.getByRole("heading", { name: "Acceso de agentes" });
  expect(heading()).toHaveFocus();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  await waitFor(() => expect(main.getByRole("switch")).toBeChecked());
  fireEvent.click(main.getByRole("button", { name: "Cortar todo" }));
  await waitFor(() => expect(agents()).not.toHaveAccessibleDescription("Acceso de agentes activado"));
  fireEvent.click(agents());
  expect(main.getByText("Workspace")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Colapsar sidebar" }));
  expect(agents()).toHaveAttribute("title", "Agentes");
  fireEvent.click(agents());
  expect(heading()).toBeVisible();
  fireEvent.click(agents());

  fireEvent.click(within(screen.getByRole("contentinfo")).getByRole("button", { name: "Ajustes" }));
  const dialog = within(screen.getByRole("dialog"));
  expect(dialog.getByRole("heading", { name: "Ajustes" })).toBeInTheDocument();
  fireEvent.click(dialog.getByRole("button", { name: "Acceso de agentes" }));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  expect(heading()).toHaveFocus();
});

it("keeps an approval visible with Deny focused while the Agents screen is open", async () => {
  const user = userEvent.setup();
  invoke.mockImplementation(async (command) => {
    switch (command) {
      case "agent_list":
      case "agent_access_enabled": return { enabled: true, kill_switch: false, agents: [] };
      case "load_profiles": return [];
      case "agent_approval_respond": return undefined;
      default: throw new Error(`Unexpected IPC: ${command}`);
    }
  });
  renderLayout();
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  fireEvent.click(screen.getByRole("button", { name: "Agentes" }));
  await screen.findByRole("switch");
  const receive = listen.mock.calls.find(([event]) => event === "agent-approval-request")?.[1];
  act(() => receive({ payload: {
    request_id: "test-request", agent_name: "Fixture agent", host: "Fixture host", operation: "read_file",
    target: "example.txt", protected: true, expires_at: new Date(Date.now() + 60_000).toISOString(),
  } }));
  const prompt = screen.getByRole("dialog");
  const deny = within(prompt).getByRole("button", { name: "Denegar" });
  expect(deny).toHaveFocus();
  fireEvent.click(screen.getByRole("button", { name: "Agentes" }));
  expect(prompt).toHaveAttribute("open");
  expect(deny).toHaveFocus();
  expect(invoke.mock.calls.filter(([cmd]) => cmd === "agent_approval_respond")).toEqual([]);
  await user.keyboard("{Enter}");
  expect(invoke.mock.calls.filter(([cmd]) => cmd === "agent_approval_respond")).toEqual([
    ["agent_approval_respond", { requestId: "test-request", approve: false }],
  ]);
  expect(screen.getByRole("heading", { name: "Acceso de agentes" })).toBeVisible();
});

it.each([false, true])("opens Settings from the sidebar footer (collapsed=%s)", async (collapsed) => {
  localStorage.setItem("nexterm.sidebar.collapsed", String(collapsed));
  invoke.mockImplementation(async (command) => {
    if (command === "load_profiles") return [];
    if (command === "agent_access_enabled") return { enabled: false, kill_switch: false };
    throw new Error(`Unexpected IPC: ${command}`);
  });
  const { container } = renderLayout();
  const footer = within(container.querySelector<HTMLElement>(collapsed ? ".sidebar-rail-footer" : ".sidebar-footer")!);
  const settings = footer.getByRole("button", { name: "Ajustes" });
  expect(settings).toHaveAttribute("title", "Ajustes");
  expect(settings).toHaveTextContent(collapsed ? /^$/ : /Ajustes/);
  expect(footer.getByRole("button", { name: "Agentes" })).toBeVisible();
  expect(footer.getByRole("button", { name: "Contraseñas" })).toBeVisible();
  fireEvent.click(settings);
  expect(await within(screen.getByRole("dialog")).findByRole("heading", { name: "Ajustes" })).toBeVisible();
});
