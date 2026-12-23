import { stat } from "@tauri-apps/plugin-fs";
import { tauriInvoke } from "../../lib/tauri";
import { useRemoteEditStore } from "../../stores/remoteEditStore";

function normalizeMtime(value: unknown): number | null {
  if (typeof value === "number") return value;
  if (typeof value === "string") {
    const parsed = Date.parse(value);
    return Number.isNaN(parsed) ? null : parsed;
  }
  if (value instanceof Date) {
    return value.getTime();
  }
  return null;
}

export async function readLocalVersion(path: string) {
  const { mtime, size, birthtime, dev, ino } = await stat(path);
  const hash = await tauriInvoke<string>("edit_temp_file_sha256", { path });
  const modified = normalizeMtime(mtime);
  // Compare contents as well as metadata: editors can preserve either one.
  return {
    mtime: modified,
    key: JSON.stringify([modified, size, normalizeMtime(birthtime), dev, ino, hash]),
  };
}

/** The coordinator polls every 1.5 s and not at all while the vault is locked,
 * so `dirty: false` can be stale. Read the files again before leaving. True
 * only when every file still has the version last known to match the server. */
export async function externalEditsUnchanged(timeout = 1500): Promise<boolean> {
  const sessions = Object.values(useRemoteEditStore.getState().sessions);
  if (!sessions.length) return true;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const checks = Promise.all(sessions.map(async ({ dirty, syncing, knownVersion, localPath }) =>
    !dirty && !syncing && knownVersion !== undefined && (await readLocalVersion(localPath)).key === knownVersion));
  try {
    return await Promise.race([
      checks.then(results => results.every(Boolean)),
      new Promise<false>(resolve => { timer = setTimeout(() => resolve(false), timeout); }),
    ]);
  } catch {
    return false; // An unreadable file is not proof that nothing is lost.
  } finally {
    clearTimeout(timer);
  }
}
