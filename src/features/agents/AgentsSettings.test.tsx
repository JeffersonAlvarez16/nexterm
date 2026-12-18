import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import type { ConnectionProfile } from "../../lib/types";
import { useProfileStore } from "../../stores/profileStore";
import { AgentsSettings } from "./AgentsSettings";

const { invoke, copySecret } = vi.hoisted(() => ({ invoke: vi.fn(), copySecret: vi.fn() }));
vi.mock("../../lib/tauri", () => ({ tauriInvoke: invoke }));
vi.mock("../../lib/clipboard", () => ({ copySecret }));

const profiles = [
  { id: "dev", name: "Development", environment: "development" },
  { id: "prod", name: "Production", environment: "production" },
  { id: "unknown", name: "Unclassified" },
] as ConnectionProfile[];
const agent = { id: "alpha", name: "Alpha", hosts: ["dev"], allowlist: [], enabled: true, created_at: "2026-01-01T00:00:00Z" };
const fixture = "fake-credential-for-test-only";
const registry = { agents: [agent], enabled: false, kill_switch: false };
const audit = [
  { agent_id: "alpha", agent_name: "Alpha", profile_id: "prod", host_label: "Production", decision: "approved", command_or_path: "cat [REDACTED]" },
  { agent_id: "beta", agent_name: "Beta", profile_id: "prod", host_label: "Production", decision: "approved", command_or_path: "ls" },
  { agent_id: "alpha", agent_name: "Alpha", profile_id: "prod", host_label: "Production", decision: "denied", command_or_path: "whoami" },
  { agent_id: "alpha", agent_name: "Alpha", profile_id: "dev", host_label: "Development", decision: "approved", command_or_path: "pwd" },
].map((record) => ({
  ...record, timestamp: "2026-01-01T00:00:00Z", request_kind: "run_command", approver: "user",
  result: { exit_code: 0, duration_ms: 42, outcome: "COMPLETED" },
  output_excerpt: "output [REDACTED]", output_excerpt_truncated: false,
}));

beforeEach(() => {
  vi.resetAllMocks();
  localStorage.setItem("locale", "en");
  useProfileStore.setState({ profiles });
  let state = registry;
  invoke.mockImplementation(async (command, args) => {
    switch (command) {
      case "agent_list": return state;
      case "agent_access_enabled": state = { ...state, enabled: args.enabled }; return state;
      case "agents_kill_switch": state = { ...state, kill_switch: args.on }; return;
      case "agent_create": return { agent_id: "new", credential: fixture };
      case "agent_update": return;
      case "agent_revoke": state = { ...state, agents: [] }; return;
      case "agent_audit_recent": return audit;
      default: throw Error("Unexpected IPC: " + command);
    }
  });
  copySecret.mockResolvedValue(() => {});
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: vi.fn() } });
});

afterEach(() => {
  cleanup();
  localStorage.clear();
  Reflect.deleteProperty(navigator, "clipboard");
});

function renderPanel() {
  return render(<AgentsSettings />, { wrapper: I18nProvider });
}

