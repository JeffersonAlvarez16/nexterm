import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { AgentApprovalDialog } from "./AgentApprovalDialog";

type Request = {
  request_id: string;
  profile_id: string;
  agent_name: string;
  host: string;
  protected: boolean;
  operation: string;
  target: string;
  expires_at: string;
};

const { invoke, listen, unlisten } = vi.hoisted(() => ({
  invoke: vi.fn(async (_command: string, _args: unknown) => {}),
  listen: vi.fn<(name: string, receive: (event: { payload: Request }) => void, options: unknown) => Promise<() => void>>(),
  unlisten: vi.fn(),
}));

vi.mock("../../lib/tauri", () => ({ tauriInvoke: invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen }));

const dialogPrototype = HTMLDialogElement.prototype;
const showModal = vi.fn(function (this: HTMLDialogElement) { this.open = true; });
const close = vi.fn(function (this: HTMLDialogElement) { this.open = false; });
const previousShowModal = Object.getOwnPropertyDescriptor(dialogPrototype, "showModal");
const previousClose = Object.getOwnPropertyDescriptor(dialogPrototype, "close");

beforeEach(() => {
  vi.clearAllMocks();
  localStorage.setItem("locale", "en");
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-01-01T00:00:00Z"));
  listen.mockResolvedValue(unlisten);
  Object.defineProperty(dialogPrototype, "showModal", { configurable: true, value: showModal });
  Object.defineProperty(dialogPrototype, "close", { configurable: true, value: close });
});

afterEach(() => {
  cleanup();
  if (previousShowModal) Object.defineProperty(dialogPrototype, "showModal", previousShowModal);
  else Reflect.deleteProperty(dialogPrototype, "showModal");
  if (previousClose) Object.defineProperty(dialogPrototype, "close", previousClose);
  else Reflect.deleteProperty(dialogPrototype, "close");
  vi.useRealTimers();
  localStorage.clear();
});

function send(id: string, changes: Partial<Request> = {}) {
  const calls = listen.mock.calls;
  const receive = calls[calls.length - 1]?.[1];
  expect(receive, "main-window approval subscription").toBeTypeOf("function");
  act(() => receive!({ payload: {
    request_id: id, profile_id: "p1", agent_name: "Build agent", host: "Production",
    protected: true, operation: "read_file", target: "/safe", expires_at: "2026-01-01T00:02:00Z",
    ...changes,
  } }));
}

it("shows the live host classification and the complete target as spoof-resistant plain text", () => {
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  expect(listen).toHaveBeenCalledWith("agent-approval-request", expect.any(Function), {
    target: { kind: "WebviewWindow", label: "main" },
  });
  const control = [0, 9, 10, 13, 27, 127, 133, 0xa0, 0xad, 0x34f, 0x61c, 0x200b, 0x200c, 0x200d,
    0x200e, 0x2028, 0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2060, 0x2066, 0x2067, 0x2068,
    0x2069, 0x2800, 0xfe0f, 0xfeff, 0xe0020, 0xe0100];
  const literal = "<img src=x onerror=alert(1)>⟨U+202E⟩";
  const long = "x".repeat(1000);
  send("one", { target: literal + String.fromCodePoint(...control) + long });
  const dialog = screen.getByRole("dialog", { name: "Agent approval" });
  expect(dialog).toHaveTextContent("Build agent");
  expect(dialog).toHaveTextContent("Production");
  expect(dialog).toHaveTextContent("Protected");
  expect(dialog).toHaveTextContent("Read file");
  expect(dialog.querySelector("img")).not.toBeInTheDocument();
  expect(dialog.querySelector("pre")?.textContent).toBe(
    "<img src=x onerror=alert(1)>⟨U+27E8⟩U+202E⟨U+27E9⟩" +
    control.map((cp) => "⟨U+" + cp.toString(16).toUpperCase().padStart(4, "0") + "⟩").join("") + long,
  );
  expect(invoke).not.toHaveBeenCalled();
});

