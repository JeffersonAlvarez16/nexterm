// features/sftp/useSftpConflicts.ts — Conflict detection + resolution dialog wiring
//
// Owns the ConflictDialog promise bridge and the per-operation batch decision
// tracker. Every transfer entry-point MUST call beginOperation() before its
// first conflict check so a stale skip_all / overwrite_all cannot leak across
// operations.

import { useCallback, useRef, useState } from "react";
import { tauriInvoke } from "../../lib/tauri";
import type {
	ConflictInfo,
	ConflictResolution,
	FileEntry,
	LocalFileStat,
	SessionId,
} from "../../lib/types";
import { createBatchConflictResolver } from "./batchConflictResolver";

export function useSftpConflicts(sessionId: SessionId) {
	const [conflictDialog, setConflictDialog] = useState<ConflictInfo | null>(
		null,
	);
	// Callback to resolve the pending conflict dialog (called by ConflictDialog buttons)
	const conflictResolveRef = useRef<((r: ConflictResolution) => void) | null>(
		null,
	);
	// Batch short-circuit: tracks skip_all / overwrite_all decisions per operation.
	const conflictResolverRef = useRef(createBatchConflictResolver());

	/**
	 * Show the ConflictDialog for a single-file conflict and wait for the user
	 * to pick Skip / Overwrite / Skip All / Overwrite All.
	 *
	 * Returns the chosen resolution. The caller (conflictResolverRef.resolve)
	 * persists skip_all / overwrite_all so subsequent files in the same batch skip the dialog.
	 */
	const askConflict = useCallback(
		(info: ConflictInfo): Promise<ConflictResolution> => {
			return new Promise<ConflictResolution>((resolve) => {
				conflictResolveRef.current = (resolution: ConflictResolution) => {
					conflictResolveRef.current = null;
					setConflictDialog(null);
					resolve(resolution);
				};
				setConflictDialog(info);
			});
		},
		[],
	);

	/**
	 * Check whether a single upload would conflict with an existing remote file.
	 * Returns the conflict info if a conflict exists, or null if the path is free.
	 * Propagates non-ENOENT errors (permission, network) upward.
	 */
	const checkUploadConflict = useCallback(
		async (
			localPath: string,
			remotePath: string,
		): Promise<ConflictInfo | null> => {
			const fileName = localPath.split(/[/\\]/).pop() ?? localPath;
			const [localMetaResult, remoteEntry] = await Promise.all([
				tauriInvoke<LocalFileStat | null>("local_stat", {
					path: localPath,
				}).catch(() => null),
				tauriInvoke<FileEntry | null>("sftp_remote_exists", {
					sessionId,
					path: remotePath,
				}),
			]);

			if (remoteEntry === null) return null; // No conflict

			return {
				fileName,
				destinationPath: remotePath,
				existingSize: remoteEntry.size,
				existingModified: remoteEntry.modified,
				incomingSize: localMetaResult?.size ?? 0,
				direction: "upload",
			};
		},
		[sessionId],
	);

	/**
	 * Check whether a single download would conflict with an existing local file.
	 * Returns the conflict info if a conflict exists, or null if the path is free.
	 */
	const checkDownloadConflict = useCallback(
		async (
			remotePath: string,
			localPath: string,
			remoteSize: number,
		): Promise<ConflictInfo | null> => {
			const fileName = remotePath.split("/").pop() ?? remotePath;
			const localStat = await tauriInvoke<LocalFileStat | null>("local_stat", {
				path: localPath,
			});

			if (localStat === null) return null; // No conflict

			return {
				fileName,
				destinationPath: localPath,
				existingSize: localStat.size,
				existingModified: localStat.modified,
				incomingSize: remoteSize,
				direction: "download",
			};
		},
		[],
	);

	/**
	 * Resolve conflict for a single transfer using batch decision (if active)
	 * or by asking the user via the dialog. Returns whether to proceed ("overwrite")
	 * or skip ("skip").
	 */
	const resolveConflict = useCallback(
		(info: ConflictInfo): Promise<"skip" | "overwrite"> => {
			return conflictResolverRef.current.resolve(info, askConflict);
		},
		[askConflict],
	);

	/** Reset the batch decision. Call at the top of every transfer entry-point. */
	const beginOperation = useCallback(() => {
		conflictResolverRef.current.beginOperation();
	}, []);

	const resolveDialog = useCallback((resolution: ConflictResolution) => {
		if (conflictResolveRef.current) {
			conflictResolveRef.current(resolution);
		}
	}, []);

	const closeDialog = useCallback(() => {
		// Closing without picking = skip (safe default)
		if (conflictResolveRef.current) {
			conflictResolveRef.current("skip");
		}
	}, []);

	return {
		conflictDialog,
		askConflict,
		checkUploadConflict,
		checkDownloadConflict,
		resolveConflict,
		beginOperation,
		resolveDialog,
		closeDialog,
	};
}

export type SftpConflictsApi = ReturnType<typeof useSftpConflicts>;
