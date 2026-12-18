// components/layout/sidebar/useProfileTransfer.ts — Profile export/import flow
//
// Owns the export dialog, the encrypted-import password dialog, and the shared
// feedback banner they both write to.

import { useCallback, useEffect, useState } from "react";
import { save, open } from "@tauri-apps/plugin-dialog";
import type { Translate } from "./sidebarLogic";
import type { ExportResult } from "../../../stores/profileStore";

interface ProfileTransferDeps {
	profileCount: number;
	exportProfiles: (
		path: string,
		includePasswords: boolean,
		password?: string,
	) => Promise<ExportResult>;
	importProfiles: (
		path: string,
		password?: string,
	) => Promise<{ imported: number; skipped: number }>;
	t: Translate;
}

export function useProfileTransfer({
	profileCount,
	exportProfiles,
	importProfiles,
	t,
}: ProfileTransferDeps) {
	// Export/import feedback banner
	const [banner, setBanner] = useState<{
		type: "success" | "error";
		message: string;
	} | null>(null);

	// Export dialog state
	const [exportDialog, setExportDialog] = useState(false);
	const [exportIncludePasswords, setExportIncludePasswords] = useState(false);
	const [exportPassword, setExportPassword] = useState("");
	const [exportPasswordConfirm, setExportPasswordConfirm] = useState("");
	const [exportError, setExportError] = useState<string | null>(null);
	const [exportLoading, setExportLoading] = useState(false);
	const [exportPermissionWarningCount, setExportPermissionWarningCount] =
		useState<number | null>(null);

	// Import password dialog state
	const [importPasswordDialog, setImportPasswordDialog] = useState<
		string | null
	>(null); // holds file path
	const [importPassword, setImportPassword] = useState("");
	const [importError, setImportError] = useState<string | null>(null);
	const [importLoading, setImportLoading] = useState(false);

	const closeExportDialog = useCallback(() => {
		setExportDialog(false);
		setExportIncludePasswords(false);
		setExportPassword("");
		setExportPasswordConfirm("");
		setExportError(null);
		setExportPermissionWarningCount(null);
	}, []);

	const closeImportPasswordDialog = useCallback(() => {
		setImportPasswordDialog(null);
		setImportPassword("");
		setImportError(null);
	}, []);

	// Auto-clear banner after 4 seconds
	useEffect(() => {
		if (banner) {
			const timer = setTimeout(() => setBanner(null), 4000);
			return () => clearTimeout(timer);
		}
	}, [banner]);

	const handleExportClick = useCallback(() => {
		if (profileCount === 0) {
			setBanner({ type: "error", message: t("sidebar.noProfilesToExport") });
			return;
		}
		setExportIncludePasswords(false);
		setExportPassword("");
		setExportPasswordConfirm("");
		setExportError(null);
		setExportPermissionWarningCount(null);
		setExportLoading(false);
		setExportDialog(true);
	}, [profileCount, t]);

	const handleExportConfirm = useCallback(async () => {
		if (exportIncludePasswords) {
			if (!exportPassword) {
				setExportError(t("sidebar.exportDialog.passwordRequired"));
				return;
			}
			if (exportPassword !== exportPasswordConfirm) {
				setExportError(t("sidebar.exportDialog.passwordMismatch"));
				return;
			}
		}
		setExportError(null);
		setExportLoading(true);
		try {
			const ext = exportIncludePasswords ? "nexterm" : "json";
			const defaultName = exportIncludePasswords
				? "nexterm-profiles.nexterm"
				: "nexterm-profiles.json";
			const filterName = exportIncludePasswords ? "NexTerm Encrypted" : "JSON";

			const path = await save({
				defaultPath: defaultName,
				filters: [{ name: filterName, extensions: [ext] }],
			});
			if (!path) {
				setExportLoading(false);
				return;
			}
			const { count, permissionsWarning } = await exportProfiles(
				path,
				exportIncludePasswords,
				exportIncludePasswords ? exportPassword : undefined,
			);
			if (permissionsWarning) {
				setExportPassword("");
				setExportPasswordConfirm("");
				setExportPermissionWarningCount(count);
				return;
			}
			closeExportDialog();
			setBanner({
				type: "success",
				message: t("sidebar.exportSuccess", { count }),
			});
		} catch (err) {
			setExportError(String(err));
		} finally {
			setExportLoading(false);
		}
	}, [
		exportIncludePasswords,
		exportPassword,
		exportPasswordConfirm,
		exportProfiles,
		closeExportDialog,
		t,
	]);

	const handleImportClick = useCallback(async () => {
		try {
			const path = await open({
				filters: [{ name: "NexTerm", extensions: ["json", "nexterm"] }],
				multiple: false,
			});
			if (!path) return;
			const filePath = path as string;

			if (filePath.endsWith(".nexterm")) {
				setImportPassword("");
				setImportError(null);
				setImportLoading(false);
				setImportPasswordDialog(filePath);
				return;
			}

			const result = await importProfiles(filePath);
			setBanner({
				type: "success",
				message: t("sidebar.importSuccess", {
					imported: result.imported,
					skipped: result.skipped,
				}),
			});
		} catch {
			setBanner({ type: "error", message: t("sidebar.importError") });
		}
	}, [importProfiles, t]);

	const handleImportWithPassword = useCallback(async () => {
		if (!importPasswordDialog || !importPassword) return;
		setImportError(null);
		setImportLoading(true);
		try {
			const result = await importProfiles(importPasswordDialog, importPassword);
			closeImportPasswordDialog();
			setBanner({
				type: "success",
				message: t("sidebar.importSuccess", {
					imported: result.imported,
					skipped: result.skipped,
				}),
			});
		} catch (err) {
			const msg = String(err);
			if (msg.includes("Wrong export password") || msg.includes("corrupted")) {
				setImportError(t("sidebar.importPassword.wrongPassword"));
			} else {
				setImportError(msg);
			}
		} finally {
			setImportLoading(false);
		}
	}, [
		importPasswordDialog,
		importPassword,
		importProfiles,
		closeImportPasswordDialog,
		t,
	]);

	return {
		banner,
		setBanner,
		exportDialog,
		exportIncludePasswords,
		setExportIncludePasswords,
		exportPassword,
		setExportPassword,
		exportPasswordConfirm,
		setExportPasswordConfirm,
		exportError,
		setExportError,
		exportLoading,
		exportPermissionWarningCount,
		closeExportDialog,
		handleExportClick,
		handleExportConfirm,
		importPasswordDialog,
		importPassword,
		setImportPassword,
		importError,
		importLoading,
		closeImportPasswordDialog,
		handleImportClick,
		handleImportWithPassword,
	};
}
