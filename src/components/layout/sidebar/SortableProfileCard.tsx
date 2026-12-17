// components/layout/sidebar/SortableProfileCard.tsx — Draggable profile row
//
// Owns its own popovers (user picker, overflow menu) and renders the nested
// session rows for the profile when expanded.

import { useEffect, useState, useRef } from "react";
import { useSortable } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import type { SessionEntry } from "../../../stores/sessionStore";
import type { ConnectionProfile } from "../../../lib/types";
import {
	formatElapsed,
	formatEndpoint,
	getSessionStateKey,
	isDeadSession,
	isLiveSessionState,
	middleEllipsis,
	type Translate,
} from "./sidebarLogic";
import {
	DisconnectIcon,
	DragGripIcon,
	EditIcon,
	PlayIcon,
	PlusIcon,
	SessionStateIndicator,
	StatusDot,
	TrashIcon,
	TreeBranchIcon,
} from "./icons";

interface SortableProfileCardProps {
	profile: ConnectionProfile;
	connected: boolean;
	connecting: boolean;
	hasSessions: boolean;
	isExpanded: boolean;
	profileSessions?: SessionEntry[];
	activeSessionId: string | null;
	onProfileClick: (id: string) => void;
	onConnect: (id: string, userId?: string) => void;
	onEditProfile: (id: string) => void;
	onDeleteClick: (id: string, name: string) => void;
	onSetActiveSession: (id: string) => void;
	onDisconnect: (id: string) => void;
	t: Translate;
	connectingLabel: string;
	connectLabel: string;
	isFocused: boolean;
}

