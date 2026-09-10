// components/layout/sidebar/ProfileList.tsx — Grouped, drag-sortable profile list

import {
	DndContext,
	closestCenter,
	KeyboardSensor,
	PointerSensor,
	useSensor,
	useSensors,
	type DragEndEvent,
} from "@dnd-kit/core";
import {
	SortableContext,
	sortableKeyboardCoordinates,
	useSortable,
	verticalListSortingStrategy,
} from "@dnd-kit/sortable";
import { CSS } from "@dnd-kit/utilities";
import type { SessionEntry } from "../../../stores/sessionStore";
import type { ConnectionProfile } from "../../../lib/types";
import type { TranslationKey } from "../../../lib/i18n";
import { isLegacyGroupKey, type ProfileGroup } from "../sidebarGrouping";
import { SortableProfileCard } from "./SortableProfileCard";
import { ChevronIcon } from "./icons";
import { toGroupDndId, type Translate } from "./sidebarLogic";

function GroupHeader({
	groupKey,
	count,
	collapsed,
	onToggle,
	draggable,
	dragRef,
	onDragPointerDown,
	t,
}: {
	groupKey: string;
	count: number;
	collapsed: boolean;
	onToggle: (key: string) => void;
	draggable: boolean;
	dragRef: (node: HTMLElement | null) => void;
	onDragPointerDown: React.PointerEventHandler | undefined;
	t: Translate;
}) {
	// Legacy heuristic keys map to i18n; user-assigned folder names render verbatim (uppercased).
	const label = isLegacyGroupKey(groupKey)
		? t(`sidebar.group.${groupKey}` as TranslationKey)
		: groupKey.toUpperCase();

	return (
		<button
			type="button"
			ref={dragRef}
			className={`lp-group-header${draggable ? " lp-group-header-draggable" : ""}`}
			onClick={() => onToggle(groupKey)}
			// Pointer-only drag: forwarding the keyboard listeners would take over
			// Enter/Space, which belong to the collapse toggle.
			onPointerDown={onDragPointerDown}
			aria-expanded={!collapsed}
			aria-roledescription={draggable ? t("sidebar.groupDragHint") : undefined}
			title={t(collapsed ? "sidebar.expandGroup" : "sidebar.collapseGroup")}
		>
			<ChevronIcon collapsed={collapsed} />
			<span className="lp-group-label">{label}</span>
			<span className="lp-group-count">{count}</span>
		</button>
	);
}

function SortableGroup({
	group,
	hasHeader,
	hasGap,
	collapsed,
	onToggleGroup,
	t,
	children,
}: {
	group: ProfileGroup;
	hasHeader: boolean;
	hasGap: boolean;
	collapsed: boolean;
	onToggleGroup: (key: string) => void;
	t: Translate;
	children: React.ReactNode;
}) {
	const {
		setNodeRef,
		setActivatorNodeRef,
		listeners,
		transform,
		transition,
		isDragging,
	} = useSortable({
		id: toGroupDndId(group.key),
		disabled: !hasHeader,
	});

	return (
		<div
			ref={setNodeRef}
			style={{ transform: CSS.Transform.toString(transform), transition }}
			className={`lp-group${hasGap ? " lp-group-gap" : ""}${isDragging ? " lp-group-dragging" : ""}`}
		>
			{/* Only show group header when there are multiple groups */}
			{hasHeader && (
				<GroupHeader
					groupKey={group.key}
					count={group.profiles.length}
					collapsed={collapsed}
					onToggle={onToggleGroup}
					draggable
					dragRef={setActivatorNodeRef}
					onDragPointerDown={
						listeners?.onPointerDown as React.PointerEventHandler | undefined
					}
					t={t}
				/>
			)}
			{!collapsed && (
				<SortableContext
					items={group.profiles.map((p) => p.id)}
					strategy={verticalListSortingStrategy}
				>
					{children}
				</SortableContext>
			)}
		</div>
	);
}

