// features/sftp/useSftpConflicts.ts — Conflict detection + resolution dialog wiring
//
// Owns the ConflictDialog promise bridge and the per-operation batch decision
// tracker. Every transfer entry-point MUST call beginOperation() before its
// first conflict check so a stale skip_all / overwrite_all cannot leak across
// operations.

import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import { tauriInvoke } from "../../lib/tauri";
import type {
	ConflictInfo,
	ConflictResolution,
	FileEntry,
	LocalFileStat,
	SessionId,
} from "../../lib/types";
import { createBatchConflictResolver } from "./batchConflictResolver";

interface PendingConflict {
	info: ConflictInfo;
	resolve: (resolution: ConflictResolution) => void;
}

export function useSftpConflicts(sessionId: SessionId) {
	const [activeConflict, setActiveConflict] = useState<PendingConflict | null>(null);
	const [queueVersion, notifyQueued] = useReducer((version: number) => version + 1, 0);
	const pendingConflicts = useRef<PendingConflict[]>([]);
	const mounted = useRef(true);

	useEffect(() => {
		mounted.current = true;
		setActiveConflict(null);
		return () => {
			mounted.current = false;
			for (const conflict of pendingConflicts.current.splice(0)) {
				conflict.resolve("skip");
			}
		};
	}, []);

	useEffect(() => {
		// Let the previous modal unmount before opening the next one, including
		// when Escape has closed the native dialog but React still thinks it is open.
		if (!activeConflict && pendingConflicts.current.length > 0) {
			setActiveConflict(pendingConflicts.current[0]!);
		}
	}, [activeConflict, queueVersion]);

	/**
	 * Show the ConflictDialog for a single-file conflict and wait for the user
	 * to pick Skip / Overwrite / Skip All / Overwrite All.
	 *
	 * Returns the chosen resolution for the caller to apply within its own batch.
	 */
	const askConflict = useCallback(
		(info: ConflictInfo): Promise<ConflictResolution> => {
			if (!mounted.current) return Promise.resolve("skip");
			return new Promise<ConflictResolution>((resolve) => {
				pendingConflicts.current.push({ info, resolve });
				notifyQueued();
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

	/** Give each transfer operation its own batch decisions and a shared dialog queue. */
	const beginOperation = useCallback(() => {
		const resolver = createBatchConflictResolver();
		return (info: ConflictInfo) => resolver.resolve(info, askConflict);
	}, [askConflict]);

	const resolveDialog = useCallback((resolution: ConflictResolution) => {
		const queue = pendingConflicts.current;
		if (!activeConflict || queue[0] !== activeConflict) return;
		queue.shift();
		setActiveConflict(null);
		activeConflict.resolve(resolution);
	}, [activeConflict]);

	const closeDialog = useCallback(() => {
		// Closing without picking = skip (safe default)
		resolveDialog("skip");
	}, [resolveDialog]);

	return {
		conflictDialog: activeConflict?.info ?? null,
		askConflict,
		checkUploadConflict,
		checkDownloadConflict,
		beginOperation,
		resolveDialog,
		closeDialog,
	};
}

export type SftpConflictsApi = ReturnType<typeof useSftpConflicts>;
