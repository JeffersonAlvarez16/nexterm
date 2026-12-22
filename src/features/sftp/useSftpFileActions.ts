// features/sftp/useSftpFileActions.ts — Context-menu / row action handlers
//
// Two handlers: one for the remote pane (SFTP semantics) and one for the local
// pane (OS semantics, falling back to the remote handler for shared actions).

import { useCallback } from "react";
import { open as openDialog, save } from "@tauri-apps/plugin-dialog";
import { useI18n } from "../../lib/i18n";
import { isArchiveName, openRemoteArchive } from "../archive/archiveModel";
import { tauriInvoke } from "../../lib/tauri";
import type { SessionId } from "../../lib/types";
import { useEditorStore } from "../../stores/editorStore";
import {
	buildRemoteEditId,
	useRemoteEditStore,
} from "../../stores/remoteEditStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import type { FileAction, PaneSource } from "./sftp.types";
import { isOpenableFile } from "./filePaneLogic";
import type { ExternalDownloadApi } from "./useExternalDownload";
import type { SftpDialogsApi } from "./useSftpDialogs";
import type { SftpTransfersApi } from "./useSftpTransfers";
import type { useSftp } from "./useSftp";

type SftpApi = ReturnType<typeof useSftp>;

/** Files at or below this size open in the in-app editor; larger ones go to the OS. */
const MAX_EXTERNAL_SIZE = 15 * 1024 * 1024; // 15 MB (same as Rust cap)

async function selectApplicationPath(title: string): Promise<string | null> {
	const isMac =
		navigator.userAgent.includes("Mac") || navigator.platform.includes("Mac");
	const isWindows =
		navigator.userAgent.includes("Windows") || navigator.platform.includes("Win");

	if (isMac || isWindows) {
		return await tauriInvoke<string | null>("choose_application", {
			prompt: title,
		});
	}

	const selected = await openDialog({
		title,
		multiple: false,
	});

	if (Array.isArray(selected)) {
		return selected[0] ?? null;
	}

	return selected;
}

interface UseSftpFileActionsParams {
	sftp: SftpApi;
	sessionId: SessionId;
	workspaceKey: string | null;
	workspaceKeyProp: string | undefined;
	contextMenuSource: PaneSource | undefined;
	closeContextMenu: () => void;
	transfers: SftpTransfersApi;
	download: ExternalDownloadApi;
	dialogs: SftpDialogsApi;
}

