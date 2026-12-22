// Credential writes let each caller report a failure in its own UI.

import { describe, it, expect, vi, beforeEach } from "vitest";

const { mockTauriInvoke } = vi.hoisted(() => ({
  mockTauriInvoke: vi.fn(),
}));

vi.mock("../lib/tauri", () => ({
  tauriInvoke: mockTauriInvoke,
}));

import type { ConnectionProfile } from "../lib/types";
import { useProfileStore } from "./profileStore";

const oldProfile: ConnectionProfile = {
  id: "p1", name: "Fixture", host: "old.example", port: 22,
  users: [{ id: "u1", username: "admin", authMethod: { type: "password" }, isDefault: true }],
  tunnels: [], createdAt: "2026-01-01", updatedAt: "2026-01-01",
};

it.each(["p1", "p2"])("serializes saves to p1 and %s without swallowing failures", async (id) => {
  const first = { ...oldProfile, host: "first.example" };
  const second = { ...oldProfile, id, host: "second.example" };
  const error = new Error("Vault is locked");
  let rejectFirst!: (error: Error) => void;
  const firstSave = new Promise<string>((_, reject) => { rejectFirst = reject; });
  const saved = id === first.id ? [second] : [oldProfile, second];
  mockTauriInvoke.mockReset().mockImplementation(async (cmd, args) =>
    cmd === "load_profiles" ? saved : args?.profileData === first ? firstSave : id);
  useProfileStore.setState({ profiles: [oldProfile] });

  const { saveProfile } = useProfileStore.getState();
  const failure = expect(saveProfile(first)).rejects.toBe(error);
  const next = saveProfile(second);
  const attemptedSaves = () => mockTauriInvoke.mock.calls
    .filter(([cmd]) => cmd === "save_profile").map(([, args]) => args.profileData);
  await Promise.resolve();
  const beforeRejection = attemptedSaves();
  rejectFirst(error);
  await failure;
  await expect(next).resolves.toBe(id);

  expect(beforeRejection).toEqual([first]);
  expect(attemptedSaves()).toEqual([first, second]);
  expect(useProfileStore.getState()).toMatchObject({ profiles: saved, error: null });
});

it("publishes the saved profile before refresh and does not restore an older snapshot", async () => {
  const edited = { ...oldProfile, host: "new.example" };
  const canonical = { ...edited, updatedAt: "2026-02-02", displayOrder: 4 };
  let finishOldLoad!: (profiles: ConnectionProfile[]) => void;
  let finishRefresh!: (profiles: ConnectionProfile[]) => void;
  mockTauriInvoke.mockReset()
    .mockReturnValueOnce(new Promise<ConnectionProfile[]>((resolve) => { finishOldLoad = resolve; }))
    .mockResolvedValueOnce("p1")
    .mockReturnValueOnce(new Promise<ConnectionProfile[]>((resolve) => { finishRefresh = resolve; }));
  useProfileStore.setState({ profiles: [oldProfile] });

  const oldLoad = useProfileStore.getState().loadProfiles();
  await expect(useProfileStore.getState().saveProfile(edited)).resolves.toBe("p1");
  expect(useProfileStore.getState().profiles).toEqual([edited]);
  expect(mockTauriInvoke.mock.calls).toEqual([
    ["load_profiles"], ["save_profile", { profileData: edited }], ["load_profiles"],
  ]);

  finishOldLoad([oldProfile]);
  await oldLoad;
  expect(useProfileStore.getState().profiles).toEqual([edited]);
  finishRefresh([canonical]);
  await Promise.resolve();
  expect(useProfileStore.getState().profiles).toEqual([canonical]);
});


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
