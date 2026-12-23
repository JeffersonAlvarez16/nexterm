// useConnection.test.ts — TDD: disposeSessionTerminals called on disconnect
//
// Bug: disconnect() calls the backend and removeSession() but never calls
// disposeSessionTerminals(), leaving xterm.js Terminals/ResizeObservers alive.
//
// Fix: disconnect() calls disposeSessionTerminals(sessionId) before removeSession().

import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { render, renderHook, act, fireEvent, screen } from "@testing-library/react";
import { AuthPrompt } from "./AuthPrompt";
import { targetFromProfile, type ExpectedConnectionTarget } from "./connectionTarget";
import { ConnectionDialog } from "./ConnectionDialog";
import { MfaChallengeDialog } from "./MfaChallengeDialog";
import { en } from "../../lib/i18n/en";
import { escapeNativeDialog, flushNativeDialogEvents, installNativeDialog } from "../../test/nativeDialog";
import { createElement, type ReactNode } from "react";
import { I18nProvider } from "../../lib/i18n";
import { Toaster } from "../../components/ui/Toaster";
import { MAX_TOASTS, useToastStore } from "../../stores/toastStore";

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

let lastChannelInstance: { onmessage?: (msg: unknown) => void };

vi.mock("@tauri-apps/api/core", () => ({
	Channel: vi.fn(function (this: typeof lastChannelInstance) {
		lastChannelInstance = this;
	}),
	invoke: vi.fn().mockResolvedValue(undefined),
}));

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
		startupPreview: null,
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
		vi.mocked(tauriInvoke).mockResolvedValue(undefined);
		resetStore();
	});

	it("sets mfaChallenge when keyboardInteractiveChallenge event fires", async () => {
		const profileId = "profile-mfa";
		seedProfile(profileId);

		const pending = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(pending.promise);
		const { result } = renderConnection();
		const sessionId = "s1";
		act(() => {
			void result.current.connect(profileId);
			fireChannelEvent(mfaEvent(sessionId));
		});

		expect(result.current.mfaChallenge).not.toBeNull();
		expect(result.current.mfaChallenge?.sessionId).toBe(sessionId);
		expect(result.current.mfaChallenge?.prompts).toHaveLength(1);
		await act(async () => pending.resolve(sessionId));
	});

	it("respondMfa calls tauriInvoke with nested responses shape and clears mfaChallenge", async () => {
		const profileId = "profile-mfa-2";
		seedProfile(profileId);

		const pending = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(pending.promise);
		const { result } = renderConnection();
		const sessionId = "s1";
		act(() => {
			void result.current.connect(profileId);
			fireChannelEvent(mfaEvent(sessionId));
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
		await act(async () => pending.resolve(sessionId));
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

	it.each([
		[{ type: "password" }, "password"],
		[{ type: "publicKey", privateKeyPath: "/k", passphraseInKeychain: false }, "passphrase"],
	] as const)("remembers the secret for %o as a %s", async (authMethod, credentialType) => {
		mockPasswordRequiredFor("profile-a");
		const profile = makeProfile("profile-a");
		useProfileStore.setState({
			profiles: [{ ...profile, users: profile.users.map((u) => ({ ...u, authMethod })) }],
		});
		const { result } = renderConnection();
		await act(async () => { await result.current.connect("profile-a", undefined, "user-1"); });
		await act(async () => { result.current.submitPassword("secret", true); });
		expect(tauriInvoke).toHaveBeenCalledWith(
			"store_credential",
			expect.objectContaining({ credentialType, value: "secret" }),
		);
	});

	it.each([
		[{ type: "password" }, "password"],
		[{ type: "publicKey", privateKeyPath: "/k", passphraseInKeychain: false }, "passphrase"],
	] as const)("waits for authentication before storing the exact %s secret as %s", async (authMethod, credentialType) => {
		const retry = deferConnect();
		vi.mocked(tauriInvoke).mockReset()
			.mockRejectedValueOnce(new Error("Password or passphrase required"))
			.mockImplementationOnce(() => retry.promise)
			.mockResolvedValue(undefined);
		const profile = makeProfile("profile-a");
		useProfileStore.setState({
			profiles: [{ ...profile, users: profile.users.map((u) => ({ ...u, authMethod })) }],
		});
		const { result } = renderConnection();
		await act(async () => { await result.current.connect("profile-a", undefined, "user-1"); });
		await act(async () => { result.current.submitPassword("  ", true); });
		expect(vi.mocked(tauriInvoke).mock.calls.map(([cmd]) => cmd)).toEqual(["connect", "connect"]);
		await act(async () => { retry.resolve("authenticated"); });
		expect(vi.mocked(tauriInvoke).mock.calls.map(([cmd]) => cmd)).toEqual([
			"connect", "connect", "store_credential",
		]);
		expect(tauriInvoke).toHaveBeenLastCalledWith("store_credential", {
			profileId: "profile-a", userId: "user-1", credentialType, value: "  ",
			expectedTarget: vi.mocked(tauriInvoke).mock.calls[1]![1]!.expectedTarget,
		});
	});

	it("does not remember a rejected secret", async () => {
		vi.mocked(tauriInvoke).mockReset()
			.mockImplementation(async (cmd, args) => {
				if (cmd !== "connect") return undefined as never;
				throw new Error(args?.password === null ? "Password or passphrase required" : "Authentication failed");
			});
		const { result } = renderConnection();
		await act(async () => { await result.current.connect("profile-a"); });
		await act(async () => { result.current.submitPassword("rejected", true); });
		act(() => {
			const { toasts, dismissToast } = useToastStore.getState();
			for (const toast of toasts) dismissToast(toast.id);
		});
		expect(vi.mocked(tauriInvoke).mock.calls.map(([cmd]) => cmd)).toEqual(["connect", "connect"]);
		expect(useSessionStore.getState().sessions.size).toBe(0);
	});

	it("does not remember a cancelled secret even if the native retry succeeds", async () => {
		const retry = deferConnect();
		vi.mocked(tauriInvoke).mockReset()
			.mockRejectedValueOnce(new Error("Password or passphrase required"))
			.mockImplementation(async (cmd) => {
				if (cmd === "connect") return retry.promise as never;
				return undefined as never;
			});
		const { result } = renderConnection();
		await act(async () => { await result.current.connect("profile-a"); });
		await act(async () => { result.current.submitPassword("cancelled", true); });
		act(() => result.current.cancelConnect());
		await act(async () => { retry.resolve("late-session"); });
		expect(vi.mocked(tauriInvoke).mock.calls.map(([cmd]) => cmd)).toEqual([
			"connect", "connect", "disconnect",
		]);
		expect(tauriInvoke).toHaveBeenLastCalledWith("disconnect", { sessionId: "late-session" });
		expect(useSessionStore.getState().sessions.size).toBe(0);
	});

	it.each(["cancelled", "replaced"])("releases the next restore when the prompt is %s", async (action) => {
		const calls = mockPasswordRequiredFor("profile-a");
		const { result } = renderConnection();

		const { promise, state } = runRestoreLoop(result);
		await flush();

		expect(calls).toEqual(["profile-a"]);
		expect(state.done).toBe(false);

		await act(async () => {
			if (action === "replaced") await result.current.connect("profile-a", "replacement");
			else result.current.cancelConnect();
		});

		expect(result.current.needsPassword).toBe(false);
		expect(state.done).toBe(true);
		await promise;
		expect(calls).toEqual(action === "replaced" ? ["profile-a", "profile-a", "profile-b"] : ["profile-a", "profile-b"]);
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

// ─── Cancellation and concurrent connects ────────────────────────────────────

function deferConnect<T = string>() {
	let resolve!: (value: T) => void;
	let reject!: (error: Error) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

function hostKeyEvent(sessionId: string) {
	return {
		event: "hostKeyVerification",
		data: {
			sessionId,
			host: "10.0.0.1",
			port: 22,
			status: { type: "unknown", fingerprint: "SHA256:test", keyType: "ssh-ed25519" },
		},
	};
}

function mfaEvent(sessionId: string) {
	return {
		event: "keyboardInteractiveChallenge",
		data: {
			sessionId,
			name: "MFA",
			instruction: "",
			prompts: [{ text: "Code:", echo: false }],
			round: 1,
		},
	};
}

describe("connection dialogs with native close events", () => {
	beforeEach(() => {
		installNativeDialog();
		vi.mocked(tauriInvoke).mockReset().mockResolvedValue(undefined);
		resetStore();
		const profile = makeProfile("profile-a");
		profile.users[0]!.authMethod = { type: "publicKey", privateKeyPath: "/fixture", passphraseInKeychain: false };
		useProfileStore.setState({ profiles: [profile] });
	});

	function renderPrompts() {
		function Prompts() {
			const c = useConnection();
			return createElement("div", null,
				createElement("button", { onClick: () => void c.connect("profile-a") }, "Start attempt"),
				createElement(AuthPrompt, {
					open: c.needsPassword, host: "test.example", username: "test",
					profileId: c.pendingProfileId, keyPassphrase: true,
					onSubmit: c.submitPassword, onCancel: c.cancelConnect,
				}),
				createElement(MfaChallengeDialog, {
					open: c.mfaChallenge !== null, challenge: c.mfaChallenge,
					onSubmit: c.respondMfa, onCancel: c.cancelConnect,
				}),
			);
		}
		return render(createElement(I18nProvider, null, createElement(Prompts)));
	}

	it("adds the retried session after AuthPrompt submits and its native close event fires", async () => {
		const retry = deferConnect();
		vi.mocked(tauriInvoke).mockRejectedValueOnce(new Error("Password or passphrase required"))
			.mockImplementationOnce(() => retry.promise);
		const { container } = renderPrompts();
		fireEvent.click(screen.getByText("Start attempt"));
		const field = await screen.findByLabelText(en["connection.keyPassphrase"]);
		const dialog = container.querySelector("dialog")!;
		const nativeClose = vi.fn();
		dialog.addEventListener("close", nativeClose);
		expect(dialog.open).toBe(true);
		fireEvent.change(field, { target: { value: "  " } });
		fireEvent.click(screen.getByRole("button", { name: en["auth.connect"] }));
		await act(flushNativeDialogEvents);
		expect(dialog.open).toBe(false);
		expect(nativeClose).toHaveBeenCalledOnce();
		expect(tauriInvoke).toHaveBeenLastCalledWith("connect", expect.objectContaining({ password: "  " }));
		await act(async () => { retry.resolve("retried-session"); });
		expect(vi.mocked(tauriInvoke).mock.calls.map(([cmd]) => cmd)).toEqual(["connect", "connect"]);
		expect(useSessionStore.getState().sessions.get("retried-session")?.state).toBe("connected");
	});

	it("cancels an AuthPrompt on Escape without retrying or storing a secret", async () => {
		vi.mocked(tauriInvoke).mockRejectedValueOnce(new Error("Password or passphrase required"));
		const { container } = renderPrompts();
		fireEvent.click(screen.getByText("Start attempt"));
		await screen.findByLabelText(en["connection.keyPassphrase"]);
		act(() => escapeNativeDialog(container.querySelector("dialog")!));
		await act(flushNativeDialogEvents);
		expect(screen.queryByLabelText(en["connection.keyPassphrase"])).toBeNull();
		expect(vi.mocked(tauriInvoke).mock.calls.map(([cmd]) => cmd)).toEqual(["connect"]);
		expect(useSessionStore.getState().sessions.size).toBe(0);
	});

	it("keeps the connection attempt running after MFA submission", async () => {
		const pending = deferConnect();
		vi.mocked(tauriInvoke).mockImplementationOnce(() => pending.promise);
		renderPrompts();
		fireEvent.click(screen.getByText("Start attempt"));
		act(() => fireChannelEvent(mfaEvent("mfa-session")));
		fireEvent.change(screen.getByLabelText("Code:"), { target: { value: "fixture-code" } });
		fireEvent.click(screen.getByRole("button", { name: en["mfa.submit"] }));
		await act(flushNativeDialogEvents);
		await act(async () => { pending.resolve("mfa-session"); });
		expect(tauriInvoke).toHaveBeenLastCalledWith("respond_keyboard_interactive_challenge", {
			sessionId: "mfa-session", responses: { responses: ["fixture-code"] },
		});
		expect(useSessionStore.getState().sessions.get("mfa-session")?.state).toBe("connected");
	});
});

describe("useConnection — remember a Save & Connect override", () => {
	it.each([true, false])("stores the exact secret only after success (success=%s)", async (succeeds) => {
		const attempt = deferConnect();
		vi.mocked(tauriInvoke).mockReset().mockImplementationOnce(() => attempt.promise).mockResolvedValue(undefined);
		resetStore();
		seedProfile("profile-a");
		useToastStore.setState({ toasts: [] });
		const { result } = renderConnection();
		let connection!: Promise<void>;
		act(() => { connection = result.current.connect("profile-a", "  ", "user-1", true); });
		expect(vi.mocked(tauriInvoke).mock.calls.map(([cmd]) => cmd)).toEqual(["connect"]);
		await act(async () => {
			if (succeeds) attempt.resolve("authenticated");
			else attempt.reject(new Error("Authentication failed"));
			await connection;
		});
		expect(useSessionStore.getState().sessions.has("authenticated")).toBe(succeeds);
		expect(vi.mocked(tauriInvoke).mock.calls.map(([cmd]) => cmd)).toEqual(succeeds ? ["connect", "store_credential"] : ["connect"]);
		if (succeeds) expect(tauriInvoke).toHaveBeenLastCalledWith("store_credential", {
			profileId: "profile-a", userId: "user-1", credentialType: "password", value: "  ",
			expectedTarget: vi.mocked(tauriInvoke).mock.calls[0]![1]!.expectedTarget,
		});
	});

	it.each([
		["Vault is locked", en["vault.unlockToContinue"]],
		["Credential target no longer exists", en["vault.storeCredentialFailed"]],
	])("reports a post-auth store failure without losing the authenticated session: %s", async (error, message) => {
		vi.mocked(tauriInvoke).mockReset().mockResolvedValueOnce("authenticated")
			.mockRejectedValueOnce(new Error(error));
		resetStore();
		seedProfile("profile-a");
		const { result } = renderConnection();
		await act(async () => { await result.current.connect("profile-a", "fixture", "user-1", true); });
		expect(useSessionStore.getState().sessions.get("authenticated")?.state).toBe("connected");
		expect(vi.mocked(tauriInvoke).mock.calls.map(([cmd]) => cmd)).toEqual(["connect", "store_credential"]);
		expect(useToastStore.getState().toasts.map((toast) => [toast.kind, toast.message])).toEqual([["error", message]]);
	});

	afterEach(() => {
		const { toasts, dismissToast } = useToastStore.getState();
		for (const toast of toasts) dismissToast(toast.id);
	});
});

describe("useConnection — attempt lifecycle", () => {
	beforeEach(() => {
		vi.mocked(tauriInvoke).mockReset().mockResolvedValue(undefined);
		resetStore();
		useProfileStore.setState({
			profiles: [
				{ ...makeProfile("profile-a"), name: "Profile A", startupCommands: ["whoami"] },
				makeProfile("profile-b"),
			],
		});
	});

	afterEach(() => {
		act(() => {
			const { toasts, dismissToast } = useToastStore.getState();
			for (const toast of toasts) dismissToast(toast.id);
		});
		vi.useRealTimers();
	});

	it("retains every original failure diagnostic until individually dismissed despite queued connects", async () => {
		vi.useFakeTimers();
		const first = deferConnect();
		const error = new AppError("connect", "Key error: Key file not found: /fixture");
		const detail = String(error);
		vi.mocked(tauriInvoke).mockReturnValueOnce(first.promise)
			.mockRejectedValueOnce(new Error("Unknown fixture failure"));
		const { result } = renderConnection();
		const toaster = render(createElement(I18nProvider, null, createElement(Toaster)));
		let second!: Promise<void>;
		act(() => {
			void result.current.connect("profile-a");
			second = result.current.connect("profile-b");
		});
		await act(async () => { first.reject(error); await second; });
		await act(async () => { await vi.advanceTimersByTimeAsync(9000); });
		const original = toaster.getByText(detail);
		expect(original.closest("details")).toBeInTheDocument();
		expect(toaster.getByText(/Unknown fixture failure/)).toBeVisible();
		fireEvent.click(original.closest('[role="status"]')!.querySelector("button")!);
		expect(toaster.queryByText(detail)).not.toBeInTheDocument();
		expect(toaster.getByText(/Unknown fixture failure/)).toBeVisible();
	});

	it("offers desktop consent on a connection failure and retries without the typed password", async () => {
		vi.mocked(tauriInvoke)
			.mockRejectedValueOnce(new AppError("connect", "Your user cannot read the OpenSSH known hosts file: /fixture/known_hosts"))
			.mockResolvedValueOnce(undefined)
			.mockResolvedValueOnce("verified");
		const { result } = renderConnection();
		const toaster = render(createElement(I18nProvider, null, createElement(Toaster)));
		await act(async () => { await result.current.connect("profile-a", "typed", "user-1"); });
		expect(useSessionStore.getState().sessions.size).toBe(0);
		await act(async () => {
			fireEvent.click(toaster.getByRole("button", { name: "Use NexTerm's own list" }));
		});
		expect(vi.mocked(tauriInvoke).mock.calls.map(([command]) => command)).toEqual(["connect", "use_nexterm_known_hosts"]);
		await act(async () => { fireEvent.click(toaster.getByRole("button", { name: "Retry" })); });
		expect(tauriInvoke).toHaveBeenLastCalledWith("connect", expect.objectContaining({
			profileId: "profile-a", userId: "user-1", password: null,
		}));
		expect(useSessionStore.getState().sessions.get("verified")?.state).toBe("connected");
	});

	function addDead(id: string, displayName?: string) {
		useSessionStore.getState().addSession({
			...makeSession(id), profileId: "profile-b", state: "disconnected", displayName,
		});
	}

	it("discards a reconnect that finishes after its original closes without remembering credentials", async () => {
		addDead("dead");
		const late = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(late.promise);
		const { result } = renderConnection();
		act(() => { void result.current.connect("profile-b", "typed", "user-1", true, undefined, undefined, "dead"); });
		act(() => useSessionStore.getState().removeSession("dead"));
		await act(async () => { late.resolve("late"); });
		expect(useSessionStore.getState().sessions.size).toBe(0);
		expect(tauriInvoke).toHaveBeenCalledWith("disconnect", { sessionId: "late" });
		expect(vi.mocked(tauriInvoke).mock.calls.map(([command]) => command)).not.toContain("store_credential");
	});

	it("rejects a reconnect host key prompt when its original closes", async () => {
		addDead("dead");
		const pending = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(pending.promise);
		const { result } = renderConnection();
		act(() => { void result.current.connect("profile-b", undefined, "user-1", false, undefined, undefined, "dead"); });
		act(() => lastChannelInstance.onmessage?.(hostKeyEvent("pending-id")));
		expect(result.current.hostKeyRequest).not.toBeNull();
		act(() => useSessionStore.getState().removeSession("dead"));
		expect(result.current.hostKeyRequest).toBeNull();
		expect(tauriInvoke).toHaveBeenCalledWith("respond_host_key_verification", { sessionId: "pending-id", response: "reject" });
		await act(async () => { pending.resolve("late"); });
		expect(tauriInvoke).toHaveBeenCalledWith("disconnect", { sessionId: "late" });
		expect(useSessionStore.getState().sessions.size).toBe(0);
	});

	it("cancels a reconnect at the credential prompt and ignores subsequent submission", async () => {
		addDead("dead");
		vi.mocked(tauriInvoke).mockRejectedValueOnce(new Error("Password or passphrase required"));
		const { result } = renderConnection();
		await act(async () => result.current.connect("profile-b", undefined, "user-1", false, undefined, undefined, "dead"));
		expect(result.current.needsPassword).toBe(true);
		act(() => useSessionStore.getState().removeSession("dead"));
		expect(result.current.needsPassword).toBe(false);
		await act(async () => result.current.submitPassword("fixture", true));
		expect(tauriInvoke).toHaveBeenCalledTimes(1);
	});

	it("settles a closed queued reconnect without waiting for another session's handshake", async () => {
		vi.useFakeTimers();
		addDead("dead");
		const blocking = deferConnect();
		const closed = vi.fn();
		vi.mocked(tauriInvoke).mockReturnValueOnce(blocking.promise);
		const { result } = renderConnection();
		act(() => {
			void result.current.connect("profile-a");
			void result.current.connect("profile-b", undefined, "user-1", false, undefined, undefined, "dead").then(closed);
		});
		await act(async () => { useSessionStore.getState().removeSession("dead"); });
		expect(closed).toHaveBeenCalledOnce();
		expect(tauriInvoke).toHaveBeenCalledTimes(1);
		await act(async () => { await vi.advanceTimersByTimeAsync(180_000); });
		expect(result.current.connectingProfileId).toBe("profile-a");
		await act(async () => { blocking.resolve("other"); });
		expect(tauriInvoke).toHaveBeenCalledTimes(1);
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["other"]);
	});

	it.each(["new name", ""])("publishes the original's latest reconnect name (%j)", async (name) => {
		addDead("dead", "stale name");
		const pending = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(pending.promise);
		const { result } = renderConnection();
		let connected!: Promise<void>;
		act(() => {
			connected = result.current.connect("profile-b", undefined, "user-1", false, undefined, "stale name", "dead");
			useSessionStore.getState().renameSession("dead", name);
		});
		await act(async () => { pending.resolve("replacement"); await connected; });
		expect(useSessionStore.getState().sessions.get("replacement")?.displayName).toBe(name || undefined);
		expect(useSessionStore.getState().sessions.has("dead")).toBe(false);
	});

	it("bounds repeated persistent connection failures and moves the same profile's notice to newest", async () => {
		const diagnostic = "Key error: Key file not found: /fixture";
		const error = new AppError("connect", diagnostic);
		vi.mocked(tauriInvoke).mockRejectedValue(error);
		const { result } = renderConnection();
		await act(async () => {
			await result.current.connect("profile-a");
			await result.current.connect("profile-b");
			for (let i = 0; i < 20; i++) await result.current.connect("profile-a");
		});
		const { toasts } = useToastStore.getState();
		expect(toasts.length).toBeLessThanOrEqual(MAX_TOASTS);
		expect(toasts).toHaveLength(2);
		expect(toasts[toasts.length - 1]).toMatchObject({ message: expect.stringMatching(/^Profile A:/), diagnostic: String(error) });
	});

	it("reconnects distinct dead entries independently and removes only the accepted original", async () => {
		const first = deferConnect();
		const next = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(first.promise).mockReturnValueOnce(next.promise);
		const dead = (id: string) => ({
			...makeSession(id), profileId: "profile-b", state: "disconnected" as const, displayName: id,
		});
		useSessionStore.getState().addSession(dead("dead-one"));
		useSessionStore.getState().addSession(dead("dead-two"));
		const { result } = renderConnection();
		let a!: Promise<void>, b!: Promise<void>;
		act(() => {
			a = result.current.connect("profile-b", undefined, "user-1", false, undefined, "dead-one", "dead-one");
			void result.current.connect("profile-b", undefined, "user-1", false, undefined, "dead-one", "dead-one");
			b = result.current.connect("profile-b", undefined, "user-1", false, undefined, "dead-two", "dead-two");
		});
		expect(tauriInvoke).toHaveBeenCalledTimes(1);
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["dead-one", "dead-two"]);
		await act(async () => { first.resolve("reborn"); await a; });
		expect(tauriInvoke).toHaveBeenCalledTimes(2);
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["dead-two", "reborn"]);
		expect(useSessionStore.getState().sessions.get("reborn")?.displayName).toBe("dead-one");
		await act(async () => { next.reject(new Error("fixture failure")); await b; });
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["dead-two", "reborn"]);
	});

	it("times out a hung connect when another profile is queued and discards the late session", async () => {
		vi.useFakeTimers();
		const hung = deferConnect();
		const next = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(hung.promise).mockReturnValueOnce(next.promise);
		const { result } = renderConnection();
		const toaster = render(createElement(I18nProvider, null, createElement(Toaster)));
		const onFinished = vi.fn();
		let queued!: Promise<void>;
		act(() => {
			void result.current.connect("profile-a").then(onFinished);
			queued = result.current.connect("profile-b");
		});
		const oldChannel = lastChannelInstance;

		await act(async () => vi.advanceTimersByTimeAsync(179_999));
		expect(tauriInvoke).toHaveBeenCalledTimes(1);
		expect(result.current.connectingProfileId).toBe("profile-a");
		expect(toaster.queryByRole("status")).toBeNull();

		await act(async () => vi.advanceTimersByTimeAsync(1));
		expect(result.current.connectingProfileId).toBe("profile-b");
		expect(onFinished).toHaveBeenCalledTimes(1);
		expect(tauriInvoke).toHaveBeenNthCalledWith(2, "connect", expect.objectContaining({ profileId: "profile-b" }));
		expect(toaster.getByRole("status").querySelector(".toast-message")?.textContent).toBe("Profile A: Connection attempt timed out");

		act(() => oldChannel.onmessage?.(hostKeyEvent("late")));
		expect(result.current.hostKeyRequest).toBeNull();
		expect(tauriInvoke).toHaveBeenCalledWith("respond_host_key_verification", { sessionId: "late", response: "reject" });
		await act(async () => hung.resolve("late"));
		expect(tauriInvoke).toHaveBeenCalledWith("disconnect", { sessionId: "late" });
		expect(useSessionStore.getState().sessions.size).toBe(0);
		expect(useSessionStore.getState().startupPreview).toBeNull();
		expect(useWorkspaceStore.getState().openSessions).toEqual([]);
		expect(result.current.connectingProfileId).toBe("profile-b");

		await act(async () => {
			next.resolve("next");
			await queued;
		});
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["next"]);
		expect(result.current.connecting).toBe(false);
	});

	it("still shows the first profile's failure when the queued profile starts and succeeds", async () => {
		const first = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(first.promise).mockResolvedValueOnce("second");
		const { result } = renderConnection();
		const toaster = render(createElement(I18nProvider, null, createElement(Toaster)));
		let queued!: Promise<void>;
		act(() => {
			void result.current.connect("profile-a");
			queued = result.current.connect("profile-b");
		});

		await act(async () => {
			first.reject(new Error("Connection refused"));
			await queued;
		});

		expect(tauriInvoke).toHaveBeenCalledTimes(2);
		expect(toaster.getByRole("status").querySelector(".toast-message")?.textContent).toBe("Profile A: Error: Connection refused");
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["second"]);
		expect(useSessionStore.getState().startupPreview).toBeNull();
		expect(useWorkspaceStore.getState().openSessions).toEqual(["profile-b:user-1"]);
		expect(result.current.connecting).toBe(false);
	});

	it("releases the queue on manual cancel without a later timeout notification", async () => {
		vi.useFakeTimers();
		const first = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(first.promise).mockResolvedValueOnce("second");
		const { result } = renderConnection();
		const toaster = render(createElement(I18nProvider, null, createElement(Toaster)));
		let queued!: Promise<void>;
		act(() => {
			void result.current.connect("profile-a");
			queued = result.current.connect("profile-b");
		});

		await act(async () => {
			result.current.cancelConnect();
			await queued;
			first.reject(new Error("Connection refused"));
		});
		await act(async () => vi.advanceTimersByTimeAsync(180_000));

		expect(tauriInvoke).toHaveBeenCalledTimes(2);
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["second"]);
		expect(result.current.connectError).toBeNull();
		expect(result.current.connecting).toBe(false);
		expect(toaster.queryByRole("status")).toBeNull();
	});

	it.each([
		["host key", hostKeyEvent, "respond_host_key_verification", { response: "reject" }],
		["MFA", mfaEvent, "respond_keyboard_interactive_challenge", { responses: { responses: [] } }],
	] as const)("rejects a cancelled attempt's late %s without showing a prompt", async (_name, event, command, payload) => {
		const pending = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(pending.promise);
		const onVaultLocked = vi.fn();
		const { result } = renderConnection({ onVaultLocked });
		let connect!: Promise<void>;
		act(() => {
			connect = result.current.connect("profile-a");
		});

		const onFinished = vi.fn();
		void connect.then(onFinished);
		await act(async () => result.current.cancelConnect());
		act(() => fireChannelEvent(event("cancelled")));
		expect(result.current.hostKeyRequest).toBeNull();
		expect(result.current.mfaChallenge).toBeNull();
		expect(tauriInvoke).toHaveBeenCalledWith(command, { sessionId: "cancelled", ...payload });
		expect(onFinished).toHaveBeenCalledTimes(1);

		await act(async () => pending.reject(new Error("Vault is locked")));
		expect(onVaultLocked).not.toHaveBeenCalled();
		expect(result.current.connectError).toBeNull();
		expect(result.current.connecting).toBe(false);
		expect(useSessionStore.getState().sessions.size).toBe(0);
	});

	it("rejects the MFA prompt already open when cancelled", async () => {
		const pending = deferConnect();
		vi.mocked(tauriInvoke).mockReturnValueOnce(pending.promise);
		const { result } = renderConnection();
		act(() => {
			void result.current.connect("profile-a");
			fireChannelEvent(mfaEvent("cancelled"));
		});
		expect(result.current.mfaChallenge?.sessionId).toBe("cancelled");

		act(() => result.current.cancelConnect());
		expect(result.current.mfaChallenge).toBeNull();
		expect(tauriInvoke).toHaveBeenCalledWith("respond_keyboard_interactive_challenge", {
			sessionId: "cancelled",
			responses: { responses: [] },
		});
		await act(async () => pending.reject(new Error("MFA cancelled")));
		expect(result.current.connectError).toBeNull();
	});

	it("closes a late successful session without publishing it or clearing the new attempt", async () => {
		const cancelled = deferConnect();
		const current = deferConnect();
		vi.mocked(tauriInvoke)
			.mockReturnValueOnce(cancelled.promise)
			.mockReturnValueOnce(current.promise);
		const { result } = renderConnection();
		act(() => {
			void result.current.connect("profile-a");
			result.current.cancelConnect();
			void result.current.connect("profile-b");
		});

		await act(async () => cancelled.resolve("cancelled"));
		expect(tauriInvoke).toHaveBeenCalledWith("disconnect", { sessionId: "cancelled" });
		expect(useSessionStore.getState().sessions.size).toBe(0);
		expect(useSessionStore.getState().startupPreview).toBeNull();
		expect(useWorkspaceStore.getState().openSessions).toEqual([]);
		expect(result.current.connectingProfileId).toBe("profile-b");
		expect(result.current.connecting).toBe(true);

		await act(async () => current.resolve("current"));
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["current"]);
		expect(result.current.connecting).toBe(false);
	});

	it("serializes distinct profiles and keeps the active attempt's double-connect guard", async () => {
		const first = deferConnect();
		const second = deferConnect();
		vi.mocked(tauriInvoke).mockImplementation(async (command, args) => {
			if (command !== "connect") return;
			return args?.profileId === "profile-a" ? first.promise : second.promise;
		});
		const { result } = renderConnection();
		let queued!: Promise<void>;
		act(() => {
			void result.current.connect("profile-a");
			queued = result.current.connect("profile-b");
			fireChannelEvent(hostKeyEvent("first"));
		});

		expect(tauriInvoke).toHaveBeenCalledTimes(1);
		expect(result.current.connectingProfileId).toBe("profile-a");
		expect(result.current.hostKeyRequest?.sessionId).toBe("first");
		act(() => result.current.respondHostKey("accept"));
		expect(tauriInvoke).toHaveBeenLastCalledWith("respond_host_key_verification", {
			sessionId: "first", response: "accept",
		});

		await act(async () => first.resolve("first"));
		expect(result.current.connectingProfileId).toBe("profile-b");
		expect(result.current.hostKeyRequest).toBeNull();
		await act(async () => {
			await result.current.connect("profile-b");
		});
		expect(vi.mocked(tauriInvoke).mock.calls.filter(([cmd]) => cmd === "connect")).toHaveLength(2);

		await act(async () => {
			second.resolve("second");
			await queued;
		});
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["first", "second"]);
		expect(result.current.connecting).toBe(false);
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
		act(() => {
			const { toasts, dismissToast } = useToastStore.getState();
			for (const toast of toasts) dismissToast(toast.id);
		});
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

	it.each([null, "pending-some-uuid"])("notifies the user when activeTerminalId stays %s", async (terminalId) => {
		vi.useFakeTimers();
		seedSession(terminalId);

		const { result } = renderConnection();
		const toaster = render(createElement(I18nProvider, null, createElement(Toaster)));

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
		expect(toaster.getByRole("status")).toHaveTextContent("No terminal open. Click + to create one.");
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

it("a late Save & Connect cannot replace a newer password", async () => {
  installNativeDialog();
  resetStore();
  let row = makeProfile("p");
  useProfileStore.setState({ profiles: [row] });
  const pending = deferConnect();
  let latest = false;
  vi.mocked(tauriInvoke).mockReset().mockImplementation(async (cmd, a) => {
    if (cmd === "save_profile") { row = a!.profileData as ConnectionProfile; return row.id; }
    if (cmd === "load_profiles") return [row];
    if (cmd === "connect") return pending.promise;
    if (cmd === "store_credential") latest = a!.value === "  ";
    return [];
  });
  const { result } = renderConnection();
  const edit = async (value: string, connect: boolean) => {
    const view = render(createElement(I18nProvider, null, createElement(ConnectionDialog, {
      open: true, editProfileId: "p", onClose: vi.fn(),
      onConnectAfterSave: (id, pw, uid, expected) => void result.current.connect(id, pw, uid, true, expected),
    })));
    fireEvent.change(view.container.querySelector("#profile-host")!, { target: {value: connect ? "a.example" : "b.example"} });
    fireEvent.change(view.container.querySelector('input[type="password"]')!, {target: {value}});
    await act(async () => { fireEvent.click(screen.getByText(en[connect ? "connection.saveConnect" : "connection.save"])); });
    view.unmount();
  };
  await edit(" ", true);
  expect(result.current.connecting).toBe(true);
  await edit("  ", false);
  expect(latest && row.host === "b.example").toBe(true);
  await act(async () => { pending.resolve("s"); });
  expect(latest).toBe(true);
});

it("a failed late save does not retarget a reopened editor",async()=>{
  installNativeDialog();
  const a=makeProfile("a"), b=makeProfile("b");
  a.jumpHost={id:"j",host:"bastion.example",port:22,user:"ops",authMethod:{type:"password"}};
  b.name="other"; b.users[0]!.id="other-user";
  useProfileStore.setState({profiles:[a,b]});
  const pending=deferConnect(); const ids:string[]=[];
  vi.mocked(tauriInvoke).mockReset().mockImplementation(async (cmd,args)=>{
    if(cmd==="load_profiles") return [a,b];
    if(cmd==="save_profile"){ids.push((args!.profileData as ConnectionProfile).id); return pending.promise;}
    if(cmd==="store_credential") throw new Error("disk");
    return [];
  });
  const editor=(id:string)=>createElement(I18nProvider,null,createElement(ConnectionDialog,{open:!!id,editProfileId:id,onClose:vi.fn()}));
  const v=render(editor("a"));
  fireEvent.change(v.container.querySelector("#jump-password")!,{target:{value:" "}});
  fireEvent.click(screen.getByText(en["connection.save"]));
  fireEvent.click(screen.getByText(en["connection.cancel"]));
  v.rerender(editor("")); await act(flushNativeDialogEvents); v.rerender(editor("b"));
  await act(async()=>{pending.resolve("a");});
  expect(screen.getByDisplayValue("other")).toBeVisible();
  await act(async()=>{fireEvent.click(screen.getByText(en["connection.save"]));});
  expect(ids).toEqual(["a","b"]);
});

it("a late Save & Connect cannot replace a password saved meanwhile for the same server", async () => {
	resetStore();
	useProfileStore.setState({ profiles: [makeProfile("p")] });
	const pending = deferConnect();
	const stored: unknown[] = [];
	vi.mocked(tauriInvoke).mockReset().mockImplementation(async (cmd, args) => {
		if (cmd === "connect") return pending.promise;
		if (cmd === "store_credential") stored.push(args!.value);
		return [];
	});
	const { result } = renderConnection();
	const userId = makeProfile("p").users[0]!.id;
	act(() => void result.current.connect("p", "old", userId, true));
	await act(async () => useProfileStore.getState().storeCredential("p", userId, "new"));
	await act(async () => pending.resolve("s"));
	expect(stored).toEqual(["new"]);
});

describe("secrets saved while another connection is pending", () => {
	const calls = (name: string) =>
		vi.mocked(tauriInvoke).mock.calls.filter(([cmd]) => cmd === name).map(([, args]) => args!);
	const userId = makeProfile("p").users[0]!.id;

	beforeEach(() => {
		resetStore();
		useToastStore.setState({ toasts: [] });
		useProfileStore.setState({ profiles: [makeProfile("p"), makeProfile("q")] });
		vi.mocked(tauriInvoke).mockReset();
	});

	it.each(["pending", "failed"])("does not remember a secret for a changed server while its reload is %s", async (mode) => {
		const auth = deferConnect();
		const load = deferConnect();
		vi.mocked(tauriInvoke).mockImplementation(async (cmd) => {
			if (cmd === "connect") return auth.promise;
			if (cmd === "save_profile") return "p";
			if (cmd === "load_profiles") return load.promise;
			return [];
		});
		const { result } = renderConnection();
		act(() => void result.current.connect("p", "old", userId, true));
		await act(async () => {
			useProfileStore.getState().saveProfile({ ...makeProfile("p"), host: "other.example" }).catch(() => {});
		});
		if (mode === "failed") await act(async () => load.reject(new Error("disk")));
		await act(async () => auth.resolve("s"));
		expect(calls("connect")).toHaveLength(1);
		expect(calls("store_credential")).toEqual([]);
	});

	it("S23 does not overwrite a credential after an unreconciled server change", async () => {
		const original = makeProfile("p");
		const changed = { ...original, host: "saved.example" };
		const auth = deferConnect();
		const failure = new Error("Profile saved, but failed to delete vault credentials: disk");
		let persisted = original;
		let stored = "current fixture";
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "connect") return auth.promise;
			if (cmd === "save_profile") { persisted = changed; throw failure; }
			if (cmd === "load_profiles" || cmd === "get_profile") throw new Error("reload failed");
			if (cmd === "store_credential") {
				const expected = args!.expectedTarget as ExpectedConnectionTarget | undefined;
				if (expected && expected.host !== persisted.host) throw new Error("Connection target changed or could not be confirmed. Start the connection again.");
				stored = args!.value as string;
			}
		});
		const { result } = renderConnection();
		act(() => void result.current.connect("p", "old fixture", userId, true));
		await act(async () => {
			await expect(useProfileStore.getState().saveProfile(changed)).rejects.toBe(failure);
			auth.resolve("connected-to-original");
		});
		expect(stored).toBe("current fixture");
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["connected-to-original"]);
	});

	it.each([true, false])("waits for a profile save even when it fails (success=%s)", async (succeeds) => {
		const original = makeProfile("p");
		const edited = { ...original, host: "saved.example", port: 2200 };
		const pending = deferConnect();
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "save_profile") return pending.promise;
			if (cmd === "load_profiles") throw new Error("Reload unavailable");
			if (cmd === "get_profile") return original;
			if (cmd === "connect" && args?.profileId === "q") return "other-session";
			if (cmd === "connect") throw new Error("Password or passphrase required");
		});
		const { result } = renderConnection();
		let save!: Promise<unknown>;
		let connect!: Promise<void>;
		await act(async () => {
			save = useProfileStore.getState().saveProfile(edited).catch((err) => err);
			connect = result.current.connect("p");
			await result.current.connect("q");
		});
		expect(calls("connect").map(({ profileId }) => profileId)).toEqual(["q"]);
		const failure = new Error("Save rejected");
		await act(async () => {
			if (succeeds) pending.resolve("p");
			else pending.reject(failure);
			expect(await save).toBe(succeeds ? "p" : failure);
			await connect;
		});
		expect(calls("connect").map(({ profileId }) => profileId)).toEqual(["q", "p"]);
		expect(result.current.needsPassword).toBe(true);
		expect(result.current.pendingHost).toBe(succeeds ? "saved.example:2200" : `${original.host}:22`);
	});

	it.each(["host", "login", "bastion", "password"] as const)("S30 drops a queued override after a change to %s", async (change) => {
		const first = deferConnect();
		const edited = makeProfile("p");
		if (change === "host") edited.host = "other.example";
		if (change === "login") edited.users[0]!.username = "other";
		if (change === "bastion") edited.jumpHost = {
			id: "jump-fixture", host: "jump.example", port: 2222, user: "relay", authMethod: { type: "password" },
		};
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "connect") return args!.profileId === "q" ? first.promise : "s";
			if (cmd === "save_profile") return "p";
			if (cmd === "load_profiles") return [edited, makeProfile("q")];
			return [];
		});
		const { result } = renderConnection();
		act(() => void result.current.connect("q"));
		act(() => void result.current.connect("p", "old", userId, true));
		await act(async () => {
			const { saveProfile, storeCredential } = useProfileStore.getState();
			if (change === "password") await storeCredential("p", userId, "new");
			else await saveProfile(edited);
		});
		await act(async () => first.resolve("q-session"));
		expect(calls("connect").map(({ profileId, password }) => [profileId, password])).toEqual([["q", null], ["p", null]]);
		expect(calls("connect")[1]).not.toHaveProperty("expectedTarget");
		expect(calls("store_credential").map(({ value }) => value)).toEqual(change === "password" ? ["new"] : []);
	});

	it.each(["pending", "failed"] as const)("names the saved server even when the profile reload is %s", async (reloadState) => {
		installNativeDialog();
		const initial = makeProfile("p");
		const edited = { ...initial, host: "new.example", port: 2200 };
		const q = deferConnect();
		const auth = deferConnect();
		let resolveReload!: (profiles: ConnectionProfile[]) => void;
		let rejectReload!: (error: Error) => void;
		const reload = new Promise<ConnectionProfile[]>((resolve, reject) => {
			resolveReload = resolve;
			rejectReload = reject;
		});
		let backendProfile = initial;
		const targets: string[] = [];
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "save_profile") {
				backendProfile = args!.profileData as ConnectionProfile;
				return backendProfile.id;
			}
			if (cmd === "load_profiles") return reload;
			if (cmd !== "connect") return;
			if (args!.profileId === "q") return q.promise;
			targets.push(`${backendProfile.host}:${backendProfile.port}`);
			if (args!.password === null) throw new Error("Password or passphrase required");
			return auth.promise;
		});

		const { result } = renderConnection();
		act(() => {
			void result.current.connect("q");
			void result.current.connect("p", "original fixture", userId, true);
		});
		await act(async () => {
			void useProfileStore.getState().saveProfile(edited).catch(() => {});
		});
		if (reloadState === "failed") await act(async () => rejectReload(new Error("Profile reload failed")));
		await act(async () => q.resolve("q-session"));

		expect(result.current.needsPassword).toBe(true);
		expect(calls("connect").map(({ profileId, password }) => [profileId, password])).toEqual([["q", null], ["p", null]]);
		const prompt = render(createElement(I18nProvider, null, createElement(AuthPrompt, {
			open: result.current.needsPassword, host: result.current.pendingHost,
			username: result.current.pendingUser!.username, profileId: result.current.pendingProfileId,
			onSubmit: result.current.submitPassword, onCancel: result.current.cancelConnect,
		})));
		expect(prompt.getByText(/admin@/)).toHaveTextContent(`admin@${targets[0]}`);
		fireEvent.change(prompt.getByLabelText(en["auth.password"]), { target: { value: "new fixture" } });
		fireEvent.click(prompt.getByRole("switch"));
		fireEvent.click(prompt.getByRole("button", { name: en["auth.connect"] }));
		await act(flushNativeDialogEvents);
		expect(targets).toEqual(["new.example:2200", "new.example:2200"]);
		expect(calls("connect")[2]).toMatchObject({ profileId: "p", userId, password: "new fixture" });
		expect(calls("store_credential")).toEqual([]);
		await act(async () => auth.resolve("p-session"));
		expect(calls("store_credential")).toEqual([{
			profileId: "p", userId, credentialType: "password", value: "new fixture", expectedTarget: calls("connect")[2]!.expectedTarget,
		}]);
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["q-session", "p-session"]);
		if (reloadState === "pending") await act(async () => resolveReload([edited, makeProfile("q")]));
	});

	it.each(["completed", "pending"] as const)("uses the latest queued Save & Connect when the second reload is %s", async (reloadState) => {
		installNativeDialog();
		const q = deferConnect();
		const auth = deferConnect();
		let resolveReload!: (profiles: ConnectionProfile[]) => void;
		const reload = new Promise<ConnectionProfile[]>((resolve) => { resolveReload = resolve; });
		let backendProfile = makeProfile("p");
		let reloads = 0;
		const targets: string[] = [];
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "save_profile") {
				backendProfile = args!.profileData as ConnectionProfile;
				return backendProfile.id;
			}
			if (cmd === "load_profiles") {
				if (++reloads === 2 && reloadState === "pending") return reload;
				return [backendProfile, makeProfile("q")];
			}
			if (cmd === "list_ssh_keys") return [];
			if (cmd !== "connect") return;
			if (args!.profileId === "q") return q.promise;
			targets.push(backendProfile.host);
			if (args!.password === null) throw new Error("Password or passphrase required");
			return auth.promise;
		});

		const { result } = renderConnection();
		const settled = vi.fn();
		const saveAndConnect = vi.fn((id: string, password?: string, uid?: string, expected?: ExpectedConnectionTarget) => {
			void result.current.connect(id, password, uid, true, expected).then(settled);
		});
		async function editAndConnect(host: string, password: string) {
			const editor = render(createElement(I18nProvider, null, createElement(ConnectionDialog, {
				open: true, editProfileId: "p", onClose: vi.fn(), onConnectAfterSave: saveAndConnect,
			})));
			fireEvent.change(editor.container.querySelector("#profile-host")!, { target: { value: host } });
			fireEvent.change(editor.container.querySelector(".cd-user-row input[type=password]")!, { target: { value: password } });
			await act(async () => { fireEvent.click(editor.getByText(en["connection.saveConnect"])); });
			return editor;
		}
		act(() => void result.current.connect("q"));
		const first = await editAndConnect("first.example", "first fixture");
		expect(saveAndConnect).toHaveBeenCalledExactlyOnceWith("p", "first fixture", userId, {
			host: "first.example", port: 22, username: "admin", authMethod: { type: "password" },
		});
		first.unmount();
		const second = await editAndConnect("second.example", "  latest fixture  ");
		expect(calls("connect").map(({ profileId }) => profileId)).toEqual(["q"]);
		expect(calls("store_credential")).toEqual([]);
		await act(async () => q.resolve("q-session"));

		expect(calls("connect").map(({ profileId, password }) => [profileId, password])).toEqual([
			["q", null], ["p", "  latest fixture  "],
		]);
		expect(targets).toEqual(["second.example"]);
		expect(calls("connect")[0]).not.toHaveProperty("expectedTarget");
		expect(calls("connect")[1]).toMatchObject({ expectedTarget: {
			host: "second.example", port: 22, username: "admin", authMethod: { type: "password" },
		} });
		expect(saveAndConnect).toHaveBeenCalledTimes(2);
		expect(result.current.needsPassword).toBe(false);
		expect(settled).not.toHaveBeenCalled();
		expect(calls("store_credential")).toEqual([]);
		await act(async () => auth.resolve("p-session"));
		expect(settled).toHaveBeenCalledTimes(2);
		expect(calls("store_credential")).toEqual([{
			profileId: "p", userId, credentialType: "password", value: "  latest fixture  ", expectedTarget: calls("connect")[1]!.expectedTarget,
		}]);
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["q-session", "p-session"]);
		if (reloadState === "pending") await act(async () => resolveReload([backendProfile, makeProfile("q")]));
		second.unmount();
	});

	it("connects after two identical saves even while their reloads are pending", async () => {
		installNativeDialog();
		const profile = makeProfile("p");
		const first = deferConnect();
		const second = deferConnect();
		const reload = deferConnect<ConnectionProfile[]>();
		const saves = [first.promise, second.promise];
		vi.mocked(tauriInvoke).mockImplementation(async (cmd) => {
			if (cmd === "save_profile") return saves.shift();
			if (cmd === "load_profiles") return reload.promise;
			if (cmd === "connect") return "saved-session";
			return [];
		});
		const { result } = renderConnection();
		const editor = (open: boolean) => createElement(I18nProvider, null, createElement(ConnectionDialog, {
			open, editProfileId: profile.id, onClose: vi.fn(),
			onConnectAfterSave: (id, password, uid, target) => void result.current.connect(id, password, uid, true, target),
		}));
		const view = render(editor(true));
		fireEvent.click(view.getByText(en["connection.save"]));
		fireEvent.click(view.getByText(en["connection.cancel"]));
		view.rerender(editor(false));
		await act(flushNativeDialogEvents);
		view.rerender(editor(true));
		fireEvent.change(view.container.querySelector('.cd-user-row input[type="password"]')!, { target: { value: " " } });
		fireEvent.click(view.getByText(en["connection.saveConnect"]));

		await act(async () => first.resolve(profile.id));
		await act(async () => second.resolve(profile.id));
		expect(calls("save_profile")).toHaveLength(2);
		expect(calls("connect")).toEqual([expect.objectContaining({ profileId: profile.id, password: " " })]);
		expect(calls("store_credential")).toEqual([{
			profileId: profile.id, userId, credentialType: "password", value: " ", expectedTarget: calls("connect")[0]!.expectedTarget,
		}]);
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["saved-session"]);
		await act(async () => reload.resolve([profile]));
	});

	it("uses only the latest Save & Connect after the second form saves another user's secret", async () => {
		installNativeDialog();
		let profile = makeProfile("p");
		profile.jumpHost = { id: "bastion", host: "relay.example", port: 22, user: "ops", authMethod: { type: "password" } };
		profile.users.push({ id: "other-user", username: "other", authMethod: { type: "password" }, isDefault: false });
		const other = makeProfile("q");
		useProfileStore.setState({ profiles: [profile, other] });
		const busy = deferConnect();
		const storing = deferConnect<void>();
		const latest = deferConnect();
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "save_profile") { profile = args!.profileData as ConnectionProfile; return profile.id; }
			if (cmd === "load_profiles") return [profile, other];
			if (cmd === "store_credential" && args?.userId === "other-user") return storing.promise;
			if (cmd !== "connect") return [];
			if (args?.profileId === other.id) return busy.promise;
			return latest.promise;
		});
		const { result } = renderConnection();
		const settled = vi.fn();
		const saveAndConnect = vi.fn((id: string, password?: string, uid?: string, target?: ExpectedConnectionTarget) => {
			const connect = result.current.connect(id, password, uid, true, target);
			void connect.then(settled);
		});
		async function editAndConnect(password: string, bastionPassword?: string) {
			const view = render(createElement(I18nProvider, null, createElement(ConnectionDialog, {
				open: true, editProfileId: profile.id, onClose: vi.fn(), onConnectAfterSave: saveAndConnect,
			})));
			fireEvent.change(view.container.querySelector('.cd-user-row input[type="password"]')!, { target: { value: password } });
			if (bastionPassword) {
				fireEvent.change(view.container.querySelector("#jump-password")!, { target: { value: bastionPassword } });
				fireEvent.change(view.container.querySelectorAll('.cd-user-row input[type="password"]')[1]!, { target: { value: "another fixture" } });
			}
			await act(async () => { fireEvent.click(view.getByText(en["connection.saveConnect"])); });
			return view;
		}
		act(() => void result.current.connect(other.id));
		(await editAndConnect(" ")).unmount();
		await editAndConnect("  ", "bastion fixture");
		expect(saveAndConnect).toHaveBeenCalledTimes(1);
		await act(async () => busy.resolve("other-session"));
		expect(calls("connect").map(({ profileId }) => profileId)).toEqual([other.id]);

		await act(async () => storing.resolve());
		expect(saveAndConnect).toHaveBeenCalledTimes(2);
		expect(calls("connect").map(({ profileId, password }) => [profileId, password])).toEqual([
			[other.id, null], [profile.id, "  "],
		]);
		expect(settled).not.toHaveBeenCalled();
		expect(result.current.mfaChallenge).toBeNull();
		expect(calls("respond_keyboard_interactive_challenge")).toEqual([]);
		expect(calls("disconnect")).toEqual([]);
		expect(calls("store_credential")).toEqual([{ profileId: profile.id, userId: "other-user", credentialType: "password", value: "another fixture" }]);
		const destination = calls("connect")[1]!.expectedTarget as { bastionOverride?: { value: string } };
		expect(destination.bastionOverride?.value === "bastion fixture").toBe(true);
		await act(async () => latest.resolve("latest-session"));
		expect(settled).toHaveBeenCalledTimes(2);
		expect(calls("store_credential")[1]).toEqual({
			profileId: profile.id, userId, credentialType: "password", value: "  ",
			expectedTarget: targetFromProfile(profile, profile.users[0]!),
		});
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["other-session", "latest-session"]);
	});

	it.each(["rename", "bastion change", "newer save"] as const)("handles a queued bastion override after a %s", async (change) => {
		let profile = makeProfile("p");
		const jumpHost = { id: "relay", host: "relay.example", port: 22, user: "ops", authMethod: { type: "password" } } as const;
		profile.jumpHost = jumpHost;
		const other = makeProfile("q");
		useProfileStore.setState({ profiles: [profile, other] });
		const busy = deferConnect();
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "save_profile") { profile = args!.profileData as ConnectionProfile; return profile.id; }
			if (cmd === "load_profiles") return [profile, other];
			if (cmd === "connect") return args?.profileId === other.id ? busy.promise : "session";
		});
		const { result } = renderConnection();
		const boundTarget = { ...targetFromProfile(profile, profile.users[0]!), bastionSecret: " " };
		act(() => {
			void result.current.connect(other.id);
			void result.current.connect(profile.id, undefined, userId, true, { ...boundTarget, bastionSecret: "  " });
			void result.current.connect(profile.id, undefined, userId, true, boundTarget);
			void result.current.connect(profile.id);
		});
		const edit = change === "bastion change" ? { ...profile, jumpHost: { ...jumpHost, port: 2222 } } : { ...profile, name: "Renamed" };
		await act(async () => {
			await useProfileStore.getState().saveProfile(edit, { credentials: change === "newer save"
				? [{ userId: null, value: "newer fixture", type: "password" }] : [] });
			busy.resolve("other-session");
		});
		const attempts = calls("connect");
		expect(attempts).toHaveLength(2);
		const destination = attempts[1]?.expectedTarget as { bastionOverride?: { value: string } } | undefined;
		expect(destination?.bastionOverride?.value === " ").toBe(change === "rename");
		expect(calls("store_credential")).toHaveLength(change === "newer save" ? 1 : 0);
	});

	it("carries a reconnect display name through the password prompt without sending it over IPC", async () => {
		const profile = makeProfile("p");
		useProfileStore.setState({ profiles: [profile] });
		vi.mocked(tauriInvoke).mockImplementation(async (command, args) => {
			if (command !== "connect") return undefined;
			if (!args?.password) throw new Error("Password or passphrase required");
			return "renamed-session";
		});
		const { result } = renderConnection();
		await act(async () => result.current.connect(profile.id, undefined, userId, false, undefined, "Incident notes"));
		expect(result.current.needsPassword).toBe(true);
		await act(async () => result.current.submitPassword("fixture", false));
		expect(useSessionStore.getState().sessions.get("renamed-session")).toMatchObject({
			displayName: "Incident notes",
			profileName: profile.name,
		});
		expect(calls("connect")).toHaveLength(2);
		expect(calls("connect").every((args) => !("displayName" in args))).toBe(true);
		expect(calls("store_credential")).toHaveLength(0);
	});

	it("keeps a typed bastion secret through host-key approval and a target password retry", async () => {
		const profile = makeProfile("p");
		profile.jumpHost = { id: "relay", host: "relay.example", port: 22, user: "ops", authMethod: { type: "password" } };
		useProfileStore.setState({ profiles: [profile] });
		const handshake = deferConnect();
		const secret = "  ";
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "respond_host_key_verification") {
				handshake.reject(new Error("Password or passphrase required"));
			} else if (cmd === "connect") {
				return args?.password ? "target-session" : handshake.promise;
			}
		});
		const { result } = renderConnection();
		act(() => void result.current.connect(profile.id, undefined, userId, true, {
			...targetFromProfile(profile, profile.users[0]!), bastionSecret: secret,
		}));
		act(() => lastChannelInstance.onmessage?.({ event: "hostKeyVerification", data: { sessionId: "handshake" } }));
		await act(async () => result.current.respondHostKey("accept"));
		expect(result.current.needsPassword).toBe(true);
		await act(async () => result.current.submitPassword("fixture", true));
		const overrides = calls("connect").map(({ expectedTarget }) =>
			(expectedTarget as { bastionOverride?: { value: string; remember?: boolean } } | undefined)?.bastionOverride);
		expect(overrides.length).toBe(2);
		expect(overrides.every((entry) => entry?.value === secret)).toBe(true);
		expect(overrides[1]?.remember).toBe(false);
		expect(calls("store_credential")).toHaveLength(1);
		expect(calls("store_credential")[0]?.expectedTarget).not.toHaveProperty("bastionOverride");
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["target-session"]);
	});

	it("cancels the bastion phase without a target session id", async () => {
		const profile = makeProfile("p");
		profile.jumpHost = { id: "relay", host: "relay.example", port: 22, user: "ops", authMethod: { type: "password" } };
		useProfileStore.setState({ profiles: [profile] });
		const connecting = deferConnect();
		vi.mocked(tauriInvoke).mockImplementation(async (cmd) => cmd === "connect" ? connecting.promise : undefined);
		const { result } = renderConnection();
		act(() => void result.current.connect(profile.id, undefined, userId, true, {
			...targetFromProfile(profile, profile.users[0]!), bastionSecret: " ",
		}));
		act(() => result.current.cancelConnect());
		const target = calls("connect")[0]?.expectedTarget as { bastionOverride?: { attemptId: string } } | undefined;
		expect(calls("disconnect")).toEqual([{ sessionId: target?.bastionOverride?.attemptId, pendingBastion: true }]);
		await act(async () => connecting.reject(new Error("Connection cancelled")));
		expect(calls("store_credential")).toEqual([]);
		expect(useSessionStore.getState().sessions.size).toBe(0);
	});

	it("can retry a rejected bastion-backed key login and remember only the accepted passphrase", async () => {
		const profile = makeProfile("p");
		const authMethod = { type: "publicKey", privateKeyPath: "/fixture-key", passphraseInKeychain: false } as const;
		profile.users[0]!.authMethod = authMethod;
		profile.jumpHost = { id: "bastion", host: "relay.example", port: 22, user: "ops", authMethod };
		useProfileStore.setState({ profiles: [profile] });
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd !== "connect") return;
			if (!args?.password) throw new Error("Password or passphrase required");
			if (args.password === " ") throw new Error("Key error");
			return "authenticated";
		});
		const { result } = renderConnection();
		await startConnect(result, profile.id);
		expect(result.current.needsPassword).toBe(true);
		await act(async () => result.current.submitPassword(" ", true));
		expect(calls("store_credential")).toEqual([]);
		expect(useSessionStore.getState().sessions.size).toBe(0);

		await startConnect(result, profile.id);
		expect(result.current.needsPassword).toBe(true);
		await act(async () => result.current.submitPassword("  ", true));
		expect(calls("connect").map(({ password }) => password)).toEqual([null, " ", null, "  "]);
		expect(calls("connect")[3]).toMatchObject({ expectedTarget: { authMethod, jumpHost: profile.jumpHost } });
		expect(calls("store_credential")).toEqual([{
			profileId: profile.id, userId, credentialType: "passphrase", value: "  ", expectedTarget: calls("connect")[3]!.expectedTarget,
		}]);
		expect([...useSessionStore.getState().sessions.keys()]).toEqual(["authenticated"]);
	});

	it.each(["in flight", "acknowledged"] as const)("binds an open prompt to its original server when a server change is %s", async (saveState) => {
		const save = deferConnect();
		const original = makeProfile("p");
		const edited = { ...original, host: "new.example" };
		let backendHost = original.host;
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "save_profile") {
				backendHost = edited.host;
				return save.promise;
			}
			if (cmd === "load_profiles") return [edited, makeProfile("q")];
			if (cmd === "connect") {
				if (args!.password === null) throw new Error("Password or passphrase required");
				if ((args!.expectedTarget as ExpectedConnectionTarget)?.host !== backendHost) {
					throw new Error("Connection target changed or could not be confirmed. Start the connection again.");
				}
			}
			return "unexpected-session";
		});
		const { result } = renderConnection();
		const toaster = render(createElement(I18nProvider, null, createElement(Toaster)));
		await startConnect(result, "p");
		expect(result.current.needsPassword).toBe(true);
		await act(async () => { void useProfileStore.getState().saveProfile(edited); });
		if (saveState === "acknowledged") await act(async () => save.resolve("p"));
		await act(async () => result.current.submitPassword("original fixture", true));

		expect(calls("connect").map(({ password }) => password)).toEqual([null, "original fixture"]);
		expect(calls("connect")[1]).toMatchObject({ expectedTarget: { host: original.host } });
		expect(calls("store_credential")).toEqual([]);
		expect(useSessionStore.getState().sessions.size).toBe(0);
		expect(result.current.needsPassword).toBe(false);
		expect(toaster.getByRole("status")).toHaveTextContent("Test Profile: Connection target changed or could not be confirmed. Start the connection again.");
		if (saveState === "in flight") await act(async () => save.resolve("p"));
	});

	it.each(["prompt", "form"] as const)("sends the %s passphrase target and reports a native mismatch in Spanish without remembering it", async (source) => {
		const profile = makeProfile("p");
		profile.users[0]!.authMethod = { type: "publicKey", privateKeyPath: "/fixture-key", passphraseInKeychain: false };
		profile.jumpHost = { id: "jump-fixture", host: "jump.example", port: 2222, user: "relay", authMethod: { type: "password" } };
		useProfileStore.setState({ profiles: [profile] });
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd !== "connect") return;
			throw new Error(args!.password === null
				? "Password or passphrase required"
				: "Connection target changed or could not be confirmed. Start the connection again.");
		});

		const previousLocale = localStorage.getItem("locale");
		localStorage.setItem("locale", "es");
		try {
			const { result } = renderConnection();
			const toaster = render(createElement(I18nProvider, null, createElement(Toaster)));
			const expectedTarget = {
				host: profile.host,
				port: profile.port, username: "admin", authMethod: profile.users[0]!.authMethod, jumpHost: profile.jumpHost,
			};
			if (source === "form") {
				await act(async () => result.current.connect("p", "  fixture  ", userId, true, expectedTarget));
			} else {
				await startConnect(result, "p");
				expect(result.current.needsPassword).toBe(true);
				await act(async () => result.current.submitPassword("  fixture  ", true));
				expect(calls("connect")[0]).not.toHaveProperty("expectedTarget");
			}
			expect(calls("connect").slice(source === "form" ? 0 : 1)).toEqual([
				expect.objectContaining({ profileId: "p", userId, password: "  fixture  ", expectedTarget }),
			]);
			expect(calls("store_credential")).toEqual([]);
			expect(useSessionStore.getState().sessions.size).toBe(0);
			expect(result.current.needsPassword).toBe(false);
			expect(toaster.getByRole("status")).toHaveTextContent(
				"Test Profile: El destino de la conexión cambió o no se pudo confirmar. Inicia la conexión de nuevo.",
			);
		} finally {
			if (previousLocale === null) localStorage.removeItem("locale");
			else localStorage.setItem("locale", previousLocale);
		}
	});

	it.each(["rename", "rejected save", "another user's password", "rejected password"] as const)(
		"S30 keeps a queued override after %s",
		async (change) => {
			const busy = deferConnect();
			let saved = makeProfile("p");
			const other = { ...saved.users[0]!, id: "ops", username: "ops", isDefault: false };
			saved.users.push(other);
			useProfileStore.setState({ profiles: [saved, makeProfile("q")] });
			const failure = new Error("write rejected");
			vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
				if (cmd === "save_profile") {
					if (change === "rejected save") throw failure;
					saved = args!.profileData as ConnectionProfile;
					return saved.id;
				}
				if (cmd === "load_profiles") return [saved, makeProfile("q")];
				if (cmd === "store_credential" && args?.value === "rejected fixture") throw failure;
				if (cmd !== "connect") return;
				if (args!.profileId === "q") return busy.promise;
				if (args!.password === null) throw new Error("Password or passphrase required");
				return "p-session";
			});
			const { result } = renderConnection();
			act(() => {
				void result.current.connect("q");
				void result.current.connect("p", "fixture", userId, true);
			});
			await act(async () => {
				const { saveProfile, storeCredential } = useProfileStore.getState();
				if (change === "rename") await saveProfile({ ...saved, name: "Renamed" });
				if (change === "rejected save") await expect(saveProfile({ ...saved, host: "rejected.example" })).rejects.toBe(failure);
				if (change === "another user's password") await storeCredential("p", other.id, "another fixture");
				if (change === "rejected password") await expect(storeCredential("p", userId, "rejected fixture")).rejects.toBe(failure);
				busy.resolve("q-session");
			});
			expect(calls("connect").map(({ profileId, password }) => [profileId, password])).toEqual([["q", null], ["p", "fixture"]]);
			expect(result.current.needsPassword).toBe(false);
			expect(calls("store_credential").slice(-1)).toEqual([expect.objectContaining({ userId, value: "fixture" })]);
			expect([...useSessionStore.getState().sessions.keys()]).toEqual(["q-session", "p-session"]);
		},
	);

	it.each(["profiles", "current profile"] as const)("S29 waits for failed-save reconciliation from %s before connecting", async (source) => {
		const original = makeProfile("p");
		const persisted = { ...original, host: "persisted.example", port: 2200 };
		const reload = deferConnect<void>();
		const failure = new Error("Profile saved, but failed to delete vault credentials: disk");
		vi.mocked(tauriInvoke).mockImplementation(async (cmd) => {
			if (cmd === "save_profile") throw failure;
			if (cmd === "load_profiles") {
				if (source === "current profile") throw new Error("Disk reload unavailable");
				await reload.promise;
				return [persisted, makeProfile("q")];
			}
			if (cmd === "get_profile") { await reload.promise; return persisted; }
			if (cmd === "connect") throw new Error("Password or passphrase required");
		});
		const { result } = renderConnection();
		let save!: Promise<unknown>;
		let connect!: Promise<void>;
		await act(async () => {
			save = useProfileStore.getState().saveProfile(persisted).catch((error) => error);
			connect = result.current.connect("p");
		});
		const beforeReload = { attempts: calls("connect").length, prompt: result.current.needsPassword };
		await act(async () => {
			reload.resolve();
			expect(await save).toBe(failure);
			await connect;
		});
		expect(beforeReload).toEqual({ attempts: 0, prompt: false });
		expect(result.current.needsPassword).toBe(true);
		expect(result.current.pendingHost).toBe("persisted.example:2200");
		expect(calls("get_profile")).toEqual(source === "current profile" ? [{ profileId: "p" }] : []);
		expect(useProfileStore.getState().profiles.map(({ id }) => id)).toEqual(["p", "q"]);
		expect(calls("store_credential")).toEqual([]);
	});

	it("S29 finishes all credential writes in a cancelled form before a second form saves", async () => {
		installNativeDialog();
		let saved = makeProfile("p");
		saved.users.push({ ...saved.users[0]!, id: "ops", username: "ops", isDefault: false });
		useProfileStore.setState({ profiles: [saved] });
		const writing = deferConnect<void>();
		const effects: string[] = [];
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "save_profile") {
				saved = args!.profileData as ConnectionProfile;
				effects.push(`save ${saved.host}`);
				return saved.id;
			}
			if (cmd === "load_profiles") return [saved];
			if (cmd === "store_credential") {
				effects.push(`write ${saved.host} ${args!.value}`);
				if (args!.value === "first fixture") await writing.promise;
			}
			return [];
		});
		const onConnect = vi.fn();
		const editor = (open: boolean) => createElement(I18nProvider, null, createElement(ConnectionDialog, {
			open, editProfileId: "p", onClose: vi.fn(), onConnectAfterSave: onConnect,
		}));
		const view = render(editor(true));
		const fields = () => view.container.querySelectorAll('.cd-user-row input[type="password"]');
		const original = saved.host;
		fireEvent.change(fields()[0]!, { target: { value: "first fixture" } });
		fireEvent.change(fields()[1]!, { target: { value: "second fixture" } });
		await act(async () => { fireEvent.click(view.getByText(en["connection.save"])); });
		fireEvent.click(view.getByText(en["connection.cancel"]));
		view.rerender(editor(false));
		await act(flushNativeDialogEvents);
		view.rerender(editor(true));
		fireEvent.change(view.container.querySelector("#profile-host")!, { target: { value: "new.example" } });
		fireEvent.change(fields()[0]!, { target: { value: "new fixture" } });
		await act(async () => { fireEvent.click(view.getByText(en["connection.saveConnect"])); });
		const beforeWrite = [...effects];
		expect(onConnect).not.toHaveBeenCalled();
		await act(async () => writing.resolve());
		expect(beforeWrite).toEqual([`save ${original}`, `write ${original} first fixture`]);
		expect(effects).toEqual([...beforeWrite, `write ${original} second fixture`, "save new.example"]);
		expect(onConnect).toHaveBeenCalledExactlyOnceWith("p", "new fixture", userId, expect.objectContaining({ host: "new.example" }));
	});

	it.each(["closed", "replaced"] as const)("S31 ignores a key list from a %s form", async (transition) => {
		installNativeDialog();
		const a = makeProfile("a");
		const b = makeProfile("b");
		const aKey = { path: "/fixture/a", keyType: "A", isEncrypted: false };
		const bKey = { path: "/fixture/b", keyType: "B", isEncrypted: false };
		b.users[0]!.authMethod = { type: "publicKey", privateKeyPath: bKey.path, passphraseInKeychain: false };
		useProfileStore.setState({ profiles: [a, b] });
		const first = deferConnect<typeof aKey[]>();
		vi.mocked(tauriInvoke).mockReturnValueOnce(first.promise).mockResolvedValue([bKey]);
		const editor = (id?: string) => createElement(I18nProvider, null, createElement(ConnectionDialog, {
			open: !!id, editProfileId: id, onClose: vi.fn(),
		}));
		const view = render(editor("a"));
		if (transition === "closed") {
			view.rerender(editor());
			await act(flushNativeDialogEvents);
		}
		await act(async () => { view.rerender(editor("b")); });
		await act(async () => first.resolve([aKey]));
		const picker = view.getByTestId("key-picker-select") as HTMLSelectElement;
		expect(picker.value).toBe(bKey.path);
		expect([...picker.options].map(({ value }) => value)).not.toContain(aKey.path);
	});

	it("a queued connect keeps its secret when nothing changed", async () => {
		const first = deferConnect();
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) =>
			cmd === "connect" && args!.profileId === "q" ? first.promise : "s");
		const { result } = renderConnection();
		act(() => void result.current.connect("q"));
		act(() => void result.current.connect("p", "pw", userId, true));
		await act(async () => first.resolve("q-session"));
		expect(calls("connect")[1]).toMatchObject({ profileId: "p", password: "pw" });
		expect(calls("store_credential").map(({ value }) => value)).toEqual(["pw"]);
	});

	it("remembers the secret when a reload only reorders the bastion fields", async () => {
		const auth = deferConnect();
		const jump = { id: "j", host: "jump.example", port: 22, user: "ops", authMethod: { type: "password" as const } };
		useProfileStore.setState({ profiles: [{ ...makeProfile("p"), jumpHost: jump }] });
		vi.mocked(tauriInvoke).mockImplementation(async (cmd) => (cmd === "connect" ? auth.promise : []));
		const { result } = renderConnection();
		act(() => void result.current.connect("p", "pw", userId, true));
		const { authMethod, ...rest } = jump;
		act(() => useProfileStore.setState({ profiles: [{ ...makeProfile("p"), jumpHost: { authMethod, ...rest } }] }));
		await act(async () => auth.resolve("s"));
		expect(calls("store_credential")).toHaveLength(1);
	});

	it("S24 skips a successful test's queued save when the form closes before it starts", async () => {
		installNativeDialog();
		const writing = deferConnect<void>();
		const other = makeProfile("q");
		vi.mocked(tauriInvoke).mockImplementation(async (cmd, args) => {
			if (cmd === "store_credential" && args!.profileId === other.id) return writing.promise;
			if (cmd === "test_connection") return { authenticated: true, message: "ok", hostKey: "trusted" };
			if (cmd === "save_profile") return args!.profileData && (args!.profileData as ConnectionProfile).id;
			if (cmd === "load_profiles") return [makeProfile("p"), other];
			return [];
		});
		const view = render(createElement(I18nProvider, null, createElement(ConnectionDialog, {
			open: true, editProfileId: "p", onClose: vi.fn(),
		})));
		fireEvent.change(view.container.querySelector(".cd-user-row input[type=password]")!, { target: { value: "test fixture" } });
		const otherSave = useProfileStore.getState().saveProfile(other, {
			credentials: [{ userId, type: "password", value: "other fixture" }],
		});
		await act(async () => { fireEvent.click(view.container.querySelector(".cd-user-row-connect")!); });
		expect(calls("test_connection")).toEqual([expect.objectContaining({ password: "test fixture" })]);
		expect(calls("save_profile")).toEqual([{ profileData: other }]);
		fireEvent.click(view.getByText(en["connection.cancel"]));
		await act(async () => { writing.resolve(); await otherSave; });
		expect(calls("save_profile")).toEqual([{ profileData: other }]);
		expect(calls("store_credential")).toEqual([{ profileId: other.id, userId, credentialType: "password", value: "other fixture" }]);
		expect(useToastStore.getState().toasts).toEqual([]);
	});

	it("a connection test cancelled while saving stores no secret", async () => {
		installNativeDialog();
		const save = deferConnect();
		vi.mocked(tauriInvoke).mockImplementation(async (cmd) => {
			if (cmd === "test_connection") return { authenticated: true, message: "ok", hostKey: "trusted" };
			if (cmd === "save_profile") return save.promise;
			if (cmd === "load_profiles") return [makeProfile("p")];
			return [];
		});
		const view = render(createElement(I18nProvider, null, createElement(ConnectionDialog, {
			open: true, editProfileId: "p", onClose: vi.fn(),
		})));
		fireEvent.change(view.container.querySelector(".cd-user-row input[type=password]")!, { target: { value: "pw" } });
		await act(async () => { fireEvent.click(view.container.querySelector(".cd-user-row-connect")!); });
		expect(calls("save_profile")).toHaveLength(1);
		fireEvent.click(screen.getByText(en["connection.cancel"]));
		await act(async () => save.resolve("p"));
		expect(calls("store_credential")).toEqual([]);
	});
});

