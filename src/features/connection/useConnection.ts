// features/connection/useConnection.ts — Connection lifecycle hook
//
// Manages: connect, disconnect, host key verification, auth prompts

import { useCallback, useEffect, useRef, useState } from "react";
import { Channel } from "@tauri-apps/api/core";
import { tauriInvoke } from "../../lib/tauri";
import { useSessionStore } from "../../stores/sessionStore";
import { credentialRevision, useProfileStore, waitForProfileSaves } from "../../stores/profileStore";
import { isVaultLockedError } from "../../stores/profileErrors";
import { useToastStore } from "../../stores/toastStore";
import { useTerminal } from "../terminal/useTerminal";
import { useI18n } from "../../lib/i18n";
import { normalizeStartupCommands } from "./startupCommands";
import { connectionErrorLabel, knownHostsPermissionPath } from "./ConnectionErrorMessage";
import { targetFromProfile, sameConnectionTarget, type ConnectDestination, type ExpectedConnectionTarget } from "./connectionTarget";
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

interface SecretBinding {
	userId: string;
	target: ExpectedConnectionTarget;
	revision: number;
	bastionRevision?: number;
}

interface ConnectRequest {
	userId?: string;
	displayName?: string;
	password?: string;
	bastionSecret?: string;
	remember: boolean;
	secret?: SecretBinding;
}

interface BastionOverride {
	value: string;
	remember: boolean;
	attemptId?: string;
}

interface QueuedConnect {
	request: ConnectRequest;
	result: Promise<void>;
	originalSessionId?: SessionId;
	cancel?: () => void;
}

