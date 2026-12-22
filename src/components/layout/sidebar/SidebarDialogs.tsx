// components/layout/sidebar/SidebarDialogs.tsx — Modal surfaces for the sidebar
//
// Delete confirmation plus the two profile-transfer dialogs (export options and
// the password prompt for encrypted .nexterm imports).

import { Dialog } from "../../ui/Dialog";
import { ExportIcon, LockIcon } from "./icons";
import type { Translate } from "./sidebarLogic";

export interface DeleteConfirmState {
	profileId: string;
	profileName: string;
	hasActiveSession: boolean;
}

export function DeleteConfirmDialog({
	deleteConfirm,
	deleteLoading,
	onCancel,
	onConfirm,
	t,
}: {
	deleteConfirm: DeleteConfirmState | null;
	deleteLoading: boolean;
	onCancel: () => void;
	onConfirm: () => void;
	t: Translate;
}) {
	return (
		<Dialog
			open={deleteConfirm !== null}
			onClose={onCancel}
			title=""
			width="400px"
		>
			{deleteConfirm && (
				<>
					<div className="delete-confirm-header">
						<div className="delete-confirm-icon">{"⚠"}</div>
						<div className="delete-confirm-text">
							<h3 className="delete-confirm-title">
								{t("sidebar.deleteConfirmTitle")}
							</h3>
							<p className="delete-confirm-message">
								{deleteConfirm.hasActiveSession
									? t("sidebar.deleteConfirmActiveSession", {
											name: deleteConfirm.profileName,
										})
									: t("sidebar.deleteConfirmMessage", {
											name: deleteConfirm.profileName,
										})}
							</p>
						</div>
					</div>
					<div className="delete-confirm-actions">
						<button
							className="btn btn-ghost btn-md"
							onClick={onCancel}
							disabled={deleteLoading}
						>
							{t("general.cancel")}
						</button>
						<button
							className="btn btn-danger btn-md"
							onClick={onConfirm}
							disabled={deleteLoading}
						>
							{deleteLoading
								? t("sidebar.deleteConfirmDeleting")
								: deleteConfirm.hasActiveSession
									? t("sidebar.deleteConfirmDisconnectDelete")
									: t("sidebar.deleteConfirmDelete")}
						</button>
					</div>
				</>
			)}
		</Dialog>
	);
}

