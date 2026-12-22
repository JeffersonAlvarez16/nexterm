// features/quickswitcher/quickSwitcherLogic.test.ts — item model for the palette

import { describe, it, expect } from "vitest";
import {
	buildQuickSwitcherItems,
	filterQuickSwitcherItems,
	matchesQuery,
	sessionStatus,
} from "./quickSwitcherLogic";
import type { SessionEntry } from "../../stores/sessionStore";
import type { ConnectionProfile, SessionState } from "../../lib/types";

function makeSession(
	id: string,
	overrides: Partial<SessionEntry> = {},
): SessionEntry {
	return {
		id,
		profileId: `p-${id}`,
		profileName: `Profile ${id}`,
		host: `${id}.example.com`,
		userId: `u-${id}`,
		username: "root",
		port: 22,
		connectedAt: 0,
		state: "connected",
		terminals: [],
		activeTerminalId: null,
		...overrides,
	};
}

function makeProfile(
	id: string,
	overrides: Partial<ConnectionProfile> = {},
): ConnectionProfile {
	return {
		id,
		name: `Profile ${id}`,
		host: `${id}.example.com`,
		port: 22,
		users: [
			{
				id: `u-${id}`,
				username: "deploy",
				authMethod: { type: "password" },
				isDefault: true,
			},
		],
		tunnels: [],
		createdAt: "2024-01-01T00:00:00.000Z",
		updatedAt: "2024-01-01T00:00:00.000Z",
		...overrides,
	};
}

describe("sessionStatus", () => {
	it("maps every session state to a display status", () => {
		const cases: Array<[SessionState, string]> = [
			["connected", "connected"],
			["connecting", "connecting"],
			["authenticating", "connecting"],
			["disconnected", "disconnected"],
			[{ error: { message: "boom" } }, "disconnected"],
		];
		for (const [state, expected] of cases) {
			expect(sessionStatus(makeSession("s", { state }))).toBe(expected);
		}
	});
});

describe("buildQuickSwitcherItems", () => {
	it("lists open sessions before profiles", () => {
		const items = buildQuickSwitcherItems(
			[makeSession("s1")],
			[makeProfile("p2")],
			null,
		);
		expect(items.map((i) => i.kind)).toEqual(["session", "profile"]);
	});

	it("labels a session with its profile name and user@host", () => {
		const [item] = buildQuickSwitcherItems(
			[makeSession("s1", { profileName: "Prod DB", username: "ana" })],
			[],
			null,
		);
		expect(item).toMatchObject({
			kind: "session",
			sessionId: "s1",
			label: "Prod DB",
			detail: "ana@s1.example.com",
			status: "connected",
		});
	});

	it("keeps the active session first without hiding its underlying profile", () => {
		const session = makeSession("s1", { profileId: "p1" });
		const items = buildQuickSwitcherItems(
			[session],
			[makeProfile("p1"), makeProfile("p2")],
			"s1",
		);
		const profileItems = items.filter((i) => i.kind === "profile");
		expect(items[0]).toMatchObject({ sessionId: "s1", active: true });
		expect(profileItems).toMatchObject([{ profileId: "p1" }, { profileId: "p2" }]);
	});

	it("keeps every profile when no session is active", () => {
		const items = buildQuickSwitcherItems(
			[makeSession("s1", { profileId: "p1" })],
			[makeProfile("p1"), makeProfile("p2")],
			null,
		);
		expect(items.filter((i) => i.kind === "profile")).toHaveLength(2);
	});

	it("falls back to the first user when none is marked default", () => {
		const profile = makeProfile("p1", {
			users: [
				{ id: "u1", username: "ops", authMethod: { type: "password" } },
				{ id: "u2", username: "root", authMethod: { type: "password" } },
			],
		});
		const items = buildQuickSwitcherItems([], [profile], null);
		expect(items[0]?.detail).toBe("ops@p1.example.com:22");
	});

	it("uses the bare host when a profile has no users", () => {
		const profile = makeProfile("p1", { users: [] });
		const items = buildQuickSwitcherItems([], [profile], null);
		expect(items[0]?.detail).toBe("p1.example.com:22");
	});

	it("returns an empty list with no sessions and no profiles", () => {
		expect(buildQuickSwitcherItems([], [], null)).toEqual([]);
	});

	it("gives sessions and profiles distinct keys even on colliding ids", () => {
		const items = buildQuickSwitcherItems(
			[makeSession("x")],
			[makeProfile("x")],
			null,
		);
		expect(new Set(items.map((i) => i.key)).size).toBe(2);
	});
});

describe("matchesQuery", () => {
	it("matches an in-order subsequence", () => {
		expect(matchesQuery("Prod Database", "pdb")).toBe(true);
	});

	it("ignores case", () => {
		expect(matchesQuery("Prod Database", "PROD")).toBe(true);
	});

	it("rejects characters out of order", () => {
		expect(matchesQuery("Prod Database", "bp")).toBe(false);
	});

	it("rejects characters that are absent", () => {
		expect(matchesQuery("Prod Database", "pz")).toBe(false);
	});

	it("does not reuse a single character for repeats", () => {
		expect(matchesQuery("abc", "aa")).toBe(false);
	});
});

describe("filterQuickSwitcherItems", () => {
	const items = buildQuickSwitcherItems(
		[makeSession("s1", { profileName: "Prod DB", username: "ana" })],
		[makeProfile("p2", { name: "Staging" })],
		null,
	);

	it("returns everything for a blank query", () => {
		expect(filterQuickSwitcherItems(items, "   ")).toHaveLength(2);
	});

	it("narrows to matching items", () => {
		const filtered = filterQuickSwitcherItems(items, "stag");
		expect(filtered).toHaveLength(1);
		expect(filtered[0]?.label).toBe("Staging");
	});

	it("matches on the detail line too", () => {
		const filtered = filterQuickSwitcherItems(items, "ana@");
		expect(filtered).toHaveLength(1);
		expect(filtered[0]?.label).toBe("Prod DB");
	});

	it("preserves the session-before-profile order", () => {
		expect(filterQuickSwitcherItems(items, "a").map((i) => i.kind)).toEqual([
			"session",
			"profile",
		]);
	});

	it("returns nothing when no item matches", () => {
		expect(filterQuickSwitcherItems(items, "zzzz")).toEqual([]);
	});
});