interface ConnectionAttempt {
	/** UI-only metadata for a reconnect; never sent to the backend. */
	displayName?: string;
	originalSessionId?: SessionId;
	/** Successful credential writes for this user when this attempt started. */
	credentialRevision: number;
	profile: ConnectionProfile;
	user: UserCredential;
	phase: "connecting" | "password" | "retryingPassword" | "cancelled";
	finished: Promise<void>;
	release: () => void;
	retry: () => Promise<void>;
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

function notifyConnectFailure(profile: ConnectionProfile, message: string, diagnostic?: string) {
	useToastStore.getState().showToast("error", `${profile.name}: ${message}`, {
		persistent: true, diagnostic,
		dedupeKey: JSON.stringify([profile.id, diagnostic ?? message]),
	});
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
		expectedTarget?: ConnectDestination,
		displayName?: string,
		originalSessionId?: SessionId,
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

function resolveTarget(profileId: string, userId?: string) {
	const profile = useProfileStore.getState().profiles.find((p) => p.id === profileId);
	const user = userId ? profile?.users.find((u) => u.id === userId)
		: profile?.users.find((u) => u.isDefault) ?? profile?.users[0];
	return { profile, user };
}

function isAttemptTargetCurrent({ profile, user }: ConnectionAttempt, target = targetFromProfile(profile, user)): boolean {
	const current = resolveTarget(profile.id, user.id);
	return !!(current.profile && current.user && sameConnectionTarget(targetFromProfile(current.profile, current.user), target));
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
	const bastionOverrides = useRef(new WeakMap<ConnectionAttempt, BastionOverride>());
	const queuedConnects = useRef(new Map<string, QueuedConnect>());
	const [connectionTarget, setConnectionTarget] = useState<ConnectionAttempt | null>(null);
	const [connectError, setConnectError] = useState<string | null>(null);
	const [authRequest, setAuthRequest] = useState<AuthRequest | null>(null);
	const [needsPassword, setNeedsPassword] = useState(false);

	const finishAttempt = useCallback((attempt: ConnectionAttempt) => {
		if (activeAttemptRef.current !== attempt) return;
		clearTimeout(attempt.queueTimeout);
		const bastion = bastionOverrides.current.get(attempt);
		if (bastion) bastion.value = "";
		bastionOverrides.current.delete(attempt);
		activeAttemptRef.current = null;
		setConnectionTarget(null);
		setAuthRequest(null);
		setNeedsPassword(false);
		attempt.release();
	}, []);

	const cancelAttempt = useCallback((attempt: ConnectionAttempt) => {
		attempt.phase = "cancelled";
		const bastionAttemptId = bastionOverrides.current.get(attempt)?.attemptId;
		if (bastionAttemptId) {
			void tauriInvoke<void>("disconnect", { sessionId: bastionAttemptId, pendingBastion: true }).catch(() => {});
		}
		if (attempt.authRequest) rejectAuthRequest(attempt.authRequest, attempt.sessionId);
		finishAttempt(attempt);
	}, [finishAttempt]);

	// Any route that closes the original (including state-driven closes) must
	// invalidate its reconnect, not just remove the visible entry.
	useEffect(() => useSessionStore.subscribe(({ sessions }, previous) => {
		if (sessions === previous.sessions) return;
		const wasClosed = (id: SessionId) => previous.sessions.has(id) && !sessions.has(id);
		let removedQueued = false;
		for (const [key, queued] of queuedConnects.current) {
			if (queued.originalSessionId && wasClosed(queued.originalSessionId)) {
				queuedConnects.current.delete(key);
				queued.cancel?.();
				removedQueued = true;
			}
		}
		const active = activeAttemptRef.current;
		if (active?.originalSessionId && wasClosed(active.originalSessionId)) {
			cancelAttempt(active);
		} else if (active && removedQueued && queuedConnects.current.size === 0) {
			clearTimeout(active.queueTimeout);
			active.queueTimeout = undefined;
		}
	}), [cancelAttempt]);

	const waitForPendingPassword = useCallback(async () => {
		const attempt = activeAttemptRef.current;
		if (attempt?.phase === "password" || attempt?.phase === "retryingPassword") {
			await attempt.finished;
		}
	}, []);

	const runAttempt = useCallback(
		async (attempt: ConnectionAttempt, password?: string, remember = false, target?: ExpectedConnectionTarget) => {
			const { profile, user } = attempt;
			const expectedTarget = target ?? targetFromProfile(profile, user);
			const bastion = bastionOverrides.current.get(attempt);
			const bastionOverride = bastion && {
				value: bastion.value, remember: bastion.remember, attemptId: crypto.randomUUID(),
			};
			if (bastion && bastionOverride) bastion.attemptId = bastionOverride.attemptId;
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
						if (running) {
							attempt.sessionId = sessionId;
							// Session events start only after the bastion phase is done.
							if (bastion) bastion.attemptId = undefined;
						}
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
					...(bastionOverride ? { expectedTarget: { ...expectedTarget, bastionOverride } }
						: password ? { expectedTarget } : {}),
					onEvent,
				});

				const originalId = attempt.originalSessionId;
				const original = originalId ? useSessionStore.getState().sessions.get(originalId) : undefined;
				if (attempt.phase === "cancelled" || (originalId && !original)) {
					// The backend registers the session before returning its id.
					await tauriInvoke<void>("disconnect", { sessionId }).catch((err) => {
						console.warn("Failed to close a cancelled connection", err);
					});
					return;
				}

				connected = true;
				if (remember && password) {
					void storeCredential(
						profile.id,
						user.id,
						password,
						user.authMethod.type === "publicKey" ? "passphrase" : "password",
						{
							target: expectedTarget,
							shouldWrite: () => attempt.phase !== "cancelled"
								&& credentialRevision(profile.id, user.id) === attempt.credentialRevision
								&& isAttemptTargetCurrent(attempt, expectedTarget),
						},
					).catch((err) => {
						useToastStore.getState().showToast("error", t(
							isVaultLockedError(err) ? "vault.unlockToContinue" : "vault.storeCredentialFailed",
						));
					});
				}
				// Use the live alias, including a deliberately cleared name.
				const displayName = originalId ? original?.displayName : attempt.displayName;
				// The removal after successful registration is not a user close.
				attempt.originalSessionId = undefined;
				addSession({
					id: sessionId,
					profileId: profile.id,
					profileName: profile.name,
					...(displayName ? { displayName } : {}),
					host: `${profile.host}:${profile.port}`,
					userId: user.id,
					username: user.username,
					port: profile.port,
					connectedAt: Date.now(),
					state: "connected",
					terminals: [],
					activeTerminalId: null,
				});

				// Add first so removing the dead entry cannot discard a shared workspace.
				if (originalId && originalId !== sessionId) {
					useSessionStore.getState().removeSession(originalId);
				}

				// Trigger startup commands preview if the profile has any
				const commands = normalizeStartupCommands(profile.startupCommands ?? []);
				if (commands.length > 0) {
					setStartupPreview({
						sessionId,
						commands,
						profileName: displayName ?? profile.name,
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
					notifyConnectFailure(profile, t("connection.errorTargetChanged"), msg);
				} else if (knownHostsPermissionPath(msg)) {
					useToastStore.getState().showToast("error", profile.name, {
						persistent: true,
						diagnostic: msg,
						retryConnection: attempt.retry,
						dedupeKey: JSON.stringify([profile.id, msg]),
					});
				} else if (msg.includes("Password or passphrase required")) {
					if (!isAttemptTargetCurrent(attempt)) {
						notifyConnectFailure(profile, t("connection.errorTargetChanged"));
						return;
					}
					// The bastion already authenticated. Reuse its typed secret on
					// retry without a second write that could overwrite a later save.
					if (bastion) bastion.remember = false;
					attempt.phase = "password";
					setNeedsPassword(true);
				} else {
					// A queued connect may start before React renders the inline error.
					const label = connectionErrorLabel(msg);
					notifyConnectFailure(profile, label ? t(label) : msg, label ? msg : undefined);
				}
			} finally {
				running = false;
				if (bastion) bastion.attemptId = undefined;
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
		async function startConnect(profileId: string, password?: string, userId?: string, remember = false, destination?: ConnectDestination, displayName?: string, originalSessionId?: SessionId) {
			if (originalSessionId && !useSessionStore.getState().sessions.has(originalSessionId)) return;
			const queueKey = originalSessionId ? `session:${originalSessionId}` : `profile:${profileId}`;
			const bastionSecret = destination?.bastionSecret;
			const hasOverride = !!(password || bastionSecret);
			const active = activeAttemptRef.current;
			if (originalSessionId && active?.originalSessionId === originalSessionId) return;
			if (!originalSessionId && active?.profile.id === profileId) {
				if (!hasOverride) return;
				cancelAttempt(active);
			}

			const initial = resolveTarget(profileId, userId);
			const target = destination && targetFromProfile(destination, destination);
			const jumpId = target?.jumpHost?.id;
			const secret = hasOverride && initial.profile && initial.user ? {
				userId: initial.user.id,
				target: target ?? targetFromProfile(initial.profile, initial.user),
				revision: credentialRevision(profileId, initial.user.id),
				bastionRevision: jumpId && bastionSecret ? credentialRevision(jumpId, null) : undefined,
			} : undefined;
			const request = { userId, password, bastionSecret, remember, secret, displayName };
			const queued = queuedConnects.current.get(queueKey);
			if (queued) {
				if (originalSessionId) return queued.result;
				if (hasOverride || !(queued.request.password || queued.request.bastionSecret)) queued.request = request;
				return queued.result;
			}

			let settle!: () => void;
			let cancel: (() => void) | undefined;
			const cancelled = originalSessionId
				? new Promise<void>((resolve) => { cancel = resolve; })
				: undefined;
			const entry: QueuedConnect = {
				request, originalSessionId, cancel,
				result: new Promise<void>((resolve) => { settle = resolve; }),
			};
			queuedConnects.current.set(queueKey, entry);
			try {
				while (queuedConnects.current.get(queueKey) === entry) {
					const saves = waitForProfileSaves(profileId);
					if (saves) {
						await (cancelled ? Promise.race([saves, cancelled]) : saves);
						continue;
					}
					const active = activeAttemptRef.current;
					if (!active) break;
					// Keep one auth flow at a time, but don't let it hold the queue indefinitely.
					active.queueTimeout ??= setTimeout(() => {
						if (activeAttemptRef.current !== active) return;
						cancelAttempt(active);
						notifyConnectFailure(active.profile, "Connection attempt timed out");
					}, QUEUED_CONNECT_TIMEOUT_MS);
					await (cancelled ? Promise.race([active.finished, cancelled]) : active.finished);
				}
				if (queuedConnects.current.get(queueKey) !== entry) return;
				queuedConnects.current.delete(queueKey);
				if (originalSessionId && !useSessionStore.getState().sessions.has(originalSessionId)) return;

				const winner = entry.request;
				const { profile, user } = resolveTarget(profileId, winner.userId);
				if (!profile || !user) {
					setConnectError(t(profile ? "connection.errorUserNotFound" : "connection.errorProfileNotFound"));
					return;
				}
				const revision = credentialRevision(profileId, user.id);
				const binding = winner.secret;
				// Retain a typed secret only for the same login and credential revision.
				// The backend also checks its target against the snapshot it will use.
				const sameTarget = binding?.userId === user.id
					&& sameConnectionTarget(binding.target, targetFromProfile(profile, user));
				const override = sameTarget && binding?.revision === revision ? winner.password : undefined;
				const jump = profile.jumpHost;
				const jumpOverride = sameTarget && jump && binding?.bastionRevision === credentialRevision(jump.id, null)
					? winner.bastionSecret : undefined;
				let release!: () => void;
				const finished = new Promise<void>((resolve) => { release = resolve; });
				const retryDisplayName = winner.displayName;
				const attempt: ConnectionAttempt = {
					displayName: retryDisplayName,
					// Consent retries the same login without keeping any typed secrets.
					retry: () => startConnect(profileId, undefined, user.id, false, undefined, retryDisplayName, originalSessionId),
					originalSessionId,
					profile,
					user,
					credentialRevision: revision,
					phase: "connecting",
					finished,
					release,
				};
				if (jumpOverride) bastionOverrides.current.set(attempt, { value: jumpOverride, remember: winner.remember });
				activeAttemptRef.current = attempt;
				setConnectionTarget(attempt);
				setConnectError(null);
				// Cancellation releases callers immediately; runAttempt still drains
				// the native result and closes any session that arrives afterwards.
				await Promise.race([
					runAttempt(attempt, override, winner.remember, binding?.target),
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
