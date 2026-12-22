import { act, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import App from "./App";
import { I18nProvider } from "./lib/i18n";
import { useUpdateStore } from "./stores/updateStore";
import { hasOpenDialog } from "./lib/useGlobalShortcuts";

const updater = vi.hoisted(() => ({
  check: vi.fn(async () => {}),
  vaultStatus: vi.fn(async (): Promise<unknown> => ({ exists: true, unlocked: true })),
}));
vi.mock("./features/updater/useUpdater", () => ({
  useUpdater: () => ({ checkForUpdate: updater.check }),
}));
vi.mock("./components/layout/AppLayout", () => ({ AppLayout: () => null }));
vi.mock("./features/sftp/RemoteEditCoordinator", () => ({ RemoteEditCoordinator: () => null }));
vi.mock("./lib/tauri", async (importOriginal) => ({
  ...await importOriginal<typeof import("./lib/tauri")>(),
  tauriInvoke: vi.fn(async (command: string) => command === "vault_status" ? updater.vaultStatus() : null),
}));

afterEach(() => {
  act(() => useUpdateStore.getState().reset());
  vi.useRealTimers();
});

it("labels the critical update screen and blocks global navigation until it closes", async () => {
  useUpdateStore.getState().setUpdateInfo({ version: "1.0.0", body: "", date: "" }, true);
  await act(async () => { render(<App />, { wrapper: I18nProvider }); });
  expect(screen.getByRole("alertdialog")).toHaveAttribute("aria-modal", "true");
  expect(screen.getByRole("alertdialog")).toHaveAccessibleName();
  expect(hasOpenDialog()).toBe(true);
  act(() => useUpdateStore.getState().reset());
  expect(hasOpenDialog()).toBe(false);
});

it("shows a stable startup surface instead of showing an unknown vault state", async () => {
  let resolve!: (value: unknown) => void;
  updater.vaultStatus.mockImplementationOnce(() => new Promise((done) => { resolve = done; }));
  render(<App />, { wrapper: I18nProvider });
  expect(screen.getByRole("status")).toHaveClass("startup-screen");
  expect(screen.queryByRole("main")).not.toBeInTheDocument();
  await act(async () => resolve({ exists: true, unlocked: true }));
  expect(screen.queryByRole("status")).not.toBeInTheDocument();
});

it("checks for updates once even if the first scheduled check is cancelled", async () => {
  vi.useFakeTimers();
  const firstCheck = updater.check;
  const secondCheck = vi.fn(async () => {});
  const view = render(<App />, { wrapper: I18nProvider });
  await act(async () => vi.advanceTimersByTimeAsync(1000));
  expect(firstCheck).not.toHaveBeenCalled();

  updater.check = secondCheck;
  view.rerender(<App />);
  await act(async () => vi.advanceTimersByTimeAsync(4999));
  expect(firstCheck).not.toHaveBeenCalled();
  expect(secondCheck).not.toHaveBeenCalled();
  await act(async () => vi.advanceTimersByTimeAsync(1));
  expect(secondCheck).toHaveBeenCalledTimes(1);

  updater.check = firstCheck;
  view.rerender(<App />);
  await act(async () => vi.advanceTimersByTimeAsync(5000));
  expect(firstCheck).not.toHaveBeenCalled();
  expect(secondCheck).toHaveBeenCalledTimes(1);
});
