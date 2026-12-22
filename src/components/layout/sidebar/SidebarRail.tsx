// components/layout/sidebar/SidebarRail.tsx — Collapsed sidebar rail
//
// Condensed vertical strip shown when the sidebar is collapsed: expand toggle,
// profile actions, live-session shortcuts, and the passwords entry.

import type { ReactNode } from "react";
import type { SessionEntry } from "../../../stores/sessionStore";
import type { ConnectionProfile } from "../../../lib/types";
import {
	ExportIcon,
	ImportIcon,
	PadlockIcon,
	PlusIcon,
	StatusDot,
} from "./icons";
import { isLiveSessionState, type Translate } from "./sidebarLogic";

interface SidebarRailProps {
	profiles: ConnectionProfile[];
	profileSessionMap: Map<string, SessionEntry[]>;
	passwordsViewOpen: boolean;
	setPasswordsViewOpen: (open: boolean) => void;
	isProfileConnected: (id: string) => boolean;
	isProfileConnecting: (id: string) => boolean;
	onToggleCollapsed: () => void;
	onNewProfile: () => void;
	onImportClick: () => void;
	onExportClick: () => void;
	onConnect: (id: string) => void;
	onSelectSession: (id: string) => void;
	agentsAction?: ReactNode;
	settingsAction?: ReactNode;
	t: Translate;
}

export function SidebarRail({
	profiles,
	profileSessionMap,
	passwordsViewOpen,
	setPasswordsViewOpen,
	isProfileConnected,
	isProfileConnecting,
	onToggleCollapsed,
	onNewProfile,
	onImportClick,
	onExportClick,
	onConnect,
	onSelectSession,
	agentsAction,
	settingsAction,
	t,
}: SidebarRailProps) {
	const activeRailProfiles = profiles
		.filter((p) => isProfileConnected(p.id) || isProfileConnecting(p.id))
		.slice(0, 8);

	function handleRailProfileClick(profileId: string) {
		const activeSession = profileSessionMap
			.get(profileId)
			?.find((s) => isLiveSessionState(s.state));

		if (activeSession) {
			onSelectSession(activeSession.id);
			return;
		}

		onConnect(profileId);
	}

	return (
		<div className="sidebar-rail" aria-label={t("sidebar.profiles")}>
			<button
				className="sidebar-rail-toggle"
				onClick={onToggleCollapsed}
				aria-label={t("sidebar.expand")}
				aria-expanded={false}
				title={t("sidebar.expand")}
			>
				<span className="sidebar-rail-mark" aria-hidden="true">
					N
				</span>
				<span className="sidebar-rail-chevron" aria-hidden="true">
					›
				</span>
			</button>

			<div className="sidebar-rail-actions" aria-label={t("sidebar.profiles")}>
				<button
					className="sidebar-rail-btn"
					onClick={onImportClick}
					title={t("sidebar.import")}
					aria-label={t("sidebar.import")}
				>
					<ImportIcon size={15} strokeWidth={2.25} hidden />
				</button>
				<button
					className="sidebar-rail-btn"
					onClick={onExportClick}
					title={t("sidebar.export")}
					aria-label={t("sidebar.export")}
				>
					<ExportIcon size={15} strokeWidth={2.25} hidden />
				</button>
			</div>

			<div className="sidebar-rail-live" role="group" aria-label={t("sidebar.sessions")}>
				{activeRailProfiles.length === 0 ? (
					<span className="sidebar-rail-empty-dot" title={t("sidebar.noProfiles")} />
				) : (
					activeRailProfiles.map((p) => {
						const connected = isProfileConnected(p.id);
						const connecting = isProfileConnecting(p.id);
						const railStateLabel = connecting
							? t("session.connecting")
							: connected
								? t("session.connected")
								: t("session.disconnected");

						return (
							<button
								key={p.id}
								className={`sidebar-rail-profile ${connected ? "sidebar-rail-profile-live" : ""} ${connecting ? "sidebar-rail-profile-connecting" : ""}`}
								onClick={() => handleRailProfileClick(p.id)}
								title={`${p.name} · ${railStateLabel}`}
								aria-label={`${p.name}, ${railStateLabel}`}
							>
								<StatusDot connected={connected} connecting={connecting} />
								<span>{p.name.slice(0, 1).toUpperCase()}</span>
							</button>
						);
					})
				)}
			</div>

			<div className="sidebar-rail-footer">
				{agentsAction}
				<button
					className={`sidebar-rail-btn${passwordsViewOpen ? " sidebar-rail-btn-active" : ""}`}
					onClick={() => setPasswordsViewOpen(!passwordsViewOpen)}
					title={t("sidebar.passwords")}
					aria-label={t("sidebar.passwords")}
					aria-pressed={passwordsViewOpen}
				>
					<PadlockIcon />
				</button>
				{settingsAction}
				<button
					type="button"
					className="sidebar-rail-btn sidebar-rail-btn-primary"
					onClick={onNewProfile}
					title={t("sidebar.newProfile")}
					aria-label={t("sidebar.newProfile")}
				>
					<PlusIcon size={15} strokeWidth={2.5} hidden />
				</button>
			</div>
		</div>
	);
}
