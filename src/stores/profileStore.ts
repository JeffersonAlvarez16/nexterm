// stores/profileStore.ts — Zustand store for connection profiles CRUD
//
// Actions call Tauri backend commands via tauriInvoke wrapper.

import { create } from "zustand";
import { sameBastionLogin, type ExpectedConnectionTarget } from "../features/connection/connectionTarget";
import type { ConnectionProfile } from "../lib/types";
import { tauriInvoke } from "../lib/tauri";
import { useWorkspaceStore } from "./workspaceStore";

let saveQueue = Promise.resolve();
const profileSaves = new Map<string, Promise<void>>();
const revisions = new Map<string, number>();
let profilesVersion = 0;
let latestReorder: string[] = [];
let pendingReorders = 0;
let confirmedOrder: string[] = [];

function orderByIds<T extends { id: string }>(rows: T[], ids: readonly string[]): T[] {
  const byId = new Map(rows.map((row) => [row.id, row]));
  const ordered = ids.flatMap((id) => {
    const row = byId.get(id);
    byId.delete(id);
    return row ? [row] : [];
  });
  return [...ordered, ...byId.values()];
}

export function waitForProfileSaves(id: string) {
  return profileSaves.get(id);
}

async function refreshProfiles() {
  const version = profilesVersion;
  const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
  // An older IPC response must not overwrite a newer acknowledged write.
  if (version === profilesVersion) {
    confirmedOrder = profiles.map(({ id }) => id);
    useProfileStore.setState({ profiles });
    useWorkspaceStore.getState().pruneFavoriteProfiles(new Set(profiles.map(({ id }) => id)));
  }
}

function publishProfile(saved: ConnectionProfile) {
  useProfileStore.setState(({ profiles }) => {
    const index = profiles.findIndex(({ id }) => id === saved.id);
    return {
      profiles: index < 0 ? [...profiles, saved] : profiles.map((item, i) => i === index ? saved : item),
    };
  });
}

async function reconcileFailedSave(id: string) {
  const version = profilesVersion;
  try {
    await refreshProfiles();
  } catch {
    // A disk reload can fail. Read the same in-memory profile that connect uses.
    const profile = await tauriInvoke<ConnectionProfile>("get_profile", { profileId: id });
    if (version === profilesVersion) publishProfile(profile);
  }
}

const userKey = (profileId: string, userId: string | null) => `${profileId}:${userId ?? ""}`;

export function credentialRevision(profileId: string, userId: string | null): number {
  return revisions.get(userKey(profileId, userId)) ?? 0;
}

type CredentialType = "password" | "passphrase";

export interface ProfileCredentialWrite {
  userId: string | null;
  value: string;
  type: CredentialType;
}

interface SaveOptions {
  credentials?: readonly ProfileCredentialWrite[];
  // A connection test must not begin saving after its form is dismissed.
  isCurrent?: () => boolean;
  // A bastion secret was typed but is stored only after the bastion accepts it.
  bastionTyped?: boolean;
  // A connection test never edits the bastion: keep the one saved last.
  keepBastion?: boolean;
  // Receives the persisted profile, with the bastion entry it really uses.
  onSaved?: (saved: ConnectionProfile) => void;
}

/**
 * The bastion id names its vault entry. A secret typed for another bastion gets its
 * own entry: if it is rejected or not stored, a retry must not send the new bastion
 * the previous one's credential. Run it inside the save queue: the form's id may be
 * older than a save that was still pending.
 */
function withBastionEntry(profile: ConnectionProfile, typed: boolean, keep = false): ConnectionProfile {
  const latest = useProfileStore.getState().profiles.find(({ id }) => id === profile.id);
  if (keep) return latest ? { ...profile, jumpHost: latest.jumpHost } : profile;
  const { jumpHost } = profile;
  if (!jumpHost) return profile;
  const stored = latest?.jumpHost;
  const same = stored && sameBastionLogin(stored, jumpHost);
  const id = same ? stored.id : typed ? crypto.randomUUID() : jumpHost.id;
  return id === jumpHost.id ? profile : { ...profile, jumpHost: { ...jumpHost, id } };
}

export class ProfileSaveCancelled extends Error {}

export class ProfileCredentialWriteError extends Error {
  constructor(readonly profileId: string, readonly cause: unknown) {
    super(String(cause));
  }
}

function enqueueWrite<T>(write: () => Promise<T>): Promise<T> {
  const operation = saveQueue.then(write);
  // Only the caller observes rejection; later saves and connects can continue.
  saveQueue = operation.then(() => {}, () => {});
  return operation;
}

function enqueueProfileWrite<T>(id: string, write: () => Promise<T>): Promise<T> {
  const operation = enqueueWrite(write);
  const done = saveQueue;
  profileSaves.set(id, done);
  void done.then(() => {
    if (profileSaves.get(id) === done) profileSaves.delete(id);
  });
  return operation;
}

async function writeCredential(
  profileId: string,
  { userId, value, type }: ProfileCredentialWrite,
  expectedTarget?: ExpectedConnectionTarget,
) {
  await tauriInvoke<void>("store_credential", {
    profileId, userId, credentialType: type, value, ...(expectedTarget ? { expectedTarget } : {}),
  });
  // Only secrets the user saved count as newer. Remembering the one an earlier
  // connection used must not invalidate a secret typed after it.
  if (!expectedTarget) {
    revisions.set(userKey(profileId, userId), credentialRevision(profileId, userId) + 1);
  }
}

export interface ExportResult {
  count: number;
  permissionsWarning: boolean;
}

