import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { AppLayout } from "./AppLayout";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("../../lib/tauri", () => ({ tauriInvoke: invoke }));
vi.mock("../../features/terminal/useTerminal", () => ({
  applyThemeToAllTerminals: vi.fn(),
  applyFontSizeToAllTerminals: vi.fn(),
}));

beforeEach(() => {
  localStorage.setItem("locale", "es");
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
});

afterEach(() => {
  cleanup();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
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
  render(<AppLayout onConnect={vi.fn()} onDisconnect={vi.fn()} onNewProfile={vi.fn()}
    onEditProfile={vi.fn()} connectingProfileId={null} connectError={null} onClearError={vi.fn()}>
    <div>Workspace</div>
  </AppLayout>, { wrapper: I18nProvider });

  const agents = () => screen.getByRole("button", { name: "Agentes" });
  expect(agents()).toHaveAttribute("title", "Agentes");
  await waitFor(() => expect(agents()).toHaveAccessibleDescription("Acceso de agentes activado"));
  fireEvent.click(agents());
  const dialog = within(screen.getByRole("dialog"));
  expect(dialog.getByRole("heading", { name: "Acceso de agentes" })).toBeInTheDocument();
  await waitFor(() => expect(dialog.getByRole("switch")).toBeChecked());
  fireEvent.click(dialog.getByRole("button", { name: "Cortar todo" }));
  await waitFor(() => expect(agents()).not.toHaveAccessibleDescription("Acceso de agentes activado"));
  fireEvent.click(dialog.getByRole("button", { name: "×" }));
  fireEvent.click(screen.getByRole("button", { name: "Colapsar sidebar" }));
  expect(agents()).toHaveAttribute("title", "Agentes");
  fireEvent.click(agents());
  expect(dialog.getByRole("heading", { name: "Acceso de agentes" })).toBeInTheDocument();
  fireEvent.click(dialog.getByRole("button", { name: "×" }));

  fireEvent.click(screen.getByRole("button", { name: "Ajustes" }));
  expect(dialog.getByRole("heading", { name: "Ajustes" })).toBeInTheDocument();
  fireEvent.click(dialog.getByRole("button", { name: "Acceso de agentes" }));
  expect(dialog.getByRole("heading", { name: "Acceso de agentes" })).toBeInTheDocument();
});