async function openCreate() {
  fireEvent.click(await screen.findByRole("button", { name: "Create agent" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Agent name" }), { target: { value: "Build agent" } });
}

it("shows disabled access initially and invokes both the access preference and kill switch", async () => {
  renderPanel();
  await screen.findByText("Alpha");
  const enabled = screen.getByRole("switch", { name: "Agent access" });
  expect(enabled).not.toBeChecked();
  fireEvent.click(enabled);
  await waitFor(() => expect(enabled).toBeChecked());
  expect(invoke).toHaveBeenCalledWith("agent_access_enabled", { enabled: true });
  fireEvent.click(screen.getByRole("button", { name: "Cut all access" }));
  expect(invoke).toHaveBeenCalledWith("agents_kill_switch", { on: true });
  expect(await screen.findByText("All agent access is blocked.")).toBeInTheDocument();
  expect(enabled).not.toBeChecked();
  expect(enabled).toBeDisabled();
});

it("enrolls explicit hosts and exact rules; reveals, copies and clears the credential only once", async () => {
  renderPanel();
  await openCreate();
  const prod = screen.getByRole("checkbox", { name: "Production Protected" });
  expect(prod).not.toBeChecked();
  expect(screen.getByRole("checkbox", { name: "Unclassified Protected" })).not.toBeChecked();
  fireEvent.click(prod);
  fireEvent.click(screen.getByRole("button", { name: "Add rule" }));
  expect(screen.getByRole("combobox", { name: "Rule type 1" })).toHaveValue("exact");
  fireEvent.change(screen.getByRole("textbox", { name: "Command rule 1" }), { target: { value: "git status" } });
  fireEvent.click(screen.getByRole("button", { name: "Create" }));
  const secret = await screen.findByText(fixture);
  expect(invoke).toHaveBeenCalledWith("agent_create", {
    name: "Build agent", hosts: ["prod"], allowlist: [{ kind: "exact", pattern: "git status" }],
  });
  expect(screen.getAllByText(fixture)).toHaveLength(1);
  expect(screen.getByText("Claude Code")).toBeInTheDocument();
  expect(screen.getByText("Codex (~/.codex/config.toml)")).toBeInTheDocument();
  expect(screen.getByText("Gentle Shell / pi (~/.pi/agent/mcp.json)")).toBeInTheDocument();
  expect(screen.getByText("Other MCP clients (generic stdio JSON)")).toBeInTheDocument();
  expect(screen.getByText(/owner-only credential file.*0600/)).toBeInTheDocument();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Copy credential" })); });
  expect(copySecret).toHaveBeenCalledExactlyOnceWith(fixture);
  expect(JSON.stringify(localStorage)).not.toContain(fixture);
  expect(JSON.stringify(sessionStorage)).not.toContain(fixture);
  fireEvent.click(screen.getByRole("button", { name: "Close credential" }));
  expect(secret).not.toBeInTheDocument();
  await openCreate();
  expect(screen.queryByText(fixture)).not.toBeInTheDocument();
  expect(invoke.mock.calls.filter(([command]) => command === "agent_create")).toHaveLength(1);
});

it("requires explicit acknowledgement of the argument warning before saving a prefix rule", async () => {
  renderPanel();
  await openCreate();
  fireEvent.click(screen.getByRole("button", { name: "Add rule" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Command rule 1" }), { target: { value: "git status *" } });
  fireEvent.change(screen.getByRole("combobox", { name: "Rule type 1" }), { target: { value: "prefix" } });
  expect(screen.getByText(/arguments are not checked semantically/)).toBeInTheDocument();
  const submit = screen.getByRole("button", { name: "Create" });
  expect(submit).toBeDisabled();
  fireEvent.click(submit);
  expect(invoke.mock.calls.some(([command]) => command === "agent_create")).toBe(false);
  fireEvent.click(screen.getByRole("checkbox", { name: "I understand the risk of prefix rules" }));
  fireEvent.click(submit);
  expect(await screen.findByText(fixture)).toBeInTheDocument();
  expect(invoke).toHaveBeenCalledWith("agent_create", {
    name: "Build agent", hosts: [], allowlist: [{ kind: "prefix", pattern: "git status *" }],
  });
});

it("edits the existing allowlist and grants; only revokes after confirmation", async () => {
  renderPanel();
  fireEvent.click(await screen.findByRole("button", { name: "Edit Alpha" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "Development" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "Production Protected" }));
  fireEvent.click(screen.getByRole("button", { name: "Add rule" }));
  fireEvent.change(screen.getByRole("textbox", { name: "Command rule 1" }), { target: { value: "pwd" } });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  await screen.findByText("Alpha");
  expect(invoke).toHaveBeenCalledWith("agent_update", {
    agentId: "alpha", update: { name: "Alpha", enabled: true, hosts: ["prod"], allowlist: [{ kind: "exact", pattern: "pwd" }] },
  });
  fireEvent.click(screen.getByRole("button", { name: "Revoke Alpha" }));
  expect(invoke.mock.calls.some(([command]) => command === "agent_revoke")).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  expect(invoke.mock.calls.some(([command]) => command === "agent_revoke")).toBe(false);
  fireEvent.click(screen.getByRole("button", { name: "Revoke Alpha" }));
  fireEvent.click(screen.getByRole("button", { name: "Confirm revocation" }));
  await waitFor(() => expect(screen.queryByText("Alpha")).not.toBeInTheDocument());
  expect(invoke.mock.calls.filter(([command]) => command === "agent_revoke"))
    .toEqual([["agent_revoke", { agentId: "alpha" }]]);
});

it("combines agent, decision, and host audit filters and opens masked details", async () => {
  renderPanel();
  fireEvent.click(screen.getByRole("button", { name: "Audit log" }));
  const table = await screen.findByRole("table", { name: "Recent agent audit records" });
  expect(invoke).toHaveBeenCalledWith("agent_audit_recent", { limit: 100 });
  const rows = () => within(table).getAllByRole("row");
  expect(rows()).toHaveLength(5);
  const select = (label: string, option: string) => {
    const field = screen.getByRole("combobox", { name: label });
    fireEvent.change(field, { target: { value: (within(field).getByRole("option", { name: option }) as HTMLOptionElement).value } });
  };
  select("Filter by agent", "Alpha");
  expect(rows()).toHaveLength(4);
  select("Filter by decision", "Approved");
  expect(rows()).toHaveLength(3);
  select("Filter by host", "Production");
  expect(rows()).toHaveLength(2);
  expect(rows()[1]).toHaveTextContent("cat [REDACTED]");
  expect(rows()[1]).toHaveTextContent("42 ms");
  fireEvent.click(within(rows()[1]!).getByRole("button", { name: "Details" }));
  const drawer = screen.getByRole("region", { name: "Audit details" });
  expect(within(drawer).getByText("output [REDACTED]")).toBeInTheDocument();
  fireEvent.click(within(drawer).getByRole("button", { name: "Close details" }));
  expect(drawer).not.toBeInTheDocument();
});
