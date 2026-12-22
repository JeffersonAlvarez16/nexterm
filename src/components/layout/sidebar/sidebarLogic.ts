// components/layout/sidebar/sidebarLogic.ts — Pure helpers for the sidebar
//
// Everything here is free of React and of store access so it can be unit tested
// in isolation from the rendering tree.

import type { TranslationKey } from "../../../lib/i18n";
import type { SessionEntry } from "../../../stores/sessionStore";
import type { ConnectionProfile } from "../../../lib/types";
import type { ProfileGroup } from "../sidebarGrouping";

export type Translate = (
	key: TranslationKey,
	params?: Record<string, string | number>,
) => string;

// ─── Middle-ellipsis helper ───────────────────────────────
// CSS text-overflow: ellipsis drops the END (port disappears).
// This splits host:port so the port is always visible.
export function middleEllipsis(str: string, maxLen = 30): string {
	if (str.length <= maxLen) return str;
	// Try to preserve the :port suffix
	const portMatch = str.match(/:(\d+)$/);
	if (portMatch) {
		const portSuffix = portMatch[0]; // e.g. ":22"
		const host = str.slice(0, str.length - portSuffix.length);
		const availableForHost = maxLen - portSuffix.length - 1; // 1 for ellipsis
		if (availableForHost > 4) {
			return host.slice(0, availableForHost) + "…" + portSuffix;
		}
	}
	return str.slice(0, maxLen - 1) + "…";
}

// ─── Session elapsed time ─────────────────────────────────
export function formatElapsed(connectedAt: number): string {
	const ms = Date.now() - connectedAt;
	const s = Math.floor(ms / 1000);
	if (s < 60) return `${s}s`;
	const m = Math.floor(s / 60);
	if (m < 60) return `${m}m`;
	const h = Math.floor(m / 60);
	return `${h}h`;
}

export function getSessionStateKey(
	state: SessionEntry["state"],
): TranslationKey {
	if (state === "connected") return "session.connected";
	if (state === "connecting") return "session.connecting";
	if (state === "authenticating") return "session.authenticating";
	if (state === "disconnected") return "session.disconnected";
	return "session.error";
}

// A session whose transport is gone. It stays listed so the user can reach it
// again and either reconnect or close it deliberately.
export function isDeadSession(state: SessionEntry["state"]): boolean {
	return state === "disconnected" || typeof state === "object";
}

// A session that still holds (or is negotiating) a transport.
export function isLiveSessionState(state: SessionEntry["state"]): boolean {
	return (
		state === "connected" || state === "connecting" || state === "authenticating"
	);
}

// ─── Search filter ────────────────────────────────────────
export function formatEndpoint(host: string, port: number, username?: string): string {
	return `${username === undefined ? "" : `${username || "?"}@`}${host}:${port}`;
}

function searchMatcher(query: string) {
	const q = query.trim() ? query.toLowerCase() : "";
	return (value: string) => value.toLowerCase().includes(q);
}

type SearchMatcher = ReturnType<typeof searchMatcher>;

function matchesProfile(profile: ConnectionProfile, matches: SearchMatcher) {
	return matches(profile.name) || matches(formatEndpoint(profile.host, profile.port));
}

function matchesSession(session: SessionEntry, matches: SearchMatcher) {
	return Boolean(session.displayName && matches(session.displayName)) ||
		matches(formatEndpoint(session.host, session.port, session.username)) ||
		(session.state === "connected" && matches(formatElapsed(session.connectedAt)));
}

export function filterProfiles(
	profiles: ConnectionProfile[],
	query: string,
	profileSessions?: ReadonlyMap<string, readonly SessionEntry[]>,
): ConnectionProfile[] {
	if (!query.trim()) return profiles;
	const matches = searchMatcher(query);
	return profiles.filter(
		(p) =>
			matchesProfile(p, matches) ||
			p.users.some((u) => matches(formatEndpoint(p.host, p.port, u.username))) ||
			profileSessions?.get(p.id)?.some((s) => matchesSession(s, matches)),
	);
}