it("a late earlier remember cannot discard the next Save & Connect", async () => {
  resetStore();
  const p = makeProfile("p"), auth = deferConnect(), save = deferConnect();
  useProfileStore.setState({ profiles: [p] });
  const used: unknown[] = [], stored: unknown[] = [];
  vi.mocked(tauriInvoke).mockReset().mockImplementation(async (cmd, a) => {
    if (cmd === "save_profile") return save.promise;
    if (cmd === "load_profiles") return [p];
    if (cmd === "store_credential") stored.push(a!.value);
    if (cmd === "connect") return used.push(a!.password) === 1 ? auth.promise : "second";
  });
  const { result } = renderConnection();
  const go = (pw: string) => result.current.connect(p.id, pw, "user-1", true);
  act(() => { void go("first"); });
  const next = useProfileStore.getState().saveProfile(p).then(() => go("second"));
  await act(async () => auth.resolve("first-session"));
  await act(async () => { save.resolve(p.id); await next; });
  expect(used).toEqual(["first", "second"]);
  expect(stored.slice(-1)).toEqual(["second"]);
});

it("a reorder cannot discard a partial save's destination", async () => {
  resetStore();
  const p = makeProfile("p"), q = makeProfile("q"), reload = deferConnect<ConnectionProfile[]>();
  const saved = { ...p, host: "new.example" };
  useProfileStore.setState({ profiles: [p, q] });
  vi.mocked(tauriInvoke).mockReset().mockImplementation(async cmd => {
    if (cmd === "save_profile") throw Error("Profile saved, but failed to delete vault credentials: disk");
    if (cmd === "load_profiles") return reload.promise;
    if (cmd === "get_profile") return saved;
    if (cmd === "connect") throw Error("Password or passphrase required");
  });
  const { result } = renderConnection();
  const { saveProfile, reorderProfiles } = useProfileStore.getState();
  const failed = saveProfile(saved).catch(() => {});
  await act(async () => {});
  const reordered = reorderProfiles(["q", "p"]);
  expect(useProfileStore.getState().profiles.map(({ id }) => id)).toEqual(["q", "p"]);
  await act(async () => { reload.resolve([saved, q]); await failed; await reordered; await result.current.connect("p"); });
  const host = result.current.pendingHost;
  act(() => result.current.cancelConnect());
  expect(host).toBe("new.example:22");
  expect(useProfileStore.getState().profiles.map(({ id }) => id)).toEqual(["q", "p"]);
});

