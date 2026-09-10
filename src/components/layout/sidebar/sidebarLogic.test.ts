// sidebarLogic.test.ts — Pure sidebar helpers

import { describe, it, expect } from "vitest";
import {
	computeReorderedGroupKeys,
	computeReorderedIds,
	filterProfiles,
	fromGroupDndId,
	formatElapsed,
	getSessionStateKey,
	isDeadSession,
	isLiveSessionState,
	mergeGroupOrder,
	middleEllipsis,
	orderGroups,
	toGroupDndId,
} from "./sidebarLogic";
import type { ConnectionProfile } from "../../../lib/types";
import type { ProfileGroup } from "../sidebarGrouping";

function profile(
	id: string,
	name: string,
	host: string,
	user = "root",
): ConnectionProfile {
	return {
		id,
		name,
		host,
		port: 22,
		users: [
			{
				id: `${id}-u`,
				username: user,
				isDefault: true,
				authMethod: { type: "password" },
			},
		],
		tunnels: [],
		createdAt: "2026-01-01T00:00:00.000Z",
		updatedAt: "2026-01-01T00:00:00.000Z",
	};
}

describe("middleEllipsis", () => {
	it("leaves short strings untouched", () => {
		expect(middleEllipsis("root@host:22", 30)).toBe("root@host:22");
	});

	it("keeps the :port suffix visible when truncating", () => {
		const out = middleEllipsis("deploy@very-long-hostname.example.com:2222", 32);
		expect(out.endsWith(":2222")).toBe(true);
		expect(out).toContain("…");
		expect(out).toHaveLength(32);
	});

	it("falls back to a tail cut when the port leaves no room for the host", () => {
		expect(middleEllipsis("abcdefghij:123456", 8)).toBe("abcdefg…");
	});
});

describe("formatElapsed", () => {
	const now = Date.now();

	it("reports seconds under a minute", () => {
		expect(formatElapsed(now - 5_000)).toBe("5s");
	});

	it("reports minutes under an hour", () => {
		expect(formatElapsed(now - 90_000)).toBe("1m");
	});

	it("reports hours beyond that", () => {
		expect(formatElapsed(now - 7_200_000)).toBe("2h");
	});
});

describe("session state predicates", () => {
	it("maps each state to its i18n key", () => {
		expect(getSessionStateKey("connected")).toBe("session.connected");
		expect(getSessionStateKey("connecting")).toBe("session.connecting");
		expect(getSessionStateKey("authenticating")).toBe("session.authenticating");
		expect(getSessionStateKey("disconnected")).toBe("session.disconnected");
		expect(getSessionStateKey({ error: { message: "boom" } })).toBe(
			"session.error",
		);
	});

	it("treats disconnected and errored sessions as dead", () => {
		expect(isDeadSession("disconnected")).toBe(true);
		expect(isDeadSession({ error: { message: "boom" } })).toBe(true);
		expect(isDeadSession("connected")).toBe(false);
	});

	it("treats negotiating and established sessions as live", () => {
		expect(isLiveSessionState("connected")).toBe(true);
		expect(isLiveSessionState("connecting")).toBe(true);
		expect(isLiveSessionState("authenticating")).toBe(true);
		expect(isLiveSessionState("disconnected")).toBe(false);
		expect(isLiveSessionState({ error: { message: "boom" } })).toBe(false);
	});
});

describe("filterProfiles", () => {
	const profiles = [
		profile("a", "Prod box", "prod.example.com", "deploy"),
		profile("b", "Staging", "stage.internal", "admin"),
	];

	it("returns everything for a blank query", () => {
		expect(filterProfiles(profiles, "   ")).toBe(profiles);
	});

	it("matches on name, host, or username, case-insensitively", () => {
		expect(filterProfiles(profiles, "PROD").map((p) => p.id)).toEqual(["a"]);
		expect(filterProfiles(profiles, "internal").map((p) => p.id)).toEqual(["b"]);
		expect(filterProfiles(profiles, "deploy").map((p) => p.id)).toEqual(["a"]);
		expect(filterProfiles(profiles, "nothing")).toEqual([]);
	});
});

describe("computeReorderedIds", () => {
	const profiles = [
		profile("a", "A", "a.host"),
		profile("b", "B", "b.host"),
		profile("c", "C", "c.host"),
	];

	it("moves the dragged id to the drop position", () => {
		expect(computeReorderedIds(profiles, profiles, "a", "c", false)).toEqual([
			"b",
			"c",
			"a",
		]);
	});

	it("returns null when either id is not in the visible list", () => {
		expect(computeReorderedIds(profiles, profiles, "a", "zz", false)).toBeNull();
	});

	it("splices a filtered reorder back into the full profile order", () => {
		const filtered = [profiles[0]!, profiles[2]!];
		expect(computeReorderedIds(profiles, filtered, "a", "c", true)).toEqual([
			"c",
			"b",
			"a",
		]);
	});
});

describe("orderGroups", () => {
	function group(key: string): ProfileGroup {
		return { key, profiles: [] };
	}

	it("keeps the natural order when nothing was saved", () => {
		const groups = [group("prod"), group("dev")];
		expect(orderGroups(groups, []).map((g) => g.key)).toEqual(["prod", "dev"]);
	});

	it("applies the saved order", () => {
		const groups = [group("prod"), group("dev"), group("other")];
		expect(
			orderGroups(groups, ["other", "dev", "prod"]).map((g) => g.key),
		).toEqual(["other", "dev", "prod"]);
	});

	it("appends groups missing from the saved order at the end, in natural order", () => {
		const groups = [group("prod"), group("new-a"), group("dev"), group("new-b")];
		expect(orderGroups(groups, ["dev", "prod"]).map((g) => g.key)).toEqual([
			"dev",
			"prod",
			"new-a",
			"new-b",
		]);
	});

	it("ignores saved keys that have no current group", () => {
		const groups = [group("prod"), group("dev")];
		expect(
			orderGroups(groups, ["gone", "dev", "vanished", "prod"]).map((g) => g.key),
		).toEqual(["dev", "prod"]);
	});
});

describe("mergeGroupOrder", () => {
	it("keeps saved keys with no visible group anchored in place", () => {
		expect(mergeGroupOrder(["a", "empty", "b"], ["b", "a"])).toEqual([
			"b",
			"empty",
			"a",
		]);
	});

	it("appends visible keys the saved order does not know yet", () => {
		expect(mergeGroupOrder(["a"], ["new", "a"])).toEqual(["new", "a"]);
	});

	it("returns the visible order when the saved order is empty", () => {
		expect(mergeGroupOrder([], ["b", "a"])).toEqual(["b", "a"]);
	});
});

describe("group drag ids", () => {
	it("round-trips a group key through the namespaced dnd id", () => {
		expect(fromGroupDndId(toGroupDndId("prod"))).toBe("prod");
	});

	it("returns null for a profile id", () => {
		expect(fromGroupDndId("p1")).toBeNull();
	});
});

describe("computeReorderedGroupKeys", () => {
	const keys = ["a", "b", "c"];

	it("moves the dragged group to the drop position", () => {
		expect(computeReorderedGroupKeys(keys, "a", "c")).toEqual(["b", "c", "a"]);
	});

	it("returns null when the drop changes nothing", () => {
		expect(computeReorderedGroupKeys(keys, "a", "a")).toBeNull();
	});

	it("returns null when a key is unknown", () => {
		expect(computeReorderedGroupKeys(keys, "a", "zz")).toBeNull();
	});
});
