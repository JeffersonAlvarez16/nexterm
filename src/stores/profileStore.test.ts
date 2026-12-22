// stores/profileStore.test.ts — Credential storage must never fail silently.
//
// Regression: a locked or broken vault only produced a console.error plus an
// unrendered `error` field, so the user believed the password was saved.

import { describe, it, expect, vi, beforeEach } from "vitest";

const { mockTauriInvoke } = vi.hoisted(() => ({
  mockTauriInvoke: vi.fn(),
}));

vi.mock("../lib/tauri", () => ({
  tauriInvoke: mockTauriInvoke,
}));

import { useProfileStore } from "./profileStore";
import { useToastStore } from "./toastStore";
import { en } from "../lib/i18n/en";
import { es } from "../lib/i18n/es";

describe("profileStore.storeCredential types", () => {
  it.each([
    [undefined, "password"],
    ["passphrase", "passphrase"],
  ] as const)("stores %s as %s", async (type, credentialType) => {
    mockTauriInvoke.mockResolvedValue(undefined);
    await useProfileStore.getState().storeCredential("p1", "u1", "x", type);
    expect(mockTauriInvoke).toHaveBeenCalledWith("store_credential", {
      profileId: "p1",
      userId: "u1",
      credentialType,
      value: "x",
    });
  });
});

describe("profileStore.storeCredential", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    useProfileStore.setState({ error: null });
    useToastStore.setState({ toasts: [] });
  });

  it("stores the credential without a toast on success", async () => {
    mockTauriInvoke.mockResolvedValue(undefined);

    await useProfileStore.getState().storeCredential("p1", "u1", "hunter2");

    expect(mockTauriInvoke).toHaveBeenCalledWith("store_credential", {
      profileId: "p1",
      userId: "u1",
      credentialType: "password",
      value: "hunter2",
    });
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });

  it("surfaces an error toast when the vault rejects the write", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    mockTauriInvoke.mockRejectedValue(new Error("vault is locked"));

    await useProfileStore.getState().storeCredential("p1", "u1", "hunter2");

    const toasts = useToastStore.getState().toasts;
    expect(toasts).toHaveLength(1);
    expect(toasts[0]?.kind).toBe("error");
    expect(toasts[0]?.message).toBe(en["vault.storeCredentialFailed"]);
    expect(useProfileStore.getState().error).toContain("vault is locked");
  });

  it("translates the failure toast for the selected locale", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    localStorage.setItem("locale", "es");
    mockTauriInvoke.mockRejectedValue(new Error("vault is locked"));

    await useProfileStore.getState().storeCredential("p1", "u1", "hunter2");

    expect(useToastStore.getState().toasts[0]?.message).toBe(
      es["vault.storeCredentialFailed"],
    );
  });

  it("does not reject the caller — connection flow stays unblocked", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    mockTauriInvoke.mockRejectedValue(new Error("boom"));

    await expect(
      useProfileStore.getState().storeCredential("p1", "u1", "pw"),
    ).resolves.toBeUndefined();
  });
});
