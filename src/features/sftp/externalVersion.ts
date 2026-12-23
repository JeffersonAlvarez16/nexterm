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

async function readMetadata(path: string) {
  const { mtime, size, birthtime, dev, ino } = await stat(path);
  return [normalizeMtime(mtime), size, normalizeMtime(birthtime), dev, ino] as const;
}

export async function readLocalVersion(path: string) {
  const metadata = await readMetadata(path);
  const hash = await tauriInvoke<string>("edit_temp_file_sha256", { path });
  // Compare contents as well as metadata: editors can preserve either one.
  return {
    mtime: metadata[0],
    key: JSON.stringify([...metadata, hash]),
  };
}

/** The coordinator polls every 1.5 s and not at all while the vault is locked,
 * so `dirty: false` can be stale. Read the files again before leaving. True
 * only when every file still has the version last known to match the server. */
export async function externalEditsUnchanged(timeout = 1500): Promise<boolean> {
  const sessions = Object.values(useRemoteEditStore.getState().sessions);
  if (!sessions.length) return true;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const check = async () => {
    const unchanged = await Promise.all(sessions.map(async ({ dirty, syncing, knownVersion, localPath }) =>
      !dirty && !syncing && knownVersion !== undefined && (await readLocalVersion(localPath)).key === knownVersion));
    if (!unchanged.every(Boolean)) return false;
    // Hashing takes time: a file can be replaced behind the read that approved
    // it, or while another one is still being read. Look at all of them again.
    const metadata = await Promise.all(sessions.map(session => readMetadata(session.localPath)));
    const current = useRemoteEditStore.getState().sessions;
    return Object.keys(current).length === sessions.length && sessions.every((session, i) =>
      current[session.id] === session
      && JSON.stringify(metadata[i]) === JSON.stringify(JSON.parse(session.knownVersion!).slice(0, -1)));
  };
  try {
    return await Promise.race([
      check(),
      new Promise<false>(resolve => { timer = setTimeout(() => resolve(false), timeout); }),
    ]);
  } catch {
    return false; // An unreadable file is not proof that nothing is lost.
  } finally {
    clearTimeout(timer);
  }
}
