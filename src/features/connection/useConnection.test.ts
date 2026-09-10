// useConnection.test.ts — TDD: disposeSessionTerminals called on disconnect
//
// Bug: disconnect() calls the backend and removeSession() but never calls
// disposeSessionTerminals(), leaving xterm.js Terminals/ResizeObservers alive.
//
// Fix: disconnect() calls disposeSessionTerminals(sessionId) before removeSession().

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { renderHook, act } from "@testing-library/react";
import { createElement, type ReactNode } from "react";
import { I18nProvider } from "../../lib/i18n";

// ─── Mocks ───────────────────────────────────────────────────────────────────

// Track disposeSessionTerminals calls
const mockDisposeSessionTerminals = vi.fn();

// Mock useTerminal — return a spy for disposeSessionTerminals
vi.mock("../terminal/useTerminal", () => ({
	useTerminal: () => ({
		openTerminal: vi.fn(),
		closeTerminal: vi.fn(),
		getTerminal: vi.fn(),
		focusTerminal: vi.fn(),
		reattachTerminal: vi.fn(),
		disposeSessionTerminals: mockDisposeSessionTerminals,
	}),
}));

// Mock tauriInvoke — disconnect command returns void
vi.mock("../../lib/tauri", () => ({
	tauriInvoke: vi.fn().mockResolvedValue(undefined),
	AppError: class AppError extends Error {
		constructor(_cmd: string, msg: string) {
			super(msg);
			this.name = "AppError";
		}

		get isVaultLocked() {
			return this.message.includes("Vault is locked");
		}
	},
}));

// Captured channel instance — populated by the Channel constructor mock.
// Must use a regular function (not arrow) so `new Channel()` works.
let lastChannelInstance: { onmessage: ((msg: unknown) => void) | null } = {
	onmessage: null,
};

// Mock @tauri-apps/api/core
vi.mock("@tauri-apps/api/core", () => {
	// eslint-disable-next-line @typescript-eslint/no-unsafe-function-type
	const ChannelMock: Function = vi.fn(function (this: unknown) {
		lastChannelInstance = { onmessage: null };
		Object.assign(this as object, lastChannelInstance);
		// Proxy onmessage so assignments on `this` update lastChannelInstance
		Object.defineProperty(this, "onmessage", {
			set(v: ((msg: unknown) => void) | null) {
				lastChannelInstance.onmessage = v;
			},
			get() {
				return lastChannelInstance.onmessage;
			},
			configurable: true,
		});
	});
	return {
		Channel: ChannelMock,
		invoke: vi.fn().mockResolvedValue(undefined),
	};
});

// ─── Store reset ──────────────────────────────────────────────────────────────

import { useSessionStore } from "../../stores/sessionStore";
import type { SessionEntry } from "../../stores/sessionStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";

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
		terminals: [],
		activeTerminalId: null,
	};
}

function resetStore() {
	useSessionStore.setState({
		sessions: new Map(),
		activeSessionId: null,
	});
	useWorkspaceStore.setState({ openSessions: [] });
}

// useConnection reads translated connect errors, so it needs the i18n context.
function renderConnection(options?: { onVaultLocked?: () => void }) {
	return renderHook(() => useConnection(options), {
		wrapper: ({ children }: { children: ReactNode }) =>
			createElement(I18nProvider, null, children),
	});
}

// ─── Import hook AFTER mocks ──────────────────────────────────────────────────
import { useConnection } from "./useConnection";

// ─── Tests ───────────────────────────────────────────────────────────────────

