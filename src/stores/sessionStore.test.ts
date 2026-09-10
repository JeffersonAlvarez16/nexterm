// sessionStore.test.ts — renameTerminalTab reducer coverage

import { describe, it, expect, beforeEach } from "vitest";
import { useSessionStore, type SessionEntry } from "./sessionStore";

function makeSession(id: string): SessionEntry {
	return {
		id,
		profileId: "profile-1",
		profileName: "Test",
		host: "10.0.0.1:22",
		userId: "user-1",
		username: "admin",
		port: 22,
		connectedAt: Date.now(),
		state: "connected",
		terminals: [
			{ id: "term-1", label: "Terminal 1", sessionId: id, reactKey: "rk-1" },
			{ id: "term-2", label: "Terminal 2", sessionId: id, reactKey: "rk-2" },
		],
		activeTerminalId: "term-1",
	};
}

describe("sessionStore — renameTerminalTab", () => {
	beforeEach(() => {
		useSessionStore.setState({
			sessions: new Map([["s1", makeSession("s1")]]),
			activeSessionId: "s1",
		});
	});

	const getLabels = () =>
		useSessionStore
			.getState()
			.sessions.get("s1")!
			.terminals.map((t) => t.label);

	it("renames only the targeted terminal", () => {
		useSessionStore.getState().renameTerminalTab("s1", "term-1", "build server");
		expect(getLabels()).toEqual(["build server", "Terminal 2"]);
	});

	it("trims surrounding whitespace", () => {
		useSessionStore.getState().renameTerminalTab("s1", "term-2", "  logs  ");
		expect(getLabels()).toEqual(["Terminal 1", "logs"]);
	});

	it("rejects a blank label", () => {
		useSessionStore.getState().renameTerminalTab("s1", "term-1", "   ");
		expect(getLabels()).toEqual(["Terminal 1", "Terminal 2"]);
	});

	it("is a no-op for an unknown session", () => {
		const before = useSessionStore.getState().sessions;
		useSessionStore.getState().renameTerminalTab("nope", "term-1", "x");
		expect(useSessionStore.getState().sessions).toBe(before);
	});

	it("is a no-op for an unknown terminal id", () => {
		useSessionStore.getState().renameTerminalTab("s1", "term-9", "x");
		expect(getLabels()).toEqual(["Terminal 1", "Terminal 2"]);
	});
});