it("a reorder keeps a profile whose save was still in progress", async () => {
  resetStore();
  const p = makeProfile("p"), q = makeProfile("q"), added = makeProfile("new"), save = deferConnect();
  useProfileStore.setState({ profiles: [p, q] });
  vi.mocked(tauriInvoke).mockReset().mockImplementation(async (cmd) => {
    if (cmd === "save_profile") return save.promise;
    if (cmd === "load_profiles") return new Promise(() => {});
  });
  const saving = useProfileStore.getState().saveProfile(added);
  const reordered = useProfileStore.getState().reorderProfiles(["q", "p"]);
  await act(async () => { save.resolve("new"); await saving; await reordered; });
  expect(useProfileStore.getState().profiles.map(({ id }) => id)).toEqual(["q", "p", "new"]);
});

it("a stalled JSON import cannot trap a remembered password and reconnect", async () => {
  resetStore();
  const p = makeProfile("p"), q = makeProfile("q"), pending = deferConnect();
  useProfileStore.setState({profiles:[p,q]});
  const trace: string[] = [];
  vi.mocked(tauriInvoke).mockReset().mockImplementation(async (cmd, a) => {
    if (cmd === "import_profiles") return pending.promise.then(() => ({imported:0,skipped:0,errors:[]}));
    if (cmd === "load_profiles") return [p,q];
    if (cmd === "store_credential") trace.push("stored");
    if (cmd === "connect") {
      trace.push(String(a!.profileId));
      if (trace.length === 1) throw Error("Password or passphrase required");
      return `s${trace.length}`;
    }
  });
  const {result} = renderConnection();
  vi.useFakeTimers();
  try {
    let importing!: Promise<unknown>;
    await act(async () => { importing = useProfileStore.getState().importProfiles("fixture.json"); });
    await act(async () => result.current.connect("p"));
    await act(async () => result.current.submitPassword("fixture", true));
    await act(async () => result.current.disconnect("s2"));
    await act(async () => result.current.connect("q"));
    let reconnect!: Promise<void>;
    await act(async () => {reconnect = result.current.connect("p"); await vi.advanceTimersByTimeAsync(600000);});
    const beforeRelease = [...trace];
    await act(async () => {pending.resolve("ok"); await importing; await reconnect;});
    expect(trace).toContain("stored");
    expect(beforeRelease).toEqual(["p","p","stored","q","p"]);
  } finally {vi.useRealTimers();}
});

