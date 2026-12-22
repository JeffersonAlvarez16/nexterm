// features/sftp/SftpBrowser.tsx — Dual-pane SFTP file browser
//
// Left pane: local filesystem. Right pane: remote SFTP.
// Per-pane action buttons in each FilePane header. Wires up useSftp hook.

import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ArchiveBrowser } from "../archive/ArchiveBrowser";
import { useArchiveState } from "../archive/archiveModel";
import { FilePane } from "./FilePane";
import { TransferOverlay } from "./TransferOverlay";
import { FileContextMenu } from "./FileContextMenu";
import { ConflictDialog } from "./ConflictDialog";
import { SftpBanners } from "./SftpBanners";
import { SftpDialogs } from "./SftpDialogs";
import { useSftp } from "./useSftp";
import { useExternalDownload } from "./useExternalDownload";
import { useSftpConflicts } from "./useSftpConflicts";
import { useSftpDialogs } from "./useSftpDialogs";
import { useSftpFileActions } from "./useSftpFileActions";
import { useSftpBootstrap, useSftpShortcuts } from "./useSftpPaneNavigation";
import { useSftpSearch } from "./useSftpSearch";
import { useSftpTransfers } from "./useSftpTransfers";
import { SplitHandle } from "../../features/terminal/SplitHandle";
import { Spinner } from "../../components/ui/Spinner";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import type { SessionId, FileEntry } from "../../lib/types";
import type { PaneSource } from "./sftp.types";
import { useProfileStore } from "../../stores/profileStore";
import { useSessionStore } from "../../stores/sessionStore";
import {
	buildWorkspaceKey,
	useWorkspaceStore,
} from "../../stores/workspaceStore";

const DEFAULT_SPLIT_POSITION = 50;
const MIN_SPLIT_POSITION = 20;
const MAX_SPLIT_POSITION = 80;

interface SftpBrowserProps {
	sessionId: SessionId;
	/** Passed from App.tsx so we can switch to the editor view on file open. */
	workspaceKey?: string;
}

