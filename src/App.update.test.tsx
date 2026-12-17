import { act, render } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import App from "./App";
import { I18nProvider } from "./lib/i18n";

const updater = vi.hoisted(() => ({ check: vi.fn(async () => {}) }));
vi.mock("./features/updater/useUpdater", () => ({
  useUpdater: () => ({ checkForUpdate: updater.check }),
}));
vi.mock("./components/layout/AppLayout", () => ({ AppLayout: () => null }));
vi.mock("./features/sftp/RemoteEditCoordinator", () => ({ RemoteEditCoordinator: () => null }));
vi.mock("./lib/tauri", async (importOriginal) => ({
  ...await importOriginal<typeof import("./lib/tauri")>(),
  tauriInvoke: vi.fn(async () => ({ exists: true, unlocked: true })),
}));

afterEach(() => vi.useRealTimers());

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
