// features/sftp/useSftpTransfers.ts — Upload / download entry-points
//
// Single-entry transfers (context menu), multi-selection transfers (toolbar)
// and cross-pane drag & drop. Every entry-point resets the batch conflict
// decision first, and multi-file loops stay sequential so the shared conflict
// dialog is never contended by concurrent callers.

import { useCallback, useRef } from "react";
import { tauriInvoke } from "../../lib/tauri";
import type {
	ConflictEntry,
	ConflictInfo,
	FileEntry,
	SessionId,
} from "../../lib/types";
import { processTransfersSequentially } from "./conflictBatch";
import type { PaneSource } from "./sftp.types";
import type { SftpConflictsApi } from "./useSftpConflicts";
import type { useSftp } from "./useSftp";

type SftpApi = ReturnType<typeof useSftp>;

interface UseSftpTransfersParams {
	sftp: SftpApi;
	sessionId: SessionId;
	conflicts: SftpConflictsApi;
	localSelected: Set<string>;
	remoteSelected: Set<string>;
}

export function useSftpTransfers({
	sftp,
	sessionId,
	conflicts,
	localSelected,
	remoteSelected,
}: UseSftpTransfersParams) {
	const {
		askConflict,
		beginOperation,
		checkDownloadConflict,
		checkUploadConflict,
		resolveConflict,
	} = conflicts;

	// Tracks which pane a drag started from (set synchronously on dragstart,
	// read on drop) so a drop on the SAME pane is ignored — prevents bogus
	// self-conflict. local→local / remote→remote make no sense as transfers.
	const dragSourceRef = useRef<PaneSource | null>(null);

	/**
	 * Decide the overwrite policy for a folder download by pre-scanning the
	 * destination. Returns "overwrite" when nothing would be clobbered.
	 */
	const resolveFolderPolicy = useCallback(
		async (
			remotePath: string,
			localDest: string,
		): Promise<"skip" | "overwrite"> => {
			const conflictEntries = await tauriInvoke<ConflictEntry[]>(
				"sftp_check_conflicts",
				{
					sessionId,
					remotePath,
					localPath: localDest,
				},
			);
			if (conflictEntries.length === 0) return "overwrite";

			// Show a batch dialog (we reuse ConflictDialog with a representative entry)
			const rep = conflictEntries[0]!;
			const folderConflictInfo: ConflictInfo = {
				fileName: `${conflictEntries.length} file(s)`,
				destinationPath: localDest,
				existingSize: rep.existingSize,
				existingModified: rep.existingModified,
				incomingSize: rep.incomingSize,
				direction: "download",
			};
			const decision = await resolveConflict(folderConflictInfo);
			return decision === "skip" ? "skip" : "overwrite";
		},
		[sessionId, resolveConflict],
	);

	/**
	 * Decide the overwrite policy for a folder upload by stating the remote
	 * destination. Returns "overwrite" when nothing exists there yet; otherwise
	 * the user's choice applies to every already-present file inside the tree.
	 */
	const resolveUploadFolderPolicy = useCallback(
		async (
			localPath: string,
			remoteDest: string,
		): Promise<"skip" | "overwrite"> => {
			const conflictInfo = await checkUploadConflict(localPath, remoteDest);
			if (!conflictInfo) return "overwrite";

			const decision = await resolveConflict(conflictInfo);
			return decision === "skip" ? "skip" : "overwrite";
		},
		[checkUploadConflict, resolveConflict],
	);

	const isDirectoryEntry = (entry: FileEntry) =>
		entry.fileType === "directory" ||
		(entry.fileType === "symlink" && entry.linkTarget === "directory");

	const isFileEntry = (entry: FileEntry) =>
		entry.fileType === "file" ||
		(entry.fileType === "symlink" && entry.linkTarget === "file");

	/** Upload one entry to the current remote directory (context-menu action). */
	const uploadEntry = useCallback(
		(entry: FileEntry) => {
			const remoteDest = sftp.remotePane.path + "/" + entry.name;
			const isDir = isDirectoryEntry(entry);
			// Single-file op: reset so a stale _all decision from a prior batch cannot leak.
			beginOperation();
			void (async () => {
				try {
					if (isDir) {
						const policy = await resolveUploadFolderPolicy(entry.path, remoteDest);
						void sftp.uploadFolder(entry.path, remoteDest, policy);
					} else {
						const conflictInfo = await checkUploadConflict(entry.path, remoteDest);
						if (conflictInfo) {
							const decision = await resolveConflict(conflictInfo);
							if (decision === "skip") return;
						}
						void sftp.uploadFile(entry.path, remoteDest);
					}
				} catch (err) {
					console.error("Upload conflict check failed:", err);
					// On conflict-check error, proceed with upload to avoid data loss
					if (isDir) {
						void sftp.uploadFolder(entry.path, remoteDest);
					} else {
						void sftp.uploadFile(entry.path, remoteDest);
					}
				}
			})();
		},
		[
			sftp,
			beginOperation,
			resolveUploadFolderPolicy,
			checkUploadConflict,
			resolveConflict,
		],
	);

	/** Download one entry into the current local directory (context-menu action). */
	const downloadEntry = useCallback(
		(entry: FileEntry) => {
			const localDest = sftp.localPane.path + "/" + entry.name;
			const isDir = isDirectoryEntry(entry);
			// Single-file op: reset so a stale _all decision from a prior batch cannot leak.
			beginOperation();
			void (async () => {
				try {
					if (isDir) {
						const policy = await resolveFolderPolicy(entry.path, localDest);
						void sftp.downloadFolder(entry.path, localDest, policy);
					} else {
						const conflictInfo = await checkDownloadConflict(
							entry.path,
							localDest,
							entry.size,
						);
						if (conflictInfo) {
							const decision = await resolveConflict(conflictInfo);
							if (decision === "skip") return;
						}
						void sftp.downloadFile(entry.path, localDest);
					}
				} catch (err) {
					console.error("Download conflict check failed:", err);
					// On conflict-check error, proceed with download
					if (isDir) {
						void sftp.downloadFolder(entry.path, localDest);
					} else {
						void sftp.downloadFile(entry.path, localDest);
					}
				}
			})();
		},
		[
			sftp,
			beginOperation,
			resolveFolderPolicy,
			checkDownloadConflict,
			resolveConflict,
		],
	);

	/** Upload every selected local entry (toolbar action). */
	const uploadSelected = useCallback(() => {
		// Reset batch decision: a stale _all from a prior operation must not leak into this batch.
		beginOperation();
		const selectedEntries = [...localSelected]
			.map((path) => sftp.localPane.entries.find((e) => e.path === path))
			.filter((entry): entry is FileEntry => !!entry);
		const folderEntries = selectedEntries.filter(isDirectoryEntry);
		const fileEntries = selectedEntries.filter(isFileEntry);

		void (async () => {
			// Folders first: each one resolves its own policy before transferring, and the
			// sequential loop keeps the shared conflict dialog uncontended.
			for (const entry of folderEntries) {
				const remoteDest = sftp.remotePane.path + "/" + entry.name;
				try {
					const policy = await resolveUploadFolderPolicy(entry.path, remoteDest);
					await sftp.uploadFolder(entry.path, remoteDest, policy);
				} catch (err) {
					console.error(`Upload failed for ${entry.name}:`, err);
				}
			}

			await processTransfersSequentially(
				fileEntries,
				async (entry) =>
					checkUploadConflict(entry.path, sftp.remotePane.path + "/" + entry.name),
				// Pass askConflict directly so processTransfersSequentially receives the full
				// ConflictResolution (including skip_all / overwrite_all) to drive batch short-circuit.
				async (info) => askConflict(info as ConflictInfo),
				async (entry) => {
					await sftp.uploadFile(entry.path, sftp.remotePane.path + "/" + entry.name);
				},
				{
					onError: (entry, err) => {
						console.error(`Upload failed for ${entry.name}:`, err);
					},
				},
			);
		})();
	}, [
		localSelected,
		sftp,
		beginOperation,
		resolveUploadFolderPolicy,
		checkUploadConflict,
		askConflict,
	]);

	/** Download every selected remote entry (toolbar action). */
	const downloadSelected = useCallback(() => {
		// Reset batch decision for a new multi-file transfer
		beginOperation();
		const downloadEntries = [...remoteSelected]
			.map((path) => sftp.remotePane.entries.find((e) => e.path === path))
			.filter((entry): entry is FileEntry => !!entry);

		void (async () => {
			for (const entry of downloadEntries) {
				const localDest = sftp.localPane.path + "/" + entry.name;
				try {
					if (isDirectoryEntry(entry)) {
						const policy = await resolveFolderPolicy(entry.path, localDest);
						await sftp.downloadFolder(entry.path, localDest, policy);
					} else if (isFileEntry(entry)) {
						const conflictInfo = await checkDownloadConflict(
							entry.path,
							localDest,
							entry.size,
						);
						if (conflictInfo) {
							const decision = await resolveConflict(conflictInfo);
							if (decision === "skip") continue;
						}
						await sftp.downloadFile(entry.path, localDest);
					}
				} catch (err) {
					console.error(`Download failed for ${entry.name}:`, err);
				}
			}
		})();
	}, [
		remoteSelected,
		sftp,
		beginOperation,
		resolveFolderPolicy,
		checkDownloadConflict,
		resolveConflict,
	]);

	const handleLocalDragStart = useCallback(() => {
		dragSourceRef.current = "local";
	}, []);

	const handleRemoteDragStart = useCallback(() => {
		dragSourceRef.current = "remote";
	}, []);

	const handleLocalDrop = useCallback(
		(entries: FileEntry[]) => {
			// A drop on the local pane only makes sense from the remote pane (download).
			// Ignore same-pane drops to avoid a bogus self-conflict.
			if (dragSourceRef.current === "local") return;
			// Dropped from remote → download (file or folder) with conflict checking.
			// Sequential for...of prevents concurrent access to the shared conflict dialog.
			beginOperation();
			void (async () => {
				for (const entry of entries) {
					const localDest = sftp.localPane.path + "/" + entry.name;
					try {
						if (isDirectoryEntry(entry)) {
							const policy = await resolveFolderPolicy(entry.path, localDest);
							await sftp.downloadFolder(entry.path, localDest, policy);
						} else {
							const conflictInfo = await checkDownloadConflict(
								entry.path,
								localDest,
								entry.size,
							);
							if (conflictInfo) {
								const decision = await resolveConflict(conflictInfo);
								if (decision === "skip") continue;
							}
							await sftp.downloadFile(entry.path, localDest);
						}
					} catch (err) {
						console.error(`Drop download failed for ${entry.name}:`, err);
					}
				}
			})();
		},
		[
			sftp,
			beginOperation,
			resolveFolderPolicy,
			checkDownloadConflict,
			resolveConflict,
		],
	);

	const handleRemoteDrop = useCallback(
		(entries: FileEntry[]) => {
			// A drop on the remote pane only makes sense from the local pane (upload).
			// Ignore same-pane drops to avoid a bogus self-conflict.
			if (dragSourceRef.current === "remote") return;
			// Dropped from local → upload with conflict checking.
			// Reset batch decision: a stale _all from a prior operation must not leak into this batch.
			beginOperation();
			// Sequential for...of prevents concurrent access to the shared conflict dialog.
			const folderEntries = entries.filter(isDirectoryEntry);
			const fileEntries = entries.filter((entry) => !isDirectoryEntry(entry));

			void (async () => {
				for (const entry of folderEntries) {
					const remoteDest = sftp.remotePane.path + "/" + entry.name;
					try {
						const policy = await resolveUploadFolderPolicy(entry.path, remoteDest);
						await sftp.uploadFolder(entry.path, remoteDest, policy);
					} catch (err) {
						console.error(`Remote DnD upload failed for ${entry.name}:`, err);
					}
				}

				await processTransfersSequentially(
					fileEntries,
					async (entry) =>
						checkUploadConflict(entry.path, sftp.remotePane.path + "/" + entry.name),
					// Pass askConflict directly so processTransfersSequentially receives the full
					// ConflictResolution (including skip_all / overwrite_all) to drive batch short-circuit.
					async (info) => askConflict(info as ConflictInfo),
					async (entry) => {
						await sftp.uploadFile(
							entry.path,
							sftp.remotePane.path + "/" + entry.name,
						);
					},
					{
						onError: (entry, err) => {
							console.error(`Remote DnD upload failed for ${entry.name}:`, err);
						},
					},
				);
			})();
		},
		[
			sftp,
			beginOperation,
			resolveUploadFolderPolicy,
			checkUploadConflict,
			askConflict,
		],
	);

	return {
		uploadEntry,
		downloadEntry,
		uploadSelected,
		downloadSelected,
		handleLocalDragStart,
		handleRemoteDragStart,
		handleLocalDrop,
		handleRemoteDrop,
	};
}

export type SftpTransfersApi = ReturnType<typeof useSftpTransfers>;
