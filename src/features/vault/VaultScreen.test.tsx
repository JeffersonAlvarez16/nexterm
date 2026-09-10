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
