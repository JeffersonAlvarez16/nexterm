// Credential writes let each caller report a failure in its own UI.

import { describe, it, expect, vi, beforeEach } from "vitest";

const { mockTauriInvoke } = vi.hoisted(() => ({
  mockTauriInvoke: vi.fn(),
}));

vi.mock("../lib/tauri", () => ({
  tauriInvoke: mockTauriInvoke,
}));

import type { ConnectionProfile } from "../lib/types";
import { ProfileCredentialWriteError, useProfileStore } from "./profileStore";
import { useWorkspaceStore } from "./workspaceStore";

const oldProfile: ConnectionProfile = {
  id: "p1", name: "Fixture", host: "old.example", port: 22,
  users: [{ id: "u1", username: "admin", authMethod: { type: "password" }, isDefault: true }],
  tunnels: [], createdAt: "2026-01-01", updatedAt: "2026-01-01",
};

it("keeps favorite IDs local, rehydrates them, and forgets a deleted profile", async () => {
  useWorkspaceStore.setState({ favoriteProfileIds: [] });
  useWorkspaceStore.getState().toggleFavoriteProfile(oldProfile.id);
  const saved = localStorage.getItem("nexterm-workspaces")!;
  useWorkspaceStore.setState({ favoriteProfileIds: [] });
  localStorage.setItem("nexterm-workspaces", saved);
  await useWorkspaceStore.persist.rehydrate();
  expect(useWorkspaceStore.getState().favoriteProfileIds).toEqual([oldProfile.id]);
  expect(oldProfile).not.toHaveProperty("favorite");
  mockTauriInvoke.mockReset().mockImplementation(async (command) =>
    command === "load_profiles" ? [] : undefined);
  await useProfileStore.getState().deleteProfile(oldProfile.id);
  expect(mockTauriInvoke.mock.calls).toEqual([
    ["delete_profile", { profileId: oldProfile.id }],
    ["load_profiles"],
  ]);
  expect(useProfileStore.getState().profiles).toEqual([]);
  expect(useWorkspaceStore.getState().favoriteProfileIds).toEqual([]);
});

it("reports a rejected reorder while restoring the backend order", async () => {
  const saved = [oldProfile, { ...oldProfile, id: "p2" }];
  mockTauriInvoke.mockReset().mockImplementation(async (command) => {
    if (command === "reorder_profiles") throw new Error("disk write failed");
    return saved;
  });
  useProfileStore.setState({ profiles: saved });
  const operation = useProfileStore.getState().reorderProfiles(["p2", "p1"]);
  expect(useProfileStore.getState().profiles.map((profile) => profile.id)).toEqual(["p2", "p1"]);
  await operation;
  expect(useProfileStore.getState()).toMatchObject({
    profiles: saved, reorderError: "Error: disk write failed",
  });
});

it("rolls back to the last acknowledged order when reorder and reload both fail", async () => {
  const saved = [oldProfile, { ...oldProfile, id: "p2" }, { ...oldProfile, id: "p3" }];
  mockTauriInvoke.mockReset().mockResolvedValueOnce(saved).mockResolvedValueOnce(undefined)
    .mockRejectedValueOnce(new Error("reorder refused")).mockRejectedValueOnce(new Error("reload refused"));
  const { loadProfiles, reorderProfiles } = useProfileStore.getState();
  await loadProfiles();
  const a = reorderProfiles(["p2", "p1", "p3"]);
  const b = reorderProfiles(["p3", "p1", "p2"]);
  await Promise.all([a, b]);
  expect(useProfileStore.getState().profiles.map(({ id }) => id)).toEqual(["p2", "p1", "p3"]);
  expect(useProfileStore.getState().reorderError).toBe("Error: reorder refused");
});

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

