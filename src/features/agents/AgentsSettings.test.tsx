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
const mask = "nxa1.••••••••";
const accessOff = "Agent access is disabled — agents cannot connect.";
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
  mockRegistry(registry);
  copySecret.mockResolvedValue(() => {});
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: vi.fn() } });
});

function mockRegistry(initial: typeof registry) {
  let state = initial;
  invoke.mockImplementation(async (command, args) => {
    switch (command) {
      case "agent_list": return state;
      case "agent_access_enabled": state = { ...state, enabled: args.enabled }; return state;
      case "agents_kill_switch": state = { ...state, kill_switch: args.on }; return;
      case "agent_create":
        state = { ...state, agents: [...state.agents, { ...agent, id: "new", name: args.name }] };
        return { agent_id: "new", credential: fixture };
      case "agent_update": return;
      case "agent_revoke": state = { ...state, agents: [] }; return;
      case "agent_audit_recent": return audit;
      default: throw Error("Unexpected IPC: " + command);
    }
  });
}

afterEach(() => {
  cleanup();
  vi.useRealTimers();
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
  expect(screen.queryByRole("button", { name: "Enable" })).not.toBeInTheDocument();
});

it("makes disabled access prominent and enables it only by explicit action", async () => {
  renderPanel();
  await screen.findByText("Alpha");
  expect(screen.getByText(accessOff)).toBeInTheDocument();
  expect(screen.getByRole("switch")).not.toBeChecked();
  expect(invoke).not.toHaveBeenCalledWith("agent_access_enabled", expect.anything());
  fireEvent.click(screen.getByRole("button", { name: "Enable" }));
  await waitFor(() => expect(screen.getByRole("switch")).toBeChecked());
  expect(invoke.mock.calls.filter(([command]) => command === "agent_access_enabled"))
    .toEqual([["agent_access_enabled", { enabled: true }]]);
  expect(screen.queryByText(accessOff)).not.toBeInTheDocument();
});

it.each([
  { enabled: false, kill_switch: false, first: true, offer: true },
  { enabled: false, kill_switch: false, first: false, offer: false },
  { enabled: true, kill_switch: false, first: true, offer: false },
  { enabled: false, kill_switch: true, first: true, offer: false },
])("offers activation in the first enrollment only when off and not blocked (%j)", async ({ enabled, kill_switch, first, offer }) => {
  mockRegistry({ enabled, kill_switch, agents: first ? [] : [agent] });
  renderPanel();
  await openCreate();
  fireEvent.click(screen.getByRole("button", { name: "Create" }));
  const success = within(await screen.findByRole("region", { name: "Agent credential" }));
  const action = success.queryByRole("button", { name: "Enable" });
  expect(invoke).not.toHaveBeenCalledWith("agent_access_enabled", expect.anything());
  expect(screen.getByRole("switch")).toHaveProperty("checked", enabled && !kill_switch);
  if (offer) {
    expect(action).toBeInTheDocument();
    await waitFor(() => expect(action).toBeEnabled());
    fireEvent.click(action!);
    await waitFor(() => expect(screen.getByRole("switch")).toBeChecked());
    expect(invoke.mock.calls.filter(([command]) => command === "agent_access_enabled"))
      .toEqual([["agent_access_enabled", { enabled: true }]]);
    expect(success.queryByRole("button", { name: "Enable" })).not.toBeInTheDocument();
    expect(success.getByRole("button", { name: "Copy credential" })).toBeInTheDocument();
  } else {
    expect(action).not.toBeInTheDocument();
  }
});

it("enrolls explicit hosts and exact rules; copies without revealing and discards the one-time credential", async () => {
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
  const masked = await screen.findByText(mask);
  expect(invoke).toHaveBeenCalledWith("agent_create", {
    name: "Build agent", hosts: ["prod"], allowlist: [{ kind: "exact", pattern: "git status" }],
  });
  expect(document.body).not.toHaveTextContent(fixture);
  expect(screen.getByText("Claude Code")).toBeInTheDocument();
  expect(screen.getByText("Codex (~/.codex/config.toml)")).toBeInTheDocument();
  expect(screen.getByText("Gentle Shell / pi (~/.pi/agent/mcp.json)")).toBeInTheDocument();
  expect(screen.getByText("Other MCP clients (generic stdio JSON)")).toBeInTheDocument();
  expect(screen.getByText(/owner-only credential file.*0600/)).toBeInTheDocument();
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Copy credential" })); });
  expect(copySecret).toHaveBeenCalledExactlyOnceWith(fixture);
  expect(screen.getByText("Copied. The app will attempt to clear the clipboard automatically.")).toBeInTheDocument();
  expect(document.body).not.toHaveTextContent(fixture);
  expect(JSON.stringify(localStorage)).not.toContain(fixture);
  expect(JSON.stringify(sessionStorage)).not.toContain(fixture);
  fireEvent.click(screen.getByRole("button", { name: "Close credential" }));
  expect(masked).not.toBeInTheDocument();
  await openCreate();
  expect(screen.queryByText(fixture)).not.toBeInTheDocument();
  expect(invoke.mock.calls.filter(([command]) => command === "agent_create")).toHaveLength(1);
});

it("reveals only by choice and masks again on hide, timeout, focus leaving, and window blur", async () => {
  renderPanel();
  await openCreate();
  fireEvent.click(screen.getByRole("button", { name: "Create" }));
  await screen.findByRole("region", { name: "Agent credential" });
  const show = () => screen.getByRole("button", { name: "Show" });
  const assertMasked = () => {
    expect(document.body).not.toHaveTextContent(fixture);
    expect(screen.getByText(mask)).toBeInTheDocument();
    expect(show()).toBeInTheDocument();
  };
  assertMasked();
  vi.useFakeTimers();
  fireEvent.click(show());
  expect(screen.getByText(fixture)).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Hide" }));
  assertMasked();

  fireEvent.click(show());
  act(() => { vi.advanceTimersByTime(9_999); });
  expect(screen.getByText(fixture)).toBeInTheDocument();
  act(() => { vi.advanceTimersByTime(1); });
  assertMasked();

  fireEvent.click(show());
  act(() => { screen.getByRole("switch").focus(); });
  assertMasked();

  fireEvent.click(show());
  fireEvent(window, new Event("blur"));
  assertMasked();
  expect(copySecret).not.toHaveBeenCalled();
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
  expect(await screen.findByText(mask)).toBeInTheDocument();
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
