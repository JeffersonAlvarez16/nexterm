import { Channel } from "@tauri-apps/api/core";
import { tauriInvoke } from "../../lib/tauri";
import type { SessionId } from "../../lib/types";
import type { CompactRemoteEntry } from "./listingEntries";

export const REMOTE_LISTING_PREVIEW_LIMIT = 128;

export interface RemoteListingPreview<T = CompactRemoteEntry> {
  path: string;
  entries: T[];
  count: number;
}

type ListingEvent =
  | { type: "ready" }
  | { type: "batch"; entries: CompactRemoteEntry[]; checkpoint?: number };

export function startRemoteListing(
  sessionId: SessionId,
  path: string,
  onPreview: (preview: RemoteListingPreview) => void,
) {
  const ids = { sessionId, requestId: crypto.randomUUID() };
  const channel = new Channel<ListingEvent>();
  const entries: CompactRemoteEntry[] = [];
  let preview: CompactRemoteEntry[] = [];
  let registered = false;
  let cancelled = false;
  let finished = false;
  const cancelOnServer = () => { void tauriInvoke("sftp_cancel_list_dir", ids).catch(() => {}); };

  const cancel = () => {
    if (cancelled || finished) return;
    cancelled = true;
    entries.length = 0;
    preview = [];
    if (registered) cancelOnServer();
  };

  channel.onmessage = (message) => {
    if (message.type === "ready") {
      // IPC can reach Rust out of order. Cancel only after registration even if
      // the pane already navigated or unmounted before Ready arrived.
      registered = true;
      if (cancelled && !finished) cancelOnServer();
      return;
    }
    if (cancelled || finished) return;

    // Keep the wire tuples as-is; no expansion or full-list concatenation.
    entries.push(...message.entries);
    const growing = preview.length < REMOTE_LISTING_PREVIEW_LIMIT && message.entries.length > 0;
    if (growing) preview = entries.slice(0, REMOTE_LISTING_PREVIEW_LIMIT);
    if (growing || message.checkpoint !== undefined) {
      onPreview({ path, entries: preview, count: entries.length });
    }
    if (message.checkpoint !== undefined) {
      void tauriInvoke("sftp_list_dir_ack", { ...ids, checkpoint: message.checkpoint }).catch(cancel);
    }
  };

  const result = tauriInvoke<void>("sftp_list_dir", { ...ids, path, onEntries: channel })
    .then(() => entries).finally(() => { finished = true; });
  return { path, cancel, result };
}
