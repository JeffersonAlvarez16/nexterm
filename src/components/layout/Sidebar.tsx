// components/layout/Sidebar.tsx — Left sidebar with profiles and active sessions
//
// Orchestrator only: owns sidebar-wide state (search, expansion, keyboard focus,
// delete confirmation) and delegates rendering to ./sidebar/*.

import { useEffect, useId, useMemo, useState, useCallback, useRef, type ReactNode } from "react";
import type { DragEndEvent } from "@dnd-kit/core";
import { useProfileStore } from "../../stores/profileStore";
import { useSessionStore, type SessionEntry } from "../../stores/sessionStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { useI18n } from "../../lib/i18n";
import { FOCUS_SEARCH_EVENT } from "../../lib/useGlobalShortcuts";
import { groupProfiles } from "./sidebarGrouping";
import { PadlockIcon, PlusIcon } from "./sidebar/icons";
import { ProfileList } from "./sidebar/ProfileList";
import { ProfileCard, SortableProfileCard } from "./sidebar/SortableProfileCard";
import type { ConnectionProfile } from "../../lib/types";
import { LiveSessionList } from "./sidebar/LiveSessionList";
import { SessionRenameDialog } from "../../features/terminal/SessionRenameDialog";
import { SidebarActions } from "./sidebar/SidebarActions";
import { SidebarRail } from "./sidebar/SidebarRail";
import {
	DeleteConfirmDialog,
	ExportDialog,
	ImportPasswordDialog,
	type DeleteConfirmState,
} from "./sidebar/SidebarDialogs";
import {
	computeReorderedGroupKeys,
	computeReorderedIds,
	filterLiveSessions,
	filterProfiles,
	fromGroupDndId,
	isLiveSessionState,
	mergeGroupOrder,
	orderGroups,
} from "./sidebar/sidebarLogic";
import { useProfileTransfer } from "./sidebar/useProfileTransfer";
import { ConnectionErrorMessage, connectionErrorLabel } from "../../features/connection/ConnectionErrorMessage";

// ─── Props ────────────────────────────────────────────────
interface SidebarProps {
	onConnect: (profileId: string, userId?: string) => void;
	onDisconnect: (sessionId: string) => void;
	onNewProfile: () => void;
	onEditProfile: (profileId: string) => void;
	connectingProfileId: string | null;
	connectError: string | null;
	onClearError: () => void;
	collapsed: boolean;
	onToggleCollapsed: () => void;
	agentsAction?: ReactNode;
	settingsAction?: ReactNode;
}

// ─── Component ────────────────────────────────────────────