export function useSftpFileActions({
	sftp,
	sessionId,
	workspaceKey,
	workspaceKeyProp,
	contextMenuSource,
	closeContextMenu,
	transfers,
	download,
	dialogs,
}: UseSftpFileActionsParams) {
	const { t } = useI18n();
	const setMainView = useWorkspaceStore((state) => state.setMainView);
	const upsertRemoteEditSession = useRemoteEditStore(
		(state) => state.upsertSession,
	);
	const openEditorDoc = useEditorStore((state) => state.openDoc);
	const { startDownload, handleTransferEvent, failDownload, showErrorFrom } =
		download;
	const { openNewFolderDialog, openRenameDialog, openDeleteDialog } = dialogs;

	const handleFileAction = useCallback(
		async (action: FileAction) => {
			closeContextMenu();

			switch (action.type) {
				case "open": {
					if (!action.entry) return;
					const entry = action.entry;
					// Only open files and symlinks-to-files (not directories)
					if (!isOpenableFile(entry)) return;
					const extFileName = entry.name;
					if (isArchiveName(extFileName)) {
						openRemoteArchive(sessionId, entry.path);
						break;
					}

					// For other remote files: route to in-app editor for text files.
					// Binary files and very large files (>15 MB) fall back to external-open.
					// We open in the editor optimistically — if the Rust side detects binary,
					// the editor will show an error state with a "use external app" hint.
					const effectiveKey = workspaceKey ?? workspaceKeyProp;
					if (entry.size <= MAX_EXTERNAL_SIZE && effectiveKey) {
						// Route to in-app editor
						openEditorDoc({
							sessionId,
							source: "remote",
							path: entry.path,
							name: entry.name,
						});
						setMainView(effectiveKey, "editor");
						break;
					}

					// Fallback for too-large files: download to temp + open with OS default app
					startDownload({
						fileName: extFileName,
						bytesTransferred: 0,
						totalBytes: entry.size || 0,
						label: t("sftp.downloadingProgress", { name: extFileName }),
					});

					sftp
						.openExternal(entry.path, extFileName, handleTransferEvent)
						.then(() => {
							download.clearDownload();
						})
						.catch(failDownload);
					break;
				}
				case "openWith": {
					if (!action.entry) return;
					const entry = action.entry;
					if (!isOpenableFile(entry)) return;

					const appPath = await selectApplicationPath(t("sftp.chooseApp"));
					if (!appPath) return;

					const editId = buildRemoteEditId(sessionId, entry.path);
					const existing = useRemoteEditStore.getState().sessions[editId];
					if (existing) {
						await tauriInvoke<void>("open_local_file_with", {
							path: existing.localPath,
							appPath,
						});
						return;
					}

					startDownload({
						fileName: entry.name,
						bytesTransferred: 0,
						totalBytes: entry.size || 0,
						label: t("sftp.downloadingProgress", { name: entry.name }),
					});

					sftp
						.openWithApp(entry.path, entry.name, appPath, handleTransferEvent)
						.then((localPath) => {
							download.clearDownload();
							upsertRemoteEditSession({
								id: editId,
								sessionId,
								remotePath: entry.path,
								localPath,
								fileName: entry.name,
								dirty: false,
								syncing: false,
								lastKnownMtime: null,
							});
						})
						.catch(failDownload);
					break;
				}
				case "upload": {
					if (!action.entry) return;
					transfers.uploadEntry(action.entry);
					break;
				}
				case "download": {
					if (!action.entry) return;
					transfers.downloadEntry(action.entry);
					break;
				}
				case "rename": {
					if (!action.entry) return;
					openRenameDialog(action.entry, contextMenuSource ?? "remote");
					break;
				}
				case "delete": {
					if (!action.entry) return;
					openDeleteDialog(action.entry, contextMenuSource ?? "remote");
					break;
				}
				case "newFolder": {
					openNewFolderDialog(contextMenuSource ?? "remote");
					break;
				}
				case "refresh": {
					if (contextMenuSource === "local") {
						sftp.refreshLocal();
					} else {
						sftp.refreshRemote();
					}
					break;
				}
				case "saveAsAndOpen": {
					if (!action.entry) return;
					const saveEntry = action.entry;
					const saveFileName = saveEntry.name;

					// Show native save dialog
					const savePath = await save({
						defaultPath: saveFileName,
						title: t("ctx.saveAsAndOpen"),
					});

					if (!savePath) return; // User cancelled

					// Show progress bar during download
					startDownload({
						fileName: saveFileName,
						bytesTransferred: 0,
						totalBytes: saveEntry.size || 0,
						label: t("sftp.savingAs", { name: saveFileName }),
					});

					sftp
						.saveAsAndReveal(
							saveEntry.path,
							savePath,
							saveFileName,
							handleTransferEvent,
						)
						.then(() => {
							download.clearDownload();
						})
						.catch(failDownload);
					break;
				}
				case "copyPath": {
					if (action.entry) {
						void navigator.clipboard.writeText(action.entry.path);
					}
					break;
				}
			}
		},
		[
			sftp,
			contextMenuSource,
			closeContextMenu,
			sessionId,
			t,
			upsertRemoteEditSession,
			transfers,
			download,
			startDownload,
			handleTransferEvent,
			failDownload,
			openRenameDialog,
			openDeleteDialog,
			openNewFolderDialog,
			workspaceKey,
			workspaceKeyProp,
			openEditorDoc,
			setMainView,
		],
	);

	// Local pane files should open with the OS native app, NOT via SFTP.
	const handleLocalFileAction = useCallback(
		async (action: FileAction) => {
			closeContextMenu();

			switch (action.type) {
				case "open": {
					if (!action.entry) return;
					const entry = action.entry;
					// Local files open with the OS handler. The in-app editor only edits
					// remote SFTP files so the renderer never gets arbitrary local
					// read/write IPC.
					if (isOpenableFile(entry)) {
						try {
							await tauriInvoke<void>("open_local_file", { path: entry.path });
						} catch (err) {
							showErrorFrom(err);
						}
					}
					break;
				}
				case "openWith": {
					if (!action.entry) return;
					const entry = action.entry;
					if (!isOpenableFile(entry)) return;

					const appPath = await selectApplicationPath(t("sftp.chooseApp"));
					if (!appPath) return;

					try {
						await tauriInvoke<void>("open_local_file_with", {
							path: entry.path,
							appPath,
						});
					} catch (err) {
						showErrorFrom(err);
					}
					break;
				}
				case "upload": {
					if (!action.entry) return;
					transfers.uploadEntry(action.entry);
					break;
				}
				case "copyPath": {
					if (action.entry) {
						void navigator.clipboard.writeText(action.entry.path);
					}
					break;
				}
				case "refresh": {
					sftp.refreshLocal();
					break;
				}
				default:
					// For any other actions on the local pane, delegate to the general handler
					void handleFileAction(action);
					break;
			}
		},
		[sftp, closeContextMenu, handleFileAction, t, transfers, showErrorFrom],
	);

	return { handleFileAction, handleLocalFileAction };
}
