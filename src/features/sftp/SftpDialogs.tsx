// features/sftp/SftpDialogs.tsx — New folder / rename / delete modals
//
// Presentational only: all state and confirm handlers come from useSftpDialogs.

import { Dialog } from "../../components/ui/Dialog";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import type { SftpDialogsApi } from "./useSftpDialogs";

export function SftpDialogs({ dialogs }: { dialogs: SftpDialogsApi }) {
	const { t } = useI18n();
	const {
		newFolderDialog,
		newFolderName,
		setNewFolderName,
		renameDialog,
		renameName,
		setRenameName,
		deleteDialog,
		closeNewFolderDialog,
		closeRenameDialog,
		closeDeleteDialog,
		confirmNewFolder,
		confirmRename,
		confirmDelete,
	} = dialogs;

	return (
		<>
			{/* New Folder Dialog */}
			<Dialog
				open={newFolderDialog !== null}
				onClose={closeNewFolderDialog}
				title=""
				width="420px"
			>
				<div className="cd-header">
					<div className="cd-header-icon">
						<svg
							width="20"
							height="20"
							viewBox="0 0 24 24"
							fill="none"
							stroke="currentColor"
							strokeWidth="1.5"
							strokeLinecap="round"
							strokeLinejoin="round"
						>
							<path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z" />
							<line x1="12" y1="11" x2="12" y2="17" />
							<line x1="9" y1="14" x2="15" y2="14" />
						</svg>
					</div>
					<div className="cd-header-text">
						<h3 className="cd-title">{t("sftp.newFolderTitle2")}</h3>
						<p className="cd-subtitle">{t("sftp.newFolderSubtitle")}</p>
					</div>
				</div>
				<div className="cd-section-content">
					<div className="input-group">
						<label className="input-label">{t("sftp.folderName")}</label>
						<input
							className="input"
							value={newFolderName}
							onChange={(e) => setNewFolderName(e.target.value)}
							onKeyDown={(e) => {
								if (e.key === "Enter") void confirmNewFolder();
							}}
							autoFocus
							autoComplete="off"
							autoCorrect="off"
							autoCapitalize="off"
							spellCheck={false}
							data-form-type="other"
							data-lpignore="true"
						/>
					</div>
				</div>
				<div className="cd-actions">
					<Button variant="ghost" onClick={closeNewFolderDialog}>
						{t("general.cancel")}
					</Button>
					<Button
						onClick={() => void confirmNewFolder()}
						disabled={!newFolderName.trim()}
					>
						{t("sftp.create")}
					</Button>
				</div>
			</Dialog>

			{/* Rename Dialog */}
			<Dialog
				open={renameDialog !== null}
				onClose={closeRenameDialog}
				title=""
				width="420px"
			>
				{renameDialog && (
					<>
						<div className="cd-header">
							<div className="cd-header-icon">
								<svg
									width="20"
									height="20"
									viewBox="0 0 24 24"
									fill="none"
									stroke="currentColor"
									strokeWidth="1.5"
									strokeLinecap="round"
									strokeLinejoin="round"
								>
									<path d="M17 3a2.828 2.828 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5L17 3z" />
								</svg>
							</div>
							<div className="cd-header-text">
								<h3 className="cd-title">{t("sftp.renameTitle")}</h3>
								<p className="cd-subtitle">{t("sftp.renameSubtitle")}</p>
							</div>
						</div>
						<div className="cd-section-content">
							<div className="input-group">
								<label className="input-label">{t("sftp.newName")}</label>
								<input
									className="input"
									value={renameName}
									onChange={(e) => setRenameName(e.target.value)}
									onKeyDown={(e) => {
										if (e.key === "Enter") void confirmRename();
									}}
									autoFocus
									autoComplete="off"
									autoCorrect="off"
									autoCapitalize="off"
									spellCheck={false}
									data-form-type="other"
									data-lpignore="true"
								/>
							</div>
						</div>
						<div className="cd-actions">
							<Button variant="ghost" onClick={closeRenameDialog}>
								{t("general.cancel")}
							</Button>
							<Button
								onClick={() => void confirmRename()}
								disabled={!renameName.trim()}
							>
								{t("sftp.rename")}
							</Button>
						</div>
					</>
				)}
			</Dialog>

			{/* Delete Confirmation */}
			<Dialog
				open={deleteDialog !== null}
				onClose={closeDeleteDialog}
				title=""
				width="420px"
			>
				{deleteDialog && (
					<>
						<div className="cd-header">
							<div className="cd-header-icon cd-header-icon-danger">
								<svg
									width="20"
									height="20"
									viewBox="0 0 24 24"
									fill="none"
									stroke="currentColor"
									strokeWidth="1.5"
									strokeLinecap="round"
									strokeLinejoin="round"
								>
									<polyline points="3 6 5 6 21 6" />
									<path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2" />
									<line x1="10" y1="11" x2="10" y2="17" />
									<line x1="14" y1="11" x2="14" y2="17" />
								</svg>
							</div>
							<div className="cd-header-text">
								<h3 className="cd-title">{t("sftp.deleteTitle")}</h3>
								<p className="cd-subtitle">
									{deleteDialog.entry.fileType === "directory"
										? t("sftp.deleteDir", { name: deleteDialog.entry.name })
										: t("sftp.deleteFile", { name: deleteDialog.entry.name })}
								</p>
							</div>
						</div>
						{deleteDialog.entry.fileType === "directory" && (
							<div className="cd-warning-banner">
								{t("sftp.deleteRecursiveWarning")}
							</div>
						)}
						<div className="cd-actions">
							<Button variant="ghost" onClick={closeDeleteDialog}>
								{t("general.cancel")}
							</Button>
							<Button variant="danger" onClick={() => void confirmDelete()}>
								{t("sftp.deleteTitle")}
							</Button>
						</div>
					</>
				)}
			</Dialog>
		</>
	);
}