export function Sidebar({
	onConnect,
	onDisconnect,
	onNewProfile,
	onEditProfile,
	connectingProfileId,
	connectError,
	onClearError,
	collapsed,
	onToggleCollapsed,
	agentsAction,
	settingsAction,
}: SidebarProps) {
	const { t } = useI18n();
	const directoryHeadingId = useId();
	const favoritesHeadingId = useId();
	const {
		profiles,
		loading,
		loadProfiles,
		deleteProfile,
		reorderProfiles,
		reorderError,
		exportProfiles,
		importProfiles,
	} = useProfileStore();
	const { sessions, activeSessionId, setActiveSession, renameSession } = useSessionStore();
	const [renameId, setRenameId] = useState<string | null>(null);

	// Top-level passwords section toggle. Opening it takes over the main area as a
	// full-screen view; navigating to a session closes it.
	const passwordsViewOpen = useWorkspaceStore((s) => s.passwordsViewOpen);
	const setPasswordsViewOpen = useWorkspaceStore((s) => s.setPasswordsViewOpen);

	const favoriteProfileIds = useWorkspaceStore((s) => s.favoriteProfileIds);
	const toggleFavoriteProfile = useWorkspaceStore((s) => s.toggleFavoriteProfile);
	const sidebarGroupOrder = useWorkspaceStore((s) => s.sidebarGroupOrder);
	const setSidebarGroupOrder = useWorkspaceStore((s) => s.setSidebarGroupOrder);

	const handleSelectSession = useCallback(
		(sessionId: string) => {
			setPasswordsViewOpen(false);
			setActiveSession(sessionId);
		},
		[setActiveSession, setPasswordsViewOpen],
	);

	const [searchQuery, setSearchQuery] = useState("");
	const searchInputRef = useRef<HTMLInputElement>(null);
	const [collapsedGroups, setCollapsedGroups] = useState<Set<string>>(new Set());
	const [collapsedSearchGroups, setCollapsedSearchGroups] = useState<Set<string>>(new Set());
	const searching = Boolean(searchQuery.trim());
	const hiddenGroups = searching ? collapsedSearchGroups : collapsedGroups;

	function handleToggleGroup(key: string) {
		const setGroups = searching ? setCollapsedSearchGroups : setCollapsedGroups;
		setGroups((previous) => {
			const next = new Set(previous);
			if (next.has(key)) next.delete(key);
			else next.add(key);
			return next;
		});
	}

	function handleSearchChange(query: string) {
		setSearchQuery(query);
		// Expose matches without changing which folders were open before search.
		setCollapsedSearchGroups(new Set());
	}

	useEffect(() => {
		function focusSearch() {
			searchInputRef.current?.focus();
			searchInputRef.current?.select();
		}
		window.addEventListener(FOCUS_SEARCH_EVENT, focusSearch);
		return () => window.removeEventListener(FOCUS_SEARCH_EVENT, focusSearch);
	}, []);
	const [expandedProfiles, setExpandedProfiles] = useState<Set<string>>(
		new Set(),
	);
	const [expandedFavorites, setExpandedFavorites] = useState<Set<string>>(new Set());

	// Keep keyboard selection tied to the profile across filtering or reordering.
	const [focusedProfileId, setFocusedProfileId] = useState<string | null>(null);

	// Delete confirmation dialog state
	const [deleteConfirm, setDeleteConfirm] = useState<DeleteConfirmState | null>(
		null,
	);
	const [deleteLoading, setDeleteLoading] = useState(false);

	const transfer = useProfileTransfer({
		profileCount: profiles.length,
		exportProfiles,
		importProfiles,
		t,
	});
	const { banner, setBanner, handleExportClick, handleImportClick } = transfer;

	useEffect(() => {
		void loadProfiles();
	}, [loadProfiles]);

	const knownConnectError = Boolean(connectError && connectionErrorLabel(connectError));
	// Keep actionable diagnostics available; generic errors retain their old timeout.
	useEffect(() => {
		if (connectError && !knownConnectError) {
			const timer = setTimeout(onClearError, 5000);
			return () => clearTimeout(timer);
		}
	}, [connectError, knownConnectError, onClearError]);

	// Build a map: profileId -> sessions for that profile
	const profileSessionMap = useMemo(() => {
		const map = new Map<string, SessionEntry[]>();
		for (const s of sessions.values()) {
			const existing = map.get(s.profileId) ?? [];
			existing.push(s);
			map.set(s.profileId, existing);
		}
		return map;
	}, [sessions]);

	const filteredProfiles = useMemo(
		() => filterProfiles(profiles, searchQuery, profileSessionMap),
		[profiles, searchQuery, profileSessionMap],
	);

	const favoriteProfiles = filteredProfiles.filter(({ id }) => favoriteProfileIds.includes(id));

	const profileGroups = useMemo(
		() => orderGroups(groupProfiles(filteredProfiles), sidebarGroupOrder),
		[filteredProfiles, sidebarGroupOrder],
	);
	const visibleProfiles = useMemo(
		() => profileGroups.flatMap((group) => hiddenGroups.has(group.key) ? [] : group.profiles),
		[profileGroups, hiddenGroups],
	);
	const liveRows = useMemo(
		() => filterLiveSessions(sessions.values(), profiles, searchQuery),
		[profiles, searchQuery, sessions],
	);

	// DnD handler
	const handleDragEnd = useCallback(
		(event: DragEndEvent) => {
			const { active, over } = event;
			if (!over || active.id === over.id) return;

			const activeGroupKey = fromGroupDndId(active.id as string);
			const overGroupKey = fromGroupDndId(over.id as string);
			if (activeGroupKey !== null && overGroupKey !== null) {
				const visibleKeys = profileGroups.map((g) => g.key);
				const reorderedKeys = computeReorderedGroupKeys(
					visibleKeys,
					activeGroupKey,
					overGroupKey,
				);
				if (reorderedKeys) {
					setSidebarGroupOrder(mergeGroupOrder(sidebarGroupOrder, reorderedKeys));
				}
				return;
			}
			if (activeGroupKey !== null || overGroupKey !== null) return;

			const reordered = computeReorderedIds(
				profiles,
				filteredProfiles,
				active.id as string,
				over.id as string,
				searching,
			);
			if (reordered) void reorderProfiles(reordered);
		},
		[
			filteredProfiles,
			profiles,
			profileGroups,
			searching,
			reorderProfiles,
			sidebarGroupOrder,
			setSidebarGroupOrder,
		],
	);

	function handleDeleteClick(profileId: string, profileName: string) {
		const ps = profileSessionMap.get(profileId);
		const hasActive = ps?.some((s) => isLiveSessionState(s.state)) ?? false;
		setDeleteConfirm({ profileId, profileName, hasActiveSession: hasActive });
	}

	async function handleDeleteConfirm() {
		if (!deleteConfirm) return;
		setDeleteLoading(true);
		try {
			if (deleteConfirm.hasActiveSession) {
				const ps = profileSessionMap.get(deleteConfirm.profileId);
				const activeSess = ps?.filter((s) => isLiveSessionState(s.state)) ?? [];
				for (const s of activeSess) onDisconnect(s.id);
				await new Promise((r) => setTimeout(r, 300));
			}
			await deleteProfile(deleteConfirm.profileId);
			setDeleteConfirm(null);
		} catch (firstFailure) {
			try {
				if (!(firstFailure instanceof Error ? firstFailure.message : String(firstFailure))
					.startsWith("Profile error: Cannot delete profile: it has an active session")) {
					throw firstFailure;
				}
				const ps = profileSessionMap.get(deleteConfirm.profileId);
				const activeSess = ps?.filter((s) => isLiveSessionState(s.state)) ?? [];
				for (const s of activeSess) onDisconnect(s.id);
				await new Promise((r) => setTimeout(r, 500));
				await deleteProfile(deleteConfirm.profileId);
				setDeleteConfirm(null);
			} catch (failure) {
				setDeleteConfirm(null);
				setBanner({ type: "error", message: `${t("sidebar.deleteFailed")} ${String(failure)}` });
				// A deletion can persist before vault cleanup reports an error.
				await loadProfiles();
				const reloadError = useProfileStore.getState().error;
				if (reloadError) setBanner({ type: "error", message: `${t("sidebar.deleteFailed")} ${String(failure)} ${t("sidebar.reloadFailed")}` });
			}
		} finally {
			setDeleteLoading(false);
		}
	}

	function handleDeleteCancel() {
		if (deleteLoading) return;
		setDeleteConfirm(null);
	}

	function isProfileConnecting(profileId: string) {
		return connectingProfileId === profileId;
	}

	function isProfileConnected(profileId: string) {
		const ps = profileSessionMap.get(profileId);
		return ps?.some((s) => s.state === "connected") ?? false;
	}

	function handleProfileClick(profileId: string, sortable: boolean) {
		const updateExpansion = sortable ? setExpandedProfiles : setExpandedFavorites;
		updateExpansion((prev) => {
			const next = new Set(prev);
			if (next.has(profileId)) {
				next.delete(profileId);
			} else {
				next.add(profileId);
			}
			return next;
		});
		if (sortable) setFocusedProfileId(profileId);
	}

	function renderProfile(profile: ConnectionProfile, sortable: boolean) {
		const Card = sortable ? SortableProfileCard : ProfileCard;
		return <Card key={profile.id} profile={profile}
			connected={isProfileConnected(profile.id)}
			connecting={isProfileConnecting(profile.id)}
			isExpanded={(sortable ? expandedProfiles : expandedFavorites).has(profile.id)}
			profileSessions={profileSessionMap.get(profile.id)}
			onProfileClick={(id) => handleProfileClick(id, sortable)}
			onConnect={onConnect}
			onEditProfile={onEditProfile}
			onDeleteClick={handleDeleteClick}
			onSetActiveSession={handleSelectSession}
			onRenameSession={setRenameId}
			isFocused={sortable && focusedProfileId === profile.id}
			isFavorite={favoriteProfileIds.includes(profile.id)}
			onToggleFavorite={toggleFavoriteProfile}
			t={t}
		/>;
	}

	function handleListKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
		// Disclosure buttons, popup controls and drag handles own their keys.
		if (e.target !== e.currentTarget || visibleProfiles.length === 0) return;
		const index = visibleProfiles.findIndex((profile) => profile.id === focusedProfileId);

		if (e.key === "ArrowDown" || e.key === "ArrowUp") {
			e.preventDefault();
			const last = visibleProfiles.length - 1;
			const next = e.key === "ArrowDown"
				? Math.min(index + 1, last)
				: index === -1 ? last : Math.max(index - 1, 0);
			setFocusedProfileId(visibleProfiles[next]?.id ?? null);
			return;
		}

		const profile = visibleProfiles[index];
		if (!profile) return;
		if (e.key === "Enter") {
			e.preventDefault();
			onConnect(profile.id);
		} else if (e.key === "e") {
			e.preventDefault();
			onEditProfile(profile.id);
		} else if (e.key === "Delete" || e.key === "Backspace") {
			e.preventDefault();
			handleDeleteClick(profile.id, profile.name);
		}
	}

	return (
		<aside className={`sidebar ${collapsed ? "sidebar-collapsed" : ""}`}>
			{collapsed ? (
				<SidebarRail
					profiles={profiles}
					profileSessionMap={profileSessionMap}
					passwordsViewOpen={passwordsViewOpen}
					setPasswordsViewOpen={setPasswordsViewOpen}
					isProfileConnected={isProfileConnected}
					isProfileConnecting={isProfileConnecting}
					onToggleCollapsed={onToggleCollapsed}
					onNewProfile={onNewProfile}
					onImportClick={() => void handleImportClick()}
					onExportClick={handleExportClick}
					onConnect={onConnect}
					onSelectSession={handleSelectSession}
					onRenameSession={setRenameId}
					agentsAction={agentsAction}
					settingsAction={settingsAction}
					t={t}
				/>
			) : (
				<>
					<div className="sidebar-topbar">
						<div className="sidebar-brand">
							<span className="sidebar-brand-mark" aria-hidden="true">
								N
							</span>
							<div className="sidebar-brand-copy">
								<span className="sidebar-brand-name">NexTerm</span>
								<span className="sidebar-brand-meta">
									{profiles.length} {t("sidebar.profiles").toLowerCase()}
								</span>
							</div>
						</div>
						<button
							type="button"
							className="sidebar-collapse-btn"
							onClick={onToggleCollapsed}
							aria-label={t("sidebar.collapse")}
							aria-expanded={!collapsed}
							title={t("sidebar.collapse")}
						>
							<span aria-hidden="true">‹</span>
						</button>
					</div>

					{/* ── Search and profile actions ── */}
					<SidebarActions
						searchQuery={searchQuery}
						onSearchChange={handleSearchChange}
						searchInputRef={searchInputRef}
						onImportClick={() => void handleImportClick()}
						onExportClick={handleExportClick}
						t={t}
					/>

					<div className="sidebar-browser">
						{favoriteProfiles.length > 0 && (
							<section className="sidebar-directory sidebar-favorites-group" aria-labelledby={favoritesHeadingId}>
								<h2 className="sidebar-heading" id={favoritesHeadingId}>{t("sidebar.favorites")}</h2>
								<div className="lp-profile-list" role="list" aria-labelledby={favoritesHeadingId}>
									{favoriteProfiles.map((profile) => renderProfile(profile, false))}
								</div>
							</section>
						)}
						<LiveSessionList
							rows={liveRows}
							activeSessionId={activeSessionId}
							onSelectSession={handleSelectSession}
							onRenameSession={setRenameId}
							onDisconnect={onDisconnect}
							onEditProfile={onEditProfile}
							t={t}
						/>
						<section className="sidebar-directory" aria-labelledby={directoryHeadingId}>
							<h2 className="sidebar-heading" id={directoryHeadingId}>{t("sidebar.directory")}</h2>
							{loading && <div className="sidebar-empty">{t("sidebar.loading")}</div>}

							{!loading && profiles.length === 0 && (
								<div className="sidebar-empty-state">
									{t("sidebar.noProfiles")}{" "}
									<button
										type="button"
										className="sidebar-empty-state-cta"
										onClick={onNewProfile}
									>
										{t("sidebar.noProfilesCta")}
									</button>
								</div>
							)}

							{!loading && profiles.length > 0 && filteredProfiles.length === 0 && (
								<div className="sidebar-empty-state" role="status">{t("sidebar.noResults")}</div>
							)}

							{!loading && filteredProfiles.length > 0 && (
								<ProfileList
									profileGroups={profileGroups}
									renderProfile={(profile) => renderProfile(profile, true)}
									collapsedGroups={hiddenGroups}
									canReorderGroups={!searching && profileGroups.length > 1}
									onToggleGroup={handleToggleGroup}
									onDragEnd={handleDragEnd}
									onListKeyDown={handleListKeyDown}
									t={t}
								/>
							)}
						</section>
					</div>

					<div className="sidebar-footer" role="group" aria-label={t("sidebar.quickActions")}>
						<button
							type="button"
							className="sidebar-footer-btn sidebar-footer-new"
							onClick={onNewProfile}
							title={t("sidebar.newProfile")}
							aria-label={t("sidebar.newProfile")}
						>
							<span className="sidebar-footer-icon" aria-hidden="true">
								<PlusIcon size={14} strokeWidth={2} hidden />
							</span>
							<span className="sidebar-footer-label">{t("sidebar.newProfile")}</span>
						</button>
						{agentsAction}
						<button
							type="button"
							className={`sidebar-footer-btn${passwordsViewOpen ? " sidebar-footer-btn-active" : ""}`}
							onClick={() => setPasswordsViewOpen(!passwordsViewOpen)}
							title={t("sidebar.passwords")}
							aria-label={t("sidebar.passwords")}
							aria-pressed={passwordsViewOpen}
						>
							<span className="sidebar-footer-icon" aria-hidden="true">
								<PadlockIcon />
							</span>
							<span className="sidebar-footer-label">{t("sidebar.passwords")}</span>
						</button>
						{settingsAction}
					</div>
				</>
			)}

			{/* Export/import and connection feedback stays visible in collapsed rail too. */}
			{banner && (
				<div
					className={`sidebar-banner ${banner.type === "success" ? "sidebar-banner-success" : "sidebar-banner-error"}`}
					onClick={() => setBanner(null)}
					onKeyDown={(e) => {
						if (e.key === "Enter" || e.key === " ") setBanner(null);
					}}
					tabIndex={0}
					title={t("general.close")}
					role={banner.type === "error" ? "alert" : "status"}
				>
					{banner.type === "success" ? "✓ " : ""}
					{banner.message}
				</div>
			)}

			{reorderError && (
				<div className="sidebar-banner sidebar-banner-error" role="alert">
					{t("sidebar.reorderFailed")} {reorderError}
				</div>
			)}

			{connectError && (knownConnectError ? (
				<div className="sidebar-error" role="alert">
					<ConnectionErrorMessage message={connectError} />
					<button type="button" className="btn btn-ghost btn-sm" onClick={onClearError}>{t("general.close")}</button>
				</div>
			) : (
				<div
					className="sidebar-error"
					onClick={onClearError}
					onKeyDown={(e) => {
						if (e.key === "Enter" || e.key === " ") onClearError();
					}}
					tabIndex={0}
					title={t("general.close")}
					role="alert"
				>
					{connectError}
				</div>
			))}

			<SessionRenameDialog
				session={renameId ? sessions.get(renameId) : undefined}
				onRename={renameSession}
				onClose={() => setRenameId(null)}
			/>

			<DeleteConfirmDialog
				deleteConfirm={deleteConfirm}
				deleteLoading={deleteLoading}
				onCancel={handleDeleteCancel}
				onConfirm={() => void handleDeleteConfirm()}
				t={t}
			/>

			<ExportDialog
				open={transfer.exportDialog}
				includePasswords={transfer.exportIncludePasswords}
				setIncludePasswords={transfer.setExportIncludePasswords}
				password={transfer.exportPassword}
				setPassword={transfer.setExportPassword}
				passwordConfirm={transfer.exportPasswordConfirm}
				setPasswordConfirm={transfer.setExportPasswordConfirm}
				error={transfer.exportError}
				setError={transfer.setExportError}
				permissionWarningCount={transfer.exportPermissionWarningCount}
				loading={transfer.exportLoading}
				onClose={() => {
					if (!transfer.exportLoading) transfer.closeExportDialog();
				}}
				onConfirm={() => void transfer.handleExportConfirm()}
				t={t}
			/>

			<ImportPasswordDialog
				open={transfer.importPasswordDialog !== null}
				password={transfer.importPassword}
				setPassword={transfer.setImportPassword}
				error={transfer.importError}
				loading={transfer.importLoading}
				onClose={() => {
					if (!transfer.importLoading) transfer.closeImportPasswordDialog();
				}}
				onConfirm={() => void transfer.handleImportWithPassword()}
				t={t}
			/>
		</aside>
	);
}
