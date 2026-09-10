// features/quickswitcher/quickSwitcherLogic.ts — Quick switcher item model
//
// Pure helpers behind the Cmd/Ctrl+P palette: build the ordered item list
// (open sessions first, then profiles that can still be connected) and narrow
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
	status: QuickSwitcherStatus;
}

export interface QuickSwitcherProfileItem {
	kind: "profile";
	key: string;
	profileId: string;
	label: string;
	detail: string;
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
	let activeProfileId: string | null = null;

	for (const session of sessions) {
		if (session.id === activeSessionId) activeProfileId = session.profileId;
		sessionItems.push({
			kind: "session",
			key: `session:${session.id}`,
			sessionId: session.id,
			label: session.profileName,
			detail: `${session.username}@${session.host}`,
			status: sessionStatus(session),
		});
	}

	const profileItems: QuickSwitcherProfileItem[] = profiles
		.filter((profile) => profile.id !== activeProfileId)
		.map((profile) => ({
			kind: "profile",
			key: `profile:${profile.id}`,
			profileId: profile.id,
			label: profile.name,
			detail: profileDetail(profile),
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
		matchesQuery(`${item.label} ${item.detail}`, trimmed),
	);
}
