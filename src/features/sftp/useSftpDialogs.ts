// features/sftp/useSftpDialogs.ts — New folder / rename / delete dialog state
//
// Holds the open/close state of the three modal dialogs plus the confirm
// handlers that talk to the SFTP session.

import { useCallback, useState } from "react";
import { joinRemotePath } from "./remotePath";
import type { FileEntry } from "../../lib/types";
import type { PaneSource } from "./sftp.types";
import type { useSftp } from "./useSftp";

type SftpApi = ReturnType<typeof useSftp>;

interface DialogTarget {
	entry: FileEntry;
	source: PaneSource;
}

export function useSftpDialogs(sftp: SftpApi) {
	const [newFolderDialog, setNewFolderDialog] = useState<{
		source: PaneSource;
	} | null>(null);
	const [newFolderName, setNewFolderName] = useState("");
	const [renameDialog, setRenameDialog] = useState<DialogTarget | null>(null);
	const [renameName, setRenameName] = useState("");
	const [deleteDialog, setDeleteDialog] = useState<DialogTarget | null>(null);

	const openNewFolderDialog = useCallback((source: PaneSource) => {
		setNewFolderDialog({ source });
		setNewFolderName("");
	}, []);

	const openRenameDialog = useCallback(
		(entry: FileEntry, source: PaneSource) => {
			setRenameDialog({ entry, source });
			setRenameName(entry.name);
		},
		[],
	);

	const openDeleteDialog = useCallback(
		(entry: FileEntry, source: PaneSource) => {
			setDeleteDialog({ entry, source });
		},
		[],
	);

	const closeNewFolderDialog = useCallback(() => setNewFolderDialog(null), []);
	const closeRenameDialog = useCallback(() => setRenameDialog(null), []);
	const closeDeleteDialog = useCallback(() => setDeleteDialog(null), []);

	const confirmNewFolder = useCallback(async () => {
		if (!newFolderDialog || !newFolderName.trim()) return;
		const basePath =
			newFolderDialog.source === "local"
				? sftp.localPane.path
				: sftp.remotePane.path;
		const fullPath = joinRemotePath(basePath, newFolderName.trim());

		try {
			if (newFolderDialog.source === "remote") {
				await sftp.mkdirRemote(fullPath);
			}
			// Local mkdir would need a backend command — skip for now
		} catch (err) {
			// Error displayed in pane
			console.error("mkdir failed:", err);
		}
		setNewFolderDialog(null);
	}, [newFolderDialog, newFolderName, sftp]);

	const confirmRename = useCallback(async () => {
		if (!renameDialog || !renameName.trim()) return;
		const oldPath = renameDialog.entry.path;
		const parentPath = oldPath.replace(/\/[^/]+$/, "");
		const newPath = joinRemotePath(parentPath, renameName.trim());

		try {
			if (renameDialog.source === "remote") {
				await sftp.renameRemote(oldPath, newPath);
			}
		} catch (err) {
			console.error("rename failed:", err);
		}
		setRenameDialog(null);
	}, [renameDialog, renameName, sftp]);

	const confirmDelete = useCallback(async () => {
		if (!deleteDialog) return;
		try {
			if (deleteDialog.source === "remote") {
				const isDir = deleteDialog.entry.fileType === "directory";
				await sftp.deleteRemote(deleteDialog.entry.path, isDir);
			}
		} catch (err) {
			console.error("delete failed:", err);
		}
		setDeleteDialog(null);
	}, [deleteDialog, sftp]);

	return {
		newFolderDialog,
		newFolderName,
		setNewFolderName,
		renameDialog,
		renameName,
		setRenameName,
		deleteDialog,
		openNewFolderDialog,
		openRenameDialog,
		openDeleteDialog,
		closeNewFolderDialog,
		closeRenameDialog,
		closeDeleteDialog,
		confirmNewFolder,
		confirmRename,
		confirmDelete,
	};
}

export type SftpDialogsApi = ReturnType<typeof useSftpDialogs>;
