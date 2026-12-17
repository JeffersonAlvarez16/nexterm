// features/sftp/useSftpTransfers.ts — Upload / download entry-points
//
// Single-entry transfers (context menu), multi-selection transfers (toolbar)
// and cross-pane drag & drop. Each entry-point has its own batch decisions and
// each multi-file loop resolves its conflicts sequentially.

import { useCallback, useRef } from "react";
import { joinRemotePath } from "./remotePath";
import { useI18n } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import type {
	ConflictEntry,
	ConflictInfo,
	FileEntry,
	SessionId,
} from "../../lib/types";
import { useToastStore } from "../../stores/toastStore";
import { processTransfersSequentially } from "./conflictBatch";
import type { PaneSource } from "./sftp.types";
import type { SftpConflictsApi } from "./useSftpConflicts";
import type { useSftp } from "./useSftp";

type SftpApi = ReturnType<typeof useSftp>;
type ResolveConflict = ReturnType<SftpConflictsApi["beginOperation"]>;

interface UseSftpTransfersParams {
	sftp: SftpApi;
	sessionId: SessionId;
	conflicts: SftpConflictsApi;
	localSelected: Set<string>;
	remoteSelected: Set<string>;
}

function showTransferErrors(errors: string[]) {
	// Keep a batch together so its failures cannot evict each other from the toast stack.
	if (errors.length > 0) useToastStore.getState().showToast("error", errors.join("; "));
}