export function filterLiveSessions(
	sessions: Iterable<SessionEntry>,
	profiles: readonly ConnectionProfile[],
	query: string,
) {
	const matches = searchMatcher(query);
	const profilesById = new Map(profiles.map((profile) => [profile.id, profile]));
	const rows: { session: SessionEntry; profile?: ConnectionProfile }[] = [];
	for (const session of sessions) {
		if (!isLiveSessionState(session.state)) continue;
		const profile = profilesById.get(session.profileId);
		const matchesProfileNameOrHost = profile
			? matchesProfile(profile, matches)
			: matches(session.profileName);
		if (matchesProfileNameOrHost || matchesSession(session, matches)) {
			rows.push({ session, profile });
		}
	}
	return rows;
}

// ─── Group order ──────────────────────────────────────────
// Applies the user's saved group order to the freshly built groups. Groups the
// saved order does not know about (new folders) keep their natural order at the
// end; saved keys with no matching group are ignored here and left untouched in
// storage, so an emptied folder recovers its slot when it fills up again.
export function orderGroups(
	groups: ProfileGroup[],
	savedOrder: string[],
): ProfileGroup[] {
	if (savedOrder.length === 0) return groups;

	const remaining = new Map(groups.map((g) => [g.key, g]));
	const ordered: ProfileGroup[] = [];
	for (const key of savedOrder) {
		const group = remaining.get(key);
		if (!group) continue;
		ordered.push(group);
		remaining.delete(key);
	}
	return [...ordered, ...remaining.values()];
}

// Merges a reordered set of visible group keys into the saved order, keeping the
// saved keys that are not currently visible anchored to their neighbours.
export function mergeGroupOrder(
	savedOrder: string[],
	visibleOrder: string[],
): string[] {
	const visible = new Set(visibleOrder);
	let next = 0;
	const merged = savedOrder.map((key) =>
		visible.has(key) ? (visibleOrder[next++] as string) : key,
	);
	return [...merged, ...visibleOrder.slice(next)];
}

// ─── Drag reorder ─────────────────────────────────────────
// Maps a drop inside the (possibly filtered) visible list back onto the full
// profile order. Returns null when the drop changes nothing.
// Group headers and profile cards share one DndContext, so group sortable ids
// are namespaced to keep them from colliding with profile ids.
const GROUP_DND_PREFIX = "group:";

export function toGroupDndId(groupKey: string): string {
	return `${GROUP_DND_PREFIX}${groupKey}`;
}

export function fromGroupDndId(dndId: string): string | null {
	return dndId.startsWith(GROUP_DND_PREFIX)
		? dndId.slice(GROUP_DND_PREFIX.length)
		: null;
}

// Returns the group keys after moving `activeKey` onto `overKey`'s slot, or null
// when the drop changes nothing.
export function computeReorderedGroupKeys(
	groupKeys: string[],
	activeKey: string,
	overKey: string,
): string[] | null {
	const oldIndex = groupKeys.indexOf(activeKey);
	const newIndex = groupKeys.indexOf(overKey);
	if (oldIndex === -1 || newIndex === -1 || oldIndex === newIndex) return null;

	const next = [...groupKeys];
	next.splice(oldIndex, 1);
	next.splice(newIndex, 0, activeKey);
	return next;
}

export function computeReorderedIds(
	profiles: ConnectionProfile[],
	filteredProfiles: ConnectionProfile[],
	activeId: string,
	overId: string,
	searching: boolean,
): string[] | null {
	const oldIndex = filteredProfiles.findIndex((p) => p.id === activeId);
	const newIndex = filteredProfiles.findIndex((p) => p.id === overId);
	if (oldIndex === -1 || newIndex === -1) return null;

	const filteredIds = filteredProfiles.map((p) => p.id);
	const newFilteredIds = [...filteredIds];
	newFilteredIds.splice(oldIndex, 1);
	newFilteredIds.splice(newIndex, 0, activeId);

	if (!searching) return newFilteredIds;

	let filterIdx = 0;
	return profiles
		.map((p) => (filteredIds.includes(p.id) ? newFilteredIds[filterIdx++] : p.id))
		.filter((id): id is string => id !== undefined);
}
