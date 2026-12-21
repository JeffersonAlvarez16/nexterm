// components/layout/sidebar/ProfileList.tsx — Grouped, drag-sortable profile list

import { useId } from "react";
import {
	DndContext,
	closestCenter,
	KeyboardSensor,
	PointerSensor,
	useSensor,
	useSensors,
	type CollisionDetection,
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
import { isLegacyGroupKey, type ProfileGroup } from "../sidebarGrouping";
import { SortableProfileCard } from "./SortableProfileCard";
import { ChevronIcon, FolderIcon } from "./icons";
import { fromGroupDndId, toGroupDndId, type Translate } from "./sidebarLogic";

const detectDirectoryCollision: CollisionDetection = (args) => {
	const draggingGroup = fromGroupDndId(String(args.active.id)) !== null;
	return closestCenter({
		...args,
		droppableContainers: args.droppableContainers.filter(({ id }) =>
			(fromGroupDndId(String(id)) !== null) === draggingGroup,
		),
	});
};

function SortableGroup({
	group,
	draggable,
	collapsed,
	onToggleGroup,
	t,
	children,
}: {
	group: ProfileGroup;
	draggable: boolean;
	collapsed: boolean;
	onToggleGroup: (key: string) => void;
	t: Translate;
	children: React.ReactNode;
}) {
	const listId = useId();
	const { key, profiles } = group;
	const label = isLegacyGroupKey(key) ? t(`sidebar.group.${key}`) : key;
	const {
		setNodeRef,
		setActivatorNodeRef,
		listeners,
		transform,
		transition,
		isDragging,
	} = useSortable({ id: toGroupDndId(key), disabled: !draggable });

	return (
		<div
			ref={setNodeRef}
			role="listitem"
			style={{ transform: CSS.Transform.toString(transform), transition }}
			className={`lp-group${isDragging ? " lp-group-dragging" : ""}`}
		>
			<button
				type="button"
				ref={setActivatorNodeRef}
				className={`lp-group-header${draggable ? " lp-group-header-draggable" : ""}`}
				onClick={() => onToggleGroup(key)}
				// Pointer-only drag: Enter and Space belong to the folder disclosure.
				onPointerDown={listeners?.onPointerDown as React.PointerEventHandler | undefined}
				aria-expanded={!collapsed}
				aria-controls={listId}
				aria-roledescription={draggable ? t("sidebar.groupDragHint") : undefined}
				title={t(collapsed ? "sidebar.expandGroup" : "sidebar.collapseGroup")}
			>
				<ChevronIcon collapsed={collapsed} />
				<FolderIcon />
				<span className="lp-group-label">{label}</span>{" "}
				<span className="lp-group-count">{profiles.length}</span>
			</button>
			<div id={listId} className="sidebar-folder-profiles" role="list" aria-label={label} hidden={collapsed}>
				{!collapsed && (
					<SortableContext items={profiles.map((p) => p.id)} strategy={verticalListSortingStrategy}>
						{children}
					</SortableContext>
				)}
			</div>
		</div>
	);
}

interface ProfileListProps {
	profileGroups: ProfileGroup[];
	profileSessionMap: Map<string, SessionEntry[]>;
	expandedProfiles: Set<string>;
	collapsedGroups: Set<string>;
	canReorderGroups: boolean;
	onToggleGroup: (key: string) => void;
	focusedProfileId: string | null;
	isProfileConnected: (id: string) => boolean;
	isProfileConnecting: (id: string) => boolean;
	onDragEnd: (event: DragEndEvent) => void;
	onListKeyDown: (e: React.KeyboardEvent<HTMLDivElement>) => void;
	onProfileClick: (id: string) => void;
	onConnect: (id: string, userId?: string) => void;
	onEditProfile: (id: string) => void;
	onDeleteClick: (id: string, name: string) => void;
	onSetActiveSession: (id: string) => void;
	t: Translate;
}

export function ProfileList({
	profileGroups,
	profileSessionMap,
	expandedProfiles,
	collapsedGroups,
	canReorderGroups,
	onToggleGroup,
	focusedProfileId,
	isProfileConnected,
	isProfileConnecting,
	onDragEnd,
	onListKeyDown,
	onProfileClick,
	onConnect,
	onEditProfile,
	onDeleteClick,
	onSetActiveSession,
	t,
}: ProfileListProps) {
	const sensors = useSensors(
		useSensor(PointerSensor, { activationConstraint: { distance: 5 } }),
		useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
	);

	return (
		<div
			className="lp-profile-list"
			role="list"
			tabIndex={0}
			onKeyDown={onListKeyDown}
			aria-label={t("sidebar.profiles")}
		>
			<DndContext sensors={sensors} collisionDetection={detectDirectoryCollision} onDragEnd={onDragEnd}>
				<SortableContext
					items={profileGroups.map((g) => toGroupDndId(g.key))}
					strategy={verticalListSortingStrategy}
				>
					{profileGroups.map((group) => (
						<SortableGroup
							key={group.key}
							group={group}
							draggable={canReorderGroups}
							collapsed={collapsedGroups.has(group.key)}
							onToggleGroup={onToggleGroup}
							t={t}
						>
							{group.profiles.map((profile) => (
								<SortableProfileCard
									key={profile.id}
									profile={profile}
									connected={isProfileConnected(profile.id)}
									connecting={isProfileConnecting(profile.id)}
									isExpanded={expandedProfiles.has(profile.id)}
									profileSessions={profileSessionMap.get(profile.id)}
									onProfileClick={onProfileClick}
									onConnect={onConnect}
									onEditProfile={onEditProfile}
									onDeleteClick={onDeleteClick}
									onSetActiveSession={onSetActiveSession}
									isFocused={focusedProfileId === profile.id}
									t={t}
								/>
							))}
						</SortableGroup>
					))}
				</SortableContext>
			</DndContext>
		</div>
	);
}