export function useSftpTransfers({
	sftp,
	sessionId,
	conflicts,
	localSelected,
	remoteSelected,
}: UseSftpTransfersParams) {
	const { t } = useI18n();
	const formatTransferError = useCallback(
		(direction: "upload" | "download", { name }: FileEntry, error: unknown) => {
			const title = t(direction === "upload" ? "sftp.uploadError" : "sftp.downloadError", { name });
			return `${title}: ${error instanceof Error ? error.message : String(error)}`;
		},
		[t],
	);
	const {
		askConflict,
		beginOperation,
		checkDownloadConflict,
		checkUploadConflict,
	} = conflicts;

	// Tracks which pane a drag started from (set synchronously on dragstart,
	// read on drop) so a drop on the SAME pane is ignored — prevents bogus
	// self-conflict. local→local / remote→remote make no sense as transfers.
	const dragSourceRef = useRef<PaneSource | null>(null);

	/**
	 * Prepare a folder download, retaining the server's walk for the transfer.
	 * Returns "overwrite" when nothing would be clobbered.
	 */
	const resolveFolderPolicy = useCallback(
		async (
			remotePath: string,
			localDest: string,
			resolveConflict: ResolveConflict,
		): Promise<{ policy: "skip" | "overwrite"; planId: string }> => {
			const planId = crypto.randomUUID();
			const conflictEntries = await tauriInvoke<ConflictEntry[]>(
				"sftp_check_conflicts",
				{
					sessionId,
					remotePath,
					localPath: localDest,
					planId,
				},
			);
			if (conflictEntries.length === 0) return { policy: "overwrite", planId };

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
			return { policy: decision === "skip" ? "skip" : "overwrite", planId };
		},
		[sessionId],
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
			resolveConflict: ResolveConflict,
		): Promise<"skip" | "overwrite"> => {
			const conflictInfo = await checkUploadConflict(localPath, remoteDest);
			if (!conflictInfo) return "overwrite";

			const decision = await resolveConflict(conflictInfo);
			return decision === "skip" ? "skip" : "overwrite";
		},
		[checkUploadConflict],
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
			const target = sftp.getRemoteUploadPath();
			if (target === null) return;
			const remoteDest = joinRemotePath(target, entry.name);
			const isDir = isDirectoryEntry(entry);
			// Give this transfer its own conflict decisions.
			const resolveConflict = beginOperation();
			void (async () => {
				try {
					if (isDir) {
						const policy = await resolveUploadFolderPolicy(entry.path, remoteDest, resolveConflict);
						await sftp.uploadFolder(entry.path, remoteDest, policy);
					} else {
						const conflictInfo = await checkUploadConflict(entry.path, remoteDest);
						if (conflictInfo) {
							const decision = await resolveConflict(conflictInfo);
							if (decision === "skip") return;
						}
						await sftp.uploadFile(entry.path, remoteDest);
					}
				} catch (err) {
					showTransferErrors([formatTransferError("upload", entry, err)]);
				}
			})();
		},
		[
			sftp,
			beginOperation,
			resolveUploadFolderPolicy,
			checkUploadConflict,
			formatTransferError,
		],
	);

	/** Download one entry into the current local directory (context-menu action). */
	const downloadEntry = useCallback(
		(entry: FileEntry) => {
			const localDest = sftp.localPane.path + "/" + entry.name;
			const isDir = isDirectoryEntry(entry);
			// Give this transfer its own conflict decisions.
			const resolveConflict = beginOperation();
			void (async () => {
				try {
					if (isDir) {
						const { policy, planId } = await resolveFolderPolicy(entry.path, localDest, resolveConflict);
						await sftp.downloadFolder(entry.path, localDest, policy, planId);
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
						await sftp.downloadFile(entry.path, localDest);
					}
				} catch (err) {
					showTransferErrors([formatTransferError("download", entry, err)]);
				}
			})();
		},
		[
			sftp,
			beginOperation,
			resolveFolderPolicy,
			checkDownloadConflict,
			formatTransferError,
		],
	);

	/** Upload every selected local entry (toolbar action). */
	const uploadSelected = useCallback(() => {
		const target = sftp.getRemoteUploadPath();
		if (target === null) return;
		const resolveConflict = beginOperation();
		const selectedEntries = [...localSelected]
			.map((path) => sftp.localPane.entries.find((e) => e.path === path))
			.filter((entry): entry is FileEntry => !!entry);
		const folderEntries = selectedEntries.filter(isDirectoryEntry);
		const fileEntries = selectedEntries.filter(isFileEntry);

		void (async () => {
			const errors: string[] = [];
			// Folders first: each one resolves its own policy before transferring.
			for (const entry of folderEntries) {
				const remoteDest = joinRemotePath(target, entry.name);
				try {
					const policy = await resolveUploadFolderPolicy(entry.path, remoteDest, resolveConflict);
					await sftp.uploadFolder(entry.path, remoteDest, policy);
				} catch (err) {
					errors.push(formatTransferError("upload", entry, err));
				}
			}

			await processTransfersSequentially(
				fileEntries,
				async (entry) =>
					checkUploadConflict(entry.path, joinRemotePath(target, entry.name)),
				// Pass askConflict directly so processTransfersSequentially receives the full
				// ConflictResolution (including skip_all / overwrite_all) to drive batch short-circuit.
				async (info) => askConflict(info as ConflictInfo),
				async (entry) => {
					await sftp.uploadFile(entry.path, joinRemotePath(target, entry.name));
				},
				{
					onError: (entry, err) => {
						errors.push(formatTransferError("upload", entry, err));
					},
				},
			);
			showTransferErrors(errors);
		})();
	}, [
		localSelected,
		sftp,
		beginOperation,
		resolveUploadFolderPolicy,
		checkUploadConflict,
		askConflict,
		formatTransferError,
	]);

	/** Download every selected remote entry (toolbar action). */
	const downloadSelected = useCallback(() => {
		const resolveConflict = beginOperation();
		const downloadEntries = [...remoteSelected]
			.map((path) => sftp.remotePane.entries.find((e) => e.path === path))
			.filter((entry): entry is FileEntry => !!entry);

		void (async () => {
			const errors: string[] = [];
			for (const entry of downloadEntries) {
				const localDest = sftp.localPane.path + "/" + entry.name;
				try {
					if (isDirectoryEntry(entry)) {
						const { policy, planId } = await resolveFolderPolicy(entry.path, localDest, resolveConflict);
						await sftp.downloadFolder(entry.path, localDest, policy, planId);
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
					errors.push(formatTransferError("download", entry, err));
				}
			}
			showTransferErrors(errors);
		})();
	}, [
		remoteSelected,
		sftp,
		beginOperation,
		resolveFolderPolicy,
		checkDownloadConflict,
		formatTransferError,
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
			const resolveConflict = beginOperation();
			void (async () => {
				const errors: string[] = [];
				for (const entry of entries) {
					const localDest = sftp.localPane.path + "/" + entry.name;
					try {
						if (isDirectoryEntry(entry)) {
							const { policy, planId } = await resolveFolderPolicy(entry.path, localDest, resolveConflict);
							await sftp.downloadFolder(entry.path, localDest, policy, planId);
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
						errors.push(formatTransferError("download", entry, err));
					}
				}
				showTransferErrors(errors);
			})();
		},
		[
			sftp,
			beginOperation,
			resolveFolderPolicy,
			checkDownloadConflict,
			formatTransferError,
		],
	);

	const handleRemoteDrop = useCallback(
		(entries: FileEntry[]) => {
			// A drop on the remote pane only makes sense from the local pane (upload).
			// Ignore same-pane drops to avoid a bogus self-conflict.
			if (dragSourceRef.current === "remote") return;
			const target = sftp.getRemoteUploadPath();
			if (target === null) return;
			// Dropped from local → upload with conflict checking.
			const resolveConflict = beginOperation();
			const folderEntries = entries.filter(isDirectoryEntry);
			const fileEntries = entries.filter((entry) => !isDirectoryEntry(entry));

			void (async () => {
				const errors: string[] = [];
				for (const entry of folderEntries) {
					const remoteDest = joinRemotePath(target, entry.name);
					try {
						const policy = await resolveUploadFolderPolicy(entry.path, remoteDest, resolveConflict);
						await sftp.uploadFolder(entry.path, remoteDest, policy);
					} catch (err) {
						errors.push(formatTransferError("upload", entry, err));
					}
				}

				await processTransfersSequentially(
					fileEntries,
					async (entry) =>
						checkUploadConflict(entry.path, joinRemotePath(target, entry.name)),
					// Pass askConflict directly so processTransfersSequentially receives the full
					// ConflictResolution (including skip_all / overwrite_all) to drive batch short-circuit.
					async (info) => askConflict(info as ConflictInfo),
					async (entry) => {
						await sftp.uploadFile(
							entry.path,
							joinRemotePath(target, entry.name),
						);
					},
					{
						onError: (entry, err) => {
							errors.push(formatTransferError("upload", entry, err));
						},
					},
				);
				showTransferErrors(errors);
			})();
		},
		[
			sftp,
			beginOperation,
			resolveUploadFolderPolicy,
			checkUploadConflict,
			askConflict,
			formatTransferError,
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