describe("useConnection — disposeSessionTerminals called on disconnect", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		resetStore();
	});

	it("calls disposeSessionTerminals(sessionId) when disconnect() is invoked", async () => {
		// Seed the session store so removeSession has something to remove
		const sessionId = "test-session-id";
		const session = makeSession(sessionId);
		useSessionStore.setState({
			sessions: new Map([[sessionId, session]]),
			activeSessionId: sessionId,
		});

		const { result } = renderConnection();

		await act(async () => {
			await result.current.disconnect(sessionId);
		});

		// The fix: disposeSessionTerminals MUST be called with the sessionId
		expect(mockDisposeSessionTerminals).toHaveBeenCalledWith(sessionId);
		expect(mockDisposeSessionTerminals).toHaveBeenCalledTimes(1);
	});

	it("calls disposeSessionTerminals before removeSession (dispose first)", async () => {
		const sessionId = "test-session-id-2";
		const session = makeSession(sessionId);
		useSessionStore.setState({
			sessions: new Map([[sessionId, session]]),
			activeSessionId: sessionId,
		});

		const callOrder: string[] = [];

		mockDisposeSessionTerminals.mockImplementation(() => {
			callOrder.push("disposeSessionTerminals");
		});

		// Spy on removeSession by watching the store's sessions map
		const originalRemoveSession = useSessionStore.getState().removeSession;
		useSessionStore.setState({
			removeSession: (id: string) => {
				callOrder.push("removeSession");
				originalRemoveSession(id);
			},
		});

		const { result } = renderConnection();

		await act(async () => {
			await result.current.disconnect(sessionId);
		});

		expect(callOrder[0]).toBe("disposeSessionTerminals");
		expect(callOrder[1]).toBe("removeSession");
	});
});

// ─── BLOCKER #1 & #2: helpers ────────────────────────────────────────────────
//
// The global Channel mock (above) captures each new instance in lastChannelInstance.
// connect() assigns onEvent.onmessage = handler; we then fire events through that.

import { useProfileStore } from "../../stores/profileStore";
import type { ConnectionProfile } from "../../lib/types";

function makeProfile(id: string): ConnectionProfile {
	return {
		id,
		name: "Test Profile",
		host: "10.0.0.1",
		port: 22,
		users: [
			{
				id: "user-1",
				username: "admin",
				authMethod: { type: "password" },
				isDefault: true,
			},
		],
		startupCommands: [],
		tunnels: [],
		createdAt: new Date().toISOString(),
		updatedAt: new Date().toISOString(),
	};
}

function seedProfile(id: string) {
	useProfileStore.setState({ profiles: [makeProfile(id)] });
}

async function startConnect(
	result: { current: ReturnType<typeof useConnection> },
	profileId: string,
) {
	await act(async () => {
		await result.current.connect(profileId);
	});
}

function fireChannelEvent(msg: unknown) {
	lastChannelInstance.onmessage?.(msg);
}

// ─── BLOCKER #1: keyboardInteractiveChallenge event ──────────────────────────

describe("useConnection — keyboardInteractiveChallenge event and respondMfa", () => {
	beforeEach(() => {
		mockDisposeSessionTerminals.mockClear();
		vi.mocked(tauriInvoke).mockClear();
		vi.mocked(tauriInvoke).mockResolvedValue("session-mfa-1" as never);
		resetStore();
	});

	it("sets mfaChallenge when keyboardInteractiveChallenge event fires", async () => {
		const profileId = "profile-mfa";
		seedProfile(profileId);

		const { result } = renderConnection();
		await startConnect(result, profileId);

		const sessionId = "s1";
		act(() => {
			fireChannelEvent({
				event: "keyboardInteractiveChallenge",
				data: {
					sessionId,
					name: "MFA",
					instruction: "",
					prompts: [{ text: "Code:", echo: false }],
					round: 1,
				},
			});
		});

		expect(result.current.mfaChallenge).not.toBeNull();
		expect(result.current.mfaChallenge?.sessionId).toBe(sessionId);
		expect(result.current.mfaChallenge?.prompts).toHaveLength(1);
	});

	it("respondMfa calls tauriInvoke with nested responses shape and clears mfaChallenge", async () => {
		const profileId = "profile-mfa-2";
		seedProfile(profileId);

		const { result } = renderConnection();
		await startConnect(result, profileId);

		const sessionId = "s1";
		act(() => {
			fireChannelEvent({
				event: "keyboardInteractiveChallenge",
				data: {
					sessionId,
					name: "MFA",
					instruction: "",
					prompts: [{ text: "Code:", echo: false }],
					round: 1,
				},
			});
		});

		expect(result.current.mfaChallenge).not.toBeNull();

		await act(async () => {
			result.current.respondMfa(["123"]);
		});

		const mockInvoke = vi.mocked(tauriInvoke);
		const mfaCalls = mockInvoke.mock.calls.filter(
			([cmd]) => cmd === "respond_keyboard_interactive_challenge",
		);
		expect(mfaCalls).toHaveLength(1);
		expect(mfaCalls[0]![1]).toMatchObject({
			sessionId,
			responses: { responses: ["123"] },
		});

		expect(result.current.mfaChallenge).toBeNull();
	});
});