it("reconciles a credential write failure before the next form starts saving", async () => {
  const edited = { ...oldProfile, host: "edited.example" };
  const persisted = { ...edited, updatedAt: "2026-06-01" };
  const next = { ...oldProfile, id: "p2" };
  const failure = new Error("vault write rejected");
  let finishReload!: (profiles: ConnectionProfile[]) => void;
  let reloading!: () => void;
  const reload = new Promise<ConnectionProfile[]>((resolve) => { finishReload = resolve; });
  const started = new Promise<void>((resolve) => { reloading = resolve; });
  let saves = 0;
  mockTauriInvoke.mockReset().mockImplementation(async (cmd, args) => {
    if (cmd === "save_profile") { saves++; return args.profileData.id; }
    if (cmd === "store_credential") throw failure;
    if (saves === 1) { reloading(); return reload; }
    return [persisted, next];
  });
  useProfileStore.setState({ profiles: [oldProfile] });
  const { saveProfile } = useProfileStore.getState();
  const failed = saveProfile(edited, { credentials: [
    { userId: "u1", value: "first fixture", type: "password" },
    { userId: "u2", value: "not written", type: "password" },
  ] }).catch((error) => error);
  const otherSave = saveProfile(next);
  await started;
  expect(mockTauriInvoke.mock.calls).toEqual([
    ["save_profile", { profileData: edited }],
    ["store_credential", { profileId: edited.id, userId: "u1", value: "first fixture", credentialType: "password" }],
    ["load_profiles"],
  ]);
  finishReload([persisted]);
  const error = await failed;
  expect(error).toBeInstanceOf(ProfileCredentialWriteError);
  expect(error).toMatchObject({ profileId: edited.id, cause: failure });
  await expect(otherSave).resolves.toBe(next.id);
  expect(mockTauriInvoke.mock.calls.slice(3)).toEqual([["save_profile", { profileData: next }], ["load_profiles"]]);
  expect(useProfileStore.getState()).toMatchObject({ profiles: [persisted, next], error: null });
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

describe("profileStore bastion vault entries", () => {
  const bastionA = { id: "entry-a", host: "a.example", port: 22, user: "relay", authMethod: { type: "password" as const } };
  // The form keeps the entry id it loaded, whatever bastion the user types.
  const bastionB = { ...bastionA, host: "b.example" };
  const withA: ConnectionProfile = { ...oldProfile, jumpHost: bastionA };
  const withB: ConnectionProfile = { ...oldProfile, jumpHost: bastionB };
  const typedB = [{ userId: null, value: "fixture", type: "password" as const }];
  let disk: ConnectionProfile;
  let writes: string[];
  let failSave: boolean;
  let failWrite: boolean;

  beforeEach(() => {
    disk = withA;
    writes = [];
    failSave = failWrite = false;
    useProfileStore.setState({ profiles: [withA] });
    mockTauriInvoke.mockReset().mockImplementation(async (cmd, args) => {
      if (cmd === "load_profiles") return [disk];
      if (cmd === "save_profile") {
        if (failSave) throw new Error("disk");
        disk = args.profileData;
        return disk.id;
      }
      if (cmd === "store_credential") {
        if (failWrite) throw new Error("locked");
        writes.push(args.profileId);
      }
    });
  });

  const save = async (profile: ConnectionProfile, options = {}) => {
    let saved: ConnectionProfile | undefined;
    await useProfileStore.getState().saveProfile(profile, { ...options, onSaved: (value: ConnectionProfile) => { saved = value; } });
    expect(saved?.jumpHost).toEqual(disk.jumpHost);
    return saved!.jumpHost!.id;
  };

  it.each([
    ["host", { host: "b.example" }],
    ["port", { port: 2222 }],
    ["user", { user: "other" }],
    ["authentication", { authMethod: { type: "publicKey" as const, privateKeyPath: "/k", passphraseInKeychain: true } }],
  ])("gives a typed credential for another %s its own entry", async (_, change) => {
    const profile = { ...withA, jumpHost: { ...bastionA, ...change } };
    expect(await save(profile, { bastionTyped: true })).not.toBe("entry-a");
  });

  it("keeps the entry for the same bastion, or when nothing was typed", async () => {
    expect(await save(withA, { credentials: typedB })).toBe("entry-a");
    expect(writes).toEqual(["entry-a"]);
    expect(await save(withB)).toBe("entry-a");
  });

  it("writes a plain Save under the new entry", async () => {
    const id = await save(withB, { credentials: typedB });
    expect(id).not.toBe("entry-a");
    expect(writes).toEqual([id]);
  });

  it.each([true, false])("uses the entry of the save queued before it (typed again: %s)", async (typed) => {
    const first = save(withB, { credentials: typedB });
    const second = save(withB, { bastionTyped: typed });
    const [firstId, secondId] = await Promise.all([first.catch(() => ""), second]);
    expect(writes).toEqual([secondId]);
    expect(secondId).not.toBe("entry-a");
    expect(firstId === "" || firstId === secondId).toBe(true);
  });

  it("keeps the saved bastion when a connection test saves a form opened before it", async () => {
    const first = save(withB, { credentials: typedB });
    const tested = save({ ...withA, host: "tested.example" }, { keepBastion: true });
    const id = await tested;
    await first.catch(() => {});
    expect(disk).toMatchObject({ host: "tested.example", jumpHost: { host: "b.example", id } });
    expect(writes).toEqual([id]);
    expect(await save(withB, { bastionTyped: true })).toBe(id);
  });

  it("saves the form's bastion for a tested profile that is not stored yet", async () => {
    useProfileStore.setState({ profiles: [] });
    expect(await save(withA, { keepBastion: true })).toBe("entry-a");
  });

  it("keeps the new entry when its credential write failed", async () => {
    failWrite = true;
    await expect(save(withB, { credentials: typedB })).rejects.toBeInstanceOf(ProfileCredentialWriteError);
    const persisted = disk.jumpHost!.id;
    expect(persisted).not.toBe("entry-a");
    expect(await save(withB, { bastionTyped: true })).toBe(persisted);
  });

  it("keeps the original entry when a failed save is undone", async () => {
    failSave = true;
    await expect(save(withB, { bastionTyped: true })).rejects.toThrow("disk");
    failSave = false;
    expect(await save(withA, { bastionTyped: true })).toBe("entry-a");
  });
});
