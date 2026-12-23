// App.tsx — Root component
//
// Orchestrates: vault unlock, layout, connection dialogs, terminal + SFTP view routing

import { useState, useEffect, useLayoutEffect, useCallback, useMemo, useRef } from "react";
import type { Token } from "./features/snippets/snippetParser";
import { AppLayout } from "./components/layout/AppLayout";
import { SidePanel } from "./components/panel/SidePanel";
import { ConnectionDialog } from "./features/connection/ConnectionDialog";
import { HostKeyDialog } from "./features/connection/HostKeyDialog";
import { MfaChallengeDialog } from "./features/connection/MfaChallengeDialog";
import { AuthPrompt } from "./features/connection/AuthPrompt";
import { ConnectionErrorMessage } from "./features/connection/ConnectionErrorMessage";
import { StartupCommandsDialog } from "./features/connection/StartupCommandsDialog";
import { SnippetPickerModal } from "./features/snippets/SnippetPickerModal";
import { SnippetVariableModal } from "./features/snippets/SnippetVariableModal";
import type { InjectPayload } from "./features/snippets/SnippetVariableModal";
import { SnippetManagerDialog } from "./features/snippets/SnippetManagerDialog";
import { useSnippetStore } from "./stores/snippetStore";
import type { Snippet } from "./stores/snippetStore";
import { injectSnippet } from "./features/snippets/useSnippetInject";
import {
	resolveSessionVars,
	DYNAMIC_VAR_NAMES,
} from "./features/snippets/resolveSessionVars";
import { VaultScreen } from "./features/vault/VaultScreen";
import { PasswordsPanel } from "./features/passwords/PasswordsPanel";
import { UpdateDialog } from "./features/updater/UpdateDialog";
import { CriticalUpdateScreen } from "./features/updater/CriticalUpdateScreen";
import { TerminalTabs } from "./features/terminal/TerminalTabs";
import { useTerminal } from "./features/terminal/useTerminal";
import { SessionViewToggle } from "./features/terminal/SessionViewToggle";
import { PairingApprovalDialog } from "./features/remote/PairingApprovalDialog";
import { useRemoteAvailability } from "./features/remote/useRemoteAvailability";
import { AgentApprovalDialog } from "./features/agents/AgentApprovalDialog";
import "./styles/agents.css";
import { RemoteEditCoordinator } from "./features/sftp/RemoteEditCoordinator";
import { ArchiveCloseCoordinator, protectArchiveClose } from "./features/archive/ArchiveCloseCoordinator";
import { AppExitCoordinator } from "./features/lifecycle/AppExitCoordinator";
import { FileEditor } from "./features/editor/FileEditor";
import { hasCompletedOnboarding, OnboardingTour } from "./components/ui/OnboardingTour";
import { Button } from "./components/ui/Button";
import { Toaster } from "./components/ui/Toaster";
import { useSessionStore } from "./stores/sessionStore";
import { useToastStore } from "./stores/toastStore";
import { useProfileStore } from "./stores/profileStore";
import { useWorkspaceStore, buildWorkspaceKey } from "./stores/workspaceStore";
import { SftpBrowser } from "./features/sftp/SftpBrowser";
import type { SessionEntry, StartupPreview } from "./stores/sessionStore";
import { useConnection } from "./features/connection/useConnection";
import { useBackendSessions } from "./features/connection/useBackendSessions";
import type { ExpectedConnectionTarget } from "./features/connection/connectionTarget";
import { useUpdater } from "./features/updater/useUpdater";
import { useI18n } from "./lib/i18n";
import {
	useGlobalShortcuts,
	QUICK_SWITCHER_EVENT,
	hasOpenDialog,
} from "./lib/useGlobalShortcuts";
import { QuickSwitcher } from "./features/quickswitcher/QuickSwitcher";
import { tauriInvoke } from "./lib/tauri";
import type { ConnectionProfile } from "./lib/types";

interface VaultStatus {
	exists: boolean;
	unlocked: boolean;
}

// ─── Lamplight Launchpad (empty state) ──────────────────────
// Replaces the raw .welcome h2+p with an action-focused surface.

interface WelcomeLaunchpadProps {
	connecting: boolean;
	connectingProfileId: string | null;
	connectError: string | null;
	onNewProfile: () => void;
	onConnect: (profileId: string) => void;
	onCancelConnect: () => void;
	profiles: ConnectionProfile[];
}

