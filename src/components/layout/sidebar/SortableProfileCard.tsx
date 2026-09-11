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
	const defaultUser = p.users.find((u) => u.isDefault) ?? p.users[0];

	const rawSubtitle =
		isSingleUser && defaultUser
			? `${defaultUser.username || "?"}@${p.host}:${p.port}`
			: `${p.host}:${p.port}`;

	const subtitle = middleEllipsis(rawSubtitle, 32);

	const credentialBadge = isSingleUser
		? null
		: t("sidebar.credentials", { n: p.users.length });

	// Find live sessions for this profile to show elapsed time
	const liveSession = connected
		? profileSessions?.find((s) => s.state === "connected")
		: undefined;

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

	// Live row shows elapsed time instead of connect button prominence
	const elapsedLabel = liveSession
		? formatElapsed(liveSession.connectedAt)
		: null;

	// Does this profile own the session currently shown in the terminal? That is
	// the "you are here" marker, distinct from the transient keyboard focus.
	const ownsActiveSession =
		!!activeSessionId &&
		(profileSessions?.some((s) => s.id === activeSessionId) ?? false);

	return (
		<div ref={setNodeRef} style={style}>
			{/* Profile card */}
			<div
				className={[
					"lp-profile-row",
					connected ? "lp-profile-row-live" : "",
					connecting ? "lp-profile-row-connecting" : "",
					ownsActiveSession && !isExpanded ? "lp-profile-row-active" : "",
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
						{hasSessions ? (
							<span
								className={`sidebar-chevron sidebar-profile-chevron ${isExpanded ? "" : "sidebar-chevron-collapsed"}`}
							>
								{"▼"}
							</span>
						) : null}
					</span>
					<StatusDot connected={connected} connecting={connecting} />
				</div>

				{/* Text block */}
				<div className="lp-profile-text">
					<div className="lp-profile-name">{p.name}</div>
					<div className="lp-profile-meta">
						{credentialBadge && (
							<span className="lp-credential-badge">{credentialBadge}</span>
						)}
						<span className="lp-profile-host" title={rawSubtitle}>
							{subtitle}
						</span>
					</div>
				</div>

				{/* Right side: elapsed time for live sessions, action buttons */}
				<div className="lp-profile-actions" onClick={(e) => e.stopPropagation()}>
					{connected && elapsedLabel && (
						<span className="lp-elapsed">{elapsedLabel}</span>
					)}

					{/* Connect button — always visible */}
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
							tabIndex={-1}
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
							tabIndex={-1}
						>
							<span className="lp-overflow-dots">&#xB7;&#xB7;&#xB7;</span>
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

			{/* Nested sessions under profile (visible when expanded) */}
			{isExpanded && hasSessions && profileSessions && (
				<div className="sidebar-nested-sessions">
					{profileSessions.map((s) => {
						const dead = isDeadSession(s.state);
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
								title={`${s.username}@${s.host}:${s.port}`}
							>
								<button
									type="button"
									className="sidebar-nested-session-left"
									aria-current={s.id === activeSessionId ? "true" : undefined}
									onKeyDown={(e) => e.stopPropagation()}
								>
									<TreeBranchIcon />
									<span className="sidebar-nested-session-username">{s.username}</span>
									<SessionStateIndicator state={s.state} />
									{dead ? (
										<span className="sidebar-nested-session-state">
											{t(getSessionStateKey(s.state))}
										</span>
									) : s.state === "connected" ? (
										<span className="sidebar-nested-session-elapsed">
											{formatElapsed(s.connectedAt)}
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
				</div>
			)}
		</div>
	);
}
