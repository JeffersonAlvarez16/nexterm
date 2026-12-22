// features/connection/useConnection.ts — Connection lifecycle hook
//
// Manages: connect, disconnect, host key verification, auth prompts

import { useCallback, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { tauriInvoke } from "../../lib/tauri";
import { useSessionStore } from "../../stores/sessionStore";
import { credentialRevision, isProfileTargetUnconfirmed, useProfileStore } from "../../stores/profileStore";
import { isVaultLockedError } from "../../stores/profileErrors";
import { useToastStore } from "../../stores/toastStore";
import { useTerminal } from "../terminal/useTerminal";
import { useI18n } from "../../lib/i18n";
import { normalizeStartupCommands } from "./startupCommands";
import { targetFromProfile, sameConnectionTarget, type ExpectedConnectionTarget } from "./connectionTarget";
import type {
	ConnectionProfile,
	SessionId,
	SessionState,
	HostKeyVerificationRequest,
	HostKeyVerificationResponse,
	KeyboardInteractiveChallengeRequest,
	UserCredential,
} from "../../lib/types";

// Mirror the Rust SessionStateEvent enum
type SessionStateEvent =
	| { event: "stateChanged"; data: { sessionId: string; state: SessionState } }
	| { event: "hostKeyVerification"; data: HostKeyVerificationRequest }
	| {
			event: "keyboardInteractiveChallenge";
			data: KeyboardInteractiveChallengeRequest;
	  };

type AuthRequest = Exclude<SessionStateEvent, { event: "stateChanged" }>;

const QUEUED_CONNECT_TIMEOUT_MS = 180_000;
const TARGET_CHANGED = "Connection target changed or could not be confirmed. Start the connection again.";

interface ConnectRequest {
	userId?: string;
	resolvedUserId: string;
	target: ExpectedConnectionTarget;
	revision: number;
	password?: string;
	remember: boolean;
}

interface QueuedConnect {
	request: ConnectRequest;
	result: Promise<void>;
}

interface ConnectionAttempt {
	/** Profile and credential saves seen when this attempt started. */
	credentialRevision: number;
	profile: ConnectionProfile;
	user: UserCredential;
	phase: "connecting" | "password" | "retryingPassword" | "cancelled";
	finished: Promise<void>;
	release: () => void;
	queueTimeout?: ReturnType<typeof setTimeout>;
	sessionId?: SessionId;
	authRequest?: AuthRequest;
}

function sendHostKeyResponse(sessionId: SessionId, response: HostKeyVerificationResponse) {
	return tauriInvoke<void>("respond_host_key_verification", { sessionId, response });
}

function sendMfaResponse(sessionId: SessionId, answers: string[]) {
	return tauriInvoke<void>("respond_keyboard_interactive_challenge", {
		sessionId,
		responses: { responses: answers },
	});
}

function rejectAuthRequest(request: AuthRequest, fallbackSessionId?: SessionId) {
	const sessionId = request.data.sessionId ?? fallbackSessionId;
	if (!sessionId) return;
	const rejection = request.event === "hostKeyVerification"
		? sendHostKeyResponse(sessionId, "reject")
		// The backend aborts on a mismatched answer count, before sending any replies.
		: sendMfaResponse(sessionId, request.data.prompts.length ? [] : [""]);
	// The backend may already have stopped waiting for the challenge.
	void rejection.catch(() => {});
}

function notifyConnectFailure(profile: ConnectionProfile, message: string) {
	useToastStore.getState().showToast("error", `${profile.name}: ${message}`);
}

interface UseConnectionOptions {
	onVaultLocked?: () => void;
}

interface UseConnectionReturn {
	connecting: boolean;
	connectingProfileId: string | null;
	connectError: string | null;
	hostKeyRequest: HostKeyVerificationRequest | null;
	mfaChallenge: KeyboardInteractiveChallengeRequest | null;
	needsPassword: boolean;
	pendingHost: string;
	pendingProfileId: string | null;
	pendingUser: UserCredential | null;
	connect: (
		profileId: string,
		password?: string,
		userId?: string,
		remember?: boolean,
		expectedTarget?: ExpectedConnectionTarget,
	) => Promise<void>;
	disconnect: (sessionId: string) => Promise<void>;
	respondHostKey: (response: HostKeyVerificationResponse) => void;
	respondMfa: (answers: string[]) => void;
	submitPassword: (password: string, remember: boolean) => void;
	cancelConnect: () => void;
	clearError: () => void;
	/** Resolves once no password prompt is awaiting the user. Callers that chain
	 *  several connects (session restore) must await it so the next connect does
	 *  not overwrite the prompt the user is still looking at. */
	waitForPendingPassword: () => Promise<void>;
	runStartupCommands: (sessionId: string, commands: string[]) => Promise<void>;
}

function isAttemptTargetCurrent({ profile, user }: ConnectionAttempt): boolean {
	if (isProfileTargetUnconfirmed(profile.id)) return false;
	const current = useProfileStore.getState().profiles.find((p) => p.id === profile.id);
	const currentUser = current?.users.find((u) => u.id === user.id);
	return !!(current && currentUser && sameConnectionTarget(targetFromProfile(current, currentUser), targetFromProfile(profile, user)));
}

/** Only remember a successful secret for the same target and login, and never
 *  replace a newer saved secret. */
function isSecretStillCurrent(attempt: ConnectionAttempt): boolean {
	return isAttemptTargetCurrent(attempt)
		&& credentialRevision(attempt.profile.id, attempt.user.id) === attempt.credentialRevision;
}

export function useConnection(
	options: UseConnectionOptions = {},
): UseConnectionReturn {
	const { onVaultLocked } = options;
	const {
		addSession,
		removeSession,
		updateSessionState,
		clearSessionTerminals,
		setStartupPreview,
	} = useSessionStore();
	const { storeCredential } = useProfileStore();
	const { disposeSessionTerminals } = useTerminal();
	const { t } = useI18n();

	const activeAttemptRef = useRef<ConnectionAttempt | null>(null);
	const queuedConnects = useRef(new Map<string, QueuedConnect>());
	const [connectionTarget, setConnectionTarget] = useState<ConnectionAttempt | null>(null);
	const [connectError, setConnectError] = useState<string | null>(null);
	const [authRequest, setAuthRequest] = useState<AuthRequest | null>(null);
	const [needsPassword, setNeedsPassword] = useState(false);

	const finishAttempt = useCallback((attempt: ConnectionAttempt) => {
		if (activeAttemptRef.current !== attempt) return;
		clearTimeout(attempt.queueTimeout);
		activeAttemptRef.current = null;
		setConnectionTarget(null);
		setAuthRequest(null);
		setNeedsPassword(false);
		attempt.release();
	}, []);

	const cancelAttempt = useCallback((attempt: ConnectionAttempt) => {
		attempt.phase = "cancelled";
		if (attempt.authRequest) rejectAuthRequest(attempt.authRequest, attempt.sessionId);
		finishAttempt(attempt);
	}, [finishAttempt]);

	const waitForPendingPassword = useCallback(async () => {
		const attempt = activeAttemptRef.current;
		if (attempt?.phase === "password" || attempt?.phase === "retryingPassword") {
			await attempt.finished;
		}
	}, []);

	const runAttempt = useCallback(
		async (attempt: ConnectionAttempt, password?: string, remember = false) => {
			const { profile, user } = attempt;
			let running = true;
			let connected = false;
			try {
				// Create Channel for session state events
				const onEvent = new Channel<SessionStateEvent>();
				onEvent.onmessage = (message) => {
					if (attempt.phase === "cancelled") {
						if (running && message.event !== "stateChanged") {
							rejectAuthRequest(message, attempt.sessionId);
						}
						return;
					}
					if (message.event === "stateChanged") {
						// After connect resolves, keep handling state changes for live sessions.
						if (!running && !connected) return;
						const { sessionId, state } = message.data;
						if (running) attempt.sessionId = sessionId;
						updateSessionState(sessionId, state);
						// Server-initiated disconnect: tear down the terminals but keep
						// the session entry so its tab survives with a Reconnect CTA.
						// state may be the string "disconnected" or an error object
						// { error: { message } }.
						const isTerminal =
							state === "disconnected" ||
							(typeof state === "object" && "error" in state);
						if (isTerminal) {
							disposeSessionTerminals(sessionId);
							clearSessionTerminals(sessionId);
						}
					} else if (running) {
						attempt.authRequest = message;
						setAuthRequest(message);
					}
				};

				const sessionId = await tauriInvoke<SessionId>("connect", {
					profileId: profile.id,
					userId: user.id,
					password: password || null,
					...(password ? { expectedTarget: targetFromProfile(profile, user) } : {}),
					onEvent,
				});

				if (attempt.phase === "cancelled") {
					// The backend registers the session before returning its id.
					await tauriInvoke<void>("disconnect", { sessionId }).catch((err) => {
						console.warn("Failed to close a cancelled connection", err);
					});
					return;
				}

				connected = true;
				if (remember && password && isSecretStillCurrent(attempt)) {
					void storeCredential(
						profile.id,
						user.id,
						password,
						user.authMethod.type === "publicKey" ? "passphrase" : "password",
					).catch((err) => {
						useToastStore.getState().showToast("error", t(
							isVaultLockedError(err) ? "vault.unlockToContinue" : "vault.storeCredentialFailed",
						));
					});
				}
				addSession({
					id: sessionId,
					profileId: profile.id,
					profileName: profile.name,
					host: `${profile.host}:${profile.port}`,
					userId: user.id,
					username: user.username,
					port: profile.port,
					connectedAt: Date.now(),
					state: "connected",
					terminals: [],
					activeTerminalId: null,
				});

				// Trigger startup commands preview if the profile has any
				const commands = normalizeStartupCommands(profile.startupCommands ?? []);
				if (commands.length > 0) {
					setStartupPreview({
						sessionId,
						commands,
						profileName: profile.name,
					});
				}
			} catch (err) {
				if (attempt.phase === "cancelled") return;
				const msg = String(err);
				if (isVaultLockedError(err)) {
					setConnectError(null);
					finishAttempt(attempt);
					onVaultLocked?.();
				} else if ((err instanceof Error ? err.message : msg) === TARGET_CHANGED) {
					notifyConnectFailure(profile, t("connection.errorTargetChanged"));
				} else if (msg.includes("Password or passphrase required")) {
					if (!isAttemptTargetCurrent(attempt)) {
						notifyConnectFailure(profile, t("connection.errorTargetChanged"));
						return;
					}
					attempt.phase = "password";
					setNeedsPassword(true);
				} else {
					// A queued connect may start before React renders the inline error.
					notifyConnectFailure(profile, msg);
				}
			} finally {
				running = false;
				attempt.authRequest = undefined;
				attempt.sessionId = undefined;
				if (attempt.phase === "password") setAuthRequest(null);
				else finishAttempt(attempt);
			}
		},
		[
			addSession,
			updateSessionState,
			clearSessionTerminals,
			setStartupPreview,
			disposeSessionTerminals,
			onVaultLocked,
			finishAttempt,
			storeCredential,
			t,
		],
	);

	const connect = useCallback(
		async (profileId: string, password?: string, userId?: string, remember = false, expectedTarget?: ExpectedConnectionTarget) => {
			if (activeAttemptRef.current?.profile.id === profileId) return;

			function resolveTarget(requestedUserId?: string) {
				const profile = useProfileStore.getState().profiles.find((p) => p.id === profileId);
				if (!profile) {
					setConnectError(t("connection.errorProfileNotFound"));
					return;
				}
				const user = requestedUserId
					? profile.users.find((u) => u.id === requestedUserId)
					: profile.users.find((u) => u.isDefault) ?? profile.users[0];
				if (!user) {
					setConnectError(t("connection.errorUserNotFound"));
					return;
				}
				return { profile, user, revision: credentialRevision(profileId, user.id) };
			}

			const target = resolveTarget(userId);
			if (!target) return;
			const requestedTarget = targetFromProfile(target.profile, target.user);
			// Save & Connect binds the secret to the form that collected it, even
			// if the store was refreshed while saving other users' credentials.
			if (password && expectedTarget && !sameConnectionTarget(expectedTarget, requestedTarget)) {
				notifyConnectFailure(target.profile, t("connection.errorTargetChanged"));
				return;
			}
			const request = {
				userId, resolvedUserId: target.user.id, target: requestedTarget, revision: target.revision, password, remember,
			};
			const queued = queuedConnects.current.get(profileId);
			if (queued) {
				// Replace the request in place: keep its position and let all callers
				// wait for the winning attempt (including the session restore loop).
				queued.request = request;
				return queued.result;
			}

			let settle!: () => void;
			const entry: QueuedConnect = {
				request,
				result: new Promise<void>((resolve) => { settle = resolve; }),
			};
			queuedConnects.current.set(profileId, entry);
			try {
				for (;;) {
					const active = activeAttemptRef.current;
					if (!active) break;
					// Keep one auth flow at a time, but don't let it hold the queue indefinitely.
					active.queueTimeout ??= setTimeout(() => {
						if (activeAttemptRef.current !== active) return;
						cancelAttempt(active);
						notifyConnectFailure(active.profile, "Connection attempt timed out");
					}, QUEUED_CONNECT_TIMEOUT_MS);
					await active.finished;
				}
				queuedConnects.current.delete(profileId);

				const winner = entry.request;
				const latest = resolveTarget(winner.userId);
				if (!latest) return;
				const { profile, user, revision } = latest;
				if (isProfileTargetUnconfirmed(profileId)) {
					notifyConnectFailure(profile, t("connection.errorTargetChanged"));
					return;
				}
				// Discard an override if a newer save superseded it while queued.
				const unchanged = revision === winner.revision && user.id === winner.resolvedUserId
					&& sameConnectionTarget(targetFromProfile(profile, user), winner.target);
				let release!: () => void;
				const finished = new Promise<void>((resolve) => { release = resolve; });
				const attempt: ConnectionAttempt = {
					profile,
					user,
					credentialRevision: revision,
					phase: "connecting",
					finished,
					release,
				};
				activeAttemptRef.current = attempt;
				setConnectionTarget(attempt);
				setConnectError(null);
				// Cancellation releases callers immediately; runAttempt still drains
				// the native result and closes any session that arrives afterwards.
				await Promise.race([
					runAttempt(attempt, unchanged ? winner.password : undefined, unchanged && winner.remember),
					finished,
				]);
			} finally {
				settle();
			}
		},
		[cancelAttempt, runAttempt, t],
	);

	const disconnect = useCallback(
		async (sessionId: string) => {
			try {
				await tauriInvoke<void>("disconnect", { sessionId });
				// Dispose xterm.js instances BEFORE removing the session from the store
				// so any remaining references are cleaned up first (PTY leak fix).
				disposeSessionTerminals(sessionId);
				removeSession(sessionId);
			} catch (err) {
				setConnectError(String(err));
			}
		},
		[removeSession, disposeSessionTerminals],
	);

	const respondToAuth = useCallback(
		(event: AuthRequest["event"], send: (sessionId: SessionId) => Promise<void>) => {
			const attempt = activeAttemptRef.current;
			if (!attempt || authRequest?.event !== event || attempt.authRequest !== authRequest) return;
			const sessionId = authRequest.data.sessionId ?? attempt.sessionId;
			if (!sessionId) return;
			attempt.authRequest = undefined;
			setAuthRequest(null);
			void send(sessionId).catch((err) => {
				if (activeAttemptRef.current === attempt) setConnectError(String(err));
			});
		},
		[authRequest],
	);

	const respondHostKey = useCallback(
		(response: HostKeyVerificationResponse) => respondToAuth(
			"hostKeyVerification", (sessionId) => sendHostKeyResponse(sessionId, response),
		),
		[respondToAuth],
	);

	const respondMfa = useCallback(
		(answers: string[]) => respondToAuth(
			"keyboardInteractiveChallenge", (sessionId) => sendMfaResponse(sessionId, answers),
		),
		[respondToAuth],
	);

	const submitPassword = useCallback(
		(password: string, remember: boolean) => {
			const attempt = activeAttemptRef.current;
			if (attempt?.phase !== "password" || attempt !== connectionTarget) return;
			attempt.phase = "retryingPassword";
			setNeedsPassword(false);
			void runAttempt(attempt, password, remember);
		},
		[connectionTarget, runAttempt],
	);

	const cancelConnect = useCallback(() => {
		setConnectError(null);
		const attempt = activeAttemptRef.current;
		if (attempt) cancelAttempt(attempt);
	}, [cancelAttempt]);

	const clearError = useCallback(() => {
		setConnectError(null);
	}, []);

	// Inject startup commands into the active terminal PTY sequentially.
	const runStartupCommands = useCallback(
		async (sessionId: string, commands: string[]) => {
			// The preview can be confirmed before the PTY is ready: activeTerminalId
			// is null until TerminalTabs mounts, then a placeholder 'pending-<uuid>'
			// until onTerminalOpened swaps in the real id. Writing to either is a
			// no-op (null) or a backend reject (pending). Wait briefly for a real id.
			const isReady = (id: string | null | undefined): id is string =>
				!!id && !id.startsWith("pending-");

			let terminalId = useSessionStore
				.getState()
				.sessions.get(sessionId)?.activeTerminalId;
			for (let i = 0; i < 50 && !isReady(terminalId); i++) {
				await new Promise((r) => setTimeout(r, 100));
				terminalId = useSessionStore
					.getState()
					.sessions.get(sessionId)?.activeTerminalId;
			}
			if (!isReady(terminalId)) {
				useToastStore.getState().showToast("error", t("terminal.noTerminal"));
				return;
			}

			try {
				for (const cmd of commands) {
					const data = Array.from(new TextEncoder().encode(cmd + "\n"));
					await tauriInvoke<void>("write_terminal", {
						sessionId,
						terminalId,
						data,
					});
				}
			} catch (err) {
				console.error("Failed to run startup commands", err);
			}
		},
		[t],
	);

	return {
		connecting: connectionTarget !== null,
		connectingProfileId: connectionTarget?.profile.id ?? null,
		connectError,
		hostKeyRequest: authRequest?.event === "hostKeyVerification" ? authRequest.data : null,
		mfaChallenge: authRequest?.event === "keyboardInteractiveChallenge" ? authRequest.data : null,
		needsPassword,
		pendingHost: connectionTarget ? `${connectionTarget.profile.host}:${connectionTarget.profile.port}` : "",
		pendingProfileId: connectionTarget?.profile.id ?? null,
		pendingUser: connectionTarget?.user ?? null,
		connect,
		disconnect,
		respondHostKey,
		respondMfa,
		submitPassword,
		cancelConnect,
		clearError,
		waitForPendingPassword,
		runStartupCommands,
	};
}