it("opens in the modal top layer, traps focus, defaults to Deny and sends one denial on Esc", async () => {
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  send("one");
  const dialog = screen.getByRole("dialog", { name: "Agent approval" });
  expect(HTMLDialogElement.prototype.showModal).toHaveBeenCalledTimes(1);
  const deny = screen.getByRole("button", { name: "Deny" });
  const approve = screen.getByRole("button", { name: "Approve" });
  expect(deny).toHaveFocus();
  approve.focus();
  fireEvent.keyDown(approve, { key: "Tab" });
  expect(dialog.querySelector("pre")).toHaveFocus();
  fireEvent.keyDown(document.activeElement!, { key: "Tab", shiftKey: true });
  expect(approve).toHaveFocus();
  await act(async () => { fireEvent.keyDown(approve, { key: "Escape" }); });
  expect(invoke).toHaveBeenCalledExactlyOnceWith("agent_approval_respond", { requestId: "one", approve: false });
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

it("denies on Enter at the initial focus without relying on the native activation click", async () => {
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  send("one");
  const deny = screen.getByRole("button", { name: "Deny" });
  expect(deny).toHaveFocus();
  await act(async () => {
    expect(fireEvent.keyDown(deny, { key: "Enter" })).toBe(false);
  });
  expect(invoke).toHaveBeenCalledExactlyOnceWith("agent_approval_respond", { requestId: "one", approve: false });
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

it("cancels held activation throughout the dialog and requires a fresh gesture for the next request", async () => {
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  send("one");
  send("two", { target: "/second" });
  const approve = () => screen.getByRole("button", { name: "Approve" });
  expect(fireEvent.keyDown(document.activeElement!, { key: "Enter", repeat: true })).toBe(false);
  fireEvent.keyDown(document.activeElement!, { key: "Tab" });
  expect(approve()).toHaveFocus();
  expect(fireEvent.keyDown(approve(), { key: "Enter", repeat: true })).toBe(false);
  expect(fireEvent.keyDown(approve(), { key: " ", repeat: true })).toBe(false);
  expect(invoke).not.toHaveBeenCalled();

  await pointerApprove();
  expect(invoke).toHaveBeenCalledExactlyOnceWith("agent_approval_respond", { requestId: "one", approve: true });
  expect(screen.getByText("/second")).toBeVisible();
  await pointerApprove(2);
  await pointerApprove();
  expect(invoke).toHaveBeenCalledOnce();
  act(() => { vi.advanceTimersByTime(500); });
  approve().focus();
  expect(fireEvent.keyUp(approve(), { key: " " })).toBe(false);
  await act(async () => { fireEvent.keyDown(approve(), { key: " ", repeat: false }); });
  expect(invoke).toHaveBeenLastCalledWith("agent_approval_respond", { requestId: "two", approve: true });
});

async function pointerApprove(detail = 1) {
  const approve = screen.getByRole("button", { name: "Approve" });
  await act(async () => {
    fireEvent.pointerDown(approve, { button: 0, pointerId: 1 });
    fireEvent.pointerUp(approve, { button: 0, pointerId: 1 });
    fireEvent.click(approve, { detail });
  });
}

it("guards a second pointer approval 244 ms later even after an empty queue, then re-enables without moving focus", async () => {
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  send("one");
  await pointerApprove();
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  act(() => { vi.advanceTimersByTime(244); });
  send("two");
  await pointerApprove();
  expect(invoke).toHaveBeenCalledExactlyOnceWith("agent_approval_respond", { requestId: "one", approve: true });
  const second = screen.getByRole("button", { name: "Approve" });
  expect(second).toHaveAttribute("aria-disabled", "true");
  second.focus();
  act(() => { vi.advanceTimersByTime(256); });
  expect(second).not.toHaveAttribute("aria-disabled", "true");
  expect(second).toHaveFocus();
  await pointerApprove();
  expect(invoke).toHaveBeenLastCalledWith("agent_approval_respond", { requestId: "two", approve: true });
});

it("does not treat assistive clicks or keyboard approvals as pointer gestures", async () => {
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  send("one");
  send("two");
  send("three");
  await pointerApprove();
  const second = screen.getByRole("button", { name: "Approve" });
  expect(second).toHaveAttribute("aria-disabled", "true");
  await act(async () => { fireEvent.click(second, { detail: 0 }); });
  expect(invoke).toHaveBeenLastCalledWith("agent_approval_respond", { requestId: "two", approve: true });
  act(() => { vi.advanceTimersByTime(300); });
  const third = screen.getByRole("button", { name: "Approve" });
  third.focus();
  await act(async () => { fireEvent.keyDown(third, { key: "Enter" }); });
  send("four");
  act(() => { vi.advanceTimersByTime(200); });
  await pointerApprove(2);
  expect(invoke).toHaveBeenCalledTimes(4);
  expect(invoke).toHaveBeenLastCalledWith("agent_approval_respond", { requestId: "four", approve: true });
});

it("accepts fresh accessibility activation after keyboard denial", async () => {
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  send("one");
  send("two");
  await act(async () => { fireEvent.keyDown(document.activeElement!, { key: "Escape" }); });
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Approve" }), { detail: 0 }); });
  expect(invoke.mock.calls.map(([, args]) => args)).toEqual([
    { requestId: "one", approve: false },
    { requestId: "two", approve: true },
  ]);
});

it("accepts a new mouse approval 260 ms after a denial", async () => {
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  send("one");
  send("two");
  await act(async () => { fireEvent.keyDown(document.activeElement!, { key: "Escape" }); });
  act(() => { vi.advanceTimersByTime(260); });
  await pointerApprove();
  expect(invoke.mock.calls.map(([, args]) => args)).toEqual([
    { requestId: "one", approve: false },
    { requestId: "two", approve: true },
  ]);
});

it("captures Escape dispatched on the body, denies only the current request, and focuses the next", async () => {
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  send("one");
  send("two", { target: "/second" });
  expect(screen.getByRole("button", { name: "Deny" })).toHaveFocus();
  const bubble = vi.fn();
  document.body.addEventListener("keydown", bubble);
  try {
    const escape = { key: "Escape" };
    await act(async () => {
      expect(fireEvent.keyDown(document.body, escape)).toBe(false);
      fireEvent.keyDown(document.body, { ...escape, repeat: true });
    });
    expect(bubble).not.toHaveBeenCalled();
    expect(invoke).toHaveBeenCalledExactlyOnceWith("agent_approval_respond", { requestId: "one", approve: false });
    expect(screen.getByText("/second")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Deny" })).toHaveFocus();
    await act(async () => { fireEvent.keyDown(window, escape); });
    expect(invoke).toHaveBeenLastCalledWith("agent_approval_respond", { requestId: "two", approve: false });
    expect(invoke).toHaveBeenCalledTimes(2);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(fireEvent.keyDown(document.body, escape)).toBe(true);
    expect(bubble).toHaveBeenCalledOnce();
  } finally {
    document.body.removeEventListener("keydown", bubble);
  }
});

it("gives approval priority over a later app modal without resetting its default action", async () => {
  const { container } = render(<><dialog aria-label="Other dialog" /><AgentApprovalDialog /></>, { wrapper: I18nProvider });
  send("one");
  const approval = screen.getByRole("dialog", { name: "Agent approval" });
  const other = container.querySelector("dialog")!;
  await act(async () => { other.showModal(); });
  expect(vi.mocked(HTMLDialogElement.prototype.showModal).mock.instances).toEqual([approval, other, approval]);
  expect(screen.getByRole("button", { name: "Deny" })).toHaveFocus();
});

it("queues in order, drops expired entries, and never approves a stale request", async () => {
  localStorage.setItem("locale", "es");
  render(<AgentApprovalDialog />, { wrapper: I18nProvider });
  send("expired", { expires_at: "2025-12-31T23:59:59Z" });
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  send("one", { expires_at: "2026-01-01T00:00:02Z" });
  send("two", { expires_at: "2026-01-01T00:00:01Z", target: "/expired-while-queued" });
  send("three", { target: "/third", protected: false });
  send("three", { target: "/duplicate" });
  expect(screen.getByText("1 de 3")).toBeInTheDocument();
  expect(screen.getByText("Expira en 2 s")).toBeInTheDocument();
  act(() => { vi.advanceTimersByTime(1000); });
  expect(screen.getByText("1 de 2")).toBeInTheDocument();
  expect(screen.getByText("Expira en 1 s")).toBeInTheDocument();
  const staleApprove = screen.getByRole("button", { name: "Aprobar" });
  vi.setSystemTime(new Date("2026-01-01T00:00:03Z"));
  fireEvent.click(staleApprove);
  expect(invoke).not.toHaveBeenCalled();
  expect(screen.getByText("/third")).toBeInTheDocument();
  expect(screen.queryByText("Protegido")).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Denegar" })).toHaveFocus();
  // Accessibility activation has no pointerdown and expiry did not start a guard.
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Aprobar" })); });
  expect(invoke).toHaveBeenCalledExactlyOnceWith("agent_approval_respond", { requestId: "three", approve: true });
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});