export function SortableProfileCard({
	profile: p,
	connected,
	connecting,
	hasSessions,
	isExpanded,
	profileSessions,
	activeSessionId,
	onProfileClick,
	onConnect,
	onEditProfile,
	onDeleteClick,
	onSetActiveSession,
	onDisconnect,
	t,
	connectingLabel,
	connectLabel,
	isFocused,
}: SortableProfileCardProps) {
	const {
		attributes,
		listeners,
		setNodeRef,
		transform,
		transition,
		isDragging,
	} = useSortable({ id: p.id });

	const style = {
		transform: CSS.Transform.toString(transform),
		transition,
		opacity: isDragging ? 0.5 : undefined,
		zIndex: isDragging ? 10 : undefined,
	};

	// Build subtitle: for single-user show user@host:port; for multi show "N credentials · host"
	const isSingleUser = p.users.length <= 1;
	const rawSubtitle = formatEndpoint(p.host, p.port, isSingleUser ? p.users[0]?.username : undefined);
	const subtitle = middleEllipsis(rawSubtitle, 32);
	const credentialBadge = isSingleUser
		? null
		: t("sidebar.credentials", { n: p.users.length });

	// When collapsed, the profile row stands in for the active session.
	const activeSession = profileSessions?.find((s) => s.id === activeSessionId);
	const representsActiveSession = !!activeSession && !isExpanded;
	const timingSession = representsActiveSession
		? activeSession
		: profileSessions?.find((s) => s.state === "connected");
	const elapsedLabel = timingSession?.state === "connected"
		? formatElapsed(timingSession.connectedAt)
		: null;

	// User picker state (for multi-user connect)
	const [pickerOpen, setPickerOpen] = useState(false);
	const [overflowOpen, setOverflowOpen] = useState(false);
	const pickerRef = useRef<HTMLDivElement>(null);
	const overflowRef = useRef<HTMLDivElement>(null);

	// Close picker or overflow when clicking outside
	useEffect(() => {
		if (!pickerOpen && !overflowOpen) return;
		function handleClickOutside(e: MouseEvent) {
			if (pickerRef.current && !pickerRef.current.contains(e.target as Node)) {
				setPickerOpen(false);
			}
			if (overflowRef.current && !overflowRef.current.contains(e.target as Node)) {
				setOverflowOpen(false);
			}
		}
		document.addEventListener("mousedown", handleClickOutside);
		return () => document.removeEventListener("mousedown", handleClickOutside);
	}, [pickerOpen, overflowOpen]);

	// A session row already identifies its credential, even after disconnect.
	const sessionUserIds = new Set(profileSessions?.map((s) => s.userId));
	const idleUsers = p.users.filter((u) => !sessionUserIds.has(u.id));
	const hasChildren = hasSessions || idleUsers.length > 0;

	// Which users already have an active session?
	const connectedUserIds = new Set(
		(profileSessions ?? [])
			.filter((s) => isLiveSessionState(s.state))
			.map((s) => s.userId)
			.filter(Boolean),
	);

	function handleConnectClick() {
		if (isSingleUser) {
			onConnect(p.id);
		} else {
			setPickerOpen((prev) => !prev);
		}
	}

	function handlePickUser(userId: string) {
		setPickerOpen(false);
		onConnect(p.id, userId);
	}

	return (
		<div ref={setNodeRef} style={style}>
			{/* Profile card */}
			<div
				className={[
					"lp-profile-row",
					connected ? "lp-profile-row-live" : "",
					connecting ? "lp-profile-row-connecting" : "",
					representsActiveSession ? "lp-profile-row-active" : "",
					isFocused ? "lp-profile-row-focused" : "",
				]
					.filter(Boolean)
					.join(" ")}
				role="listitem"
				onClick={() => onProfileClick(p.id)}
				tabIndex={-1}
			>
				{/* Drag handle (hidden until hover) */}
				<div
					className="lp-drag-handle"
					{...attributes}
					{...listeners}
					onClick={(e) => e.stopPropagation()}
				>
					<DragGripIcon />
				</div>

				<div className="lp-profile-leading" aria-hidden="true">
					<span className="sidebar-profile-chevron-slot">
						{hasChildren ? (
							<span
								className={`sidebar-chevron sidebar-profile-chevron ${isExpanded ? "" : "sidebar-chevron-collapsed"}`}
							>
								{"▼"}
							</span>
						) : null}
					</span>
					<StatusDot connected={connected} connecting={connecting} />
				</div>

				<button
					type="button"
					className="lp-profile-text"
					title={elapsedLabel ? `${rawSubtitle} · ${elapsedLabel}` : rawSubtitle}
					aria-expanded={hasChildren ? isExpanded : undefined}
					onKeyDown={(e) => {
						if (e.key === "Enter" || e.key === " ") e.stopPropagation();
					}}
				>
					<span className="lp-profile-name">{p.name}</span>
					<span className="lp-profile-meta">
						{credentialBadge && (
							<span className="lp-credential-badge">{credentialBadge}</span>
						)}
						<span className="lp-profile-host" aria-hidden="true">
							{subtitle}
						</span>
					</span>
				</button>

				{/* Right side: elapsed time for live sessions, action buttons */}
				<div
					className="lp-profile-actions"
					onClick={(e) => e.stopPropagation()}
					onKeyDown={(e) => {
						// Native buttons handle Enter/Space without triggering the list shortcuts.
						e.stopPropagation();
						if (e.key !== "Escape") return;
						if (pickerOpen) {
							setPickerOpen(false);
							pickerRef.current?.querySelector("button")?.focus();
						}
						if (overflowOpen) {
							setOverflowOpen(false);
							overflowRef.current?.querySelector("button")?.focus();
						}
					}}
				>
					{elapsedLabel && (
						<span className="lp-elapsed" aria-hidden="true">{elapsedLabel}</span>
					)}

					{/* Connect action is revealed on hover/focus, or while connecting. */}
					<div className="lp-connect-wrapper" ref={pickerRef}>
						<button
							className={`lp-action-btn lp-action-btn-connect ${connected ? "lp-action-btn-add" : ""}`}
							onClick={handleConnectClick}
							disabled={connecting}
							title={
								connecting
									? connectingLabel
									: connected
										? t("sidebar.newSession")
										: connectLabel
							}
							aria-expanded={isSingleUser ? undefined : pickerOpen}
						>
							{connecting ? (
								<span className="lp-spinner" />
							) : connected ? (
								// Plus icon for new session when already connected
								<PlusIcon size={11} strokeWidth={2.5} hidden />
							) : (
								// Play/Enter glyph for connect
								<PlayIcon />
							)}
						</button>

						{/* User picker popover (multi-user profiles) */}
						{pickerOpen && !isSingleUser && (
							<div className="sidebar-user-picker">
								{p.users.map((u) => {
									const isUserConnected = connectedUserIds.has(u.id);
									return (
										<button
											key={u.id}
											className={`sidebar-user-picker-item ${isUserConnected ? "sidebar-user-picker-item-connected" : ""}`}
											onClick={() => handlePickUser(u.id)}
										>
											<span className="sidebar-user-picker-name">{u.username || "?"}</span>
											<span className="sidebar-user-picker-auth">
												{u.authMethod.type === "publicKey" ? "🔑" : "🔒"}
											</span>
											{isUserConnected && (
												<span className="sidebar-user-picker-connected-dot" />
											)}
										</button>
									);
								})}
							</div>
						)}
					</div>

					{/* Overflow menu (edit / delete) — hidden until hover */}
					<div className="lp-overflow-wrapper" ref={overflowRef}>
						<button
							className="lp-action-btn lp-action-btn-overflow"
							onClick={() => setOverflowOpen((prev) => !prev)}
							title={t("sidebar.overflow")}
							aria-label={t("sidebar.overflow")}
							aria-expanded={overflowOpen}
						>
							<span className="lp-overflow-dots" aria-hidden="true">&#xB7;&#xB7;&#xB7;</span>
						</button>
						{overflowOpen && (
							<div className="lp-overflow-menu">
								<button
									className="lp-overflow-item"
									onClick={() => {
										setOverflowOpen(false);
										onEditProfile(p.id);
									}}
								>
									<EditIcon />
									{t("sidebar.edit")}
								</button>
								<button
									className="lp-overflow-item lp-overflow-item-danger"
									onClick={() => {
										setOverflowOpen(false);
										onDeleteClick(p.id, p.name);
									}}
								>
									<TrashIcon />
									{t("sidebar.delete")}
								</button>
							</div>
						)}
					</div>
				</div>
			</div>

			{isExpanded && hasChildren && (
				<div className="sidebar-nested-sessions">
					{profileSessions?.map((s) => {
						const dead = isDeadSession(s.state);
						const endpoint = formatEndpoint(s.host, s.port, s.username);
						const elapsed = s.state === "connected" ? formatElapsed(s.connectedAt) : null;
						return (
							<div
								key={s.id}
								className={[
									"sidebar-nested-session",
									s.id === activeSessionId ? "sidebar-nested-session-active" : "",
									dead ? "sidebar-nested-session-dead" : "",
								]
									.filter(Boolean)
									.join(" ")}
								onClick={() => onSetActiveSession(s.id)}
								title={endpoint}
							>
								<button
									type="button"
									className="sidebar-nested-session-left"
									title={elapsed ? `${endpoint} · ${elapsed}` : endpoint}
									aria-current={s.id === activeSessionId ? "true" : undefined}
									onKeyDown={(e) => e.stopPropagation()}
								>
									<TreeBranchIcon />
									<span className="sidebar-nested-session-username">
										{s.username || "?"}
										<span className="sidebar-nested-session-address" aria-hidden="true">
											@{formatEndpoint(s.host, s.port)}
										</span>
									</span>
									<SessionStateIndicator state={s.state} />
									{dead ? (
										<span className="sidebar-nested-session-state">
											{t(getSessionStateKey(s.state))}
										</span>
									) : elapsed ? (
										<span className="sidebar-nested-session-elapsed" aria-hidden="true">
											{elapsed}
										</span>
									) : null}
								</button>
								{!dead && (
									<button
										className="sidebar-nested-disconnect-btn"
										onKeyDown={(e) => e.stopPropagation()}
										onClick={(e) => {
											e.stopPropagation();
											onDisconnect(s.id);
										}}
										title={t("sidebar.disconnect")}
									>
										<DisconnectIcon />
									</button>
								)}
							</div>
						);
					})}
					{idleUsers.map((user) => {
						const username = user.username || "?";
						return (
							<button
								key={user.id}
								type="button"
								className="sidebar-nested-session sidebar-nested-credential"
								aria-label={t("sidebar.connectAs", { username })}
								title={`${username}@${p.host}:${p.port}`}
								disabled={connecting}
								onClick={() => onConnect(p.id, user.id)}
								onKeyDown={(e) => e.stopPropagation()}
							>
								<TreeBranchIcon />
								<span className="sidebar-nested-session-username">{username}</span>
								<PlayIcon />
							</button>
						);
					})}
				</div>
			)}
		</div>
	);
}