export interface ImportResult {
  imported: number;
  skipped: number;
  errors: string[];
}

interface ProfileStoreState {
  profiles: ConnectionProfile[];
  loading: boolean;
  error: string | null;
  reorderError: string | null;

  loadProfiles: () => Promise<void>;
  saveProfile: (profile: ConnectionProfile, options?: SaveOptions) => Promise<string>;
  deleteProfile: (id: string) => Promise<void>;
  storeCredential: (
    profileId: string,
    userId: string | null,
    value: string,
    type?: CredentialType,
    remember?: { target: ExpectedConnectionTarget; shouldWrite: () => boolean },
  ) => Promise<void>;
  reorderProfiles: (ids: string[]) => Promise<void>;
  exportProfiles: (
    exportPath: string,
    includeCredentials: boolean,
    exportPassword?: string,
  ) => Promise<ExportResult>;
  importProfiles: (
    importPath: string,
    importPassword?: string,
  ) => Promise<ImportResult>;
  clearError: () => void;
}

export const useProfileStore = create<ProfileStoreState>((set) => ({
  profiles: [],
  loading: false,
  error: null,
  reorderError: null,

  loadProfiles: async () => {
    set({ loading: true, error: null });
    try {
      await refreshProfiles();
      set({ loading: false });
    } catch (err) {
      set({ loading: false, error: String(err) });
    }
  },

  saveProfile: (requested, { credentials = [], isCurrent, bastionTyped, keepBastion, onSaved } = {}) => enqueueProfileWrite(requested.id, async () => {
    if (isCurrent && !isCurrent()) throw new ProfileSaveCancelled();
    const profile = withBastionEntry(
      requested, bastionTyped || credentials.some(({ userId }) => userId === null), keepBastion,
    );
    profilesVersion++;
    set({ error: null });
    try {
      const id = await tauriInvoke<string>("save_profile", { profileData: profile });
      const saved = { ...profile, id };
      ++profilesVersion;
      publishProfile(saved);
      onSaved?.(saved);
      try {
        for (const credential of credentials) {
          if (isCurrent && !isCurrent()) break;
          await writeCredential(credential.userId === null ? saved.jumpHost!.id : id, credential);
        }
      } catch (error) {
        throw new ProfileCredentialWriteError(id, error);
      }
      const version = profilesVersion;
      void refreshProfiles().catch((error) => {
        if (version === profilesVersion && !useProfileStore.getState().error) set({ error: String(error) });
      });
      return id;
    } catch (error) {
      // Even a failed save can have persisted the profile before credential
      // cleanup or writing failed. Do not unblock saves/connects before reload.
      ++profilesVersion;
      try {
        await reconcileFailedSave(profile.id);
      } catch {
        // Preserve the original save error for the form and any late toast.
      }
      set({ error: String(error) });
      throw error;
    }
  }),

  deleteProfile: (id: string) => enqueueProfileWrite(id, async () => {
    set({ error: null });
    profilesVersion++;
    try {
      await tauriInvoke<void>("delete_profile", { profileId: id });
      const { favoriteProfileIds, pruneFavoriteProfiles } = useWorkspaceStore.getState();
      pruneFavoriteProfiles(new Set(favoriteProfileIds.filter((favoriteId) => favoriteId !== id)));
      profilesVersion++;
      await refreshProfiles();
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  }),

  storeCredential: (profileId, userId, value, type = "password", remember) =>
    enqueueProfileWrite(profileId, async () => {
      if (!remember || remember.shouldWrite()) {
        await writeCredential(profileId, { userId, value, type }, remember?.target);
      }
    }),

  reorderProfiles: (ids: string[]) => {
    const applyOrder = (order: readonly string[]) => set(({ profiles }) => ({
      profiles: orderByIds(profiles, order),
    }));
    if (pendingReorders++ === 0) {
      confirmedOrder = useProfileStore.getState().profiles.map(({ id }) => id);
    }
    set({ error: null, reorderError: null });
    latestReorder = ids;
    applyOrder(ids); // Optimistic: the list moves before earlier saves finish.
    return enqueueWrite(async () => {
      profilesVersion++;
      try {
        // An earlier save may have reloaded the previous order.
        if (latestReorder === ids) applyOrder(ids);
        await tauriInvoke<void>("reorder_profiles", { profileIds: ids });
        const profiles = useProfileStore.getState().profiles;
        confirmedOrder = orderByIds(orderByIds(profiles, confirmedOrder), ids).map(({ id }) => id);
        profilesVersion++;
      } catch (err) {
        set({ error: String(err), reorderError: String(err) });
        // Reload from backend on error to restore correct order
        try {
          await refreshProfiles();
        } catch {
          if (latestReorder === ids) applyOrder(confirmedOrder);
        }
      } finally {
        pendingReorders--;
      }
    });
  },

  exportProfiles: async (
    exportPath: string,
    includeCredentials: boolean,
    exportPassword?: string,
  ) => {
    set({ error: null });
    try {
      return await tauriInvoke<ExportResult>("export_profiles", {
        exportPath,
        includeCredentials,
        exportPassword: exportPassword ?? null,
      });
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  // Not queued: reading the file can take long, and it must not hold saves or
  // connects. It only adds profiles and reloads the list when it finishes.
  importProfiles: async (importPath: string, importPassword?: string) => {
    set({ error: null });
    try {
      const result = await tauriInvoke<ImportResult>("import_profiles", {
        importPath,
        importPassword: importPassword ?? null,
      });
      profilesVersion++;
      await refreshProfiles();
      return result;
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  clearError: () => set({ error: null }),
}));