// Server + plug glyph — warm line-art, one copper highlight
function ServerGlyph() {
	return (
		<svg
			className="lp-welcome-glyph"
			width="72"
			height="72"
			viewBox="0 0 72 72"
			fill="none"
			xmlns="http://www.w3.org/2000/svg"
			aria-hidden="true"
		>
			{/* Server body */}
			<rect
				x="12"
				y="18"
				width="48"
				height="12"
				rx="3"
				strokeWidth="1.5"
				stroke="currentColor"
			/>
			<rect
				x="12"
				y="34"
				width="48"
				height="12"
				rx="3"
				strokeWidth="1.5"
				stroke="currentColor"
			/>
			{/* Drive dots */}
			<circle cx="20" cy="24" r="2" fill="currentColor" />
			<circle cx="20" cy="40" r="2" fill="currentColor" />
			{/* Status lights — copper highlight on the right-most one */}
			<circle cx="50" cy="24" r="2" fill="currentColor" />
			<circle cx="56" cy="24" r="2" className="lp-glyph-accent" />
			<circle cx="50" cy="40" r="2" fill="currentColor" />
			{/* Plug connector at bottom */}
			<line
				x1="36"
				y1="46"
				x2="36"
				y2="54"
				strokeWidth="1.5"
				stroke="currentColor"
				strokeLinecap="round"
			/>
			<rect
				x="28"
				y="54"
				width="16"
				height="8"
				rx="2"
				strokeWidth="1.5"
				stroke="currentColor"
			/>
			<line
				x1="31"
				y1="58"
				x2="31"
				y2="62"
				strokeWidth="1.5"
				stroke="currentColor"
				strokeLinecap="round"
			/>
			<line
				x1="41"
				y1="58"
				x2="41"
				y2="62"
				strokeWidth="1.5"
				stroke="currentColor"
				strokeLinecap="round"
			/>
		</svg>
	);
}

function timeAgo(isoDate: string): string {
	const ms = Date.now() - new Date(isoDate).getTime();
	const m = Math.floor(ms / 60000);
	if (m < 1) return "<1m";
	if (m < 60) return `${m}m`;
	const h = Math.floor(m / 60);
	if (h < 24) return `${h}h`;
	const d = Math.floor(h / 24);
	return `${d}d`;
}

function WelcomeLaunchpad({
	connecting,
	connectingProfileId,
	connectError,
	onNewProfile,
	onConnect,
	onCancelConnect,
	profiles,
}: WelcomeLaunchpadProps) {
	const { t } = useI18n();

	// Build "Recent" list from profiles sorted by updatedAt (most recent first)
	// Presentational only — no backend change.
	const recentProfiles = useMemo(() => {
		return [...profiles]
			.sort((a, b) => {
				const ta = new Date(a.updatedAt).getTime();
				const tb = new Date(b.updatedAt).getTime();
				return tb - ta;
			})
			.slice(0, 5);
	}, [profiles]);

	// Find the connecting profile name if one is in progress
	const connectingProfile = connectingProfileId
		? profiles.find((p) => p.id === connectingProfileId)
		: null;

	if (connecting && connectingProfile) {
		// Inline progress row — replaces the whole welcome surface while connecting
		return (
			<div className="lp-welcome">
				<div className="lp-welcome-connecting">
					<span className="lp-connecting-dot" />
					<span className="lp-connecting-label">
						{t("welcome.connectingTo", {
							host: `${connectingProfile.host}:${connectingProfile.port}`,
						})}
					</span>
					<button className="lp-connecting-cancel" onClick={onCancelConnect}>
						{t("welcome.cancelConnect")}
					</button>
				</div>
				{connectError && <div className="lp-welcome-error"><ConnectionErrorMessage message={connectError} /></div>}
			</div>
		);
	}

	return (
		<div className="lp-welcome">
			<div className="lp-welcome-column">
				{/* Line-art server glyph */}
				<ServerGlyph />

				{/* Headline */}
				<h1 className="lp-welcome-headline">{t("welcome.headline")}</h1>

				{/* Subline */}
				<p className="lp-welcome-subline">{t("welcome.subline")}</p>

				{/* Primary CTA */}
				<button className="lp-welcome-cta" onClick={onNewProfile}>
					<svg
						width="14"
						height="14"
						viewBox="0 0 24 24"
						fill="none"
						stroke="currentColor"
						strokeWidth="2.5"
						strokeLinecap="round"
						strokeLinejoin="round"
						aria-hidden="true"
					>
						<line x1="12" y1="5" x2="12" y2="19" />
						<line x1="5" y1="12" x2="19" y2="12" />
					</svg>
					{t("welcome.cta")}
				</button>

				{/* Keyboard hint */}
				<p className="lp-welcome-hint">{t("welcome.hint")}</p>

				{/* Error if any */}
				{connectError && <div className="lp-welcome-error"><ConnectionErrorMessage message={connectError} /></div>}

				{/* Recent connections */}
				{recentProfiles.length > 0 && (
					<div className="lp-recent">
						<div className="lp-recent-header">{t("welcome.recent")}</div>
						<div className="lp-recent-list">
							{recentProfiles.map((p) => {
								const defaultUser = p.users.find((u) => u.isDefault) ?? p.users[0];
								const label = defaultUser
									? `${defaultUser.username}@${p.host}`
									: p.host;
								return (
									<button
										key={p.id}
										className="lp-recent-row"
										onClick={() => onConnect(p.id)}
										title={t("welcome.reconnect")}
										aria-label={`${t("welcome.reconnect")} ${p.name} (${label})`}
									>
										<span className="lp-recent-name">{p.name}</span>
										<span className="lp-recent-host">{label}</span>
										<span className="lp-recent-age">{timeAgo(p.updatedAt)}</span>
									</button>
								);
							})}
						</div>
					</div>
				)}
			</div>
		</div>
	);
}

