import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import { useProxmoxStore } from "../../stores/proxmoxStore";
import { ProxmoxPanel } from "./ProxmoxPanel";

vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
const invoke = vi.mocked(tauriInvoke);
const listCommand = "proxmox_list_lxc";

function listing(name: string) {
  return { containers: [{ vmid: 100, name, status: "running" }], pctUnavailable: false };
}

function deferredListing() {
  let resolve!: (value: ReturnType<typeof listing>) => void;
  const promise = new Promise<ReturnType<typeof listing>>((done) => { resolve = done; });
  return { promise, resolve };
}

beforeEach(() => {
  vi.useFakeTimers();
  invoke.mockReset();
  useProxmoxStore.setState(useProxmoxStore.getInitialState());
});

afterEach(() => vi.useRealTimers());

it("does not poll again while a list request is pending", async () => {
  const pending = deferredListing();
  invoke.mockImplementation((command) => {
    if (command === "proxmox_list_vms") return Promise.resolve({ vms: [], qmUnavailable: false });
    return pending.promise;
  });
  render(<ProxmoxPanel sessionId="session" />, { wrapper: I18nProvider });
  await act(async () => vi.advanceTimersByTimeAsync(20_000));
  expect(invoke.mock.calls.filter(([command]) => command === listCommand)).toHaveLength(1);
  await act(async () => pending.resolve(listing("current guest")));
  expect(screen.getByText("current guest")).toBeInTheDocument();
  await act(async () => vi.advanceTimersByTimeAsync(10_000));
  expect(invoke.mock.calls.filter(([command]) => command === listCommand)).toHaveLength(2);
});

it("discards a retired session's response instead of caching it for the next visit", async () => {
  const retired = deferredListing();
  const current = deferredListing();
  const responses = [retired.promise, Promise.resolve(listing("other guest")), current.promise];
  invoke.mockImplementation((command) => {
    if (command === "proxmox_list_vms") return Promise.resolve({ vms: [], qmUnavailable: false });
    return responses.shift()!;
  });
  const view = render(<ProxmoxPanel sessionId="first" />, { wrapper: I18nProvider });
  await act(async () => view.rerender(<ProxmoxPanel sessionId="other" />));
  expect(screen.getByText("other guest")).toBeInTheDocument();
  await act(async () => retired.resolve(listing("stale guest")));
  view.rerender(<ProxmoxPanel sessionId="first" />);
  expect(screen.queryByText("stale guest")).not.toBeInTheDocument();
  await act(async () => current.resolve(listing("current guest")));
  expect(screen.getByText("current guest")).toBeInTheDocument();
});

it("does not overlap the retired request when returning to the same session", async () => {
  const retired = deferredListing();
  const responses = [retired.promise, Promise.resolve(listing("other guest")), Promise.resolve(listing("current guest"))];
  invoke.mockImplementation((command) => {
    if (command === "proxmox_list_vms") return Promise.resolve({ vms: [], qmUnavailable: false });
    return responses.shift()!;
  });
  const view = render(<ProxmoxPanel sessionId="first" />, { wrapper: I18nProvider });
  await act(async () => view.rerender(<ProxmoxPanel sessionId="other" />));
  expect(screen.getByText("other guest")).toBeInTheDocument();

  await act(async () => view.rerender(<ProxmoxPanel sessionId="first" />));
  const firstSessionRequests = () => invoke.mock.calls.filter(
    ([command, args]) => command === listCommand && args?.sessionId === "first",
  );
  expect(firstSessionRequests()).toHaveLength(1);
  await act(async () => retired.resolve(listing("stale guest")));
  expect(firstSessionRequests()).toHaveLength(2);
  expect(screen.queryByText("stale guest")).not.toBeInTheDocument();
  expect(screen.getByText("current guest")).toBeInTheDocument();
});

it("shows the listing error in the panel and clears it on a successful refresh", async () => {
  let attempt = 0;
  invoke.mockImplementation((command) => {
    if (command === "proxmox_list_vms") return Promise.resolve({ vms: [], qmUnavailable: true });
    switch (++attempt) {
      case 1: return Promise.resolve({ containers: [], pctUnavailable: true });
      case 2: return Promise.reject("Listing timed out");
      default: return Promise.resolve(listing("current guest"));
    }
  });
  render(<ProxmoxPanel sessionId="session" />, { wrapper: I18nProvider });
  await act(async () => vi.advanceTimersByTimeAsync(0));
  await act(async () => vi.advanceTimersByTimeAsync(10_000));
  expect(screen.getByRole("alert")).toHaveTextContent("Listing timed out");
  await act(async () => { fireEvent.click(screen.getByRole("button", { name: "Refresh" })); });
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  expect(screen.getByText("current guest")).toBeInTheDocument();
});