interface ProfileListProps {
	filteredProfiles: ConnectionProfile[];
	profileGroups: ProfileGroup[];
	profileSessionMap: Map<string, SessionEntry[]>;
	expandedProfiles: Set<string>;
	collapsedGroups: Set<string>;
	onToggleGroup: (key: string) => void;
	activeSessionId: string | null;
	focusedIndex: number | null;
	listRef: React.RefObject<HTMLDivElement | null>;
	isProfileConnected: (id: string) => boolean;
	isProfileConnecting: (id: string) => boolean;
	onDragEnd: (event: DragEndEvent) => void;
	onListKeyDown: (e: React.KeyboardEvent<HTMLDivElement>) => void;
	onProfileClick: (id: string) => void;
	onConnect: (id: string, userId?: string) => void;
	onEditProfile: (id: string) => void;
	onDeleteClick: (id: string, name: string) => void;
	onSetActiveSession: (id: string) => void;
	onDisconnect: (id: string) => void;
	t: Translate;
}

export function ProfileList({
	filteredProfiles,
	profileGroups,
	profileSessionMap,
	expandedProfiles,
	collapsedGroups,
	onToggleGroup,
	activeSessionId,
	focusedIndex,
	listRef,
	isProfileConnected,
	isProfileConnecting,
	onDragEnd,
	onListKeyDown,
	onProfileClick,
	onConnect,
	onEditProfile,
	onDeleteClick,
	onSetActiveSession,
	onDisconnect,
	t,
}: ProfileListProps) {
	const sensors = useSensors(
		useSensor(PointerSensor, {
			activationConstraint: { distance: 5 },
		}),
		useSensor(KeyboardSensor, {
			coordinateGetter: sortableKeyboardCoordinates,
		}),
	);

	return (
		<div
			className="lp-profile-list"
			ref={listRef}
			role="list"
			tabIndex={0}
			onKeyDown={onListKeyDown}
			aria-label={t("sidebar.profiles")}
		>
			<DndContext
				sensors={sensors}
				collisionDetection={closestCenter}
				onDragEnd={onDragEnd}
			>
				<SortableContext
					items={profileGroups.map((g) => toGroupDndId(g.key))}
					strategy={verticalListSortingStrategy}
				>
					{profileGroups.map((group, groupIdx) => {
						const hasHeader = profileGroups.length > 1;
						const collapsed = hasHeader && collapsedGroups.has(group.key);

						return (
							<SortableGroup
								key={group.key}
								group={group}
								hasHeader={hasHeader}
								hasGap={groupIdx > 0}
								collapsed={collapsed}
								onToggleGroup={onToggleGroup}
								t={t}
							>
								{group.profiles.map((p) => {
									const connected = isProfileConnected(p.id);
									const connecting = isProfileConnecting(p.id);
									const ps = profileSessionMap.get(p.id);
									const hasSessions = (ps?.length ?? 0) > 0;
									const globalIdx = filteredProfiles.findIndex((fp) => fp.id === p.id);

									return (
										<SortableProfileCard
											key={p.id}
											profile={p}
											connected={connected}
											connecting={connecting}
											hasSessions={hasSessions}
											isExpanded={expandedProfiles.has(p.id)}
											profileSessions={ps}
											activeSessionId={activeSessionId}
											onProfileClick={onProfileClick}
											onConnect={onConnect}
											onEditProfile={onEditProfile}
											onDeleteClick={onDeleteClick}
											onSetActiveSession={onSetActiveSession}
											onDisconnect={onDisconnect}
											t={t}
											connectingLabel={t("sidebar.connecting")}
											connectLabel={t("sidebar.connect")}
											isFocused={focusedIndex === globalIdx}
										/>
									);
								})}
							</SortableGroup>
						);
					})}
				</SortableContext>
			</DndContext>
		</div>
	);
}