// ─── BLOCKER #2: server-initiated disconnect keeps a reconnectable tab ───────

describe("useConnection — server-initiated disconnect keeps the session tab", () => {
	const WORKSPACE_KEY = "profile-1:user-1";

	function seedLiveSession(sessionId: string) {
		const session: SessionEntry = {
			...makeSession(sessionId),
			terminals: [
				{
					id: "terminal-1",
					label: "Terminal 1",
					sessionId,
					reactKey: "react-1",
				},
			],
			activeTerminalId: "terminal-1",
		};
		useSessionStore.setState((s) => ({
			sessions: new Map([...s.sessions, [sessionId, session]]),
			activeSessionId: sessionId,
		}));
		useWorkspaceStore.setState({ openSessions: [WORKSPACE_KEY] });
	}

	beforeEach(() => {
		mockDisposeSessionTerminals.mockClear();
		vi.mocked(tauriInvoke).mockClear();
		vi.mocked(tauriInvoke).mockResolvedValue("session-srv-disc" as never);
		resetStore();
	});

	it("disposes terminals but preserves the entry on stateChanged disconnected", async () => {
		const profileId = "profile-disc-1";
		seedProfile(profileId);

		const sessionId = "session-disconnect";
		seedLiveSession(sessionId);

		const { result } = renderConnection();
		await startConnect(result, profileId);

		act(() => {
			fireChannelEvent({
				event: "stateChanged",
				data: { sessionId, state: "disconnected" },
			});
		});

		expect(mockDisposeSessionTerminals).toHaveBeenCalledWith(sessionId);

		const entry = useSessionStore.getState().sessions.get(sessionId);
		expect(entry).toBeDefined();
		expect(entry!.state).toBe("disconnected");
		expect(entry!.terminals).toEqual([]);
		expect(entry!.activeTerminalId).toBeNull();
	});

	it("preserves the entry and its error state on stateChanged error object", async () => {
		const profileId = "profile-disc-2";
		seedProfile(profileId);

		const sessionId = "session-error";
		seedLiveSession(sessionId);

		const { result } = renderConnection();
		await startConnect(result, profileId);

		act(() => {
			fireChannelEvent({
				event: "stateChanged",
				data: { sessionId, state: { error: { message: "Connection reset" } } },
			});
		});

		expect(mockDisposeSessionTerminals).toHaveBeenCalledWith(sessionId);

		const entry = useSessionStore.getState().sessions.get(sessionId);
		expect(entry).toBeDefined();
		expect(entry!.state).toEqual({ error: { message: "Connection reset" } });
		expect(entry!.terminals).toEqual([]);
	});

	it("keeps the persisted openSessions key so restore still covers the session", async () => {
		const profileId = "profile-disc-3";
		seedProfile(profileId);

		const sessionId = "session-keep-key";
		seedLiveSession(sessionId);

		const { result } = renderConnection();
		await startConnect(result, profileId);

		act(() => {
			fireChannelEvent({
				event: "stateChanged",
				data: { sessionId, state: "disconnected" },
			});
		});

		expect(useWorkspaceStore.getState().openSessions).toContain(WORKSPACE_KEY);
	});

	it("still fully removes the session on an explicit disconnect", async () => {
		const sessionId = "session-explicit";
		seedLiveSession(sessionId);

		const { result } = renderConnection();

		await act(async () => {
			await result.current.disconnect(sessionId);
		});

		expect(useSessionStore.getState().sessions.has(sessionId)).toBe(false);
		expect(useWorkspaceStore.getState().openSessions).not.toContain(
			WORKSPACE_KEY,
		);
	});
});

// ─── Session restore must not clobber a pending password prompt ──────────────

