import { useId } from "react";
import { DisconnectIcon, EditIcon, StatusDot } from "./icons";
import { SidebarRowOverflow } from "./SidebarRowOverflow";
import {
	formatElapsed,
	formatEndpoint,
	getSessionStateKey,
	type filterLiveSessions,
	type Translate,
} from "./sidebarLogic";

interface LiveSessionListProps {
	rows: ReturnType<typeof filterLiveSessions>;
	activeSessionId: string | null;
	onSelectSession: (id: string) => void;
	onRenameSession: (id: string) => void;
	onDisconnect: (id: string) => void;
	onEditProfile: (id: string) => void;
	t: Translate;
}

export function LiveSessionList({
	rows,
	activeSessionId,
	onSelectSession,
	onRenameSession,
	onDisconnect,
	onEditProfile,
	t,
}: LiveSessionListProps) {
	const headingId = useId();
	if (rows.length === 0) return null;

	return (
		<section className="sidebar-connected" aria-labelledby={headingId}>
			<h2 className="sidebar-heading" id={headingId}>
				{t("sidebar.connected")} <span className="sidebar-heading-count">({rows.length})</span>
			</h2>
			<ul className="sidebar-live-list" role="list">
				{rows.map(({ session, profile }) => {
					const name = session.displayName ?? profile?.name ?? session.profileName;
					const user = profile?.users.length === 0 || !session.username
						? t("sidebar.directSession")
						: session.username;
					const path = `${name} › ${user}`;
					const age = session.state === "connected" ? formatElapsed(session.connectedAt) : null;
					const details = [path, t(getSessionStateKey(session.state)),
						formatEndpoint(session.host, session.port, session.username || undefined), age]
						.filter(Boolean).join(" · ");
					const active = session.id === activeSessionId;

					return (
						<li key={session.id} className={`sidebar-live-row${active ? " sidebar-live-row-active" : ""}`}>
							<button
								type="button"
								className="sidebar-live-select"
								aria-label={path}
								aria-current={active ? "true" : undefined}
								title={details}
								onClick={() => onSelectSession(session.id)}
								onDoubleClick={() => onRenameSession(session.id)}
							>
								<StatusDot connected connecting={false} />
								<span className="sidebar-live-name">{name}</span>
								<span className="sidebar-live-separator" aria-hidden="true">›</span>
								<span className="sidebar-live-user">{user}</span>
							</button>
							<div className="sidebar-live-actions">
								{age && <span className="lp-elapsed" aria-hidden="true">{age}</span>}
								<button
									type="button"
									className="lp-action-btn sidebar-live-disconnect"
									title={t("sidebar.disconnect")}
									aria-label={t("sidebar.disconnect")}
									onClick={() => onDisconnect(session.id)}
								>
									<DisconnectIcon />
								</button>
								<SidebarRowOverflow t={t}>
									<button type="button" className="lp-overflow-item" onClick={() => onRenameSession(session.id)}>
										<EditIcon />
										{t("session.rename")}
									</button>
									{profile && (
										<button type="button" className="lp-overflow-item" onClick={() => onEditProfile(profile.id)}>
											<EditIcon />
											{t("sidebar.edit")}
										</button>
									)}
								</SidebarRowOverflow>
							</div>
						</li>
					);
				})}
			</ul>
		</section>
	);
}