export function ExportDialog({
	open,
	includePasswords,
	setIncludePasswords,
	password,
	setPassword,
	passwordConfirm,
	setPasswordConfirm,
	error,
	setError,
	permissionWarningCount,
	loading,
	onClose,
	onConfirm,
	t,
}: {
	open: boolean;
	includePasswords: boolean;
	setIncludePasswords: (v: boolean) => void;
	password: string;
	setPassword: (v: string) => void;
	passwordConfirm: string;
	setPasswordConfirm: (v: string) => void;
	error: string | null;
	setError: (v: string | null) => void;
	permissionWarningCount: number | null;
	loading: boolean;
	onClose: () => void;
	onConfirm: () => void;
	t: Translate;
}) {
	return (
		<Dialog open={open} onClose={onClose} title="" width="420px">
			<div className="cd-header">
				<div className="cd-header-icon">
					<ExportIcon size={20} strokeWidth={1.5} />
				</div>
				<div className="cd-header-text">
					<h3 className="cd-title">{t("sidebar.exportDialog.title")}</h3>
					<p className="cd-subtitle">{t("sidebar.exportDialog.subtitle")}</p>
				</div>
			</div>
			{permissionWarningCount !== null ? (
				<>
					<div className="cd-section-content" role="status">
						<p>{t("sidebar.exportSuccess", { count: permissionWarningCount })}</p>
						<p>{t("sidebar.exportDialog.permissionsWarning")}</p>
					</div>
					<div className="cd-actions">
						<button type="button" className="btn btn-primary btn-md" onClick={onClose}>
							{t("general.close")}
						</button>
					</div>
				</>
			) : (
				<>
					<div className="cd-section-content">
						<label className="export-checkbox-label">
							<input
								type="checkbox"
								checked={includePasswords}
								onChange={(e) => {
									setIncludePasswords(e.target.checked);
									if (!e.target.checked) {
										setPassword("");
										setPasswordConfirm("");
										setError(null);
									}
								}}
							/>
							<span>{t("sidebar.exportDialog.includePasswords")}</span>
						</label>
						{includePasswords && (
							<>
								<p className="export-password-hint">
									{t("sidebar.exportDialog.exportPasswordHint")}
								</p>
								<div className="input-group">
									<label className="input-label">
										{t("sidebar.exportDialog.exportPassword")}
									</label>
									<input
										className="input"
										type="password"
										value={password}
										onChange={(e) => setPassword(e.target.value)}
										autoComplete="off"
										autoCorrect="off"
										autoCapitalize="off"
										spellCheck={false}
										data-form-type="other"
										data-lpignore="true"
										autoFocus
									/>
								</div>
								<div className="input-group">
									<label className="input-label">
										{t("sidebar.exportDialog.confirmPassword")}
									</label>
									<input
										className="input"
										type="password"
										value={passwordConfirm}
										onChange={(e) => setPasswordConfirm(e.target.value)}
										onKeyDown={(e) => {
											if (e.key === "Enter") onConfirm();
										}}
										autoComplete="off"
										autoCorrect="off"
										autoCapitalize="off"
										spellCheck={false}
										data-form-type="other"
										data-lpignore="true"
									/>
								</div>
							</>
						)}
						{error && <div className="cd-error-message" role="alert">{error}</div>}
					</div>
					<div className="cd-actions">
						<button
							className="btn btn-ghost btn-md"
							onClick={onClose}
							disabled={loading}
						>
							{t("general.cancel")}
						</button>
						<button
							className="btn btn-primary btn-md"
							onClick={onConfirm}
							disabled={loading}
						>
							{loading ? t("general.loading") : t("sidebar.export")}
						</button>
					</div>
				</>
			)}
		</Dialog>
	);
}

export function ImportPasswordDialog({
	open,
	password,
	setPassword,
	error,
	loading,
	onClose,
	onConfirm,
	t,
}: {
	open: boolean;
	password: string;
	setPassword: (v: string) => void;
	error: string | null;
	loading: boolean;
	onClose: () => void;
	onConfirm: () => void;
	t: Translate;
}) {
	return (
		<Dialog open={open} onClose={onClose} title="" width="420px">
			<div className="cd-header">
				<div className="cd-header-icon">
					<LockIcon />
				</div>
				<div className="cd-header-text">
					<h3 className="cd-title">{t("sidebar.importPassword.title")}</h3>
					<p className="cd-subtitle">{t("sidebar.importPassword.message")}</p>
				</div>
			</div>
			<div className="cd-section-content">
				<div className="input-group">
					<label className="input-label">
						{t("sidebar.exportDialog.exportPassword")}
					</label>
					<input
						className="input"
						type="password"
						value={password}
						onChange={(e) => setPassword(e.target.value)}
						onKeyDown={(e) => {
							if (e.key === "Enter") onConfirm();
						}}
						autoComplete="off"
						autoCorrect="off"
						autoCapitalize="off"
						spellCheck={false}
						data-form-type="other"
						data-lpignore="true"
						autoFocus
					/>
				</div>
				{error && <div className="cd-error-message" role="alert">{error}</div>}
			</div>
			<div className="cd-actions">
				<button
					className="btn btn-ghost btn-md"
					onClick={onClose}
					disabled={loading}
				>
					{t("general.cancel")}
				</button>
				<button
					className="btn btn-primary btn-md"
					onClick={onConfirm}
					disabled={loading || !password}
				>
					{loading ? t("general.loading") : t("sidebar.import")}
				</button>
			</div>
		</Dialog>
	);
}