describe("useConnection — waitForPendingPassword gates sequential restores", () => {
	const RESTORE_KEYS = ["profile-a", "profile-b"];

	function seedRestoreProfiles() {
		useProfileStore.setState({
			profiles: RESTORE_KEYS.map((id) => makeProfile(id)),
		});
	}

	// Records every connect the hook issues so we can assert ordering.
	function mockPasswordRequiredFor(profileId: string): string[] {
		const calls: string[] = [];
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd !== "connect") return undefined as never;
			const payload = args as { profileId: string; password?: string | null };
			calls.push(payload.profileId);
			if (payload.profileId === profileId && !payload.password) {
				throw new Error("Password or passphrase required");
			}
			return `session-${payload.profileId}` as never;
		});
		return calls;
	}

	// Mirrors App.tsx's restore loop: connect, then wait out any password prompt.
	function runRestoreLoop(result: {
		current: ReturnType<typeof useConnection>;
	}) {
		const state = { done: false };
		const promise = (async () => {
			for (const profileId of RESTORE_KEYS) {
				await result.current.connect(profileId, undefined, "user-1");
				await result.current.waitForPendingPassword();
			}
			state.done = true;
		})();
		return { promise, state };
	}

	async function flush() {
		await act(async () => {
			await new Promise((r) => setTimeout(r, 0));
		});
	}

	beforeEach(() => {
		vi.clearAllMocks();
		resetStore();
		seedRestoreProfiles();
	});

	it("holds the next connect until submitPassword resolves the first prompt", async () => {
		const calls = mockPasswordRequiredFor("profile-a");
		const { result } = renderConnection();

		const { promise, state } = runRestoreLoop(result);
		await flush();

		// profile-a is waiting on the user: profile-b must NOT have started.
		expect(calls).toEqual(["profile-a"]);
		expect(result.current.needsPassword).toBe(true);
		expect(result.current.pendingProfileId).toBe("profile-a");
		expect(state.done).toBe(false);

		await act(async () => {
			result.current.submitPassword("secret", false);
			await promise;
		});

		// Retry of profile-a with the password, THEN profile-b.
		expect(calls).toEqual(["profile-a", "profile-a", "profile-b"]);
		expect(state.done).toBe(true);
	});

	it("releases the next connect when the prompt is cancelled", async () => {
		const calls = mockPasswordRequiredFor("profile-a");
		const { result } = renderConnection();

		const { promise, state } = runRestoreLoop(result);
		await flush();

		expect(calls).toEqual(["profile-a"]);
		expect(state.done).toBe(false);

		await act(async () => {
			result.current.cancelConnect();
			await promise;
		});

		expect(calls).toEqual(["profile-a", "profile-b"]);
		expect(state.done).toBe(true);
	});

	it("does not block when no prompt is pending", async () => {
		const calls = mockPasswordRequiredFor("none");
		const { result } = renderConnection();

		const { promise, state } = runRestoreLoop(result);
		await act(async () => {
			await promise;
		});

		expect(calls).toEqual(["profile-a", "profile-b"]);
		expect(state.done).toBe(true);
	});
});

// ─── runStartupCommands ───────────────────────────────────────────────────────

import { AppError, tauriInvoke } from "../../lib/tauri";

describe("useConnection — vault locked routing", () => {
	beforeEach(() => {
		vi.clearAllMocks();
		resetStore();
	});

	it("routes VaultLocked connect failures to onVaultLocked instead of leaving a generic connection error", async () => {
		const profileId = "profile-vault-locked";
		seedProfile(profileId);
		const onVaultLocked = vi.fn();

		vi
			.mocked(tauriInvoke)
			.mockRejectedValueOnce(
				new AppError(
					"connect",
					"Vault is locked — unlock with master password first",
				),
			);

		const { result } = renderConnection({ onVaultLocked });

		await act(async () => {
			await result.current.connect(profileId);
		});

		expect(onVaultLocked).toHaveBeenCalledTimes(1);
		expect(result.current.connectError).toBeNull();
		expect(result.current.connecting).toBe(false);
		expect(result.current.connectingProfileId).toBeNull();
	});
});

