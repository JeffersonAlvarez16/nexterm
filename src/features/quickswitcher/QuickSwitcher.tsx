// features/quickswitcher/QuickSwitcher.tsx — Cmd/Ctrl+P quick switcher
//
// Keyboard-first palette listing open sessions first, then the profiles that
// can still be connected. Enter activates the highlighted row: a session is
// focused, a profile is connected.

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Dialog } from "../../components/ui/Dialog";
import { useI18n } from "../../lib/i18n";
import {
	buildQuickSwitcherItems,
	filterQuickSwitcherItems,
	type QuickSwitcherItem,
	type QuickSwitcherStatus,
} from "./quickSwitcherLogic";
import type { SessionEntry } from "../../stores/sessionStore";
import type { ConnectionProfile } from "../../lib/types";

interface QuickSwitcherProps {
	open: boolean;
	sessions: SessionEntry[];
	profiles: ConnectionProfile[];
	activeSessionId: string | null;
	onSelectSession: (sessionId: string) => void;
	onConnect: (profileId: string) => void;
	onClose: () => void;
}

const STATUS_CLASS: Record<QuickSwitcherStatus, string> = {
	connected: "lp-status-dot-live",
	connecting: "lp-status-dot-connecting",
	disconnected: "lp-status-dot-idle",
};

export function QuickSwitcher({
	open,
	sessions,
	profiles,
	activeSessionId,
	onSelectSession,
	onConnect,
	onClose,
}: QuickSwitcherProps) {
	const { t } = useI18n();
	const [query, setQuery] = useState("");
	const [selected, setSelected] = useState(0);
	const listRef = useRef<HTMLUListElement>(null);

	const items = useMemo(
		() => buildQuickSwitcherItems(sessions, profiles, activeSessionId),
		[sessions, profiles, activeSessionId],
	);
	const filtered = useMemo(
		() => filterQuickSwitcherItems(items, query),
		[items, query],
	);

	useEffect(() => {
		if (!open) return;
		setQuery("");
		setSelected(0);
	}, [open]);

	useEffect(() => {
		setSelected(0);
	}, [query]);

	useEffect(() => {
		listRef.current
			?.querySelector('[aria-selected="true"]')
			?.scrollIntoView({ block: "nearest" });
	}, [selected]);

	const statusLabel = useCallback(
		(status: QuickSwitcherStatus) =>
			status === "connected"
				? t("quickSwitcher.statusConnected")
				: status === "connecting"
					? t("quickSwitcher.statusConnecting")
					: t("quickSwitcher.statusDisconnected"),
		[t],
	);

	const activate = useCallback(
		(item: QuickSwitcherItem) => {
			if (item.kind === "session") onSelectSession(item.sessionId);
			else onConnect(item.profileId);
			onClose();
		},
		[onSelectSession, onConnect, onClose],
	);

	const handleKeyDown = useCallback(
		(event: React.KeyboardEvent) => {
			if (event.key === "Escape") {
				event.preventDefault();
				onClose();
				return;
			}
			if (event.key === "ArrowDown" || event.key === "ArrowUp") {
				event.preventDefault();
				if (filtered.length === 0) return;
				const offset = event.key === "ArrowDown" ? 1 : -1;
				setSelected(
					(current) => (current + offset + filtered.length) % filtered.length,
				);
				return;
			}
			if (event.key === "Enter") {
				event.preventDefault();
				const item = filtered[selected];
				if (item) activate(item);
			}
		},
		[filtered, selected, activate, onClose],
	);

	const firstProfileIndex = filtered.findIndex(
		(item) => item.kind === "profile",
	);

	return (
		<Dialog
			open={open}
			onClose={onClose}
			title=""
			width="520px"
			className="quick-switcher"
			aria-label={t("quickSwitcher.title")}
		>
			{/* The whole surface owns the key handling so arrows work from the input. */}
			<div className="qs-body" onKeyDown={handleKeyDown}>
				<input
					role="searchbox"
					type="search"
					className="qs-input"
					placeholder={t("quickSwitcher.placeholder")}
					aria-label={t("quickSwitcher.placeholder")}
					value={query}
					onChange={(e) => setQuery(e.target.value)}
					autoFocus
				/>

				{filtered.length === 0 ? (
					<div className="qs-empty">{t("quickSwitcher.empty")}</div>
				) : (
					<ul className="qs-list" role="listbox" ref={listRef}>
						{filtered.map((item, index) => (
							<li key={item.key}>
								{index === 0 && item.kind === "session" && (
									<div className="qs-section">{t("quickSwitcher.sessions")}</div>
								)}
								{index === firstProfileIndex && (
									<div className="qs-section">{t("quickSwitcher.profiles")}</div>
								)}
								<div
									role="option"
									aria-selected={index === selected}
									className={`qs-row ${index === selected ? "qs-row-selected" : ""}`}
									onClick={() => activate(item)}
									onMouseEnter={() => setSelected(index)}
								>
									{item.kind === "session" ? (
										<span
											className={`lp-status-dot ${STATUS_CLASS[item.status]}`}
											title={statusLabel(item.status)}
										/>
									) : (
										<span className="qs-row-spacer" />
									)}
									<span className="qs-row-label">{item.label}</span>
									<span className="qs-row-detail">{item.detail}</span>
								</div>
							</li>
						))}
					</ul>
				)}
			</div>
		</Dialog>
	);
}
