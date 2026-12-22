// Credential writes let each caller report a failure in its own UI.

import { describe, it, expect, vi, beforeEach } from "vitest";

const { mockTauriInvoke } = vi.hoisted(() => ({
  mockTauriInvoke: vi.fn(),
}));

vi.mock("../lib/tauri", () => ({
  tauriInvoke: mockTauriInvoke,
}));

import { useProfileStore } from "./profileStore";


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
  });

  it("stores a password by default", async () => {
    mockTauriInvoke.mockResolvedValue(undefined);

    await useProfileStore.getState().storeCredential("p1", "u1", "hunter2");

    expect(mockTauriInvoke).toHaveBeenCalledWith("store_credential", {
      profileId: "p1",
      userId: "u1",
      credentialType: "password",
      value: "hunter2",
    });
  });

  it("preserves the bastion ID, null user ID, and exact secret", async () => {
    mockTauriInvoke.mockResolvedValue(undefined);
    await useProfileStore.getState().storeCredential("jump-id", null, "  ", "passphrase");
    expect(mockTauriInvoke).toHaveBeenCalledExactlyOnceWith("store_credential", {
      profileId: "jump-id", userId: null, credentialType: "passphrase", value: "  ",
    });
  });

  it("propagates the original failure to the caller", async () => {
    const error = new Error("Vault is locked");
    mockTauriInvoke.mockRejectedValue(error);
    await expect(useProfileStore.getState().storeCredential("p1", "u1", "fixture")).rejects.toBe(error);
  });
});