describe("useConnection — runStartupCommands", () => {
	const SESSION_ID = "session-startup";
	const TERMINAL_ID = "terminal-real-uuid";

	function seedSession(activeTerminalId: string | null) {
		useSessionStore.setState({
			sessions: new Map([
				[
					SESSION_ID,
					{
						...makeSession(SESSION_ID),
						activeTerminalId,
					},
				],
			]),
			activeSessionId: SESSION_ID,
		});
	}

	beforeEach(() => {
		vi.clearAllMocks();
		resetStore();
	});

	afterEach(() => {
		vi.useRealTimers();
	});

	it("calls write_terminal once per command with correct payload", async () => {
		seedSession(TERMINAL_ID);

		const { result } = renderConnection();

		await act(async () => {
			await result.current.runStartupCommands(SESSION_ID, ["ls -la", "pwd"]);
		});

		const mockInvoke = vi.mocked(tauriInvoke);
		const writeCalls = mockInvoke.mock.calls.filter(
			([cmd]) => cmd === "write_terminal",
		);

		expect(writeCalls).toHaveLength(2);

		expect(writeCalls[0]![1]).toMatchObject({
			sessionId: SESSION_ID,
			terminalId: TERMINAL_ID,
			data: Array.from(new TextEncoder().encode("ls -la\n")),
		});

		expect(writeCalls[1]![1]).toMatchObject({
			sessionId: SESSION_ID,
			terminalId: TERMINAL_ID,
			data: Array.from(new TextEncoder().encode("pwd\n")),
		});
	});

	it("sends commands in order", async () => {
		seedSession(TERMINAL_ID);

		const order: string[] = [];
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "write_terminal" && args) {
				const enc = new TextDecoder();
				const text = enc.decode(new Uint8Array(args.data as number[]));
				order.push(text.trim());
			}
			return undefined as never;
		});

		const { result } = renderConnection();

		await act(async () => {
			await result.current.runStartupCommands(SESSION_ID, [
				"echo first",
				"echo second",
				"echo third",
			]);
		});

		expect(order).toEqual(["echo first", "echo second", "echo third"]);
	});

	it("resolves without calling write_terminal when activeTerminalId stays null (timeout path)", async () => {
		vi.useFakeTimers();
		seedSession(null);

		const { result } = renderConnection();

		const runPromise = act(async () => {
			const p = result.current.runStartupCommands(SESSION_ID, ["whoami"]);
			// Advance past the full poll window: 50 iterations × 100ms = 5 000ms
			await vi.advanceTimersByTimeAsync(5100);
			return p;
		});

		await runPromise;

		const mockInvoke = vi.mocked(tauriInvoke);
		const writeCalls = mockInvoke.mock.calls.filter(
			([cmd]) => cmd === "write_terminal",
		);
		expect(writeCalls).toHaveLength(0);
	});

	it("does not throw when write_terminal rejects", async () => {
		seedSession(TERMINAL_ID);

		vi.mocked(tauriInvoke).mockRejectedValueOnce(new Error("PTY write error"));

		const { result } = renderConnection();

		await expect(
			act(async () => {
				await result.current.runStartupCommands(SESSION_ID, ["bad-cmd"]);
			}),
		).resolves.not.toThrow();
	});

	it("polls until activeTerminalId becomes a real id (pending → real)", async () => {
		vi.useFakeTimers();

		// Start with pending id
		seedSession("pending-some-uuid");

		const { result } = renderConnection();

		let done = false;
		const runPromise = result.current
			.runStartupCommands(SESSION_ID, ["uname"])
			.then(() => {
				done = true;
			});

		// After 2 poll ticks, swap in the real id
		await vi.advanceTimersByTimeAsync(200);
		useSessionStore.setState((state) => {
			const next = new Map(state.sessions);
			const entry = next.get(SESSION_ID)!;
			next.set(SESSION_ID, { ...entry, activeTerminalId: TERMINAL_ID });
			return { sessions: next };
		});

		await vi.advanceTimersByTimeAsync(200);
		await act(async () => {
			await runPromise;
		});

		expect(done).toBe(true);
		const mockInvoke = vi.mocked(tauriInvoke);
		const writeCalls = mockInvoke.mock.calls.filter(
			([cmd]) => cmd === "write_terminal",
		);
		expect(writeCalls).toHaveLength(1);
	});
});
