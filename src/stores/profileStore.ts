// stores/profileStore.ts — Zustand store for connection profiles CRUD
//
// Actions call Tauri backend commands via tauriInvoke wrapper.

import { create } from "zustand";
import type { ConnectionProfile } from "../lib/types";
import { tauriInvoke } from "../lib/tauri";
import { useToastStore } from "./toastStore";
import { en } from "../lib/i18n/en";
import { es } from "../lib/i18n/es";
import type { TranslationKey } from "../lib/i18n/en";

// Stores live outside the React tree, so the i18n context hook is unavailable.
// Mirrors the provider's locale detection: explicit choice, then browser language.
function translate(key: TranslationKey): string {
  const stored = localStorage.getItem("locale");
  if (stored === "es") return es[key];
  if (stored === "en") return en[key];
  return navigator.language?.split("-")[0] === "es" ? es[key] : en[key];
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
    userId: string,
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
      const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
      set({ profiles, loading: false });
    } catch (err) {
      set({ loading: false, error: String(err) });
    }
  },

  saveProfile: async (profile: ConnectionProfile) => {
    set({ error: null });
    try {
      const id = await tauriInvoke<string>("save_profile", {
        profileData: profile,
      });
      // Reload profiles to sync state
      const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
      set({ profiles });
      return id;
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  deleteProfile: async (id: string) => {
    set({ error: null });
    try {
      await tauriInvoke<void>("delete_profile", { profileId: id });
      // Reload profiles to sync state
      const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
      set({ profiles });
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  storeCredential: async (
    profileId: string,
    userId: string,
    value: string,
    type: "password" | "passphrase" = "password",
  ) => {
    try {
      await tauriInvoke<void>("store_credential", {
        profileId,
        userId,
        credentialType: type,
        value,
      });
    } catch (err) {
      // Non-blocking for the connection, but the user must know the password was
      // NOT persisted — otherwise they trust a save that silently failed.
      console.error("Failed to store credential:", err);
      set({ error: `Vault error: ${String(err)}` });
      useToastStore
        .getState()
        .showToast("error", translate("vault.storeCredentialFailed"));
    }
  },

  reorderProfiles: async (ids: string[]) => {
    set({ error: null });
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
    } catch (err) {
      set({ error: String(err) });
      // Reload from backend on error to restore correct order
      try {
        const profiles =
          await tauriInvoke<ConnectionProfile[]>("load_profiles");
        set({ profiles });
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
    try {
      const result = await tauriInvoke<ImportResult>("import_profiles", {
        importPath,
        importPassword: importPassword ?? null,
      });
      // Reload profiles to sync state after import
      const profiles = await tauriInvoke<ConnectionProfile[]>("load_profiles");
      set({ profiles });
      return result;
    } catch (err) {
      set({ error: String(err) });
      throw err;
    }
  },

  clearError: () => set({ error: null }),
}));