export function SftpBrowser({
	sessionId,
	workspaceKey: workspaceKeyProp,
}: SftpBrowserProps) {
	const { t } = useI18n();
	const session = useSessionStore((state) => state.sessions.get(sessionId));
	const profiles = useProfileStore((state) => state.profiles);
	const workspaceKey = session
		? buildWorkspaceKey(session.profileId, session.userId)
		: null;
	const workspaceSnapshot = useWorkspaceStore((state) =>
		workspaceKey ? state.workspaces[workspaceKey] : undefined,
	);
	const setSftpSnapshot = useWorkspaceStore((state) => state.setSftpSnapshot);
	const startupDirectory = session
		? profiles.find((profile) => profile.id === session.profileId)
				?.startupDirectory
		: undefined;
	const sftp = useSftp(sessionId, {
		initialLocalPane: workspaceSnapshot?.sftp.local,
		initialRemotePane: workspaceSnapshot?.sftp.remote,
	});

	// Selection state per pane
	const [localSelected, setLocalSelected] = useState<Set<string>>(new Set());
	const [remoteSelected, setRemoteSelected] = useState<Set<string>>(new Set());

	// Context menu
	const [contextMenu, setContextMenu] = useState<{
		x: number;
		y: number;
		entry: FileEntry | null;
		source: PaneSource;
	} | null>(null);

	// Pane refs — used for keyboard pane-switching and pane-container layout.
	const remotePaneRef = useRef<HTMLDivElement>(null);
	const archiveOpen = useArchiveState(state => !!state.archives[sessionId]);
	const lastArchiveSession = useRef<string | null>(null);
	useLayoutEffect(() => {
		if (archiveOpen) lastArchiveSession.current = sessionId;
		else if (lastArchiveSession.current === sessionId) {
			lastArchiveSession.current = null;
			remotePaneRef.current?.querySelector<HTMLElement>(".sftp-table-body")?.focus({ preventScroll: true });
		}
	}, [archiveOpen, sessionId]);

	// Active pane tracking (PR3 — focus management)
	const [activePane, setActivePane] = useState<PaneSource>("local");
	const localPaneRef = useRef<HTMLDivElement>(null);

	// Resizable split
	const [splitPosition, setSplitPosition] = useState(
		() => workspaceSnapshot?.sftp.splitPosition ?? DEFAULT_SPLIT_POSITION,
	); // percentage
	const containerRef = useRef<HTMLDivElement>(null);
	const [containerWidth, setContainerWidth] = useState(0);

	const download = useExternalDownload();
	const conflicts = useSftpConflicts(sessionId);
	const dialogs = useSftpDialogs(sftp);
	const transfers = useSftpTransfers({
		sftp,
		sessionId,
		conflicts,
		localSelected,
		remoteSelected,
	});
	const search = useSftpSearch({
		sftp,
		workspaceKey,
		initialSearchMode: workspaceSnapshot?.sftp.searchMode,
		initialSearchQuery: workspaceSnapshot?.sftp.searchQuery,
	});

	const closeContextMenu = useCallback(() => {
		setContextMenu(null);
	}, []);

	const { handleFileAction, handleLocalFileAction } = useSftpFileActions({
		sftp,
		sessionId,
		workspaceKey,
		workspaceKeyProp,
		contextMenuSource: contextMenu?.source,
		closeContextMenu,
		transfers,
		download,
		dialogs,
	});

	useEffect(() => {
		setSplitPosition(
			workspaceSnapshot?.sftp.splitPosition ?? DEFAULT_SPLIT_POSITION,
		);
	}, [workspaceKey]);

	// Track container width for SplitHandle pointer-capture resize
	useEffect(() => {
		const el = containerRef.current;
		if (!el) return;
		const ro = new ResizeObserver((entries) => {
			const w = entries[0]?.contentRect.width ?? 0;
			setContainerWidth(w);
		});
		ro.observe(el);
		setContainerWidth(el.getBoundingClientRect().width);
		return () => ro.disconnect();
	}, []);

	useSftpBootstrap(sftp, startupDirectory);

	useEffect(() => {
		if (!workspaceKey) return;
		setSftpSnapshot(workspaceKey, {
			local: {
				path: sftp.localPane.path,
				history: sftp.localPane.history,
				historyIndex: sftp.localPane.historyIndex,
			},
			remote: {
				path: sftp.remotePane.path,
				history: sftp.remotePane.history,
				historyIndex: sftp.remotePane.historyIndex,
			},
			splitPosition,
			searchMode: search.searchMode,
			searchQuery: search.searchQuery,
		});
	}, [
		search.searchMode,
		search.searchQuery,
		sftp.localPane.history,
		sftp.localPane.historyIndex,
		sftp.localPane.path,
		sftp.remotePane.history,
		sftp.remotePane.historyIndex,
		sftp.remotePane.path,
		setSftpSnapshot,
		splitPosition,
		workspaceKey,
	]);

	useSftpShortcuts({
		enabled: !archiveOpen,
		sftp,
		activePane,
		setActivePane,
		localPaneRef,
		remotePaneRef,
	});

	// ─── Split Resize ─────────────────────────────────────

	const handleSplitDragEnd = useCallback((deltaFraction: number) => {
		setSplitPosition((prev) => {
			const next = prev + deltaFraction * 100;
			return Math.max(MIN_SPLIT_POSITION, Math.min(MAX_SPLIT_POSITION, next));
		});
	}, []);

	// ─── Context Menu ─────────────────────────────────────

	const handleLocalContextMenu = useCallback(
		(e: React.MouseEvent, entry: FileEntry | null) => {
			setContextMenu({ x: e.clientX, y: e.clientY, entry, source: "local" });
		},
		[],
	);

	const handleRemoteContextMenu = useCallback(
		(e: React.MouseEvent, entry: FileEntry | null) => {
			setContextMenu({ x: e.clientX, y: e.clientY, entry, source: "remote" });
		},
		[],
	);

	// ─── Render ───────────────────────────────────────────

	// Show init state
	if (!sftp.sftpInitialized && !archiveOpen) {
		return (
			<div className="sftp-init">
				{sftp.initError ? (
					<div className="sftp-init-error">
						<p>{t("sftp.initFailed")}</p>
						<p className="error-message">{sftp.initError}</p>
						<Button variant="secondary" onClick={() => void sftp.initSftp()}>
							Retry
						</Button>
					</div>
				) : (
					<div className="sftp-init-loading">
						<Spinner size={24} />
						<span>{t("sftp.initializing")}</span>
					</div>
				)}
			</div>
		);
	}

	return (
		<>
		<div className="sftp-browser" style={archiveOpen ? { display: "none" } : undefined} inert={archiveOpen} onClick={closeContextMenu}>
			<SftpBanners
				externalDownload={download.externalDownload}
				tooLargeMessage={download.tooLargeMessage}
				onDismissError={download.dismissError}
			/>

			{/* Dual pane container */}
			<div className="sftp-panes" ref={containerRef}>
				<div
					className="sftp-pane-container"
					style={{ width: `${splitPosition}%` }}
					ref={localPaneRef}
				>
					<FilePane
						source="local"
						path={sftp.localPane.path}
						entries={sftp.localPane.entries}
						loading={sftp.localPane.loading}
						error={sftp.localPane.error}
						onNavigate={sftp.navigateLocal}
						onNavigateUp={sftp.navigateLocalUp}
						onRefresh={sftp.refreshLocal}
						onContextMenu={handleLocalContextMenu}
						selectedEntries={localSelected}
						onSelectionChange={setLocalSelected}
						onFileAction={handleLocalFileAction}
						onDragStart={transfers.handleLocalDragStart}
						onDrop={transfers.handleLocalDrop}
						canGoBack={sftp.localPane.historyIndex > 0}
						canGoForward={
							sftp.localPane.historyIndex < sftp.localPane.history.length - 1
						}
						onGoBack={sftp.goLocalBack}
						onGoForward={sftp.goLocalForward}
						onGoHome={sftp.goLocalHome}
						isFocused={activePane === "local"}
						onPaneFocus={() => setActivePane("local")}
						onTransfer={sftp.canUploadRemote ? transfers.uploadSelected : undefined}
						transferDisabledReason={!sftp.canUploadRemote && sftp.remotePane.loading ? t("general.loading") : undefined}
						selectedCount={localSelected.size}
					/>
				</div>

				{/* Resize handle — pointer-capture via SplitHandle (same as terminal panes) */}
				<SplitHandle
					direction="horizontal"
					containerSize={containerWidth}
					onDragEnd={handleSplitDragEnd}
				/>

				<div
					className="sftp-pane-container"
					style={{ width: `${100 - splitPosition}%`, position: "relative" }}
					ref={remotePaneRef}
				>
					<FilePane
						source="remote"
						path={sftp.remotePane.path}
						entries={sftp.remotePane.entries}
						loading={sftp.remotePane.loading}
						listingPreview={sftp.remotePreview}
						error={sftp.remotePane.error}
						onNavigate={sftp.navigateRemote}
						onNavigateUp={sftp.navigateRemoteUp}
						onRefresh={sftp.refreshRemote}
						onContextMenu={handleRemoteContextMenu}
						selectedEntries={remoteSelected}
						onSelectionChange={setRemoteSelected}
						onFileAction={handleFileAction}
						onDragStart={transfers.handleRemoteDragStart}
						onDrop={transfers.handleRemoteDrop}
						canGoBack={sftp.remotePane.historyIndex > 0}
						canGoForward={
							sftp.remotePane.historyIndex < sftp.remotePane.history.length - 1
						}
						onGoBack={sftp.goRemoteBack}
						onGoForward={sftp.goRemoteForward}
						onGoHome={sftp.goRemoteHome}
						searchMode={search.searchMode}
						searchQuery={search.searchQuery}
						searchResults={search.searchResults}
						searchLoading={search.searchLoading}
						onSearchQueryChange={search.handleSearchQueryChange}
						onSearchModeChange={search.handleSearchModeChange}
						onSearchSubmit={search.handleSearchSubmit}
						onSearchClear={search.handleSearchClear}
						isFocused={activePane === "remote"}
						onPaneFocus={() => setActivePane("remote")}
						onTransfer={transfers.downloadSelected}
						selectedCount={remoteSelected.size}
						onNewFolder={() => dialogs.openNewFolderDialog("remote")}
					/>
				</div>
			</div>

			{/* Transfer Overlay */}
			<TransferOverlay sessionId={sessionId} />

			{/* Context Menu */}
			{contextMenu && (
				<FileContextMenu
					x={contextMenu.x}
					y={contextMenu.y}
					entry={contextMenu.entry}
					source={contextMenu.source}
					uploadDisabled={!sftp.canUploadRemote}
					uploadDisabledReason={!sftp.canUploadRemote && sftp.remotePane.loading ? t("general.loading") : undefined}
					onAction={
						contextMenu.source === "local" ? handleLocalFileAction : handleFileAction
					}
					onClose={closeContextMenu}
				/>
			)}

			<SftpDialogs dialogs={dialogs} />

			{/* Conflict Resolution Dialog */}
			<ConflictDialog
				open={conflicts.conflictDialog !== null}
				conflict={conflicts.conflictDialog}
				onResolve={conflicts.resolveDialog}
				onClose={conflicts.closeDialog}
			/>
		</div>
		{archiveOpen && <ArchiveBrowser sessionId={sessionId} />}
		</>
	);
}
