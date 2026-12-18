// components/layout/Sidebar.tsx — Left sidebar with profiles and active sessions
//
// Orchestrator only: owns sidebar-wide state (search, expansion, keyboard focus,
// delete confirmation) and delegates rendering to ./sidebar/*.

import { useEffect, useMemo, useState, useCallback, useRef, type ReactNode } from "react";
import type { DragEndEvent } from "@dnd-kit/core";
import { useProfileStore } from "../../stores/profileStore";
import { useSessionStore, type SessionEntry } from "../../stores/sessionStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { useI18n } from "../../lib/i18n";
import { FOCUS_SEARCH_EVENT } from "../../lib/useGlobalShortcuts";
import { groupProfiles, type ProfileGroup } from "./sidebarGrouping";
import { PadlockIcon, PlusIcon } from "./sidebar/icons";
import { ProfileList } from "./sidebar/ProfileList";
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
	filterProfiles,
	fromGroupDndId,
	isLiveSessionState,
	mergeGroupOrder,
	orderGroups,
} from "./sidebar/sidebarLogic";
import { useProfileTransfer } from "./sidebar/useProfileTransfer";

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
}: SidebarProps) {
	const { t } = useI18n();
	const {
		profiles,
		loading,
		loadProfiles,
		deleteProfile,
		reorderProfiles,
		exportProfiles,
		importProfiles,
	} = useProfileStore();
	const { sessions, activeSessionId, setActiveSession } = useSessionStore();

	// Top-level passwords section toggle. Opening it takes over the main area as a
	// full-screen view; navigating to a session closes it.
	const passwordsViewOpen = useWorkspaceStore((s) => s.passwordsViewOpen);
	const setPasswordsViewOpen = useWorkspaceStore((s) => s.setPasswordsViewOpen);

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

	const handleToggleGroup = useCallback((key: string) => {
		setCollapsedGroups((prev) => {
			const next = new Set(prev);
			if (next.has(key)) next.delete(key);
			else next.add(key);
			return next;
		});
	}, []);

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

	// Keyboard navigation: focused row index within filteredProfiles
	const [focusedIndex, setFocusedIndex] = useState<number | null>(null);
	const listRef = useRef<HTMLDivElement>(null);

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

	// Auto-clear error after 5 seconds
	useEffect(() => {
		if (connectError) {
			const timer = setTimeout(onClearError, 5000);
			return () => clearTimeout(timer);
		}
	}, [connectError, onClearError]);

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

	// Track which profiles we've already auto-expanded
	const autoExpandedRef = useRef<Set<string>>(new Set());

	useEffect(() => {
		const profilesWithSessions = new Set<string>();
		for (const [profileId, sess] of profileSessionMap) {
			if (sess.some((s) => isLiveSessionState(s.state))) {
				profilesWithSessions.add(profileId);
			}
		}
		const toExpand: string[] = [];
		for (const id of profilesWithSessions) {
			if (!autoExpandedRef.current.has(id)) {
				toExpand.push(id);
				autoExpandedRef.current.add(id);
			}
		}
		for (const id of autoExpandedRef.current) {
			if (!profilesWithSessions.has(id)) {
				autoExpandedRef.current.delete(id);
			}
		}
		if (toExpand.length > 0) {
			setExpandedProfiles((prev) => {
				const next = new Set(prev);
				for (const id of toExpand) next.add(id);
				return next;
			});
		}
	}, [profileSessionMap]);

	const filteredProfiles = useMemo(
		() => filterProfiles(profiles, searchQuery, profileSessionMap),
		[profiles, searchQuery, profileSessionMap],
	);

	// Group the filtered profiles (only group when not searching)
	const profileGroups = useMemo(() => {
		if (searchQuery.trim()) {
			// When searching, show flat list under the generic "PROFILES" bucket
			return filteredProfiles.length > 0
				? [{ key: "other", profiles: filteredProfiles } satisfies ProfileGroup]
				: [];
		}
		return orderGroups(groupProfiles(filteredProfiles), sidebarGroupOrder);
	}, [filteredProfiles, searchQuery, sidebarGroupOrder]);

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
				!!searchQuery.trim(),
			);
			if (reordered) void reorderProfiles(reordered);
		},
		[
			filteredProfiles,
			profiles,
			profileGroups,
			searchQuery,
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
		} catch {
			try {
				const ps = profileSessionMap.get(deleteConfirm.profileId);
				const activeSess = ps?.filter((s) => isLiveSessionState(s.state)) ?? [];
				for (const s of activeSess) onDisconnect(s.id);
				await new Promise((r) => setTimeout(r, 500));
				await deleteProfile(deleteConfirm.profileId);
				setDeleteConfirm(null);
			} catch {
				setDeleteConfirm((prev) =>
					prev ? { ...prev, hasActiveSession: true } : null,
				);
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

	function handleProfileClick(profileId: string) {
		setExpandedProfiles((prev) => {
			const next = new Set(prev);
			if (next.has(profileId)) {
				next.delete(profileId);
			} else {
				next.add(profileId);
			}
			return next;
		});
		// Also move keyboard focus to this profile
		const idx = filteredProfiles.findIndex((p) => p.id === profileId);
		if (idx !== -1) setFocusedIndex(idx);
	}

	// Keyboard navigation on the list container
	function handleListKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
		const len = filteredProfiles.length;
		if (len === 0) return;

		if (e.key === "ArrowDown") {
			e.preventDefault();
			setFocusedIndex((prev) => {
				if (prev === null) return 0;
				return Math.min(prev + 1, len - 1);
			});
		} else if (e.key === "ArrowUp") {
			e.preventDefault();
			setFocusedIndex((prev) => {
				if (prev === null) return len - 1;
				return Math.max(prev - 1, 0);
			});
		} else if (e.key === "Enter" && focusedIndex !== null) {
			e.preventDefault();
			const p = filteredProfiles[focusedIndex];
			if (p) onConnect(p.id);
		} else if (e.key === "e" && focusedIndex !== null) {
			e.preventDefault();
			const p = filteredProfiles[focusedIndex];
			if (p) onEditProfile(p.id);
		} else if (
			(e.key === "Delete" || e.key === "Backspace") &&
			focusedIndex !== null
		) {
			e.preventDefault();
			const p = filteredProfiles[focusedIndex];
			if (p) handleDeleteClick(p.id, p.name);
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
					agentsAction={agentsAction}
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
						onSearchChange={setSearchQuery}
						searchInputRef={searchInputRef}
						onImportClick={() => void handleImportClick()}
						onExportClick={handleExportClick}
						t={t}
					/>

					{/* ── Profiles Section ── */}
					<div className="sidebar-section">
						<div className="sidebar-section-content">
							{/* Loading state */}
							{loading && <div className="sidebar-empty">{t("sidebar.loading")}</div>}

							{/* Empty: no profiles at all */}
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

							{/* Empty: search returned no results */}
							{!loading && profiles.length > 0 && filteredProfiles.length === 0 && (
								<div className="sidebar-empty-state">{t("sidebar.noResults")}</div>
							)}

							{/* Profile list with groups and keyboard navigation */}
							{!loading && filteredProfiles.length > 0 && (
								<ProfileList
									filteredProfiles={filteredProfiles}
									profileGroups={profileGroups}
									profileSessionMap={profileSessionMap}
									expandedProfiles={expandedProfiles}
									collapsedGroups={collapsedGroups}
									onToggleGroup={handleToggleGroup}
									activeSessionId={activeSessionId}
									focusedIndex={focusedIndex}
									listRef={listRef}
									isProfileConnected={isProfileConnected}
									isProfileConnecting={isProfileConnecting}
									onDragEnd={handleDragEnd}
									onListKeyDown={handleListKeyDown}
									onProfileClick={handleProfileClick}
									onConnect={onConnect}
									onEditProfile={onEditProfile}
									onDeleteClick={handleDeleteClick}
									onSetActiveSession={handleSelectSession}
									onDisconnect={onDisconnect}
									t={t}
								/>
							)}
						</div>
					</div>

					<div className="sidebar-footer">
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
					role="status"
				>
					{banner.type === "success" ? "✓ " : ""}
					{banner.message}
				</div>
			)}

			{connectError && (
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
			)}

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