// A session whose transport is gone: the tab stays so the user can retry or
// close it deliberately, instead of the entry vanishing under them.
function deadSessionError(session: SessionEntry): string | null {
	const { state } = session;
	if (typeof state === "object" && "error" in state) return state.error.message;
	return null;
}

function isDeadSession(session: SessionEntry): boolean {
	const { state } = session;
	return (
		state === "disconnected" || (typeof state === "object" && "error" in state)
	);
}

// A restore attempt counts as successful while the session is alive or still
// negotiating; only a missing or dead entry is a failure.
function hasLiveSession(profileId: string, userId: string): boolean {
	for (const session of useSessionStore.getState().sessions.values()) {
		if (session.profileId !== profileId || session.userId !== userId) continue;
		if (!isDeadSession(session)) return true;
	}
	return false;
}

function App() {
	const [agentApprovalOpen, setAgentApprovalOpen] = useState(false);
	return (
		<>
			<AppContent agentApprovalOpen={agentApprovalOpen} />
			<AgentApprovalDialog onPendingChange={setAgentApprovalOpen} />
			<UpdateDialog />
			<CriticalUpdateScreen />
			<AppExitCoordinator />
		</>
	);
}

function AppContent({ agentApprovalOpen }: { agentApprovalOpen: boolean }) {
	const {
		sessions,
		activeSessionId,
		removeSession,
		setActiveSession,
		startupPreview,
		clearStartupPreview,
	} = useSessionStore();
	const { profiles } = useProfileStore();
	const { t } = useI18n();
	const remoteAvailable = useRemoteAvailability();

	// App-global passwords section. When open it takes over the main content
	// area as a full-screen view, independent of any SSH session. Navigating to
	// a connection (connect / open dialog-connect) closes it.
	const passwordsViewOpen = useWorkspaceStore((s) => s.passwordsViewOpen);
	const setPasswordsViewOpen = useWorkspaceStore((s) => s.setPasswordsViewOpen);

	// ── Vault state ──────────────────────────────────────
	const [vaultReady, setVaultReady] = useState(false);
	const [vaultStatus, setVaultStatus] = useState<VaultStatus | null>(null);
	const [vaultStatusFailed, setVaultStatusFailed] = useState(false);

	useGlobalShortcuts(vaultReady && !agentApprovalOpen);

	const handleVaultLocked = useCallback(() => {
		setVaultReady(false);
		void (async () => {
			try {
				const status = await tauriInvoke<VaultStatus>("vault_status");
				setVaultStatus({ ...status, unlocked: false });
			} catch {
				setVaultStatus({ exists: true, unlocked: false });
			}
		})();
	}, []);

	const {
		connecting,
		connectingProfileId,
		connectError,
		hostKeyRequest,
		mfaChallenge,
		needsPassword,
		pendingHost,
		pendingProfileId,
		pendingUser,
		connect,
		disconnect,
		respondHostKey,
		respondMfa,
		submitPassword,
		cancelConnect,
		clearError,
		waitForPendingPassword,
		runStartupCommands,
	} = useConnection({ onVaultLocked: handleVaultLocked });

	const checkVaultStatus = useCallback(async () => {
		setVaultStatusFailed(false);
		try {
			const status = await tauriInvoke<VaultStatus>("vault_status");
			setVaultStatus(status);
			if (status.unlocked) setVaultReady(true);
		} catch {
			setVaultStatusFailed(true);
		}
	}, []);

	useEffect(() => {
		void checkVaultStatus();
	}, [checkVaultStatus]);

	const backendSessionsReady = useBackendSessions();
	// ── Session restore ───────────────────────────
	// After the vault is unlocked, reconnect every session that was open when
	// the app last closed (including crashes — the list is persisted on every
	// connect/disconnect). Runs once per launch, sequentially, so auth prompts
	// never stack.
	const sessionRestoreDone = useRef(false);
	useEffect(() => {
		if (!vaultReady || !backendSessionsReady || sessionRestoreDone.current) return;
		sessionRestoreDone.current = true;

		const savedKeys = [...useWorkspaceStore.getState().openSessions];
		if (savedKeys.length === 0) return;

		const { showToast } = useToastStore.getState();
		showToast("info", t("restore.starting", { count: savedKeys.length }));

		void (async () => {
			await useProfileStore.getState().loadProfiles();
			const currentProfiles = useProfileStore.getState().profiles;
			let attempted = 0;
			let failed = 0;
			for (const key of savedKeys) {
				const separator = key.indexOf(":");
				if (separator <= 0) continue;
				const profileId = key.slice(0, separator);
				const userId = key.slice(separator + 1);
				if (hasLiveSession(profileId, userId)) continue;
				const profile = currentProfiles.find((p) => p.id === profileId);
				if (!profile || !profile.users.some((u) => u.id === userId)) {
					// Profile or user was deleted since last run — drop the stale entry.
					useWorkspaceStore.getState().removeOpenSession(key);
					continue;
				}
				attempted++;
				await connect(profileId, undefined, userId);
				// connect() returns as soon as it needs a password; starting the next
				// one now would reset the prompt the user is still answering.
				await waitForPendingPassword();
				if (!hasLiveSession(profileId, userId)) failed++;
			}

			if (attempted === 0) return;
			if (failed === 0) {
				showToast("success", t("restore.done", { count: attempted }));
			} else {
				showToast("error", t("restore.partial", { failed, total: attempted }));
			}
		})();
	}, [vaultReady, backendSessionsReady, connect, waitForPendingPassword, t]);

	// ── Auto-update check ────────────────────────────────
	const { checkForUpdate } = useUpdater();
	const updateCheckDone = useRef(false);

	useEffect(() => {
		if (!vaultReady || updateCheckDone.current) return;

		const timer = setTimeout(() => {
			updateCheckDone.current = true;
			void checkForUpdate();
		}, 5000);

		return () => clearTimeout(timer);
	}, [vaultReady, checkForUpdate]);

	const handleVaultUnlocked = useCallback(() => {
		setVaultStatus((current) => ({
			...(current ?? { exists: true }),
			unlocked: true,
		}));
		setVaultReady(true);
	}, []);

	const handleVaultReset = useCallback(() => {
		// Vault file deleted — switch to "create new vault" mode
		setVaultReady(false);
		setVaultStatus({ exists: false, unlocked: false });
	}, []);

	// ── Onboarding tour ──────────────────────────────────
	const [showTour, setShowTour] = useState(false);

	useEffect(() => {
		if (vaultReady && !hasCompletedOnboarding()) {
			const timer = setTimeout(() => setShowTour(true), 500);
			return () => clearTimeout(timer);
		}
	}, [vaultReady]);

	const handleStartTour = useCallback(() => {
		setShowTour(true);
	}, []);

	// ── Dialog state ─────────────────────────────────────
	const [showProfileDialog, setShowProfileDialog] = useState(false);

	// ── Quick switcher (Cmd/Ctrl+K; P remains an alias) ──
	const [quickSwitcherOpen, setQuickSwitcherOpen] = useState(false);
	const switcherFocusSession = useRef<string | null>(null);
	const { focusTerminal } = useTerminal();
	const sessionList = useMemo(() => [...sessions.values()], [sessions]);

	useEffect(() => {
		const open = () => {
			if (vaultReady && !agentApprovalOpen && !hasOpenDialog()) setQuickSwitcherOpen(true);
		};
		window.addEventListener(QUICK_SWITCHER_EVENT, open);
		return () => window.removeEventListener(QUICK_SWITCHER_EVENT, open);
	}, [vaultReady, agentApprovalOpen]);

	useEffect(() => {
		if (agentApprovalOpen || !vaultReady) setQuickSwitcherOpen(false);
	}, [agentApprovalOpen, vaultReady]);
	const [editProfileId, setEditProfileId] = useState<string | null>(null);

	// ── Snippet state ─────────────────────────────────────
	const [snippetPickerOpen, setSnippetPickerOpen] = useState(false);
	const [snippetManagerOpen, setSnippetManagerOpen] = useState(false);
	const [snippetVarState, setSnippetVarState] = useState<{
		snippet: Snippet;
		variables: Token[];
		prefilledValues?: Record<string, string>;
	} | null>(null);
	const snippets = useSnippetStore((s) => s.snippets);

	const handleNewProfile = useCallback(() => {
		setEditProfileId(null);
		setShowProfileDialog(true);
	}, []);

	const handleEditProfile = useCallback((profileId: string) => {
		setEditProfileId(profileId);
		setShowProfileDialog(true);
	}, []);

	const handleConnect = useCallback(
		(profileId: string, userId?: string) => {
			setPasswordsViewOpen(false);
			void connect(profileId, undefined, userId);
		},
		[connect, setPasswordsViewOpen],
	);

	const handleSaveAndConnect = useCallback(
		(profileId: string, password?: string, userId?: string, expectedTarget?: ExpectedConnectionTarget) => {
			setPasswordsViewOpen(false);
			void connect(profileId, password, userId, true, expectedTarget);
		},
		[connect, setPasswordsViewOpen],
	);

	const handleDisconnect = useCallback(
		(sessionId: string) => {
			const close = () => { void disconnect(sessionId); };
			if (!protectArchiveClose("session", close, sessionId)) close();
		},
		[disconnect],
	);

	// ── Snippet handlers ──────────────────────────────────
	const DYNAMIC_SET = useMemo(() => new Set<string>(DYNAMIC_VAR_NAMES), []);

	const handleSnippetPick = useCallback(
		(snippet: Snippet, variables: Token[]) => {
			setSnippetPickerOpen(false);
			const activeSession = activeSessionId
				? sessions.get(activeSessionId)
				: undefined;
			const sessionVars = resolveSessionVars(activeSession ?? null);

			// Separate user-promptable vars from dynamic built-in vars (HOST, USERNAME, etc.).
			// Only user vars are passed as `variables` so the modal renders inputs for them.
			// Dynamic vars are passed as `prefilledValues` so the live preview shows their
			// resolved values without producing additional input fields.
			const userVars = variables.filter(
				(tok) => tok.kind === "variable" && !DYNAMIC_SET.has(tok.name),
			);

			// ALL paths — including zero user-variable snippets — go through the
			// SnippetVariableModal. This ensures the user always sees the resolved
			// command and explicitly chooses Insert or Execute before anything runs
			// on the remote host. Silent auto-execute has been removed intentionally.
			setSnippetVarState({
				snippet,
				variables: userVars,
				prefilledValues: sessionVars,
			});
		},
		[activeSessionId, sessions, DYNAMIC_SET],
	);

	const handleSnippetInject = useCallback(
		({ resolvedCommand, mode }: InjectPayload) => {
			const activeSession = activeSessionId
				? sessions.get(activeSessionId)
				: undefined;
			const terminalId = activeSession?.activeTerminalId ?? null;
			void injectSnippet(activeSessionId ?? "", terminalId, resolvedCommand, mode);
			setSnippetVarState(null);
		},
		[activeSessionId, sessions],
	);

	const activeSession = activeSessionId
		? sessions.get(activeSessionId)
		: undefined;

	const activeSessionDead = activeSession ? isDeadSession(activeSession) : false;

	const handleReconnectSession = useCallback(
		(session: SessionEntry) => {
			void connect(session.profileId, undefined, session.userId, false, undefined, session.displayName, session.id);
		},
		[connect],
	);

	// Derive workspaceKey and read mainView for the active session
	const activeWorkspaceKey = activeSession
		? buildWorkspaceKey(activeSession.profileId, activeSession.userId)
		: null;
	const mainView = useWorkspaceStore((s) =>
		activeWorkspaceKey
			? (s.workspaces[activeWorkspaceKey]?.mainView ?? "terminal")
			: "terminal",
	);

	useLayoutEffect(() => {
		if (quickSwitcherOpen || !activeSession || switcherFocusSession.current !== activeSession.id) return;
		switcherFocusSession.current = null;
		if (mainView === "terminal" && activeSession.activeTerminalId && !hasOpenDialog()) {
			focusTerminal(activeSession.activeTerminalId);
		}
	}, [activeSession, focusTerminal, mainView, quickSwitcherOpen]);

	// ── Show vault screen if not ready ───────────────────
	if (!vaultReady) {
		if (vaultStatus === null) {
			return (
				<div className="startup-screen" role={vaultStatusFailed ? "alert" : "status"}>
					<p>{t(vaultStatusFailed ? "startup.checkFailed" : "startup.checking")}</p>
					{vaultStatusFailed && <Button onClick={() => void checkVaultStatus()}>{t("startup.retry")}</Button>}
				</div>
			);
		}
		return (
			<VaultScreen
				vaultExists={vaultStatus.exists}
				onUnlocked={handleVaultUnlocked}
				onVaultReset={handleVaultReset}
			/>
		);
	}

	return (
		<>
			{remoteAvailable && <PairingApprovalDialog />}
			<AppLayout
				onConnect={handleConnect}
				onDisconnect={handleDisconnect}
				onNewProfile={handleNewProfile}
				onEditProfile={handleEditProfile}
				connectingProfileId={connectingProfileId}
				connectError={connectError}
				onClearError={clearError}
				onStartTour={handleStartTour}
				sidePanel={!passwordsViewOpen && activeSession ? <SidePanel /> : undefined}
			>
				{/* Content area */}
				{passwordsViewOpen ? (
					/* Top-level password manager: a full-screen section that takes over
					   the main content area, independent of any SSH session. */
					<div className="passwords-view">
						<PasswordsPanel />
					</div>
				) : activeSession ? (
					<div className="session-view">
						{activeSessionDead && (
							<div className="session-dead-overlay" role="alert">
								<div className="session-dead-card">
									<h2 className="session-dead-title">{t("session.disconnected")}</h2>
									<p className="session-dead-hint">
										{t("session.disconnectedHint", { host: activeSession.host })}
									</p>
									{deadSessionError(activeSession) && (
										<div className="session-dead-error">
											<ConnectionErrorMessage message={deadSessionError(activeSession)!} />
										</div>
									)}
									<div className="session-dead-actions">
										<Button
											variant="primary"
											onClick={() => handleReconnectSession(activeSession)}
										>
											{t("session.reconnect")}
										</Button>
										<Button
											variant="ghost"
											onClick={() => {
												const close = () => removeSession(activeSession.id);
												if (!protectArchiveClose("session", close, activeSession.id)) close();
											}}
										>
											{t("session.close")}
										</Button>
									</div>
								</div>
							</div>
						)}
						<div className="session-content">
							{/* Main column — persistent toggle bar + terminal/files areas */}
							<div className="session-main">
								{/* Terminal area stays mounted in every view: it owns the unified
								    chrome bar (view switch + tabs + connection info), which must
								    remain visible so the user can switch back from Files/Editor.
								    Only the terminal viewport itself is hidden. */}
								<div
									className={`session-terminal-area${mainView === "terminal" ? "" : " session-terminal-area-bar-only"}`}
								>
									<TerminalTabs
										sessionId={activeSession.id}
										onOpenSnippets={() => setSnippetPickerOpen(true)}
										viewsHidden={mainView !== "terminal"}
										viewSwitch={
											<SessionViewToggle
												workspaceKey={activeWorkspaceKey ?? ""}
												mainView={mainView}
											/>
										}
									/>
								</div>
								{/* Files view — mounts SftpBrowser in the full main area */}
								{mainView === "files" && (
									<div className="session-files-area">
										<SftpBrowser
											sessionId={activeSession.id}
											workspaceKey={activeWorkspaceKey ?? ""}
										/>
									</div>
								)}
								{/* Editor view — in-app file editor */}
								{mainView === "editor" && (
									<div className="session-editor-area">
										<FileEditor sessionId={activeSession.id} />
									</div>
								)}
							</div>
						</div>
					</div>
				) : (
					/* No active SSH session: the launchpad fills the main area. */
					<div className="session-view">
						<div className="session-content">
							<div className="session-main">
								<WelcomeLaunchpad
									connecting={connecting}
									connectingProfileId={connectingProfileId}
									connectError={connectError}
									onNewProfile={handleNewProfile}
									onConnect={handleConnect}
									onCancelConnect={cancelConnect}
									profiles={profiles}
								/>
							</div>
						</div>
					</div>
				)}
			</AppLayout>

			{/* Onboarding tour */}
			{showTour && <OnboardingTour onClose={() => setShowTour(false)} />}

			{/* Modals */}
			<ConnectionDialog
				open={showProfileDialog}
				onClose={() => setShowProfileDialog(false)}
				editProfileId={editProfileId}
				onConnectAfterSave={handleSaveAndConnect}
			/>

			<HostKeyDialog
				open={hostKeyRequest !== null}
				request={hostKeyRequest}
				onRespond={respondHostKey}
			/>

			<MfaChallengeDialog
				open={mfaChallenge !== null}
				challenge={mfaChallenge}
				onSubmit={respondMfa}
				onCancel={cancelConnect}
			/>

			<AuthPrompt
				open={needsPassword}
				host={pendingHost}
				username={pendingUser?.username ?? ""}
				profileId={pendingProfileId}
				keyPassphrase={pendingUser?.authMethod.type === "publicKey"}
				onSubmit={submitPassword}
				onCancel={cancelConnect}
			/>

			<RemoteEditCoordinator />
			<ArchiveCloseCoordinator />

			<StartupCommandsDialog
				open={startupPreview !== null}
				commands={startupPreview?.commands ?? []}
				profileName={startupPreview?.profileName}
				onConfirm={() => {
					const preview: StartupPreview | null = startupPreview;
					if (preview) {
						void runStartupCommands(preview.sessionId, preview.commands);
					}
					clearStartupPreview();
				}}
				onCancel={clearStartupPreview}
			/>

			{/* Snippet modals */}
			<SnippetPickerModal
				open={snippetPickerOpen}
				snippets={snippets}
				onPick={handleSnippetPick}
				onManage={() => {
					setSnippetPickerOpen(false);
					setSnippetManagerOpen(true);
				}}
				onClose={() => setSnippetPickerOpen(false)}
			/>

			<SnippetVariableModal
				open={snippetVarState !== null}
				template={snippetVarState?.snippet.template ?? ""}
				variables={snippetVarState?.variables ?? []}
				snippetName={snippetVarState?.snippet.name}
				prefilledValues={snippetVarState?.prefilledValues}
				onInject={handleSnippetInject}
				onClose={() => setSnippetVarState(null)}
			/>

			<SnippetManagerDialog
				open={snippetManagerOpen}
				snippets={snippets}
				onClose={() => setSnippetManagerOpen(false)}
			/>

			<QuickSwitcher
				open={quickSwitcherOpen}
				sessions={sessionList}
				profiles={profiles}
				activeSessionId={activeSessionId}
				onSelectSession={(id) => {
					const session = sessions.get(id);
					if (!session) return;
					setPasswordsViewOpen(false);
					setActiveSession(id);
					useWorkspaceStore.getState().setMainView(buildWorkspaceKey(session.profileId, session.userId), "terminal");
					switcherFocusSession.current = id;
				}}
				onConnect={handleConnect}
				onClose={() => setQuickSwitcherOpen(false)}
			/>

			<Toaster />
		</>
	);
}

export default App;