it("the latest drag remains optimistic when an earlier drag starts", async () => {
  const p = makeProfile("p"), q = makeProfile("q"), slow = deferConnect(), drag = deferConnect();
  useProfileStore.setState({profiles:[p,q]});
  vi.mocked(tauriInvoke).mockReset().mockImplementation(async (cmd) => {
    if (cmd === "store_credential") return slow.promise;
    if (cmd === "reorder_profiles") return drag.promise;
  });
  const {storeCredential, reorderProfiles} = useProfileStore.getState();
  const ids = () => useProfileStore.getState().profiles.map(p=>p.id);
  const saving = storeCredential(p.id,"user-1","fixture");
  const a = reorderProfiles(["q","p"]);
  expect(ids()).toEqual(["q","p"]);
  const b = reorderProfiles(["p","q"]);
  expect(ids()).toEqual(["p","q"]);
  await act(async()=>{slow.resolve("ok"); await saving;});
  const during = ids();
  drag.resolve("ok"); await Promise.all([a,b]);
  expect(ids()).toEqual(["p","q"]);
  expect(during).toEqual(["p","q"]);
});

it.each(["import","delete","drag"])("a partly failed save still shows the saved server during a rejected %s",async(action)=>{
  resetStore();
  const p=makeProfile("p"), q=makeProfile("q"), fallback=deferConnect<ConnectionProfile>();
  const saved={...p,host:"saved.example"};
  useProfileStore.setState({profiles:[p,q]});
  let reloading=true;
  vi.mocked(tauriInvoke).mockReset().mockImplementation(async cmd=>{
    if(cmd==="save_profile") throw Error("partial failure");
    if(cmd==="load_profiles" && reloading) throw Error("disk");
    if(cmd==="get_profile") return fallback.promise;
    if(cmd==="connect") throw Error("Password or passphrase required");
    if(cmd==="load_profiles") return [saved,q];
    throw Error("rejected change");
  });
  const {result}=renderConnection();
  const {saveProfile,deleteProfile,reorderProfiles,importProfiles}=useProfileStore.getState();
  let failed!:Promise<unknown>, mutation!:Promise<unknown>, connecting!:Promise<void>;
  await act(async()=>{failed=saveProfile(saved).catch(String);});
  await act(async()=>{
    mutation=(action==="delete"?deleteProfile("q"):action==="drag"?reorderProfiles(["q","p"]):importProfiles("fixture.json")).catch(String);
    connecting=result.current.connect("p");
  });
  const before=vi.mocked(tauriInvoke).mock.calls.map(([cmd])=>cmd);
  await act(async()=>{reloading=false;fallback.resolve(saved);await Promise.all([failed,mutation,connecting]);});
  const host=result.current.pendingHost;
  act(()=>result.current.cancelConnect());
  // Import is not queued: a slow file must not hold saves or connects.
  expect(before).toEqual(["save_profile","load_profiles","get_profile",...(action==="import"?["import_profiles"]:[])]);
  expect(host).toBe("saved.example:22");
});
