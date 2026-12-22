// features/vault/VaultScreen.test.tsx — Secret hygiene for the vault screen
//
// SECURITY: the master password must be wiped from React state on every
// successful unlock/create, not just on reset/cancel.

import { describe, it, expect, vi, beforeEach, beforeAll } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";

const { mockTauriInvoke } = vi.hoisted(() => ({
  mockTauriInvoke: vi.fn(),
}));

vi.mock("../../lib/tauri", () => ({
  tauriInvoke: mockTauriInvoke,
}));

vi.mock("../../lib/i18n", () => ({
  useI18n: () => ({ t: (k: string) => k }),
}));

// jsdom has no HTMLDialogElement.showModal — VaultScreen's reset dialog uses it.
beforeAll(() => {
  if (typeof HTMLDialogElement !== "undefined") {
    HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
      this.open = true;
    };
    HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
      this.open = false;
    };
  }
});

import { VaultScreen } from "./VaultScreen";

it.each([
  { available: true, enabled: true },
  { available: true, enabled: false },
  { available: false, enabled: true },
])("only offers turning off available phone access when it is on: %j", async ({ available, enabled }) => {
  vi.clearAllMocks();
  mockTauriInvoke.mockImplementation(async (cmd: string) => {
    if (cmd === "remote_access_available") return available;
    if (cmd === "remote_status") return { enabled };
    if (cmd === "disable_remote_access") enabled = false;
  });
  render(<VaultScreen vaultExists onUnlocked={vi.fn()} />);
  if (available && enabled) {
    const button = await screen.findByRole("button", { name: "remote.turnOff" });
    expect(screen.getByText("remote.lockedNotice")).toBeVisible();
    fireEvent.click(button);
    await waitFor(() => expect(button).not.toBeInTheDocument());
    expect(mockTauriInvoke).toHaveBeenCalledWith("disable_remote_access");
    expect(screen.queryByText("remote.lockedNotice")).not.toBeInTheDocument();
  } else {
    await waitFor(() => expect(mockTauriInvoke).toHaveBeenCalledWith(available ? "remote_status" : "remote_access_available"));
    expect(screen.queryByRole("button", { name: "remote.turnOff" })).not.toBeInTheDocument();
    if (!available) expect(mockTauriInvoke).not.toHaveBeenCalledWith("remote_status");
  }
  expect(screen.queryByRole("checkbox")).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "remote.pair" })).not.toBeInTheDocument();
  expect(mockTauriInvoke).not.toHaveBeenCalledWith("enable_remote_access");
});

it("offers to retry saving off after the listener has already stopped", async () => {
  mockTauriInvoke.mockClear();
  let enabled = true;
  let disablePending = false;
  let attempts = 0;
  mockTauriInvoke.mockImplementation(async (cmd: string) => {
    if (cmd === "remote_access_available") return true;
    if (cmd === "remote_status") return { enabled, disablePending };
    if (cmd === "disable_remote_access") {
      enabled = false;
      disablePending = ++attempts === 1;
      if (disablePending) throw new Error("Cannot save");
    }
  });
  render(<VaultScreen vaultExists onUnlocked={vi.fn()} />);
  fireEvent.click(await screen.findByRole("button", { name: "remote.turnOff" }));
  expect(await screen.findByText("remote.disableError")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "remote.retryDisable" }));
  await waitFor(() => expect(screen.queryByText("remote.disableError")).not.toBeInTheDocument());
  expect(attempts).toBe(2);
  expect(mockTauriInvoke).not.toHaveBeenCalledWith("enable_remote_access");
});

describe("VaultScreen secret hygiene", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockTauriInvoke.mockResolvedValue(undefined);
  });

  it("wipes the master password after a successful unlock", async () => {
    const onUnlocked = vi.fn();
    render(
      <VaultScreen vaultExists onUnlocked={onUnlocked} onVaultReset={() => {}} />,
    );
    fireEvent.change(screen.getByLabelText("vault.masterPassword"), {
      target: { value: "correct-horse" },
    });
    fireEvent.click(screen.getByRole("button", { name: "vault.unlock" }));
    await waitFor(() => expect(onUnlocked).toHaveBeenCalled());
    expect(
      (screen.getByLabelText("vault.masterPassword") as HTMLInputElement)
        .value,
    ).toBe("");
  });

  it("wipes both password fields after a successful vault creation", async () => {
    const onUnlocked = vi.fn();
    render(
      <VaultScreen
        vaultExists={false}
        onUnlocked={onUnlocked}
        onVaultReset={() => {}}
      />,
    );
    fireEvent.change(screen.getByLabelText("vault.newPassword"), {
      target: { value: "correct-horse-battery" },
    });
    fireEvent.change(screen.getByLabelText("vault.confirmPassword"), {
      target: { value: "correct-horse-battery" },
    });
    fireEvent.click(screen.getByRole("button", { name: "vault.create" }));
    await waitFor(() => expect(onUnlocked).toHaveBeenCalled());
    expect(
      (screen.getByLabelText("vault.newPassword") as HTMLInputElement).value,
    ).toBe("");
    expect(
      (screen.getByLabelText("vault.confirmPassword") as HTMLInputElement)
        .value,
    ).toBe("");
  });
});
