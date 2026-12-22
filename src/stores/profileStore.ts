// stores/profileStore.ts — Zustand store for connection profiles CRUD
//
// Actions call Tauri backend commands via tauriInvoke wrapper.

import { create } from "zustand";
import type { ConnectionProfile } from "../lib/types";
import { tauriInvoke } from "../lib/tauri";

let saveQueue = Promise.resolve();
const profileSaves = new Map<string, Promise<void>>();
const revisions = new Map<string, number>();
let profilesVersion = 0;

export function waitForProfileSaves(id: string) {
  return profileSaves.get(id);
}

async function refreshProfiles() {
  const version = profilesVersion;
  const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
  // An older IPC response must not overwrite a newer acknowledged write.
  if (version === profilesVersion) useProfileStore.setState({ profiles });
}
const userKey = (profileId: string, userId: string | null) => `${profileId}:${userId ?? ""}`;
const bump = (key: string) => revisions.set(key, (revisions.get(key) ?? 0) + 1);

export function credentialRevision(profileId: string, userId: string | null): number {
  return (revisions.get(profileId) ?? 0) + (revisions.get(userKey(profileId, userId)) ?? 0);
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

  loadProfiles: () => Promise<void>;
  saveProfile: (profile: ConnectionProfile) => Promise<string>;
  deleteProfile: (id: string) => Promise<void>;
  storeCredential: (
    profileId: string,
    userId: string | null,
    value: string,
    type?: "password" | "passphrase",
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

  loadProfiles: async () => {
    set({ loading: true, error: null });
    try {
      await refreshProfiles();
      set({ loading: false });
    } catch (err) {
      set({ loading: false, error: String(err) });
    }
  },

  saveProfile: (profile) => {
    profilesVersion++;
    const save = saveQueue.then(async () => {
      set({ error: null });
      try {
        const id = await tauriInvoke<string>("save_profile", { profileData: profile });
        const saved = { ...profile, id };
        set(({ profiles }) => {
          const index = profiles.findIndex((item) => item.id === id);
          return {
            profiles: index < 0 ? [...profiles, saved] : profiles.map((item, i) => i === index ? saved : item),
          };
        });
        return id;
      } catch (err) {
        set({ error: String(err) });
        throw err;
      } finally {
        // Even a failed save may have changed the profile before vault cleanup failed.
        bump(profile.id);
        const version = ++profilesVersion;
        void refreshProfiles().catch((err) => {
          if (version === profilesVersion && !useProfileStore.getState().error) set({ error: String(err) });
        });
      }
    });
    // Only the caller observes rejection; later saves and connects can continue.
    const done = save.then(() => {}, () => {});
    saveQueue = done;
    profileSaves.set(profile.id, done);
    void done.then(() => {
      if (profileSaves.get(profile.id) === done) profileSaves.delete(profile.id);
    });
    return save;
  },

  deleteProfile: async (id: string) => {
    set({ error: null });
    profilesVersion++;
    try {
      await tauriInvoke<void>("delete_profile", { profileId: id });
      profilesVersion++;
      await refreshProfiles();
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  storeCredential: async (
    profileId: string,
    userId: string | null,
    value: string,
    type: "password" | "passphrase" = "password",
  ) => {
    bump(userKey(profileId, userId));
    await tauriInvoke<void>("store_credential", {
      profileId,
      userId,
      credentialType: type,
      value,
    });
  },

  reorderProfiles: async (ids: string[]) => {
    set({ error: null });
    profilesVersion++;
    try {
      // Optimistic update — reorder locally first
      set((state) => {
        const profileMap = new Map(state.profiles.map((p) => [p.id, p]));
        const reordered = ids
          .map((id) => profileMap.get(id))
          .filter((p): p is ConnectionProfile => p !== undefined);
        return { profiles: reordered };
      });
      await tauriInvoke<void>("reorder_profiles", { profileIds: ids });
      profilesVersion++;
    } catch (err) {
      set({ error: String(err) });
      // Reload from backend on error to restore correct order
      try {
        await refreshProfiles();
      } catch {
        /* ignore reload error */
      }
    }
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

  importProfiles: async (importPath: string, importPassword?: string) => {
    set({ error: null });
    profilesVersion++;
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
