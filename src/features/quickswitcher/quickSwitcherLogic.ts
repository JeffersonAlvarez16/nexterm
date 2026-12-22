// features/quickswitcher/quickSwitcherLogic.ts — Quick switcher item model
//
// Pure helpers behind the quick switcher: build the ordered item list
// (open sessions first, then profiles) and narrow
// it with a subsequence match over the visible text.

import type { SessionEntry } from "../../stores/sessionStore";
import type { ConnectionProfile } from "../../lib/types";

export type QuickSwitcherStatus = "connected" | "connecting" | "disconnected";

export interface QuickSwitcherSessionItem {
	kind: "session";
	/** Unique across the whole list; sessions and profiles may share an id. */
	key: string;
	sessionId: string;
	label: string;
	detail: string;
	folder?: string;
	status: QuickSwitcherStatus;
	active: boolean;
}

export interface QuickSwitcherProfileItem {
	kind: "profile";
	key: string;
	profileId: string;
	label: string;
	detail: string;
	folder?: string;
}

export type QuickSwitcherItem =
	| QuickSwitcherSessionItem
	| QuickSwitcherProfileItem;

export function sessionStatus(session: SessionEntry): QuickSwitcherStatus {
	const { state } = session;
	if (state === "connected") return "connected";
	if (state === "connecting" || state === "authenticating") return "connecting";
	return "disconnected";
}

function profileDetail(profile: ConnectionProfile): string {
	const defaultUser =
		profile.users.find((user) => user.isDefault) ?? profile.users[0];
	const host = `${profile.host}:${profile.port}`;
	return defaultUser ? `${defaultUser.username}@${host}` : host;
}

export function buildQuickSwitcherItems(
	sessions: Iterable<SessionEntry>,
	profiles: ConnectionProfile[],
	activeSessionId: string | null,
): QuickSwitcherItem[] {
	const sessionItems: QuickSwitcherSessionItem[] = [];
	const profilesById = new Map(profiles.map((profile) => [profile.id, profile]));

	for (const session of sessions) {
		sessionItems.push({
			kind: "session",
			key: `session:${session.id}`,
			sessionId: session.id,
			label: session.displayName ?? session.profileName,
			detail: `${session.username}@${session.host}`,
			folder: profilesById.get(session.profileId)?.folder,
			status: sessionStatus(session),
			active: session.id === activeSessionId,
		});
	}

	const profileItems: QuickSwitcherProfileItem[] = profiles.map((profile) => ({
		kind: "profile",
		key: `profile:${profile.id}`,
		profileId: profile.id,
		label: profile.name,
		detail: profileDetail(profile),
		folder: profile.folder,
	}));

	return [...sessionItems, ...profileItems];
}

/** True when every character of `query` appears in `text`, in order. */
export function matchesQuery(text: string, query: string): boolean {
	const haystack = text.toLowerCase();
	const needle = query.toLowerCase();
	let cursor = 0;
	for (const char of needle) {
		const found = haystack.indexOf(char, cursor);
		if (found === -1) return false;
		cursor = found + 1;
	}
	return true;
}

export function filterQuickSwitcherItems(
	items: QuickSwitcherItem[],
	query: string,
): QuickSwitcherItem[] {
	const trimmed = query.trim();
	if (!trimmed) return items;
	return items.filter((item) =>
		matchesQuery(`${item.label} ${item.detail}`, trimmed) ||
		Boolean(item.folder && matchesQuery(item.folder, trimmed)),
	);
}
