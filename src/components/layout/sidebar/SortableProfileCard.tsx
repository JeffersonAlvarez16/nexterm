// components/layout/sidebar/SortableProfileCard.tsx — Draggable directory row

import { useEffect, useId, useRef, useState } from "react";
import { useSortable } from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import type { SessionEntry } from "../../../stores/sessionStore";
import type { ConnectionProfile } from "../../../lib/types";
import { formatEndpoint, getSessionStateKey, isDeadSession, type Translate } from "./sidebarLogic";
import { ChevronIcon, DragGripIcon, EditIcon, PlayIcon, PlusIcon, StarIcon, TerminalIcon, TrashIcon } from "./icons";
import { SidebarRowOverflow } from "./SidebarRowOverflow";

interface SortableProfileCardProps {
	profile: ConnectionProfile;
	connected: boolean;
	connecting: boolean;
	isExpanded: boolean;
	profileSessions?: SessionEntry[];
	onProfileClick: (id: string) => void;
	onConnect: (id: string, userId?: string) => void;
	onEditProfile: (id: string) => void;
	onDeleteClick: (id: string, name: string) => void;
	onSetActiveSession: (id: string) => void;
	onRenameSession: (id: string) => void;
	t: Translate;
	isFocused: boolean;
	isFavorite: boolean;
	onToggleFavorite: (id: string) => void;
}

export function SortableProfileCard(props: SortableProfileCardProps) {
	const sorting = useSortable({ id: props.profile.id });
	return <ProfileCard {...props} sorting={sorting} />;
}

export function ProfileCard({
	profile: p,
	connected,
	connecting,
	isExpanded,
	profileSessions = [],
	onProfileClick,
	onConnect,
	onEditProfile,
	onDeleteClick,
	onSetActiveSession,
	onRenameSession,
	t,
	isFocused,
	isFavorite,
	onToggleFavorite,
	sorting,
}: SortableProfileCardProps & { sorting?: ReturnType<typeof useSortable> }) {
	const favoriteAction = t(isFavorite ? "sidebar.removeFavorite" : "sidebar.addFavorite");
	const childrenId = useId();
	const [pickerOpen, setPickerOpen] = useState(false);
	const pickerRef = useRef<HTMLDivElement>(null);
	const pickerButtonRef = useRef<HTMLButtonElement>(null);

	useEffect(() => {
		if (!pickerOpen) return;
		function handleClickOutside(event: MouseEvent) {
			if (!pickerRef.current?.contains(event.target as Node)) setPickerOpen(false);
		}
		document.addEventListener("mousedown", handleClickOutside);
		return () => document.removeEventListener("mousedown", handleClickOutside);
	}, [pickerOpen]);

	const isSingleUser = p.users.length <= 1;
	const endpoint = formatEndpoint(p.host, p.port, isSingleUser ? p.users[0]?.username : undefined);
	const connectLabel = t(connecting ? "sidebar.connecting" : connected ? "sidebar.newSession" : "sidebar.connect");
	// Existing sessions remain reachable as credential shortcuts. Direct live
	// sessions already have their own row above and have no directory credential.
	const childSessions = p.users.length > 0 ? profileSessions : profileSessions.filter((s) => isDeadSession(s.state));
	const sessionUserIds = new Set(childSessions.map((s) => s.userId));
	const idleUsers = p.users.filter((u) => !sessionUserIds.has(u.id));
	const hasChildren = childSessions.length > 0 || idleUsers.length > 0;
	const profileIdentity = (
		<>
			<span className="sidebar-profile-chevron-slot" aria-hidden="true">
				{hasChildren && <ChevronIcon collapsed={!isExpanded} />}
			</span>
			<TerminalIcon />
			<span className="lp-profile-name">{p.name}</span>
		</>
	);

	return (
		<div
			ref={sorting?.setNodeRef}
			role="listitem"
			style={sorting && {
				transform: CSS.Transform.toString(sorting.transform),
				transition: sorting.transition,
				opacity: sorting.isDragging ? 0.5 : undefined,
				zIndex: sorting.isDragging ? 10 : undefined,
			}}
		>
			<div className={`lp-profile-row${isFocused ? " lp-profile-row-focused" : ""}${connecting ? " lp-profile-row-connecting" : ""}`}>
				{hasChildren ? (
					<button
						type="button"
						className="lp-profile-text"
						title={`${p.name} · ${endpoint}`}
						aria-expanded={isExpanded}
						aria-controls={childrenId}
						onClick={() => onProfileClick(p.id)}
						onDoubleClick={() => onConnect(p.id)}
					>
						{profileIdentity}
					</button>
				) : (
					<span className="lp-profile-text" title={`${p.name} · ${endpoint}`}>{profileIdentity}</span>
				)}

				<div className="lp-profile-actions">
					{sorting && (
						<div ref={sorting.setActivatorNodeRef} className="lp-drag-handle"
							{...sorting.attributes} {...sorting.listeners}
							aria-label={t("sidebar.reorderProfile", { name: p.name })}>
							<DragGripIcon />
						</div>
					)}
					<button type="button" className="lp-action-btn lp-action-btn-favorite"
						aria-label={t("sidebar.favoriteProfile", { name: p.name })}
						aria-pressed={isFavorite} title={favoriteAction} onClick={() => onToggleFavorite(p.id)}>
						<StarIcon />
					</button>
					<div
						className="lp-connect-wrapper"
						ref={pickerRef}
						onBlur={(event) => {
							if (!event.currentTarget.contains(event.relatedTarget)) setPickerOpen(false);
						}}
						onKeyDown={(event) => {
							if (event.key === "Escape" && pickerOpen) {
								event.stopPropagation();
								setPickerOpen(false);
								pickerButtonRef.current?.focus();
							}
						}}
					>
						<button
							type="button"
							ref={pickerButtonRef}
							className="lp-action-btn lp-action-btn-connect"
							onClick={() => isSingleUser ? onConnect(p.id) : setPickerOpen((previous) => !previous)}
							disabled={connecting}
							title={connectLabel}
							aria-label={connectLabel}
							aria-expanded={isSingleUser ? undefined : pickerOpen}
						>
							{connecting ? <span className="lp-spinner" /> : connected ? <PlusIcon size={12} strokeWidth={2.25} hidden /> : <PlayIcon />}
						</button>
						{pickerOpen && !isSingleUser && (
							<div className="sidebar-user-picker">
								{p.users.map((u) => (
									<button
										key={u.id}
										type="button"
										className="sidebar-user-picker-item"
										onClick={() => {
											setPickerOpen(false);
											pickerButtonRef.current?.focus();
											onConnect(p.id, u.id);
										}}
									>
										<span className="sidebar-user-picker-name">{u.username || "?"}</span>
										<span className="sidebar-user-picker-auth" aria-hidden="true">
											{u.authMethod.type === "publicKey" ? "🔑" : "🔒"}
										</span>
									</button>
								))}
							</div>
						)}
					</div>

					<SidebarRowOverflow t={t}>
						<button type="button" className="lp-overflow-item" onClick={() => onToggleFavorite(p.id)}>
							<StarIcon />
							{favoriteAction}
						</button>
						<button type="button" className="lp-overflow-item" onClick={() => onEditProfile(p.id)}>
							<EditIcon />
							{t("sidebar.edit")}
						</button>
						<button type="button" className="lp-overflow-item lp-overflow-item-danger" onClick={() => onDeleteClick(p.id, p.name)}>
							<TrashIcon />
							{t("sidebar.delete")}
						</button>
					</SidebarRowOverflow>
				</div>
			</div>

			{hasChildren && (
				<ul className="sidebar-nested-sessions" id={childrenId} role="list" aria-label={p.name} hidden={!isExpanded}>
					{isExpanded && childSessions.map((s) => {
						const dead = isDeadSession(s.state);
						const username = s.username || t("sidebar.directSession");
						const title = formatEndpoint(s.host, s.port, s.username || undefined);
						return (
							<li key={s.id} className={`sidebar-nested-session${dead ? " sidebar-nested-session-dead" : ""}`} title={title}>
								<button type="button" className="sidebar-nested-session-left" title={title}
									onClick={() => onSetActiveSession(s.id)} onDoubleClick={() => onRenameSession(s.id)}
									aria-keyshortcuts="F2"
									onKeyDown={(event) => {
										if (event.key === "F2") { event.preventDefault(); onRenameSession(s.id); }
									}}>
									<span className="sidebar-nested-session-username">{s.displayName ?? username}</span>
									{dead && <>{" "}<span className="sidebar-nested-session-state">{t(getSessionStateKey(s.state))}</span></>}
								</button>
							</li>
						);
					})}
					{isExpanded && idleUsers.map((user) => {
						const username = user.username || "?";
						return (
							<li key={user.id} className="sidebar-nested-session">
								<button
									type="button"
									className="sidebar-nested-credential"
									aria-label={t("sidebar.connectAs", { username })}
									title={formatEndpoint(p.host, p.port, user.username)}
									disabled={connecting}
									onClick={() => onConnect(p.id, user.id)}
								>
									<span className="sidebar-nested-session-username">{username}</span>
									<PlayIcon />
								</button>
							</li>
						);
					})}
				</ul>
			)}
		</div>
	);
}
