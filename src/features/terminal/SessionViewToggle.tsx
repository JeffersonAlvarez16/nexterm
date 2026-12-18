// Persistent view switch in the unified chrome, outside the hidden terminal area.
import { useRef, type KeyboardEvent } from "react";
import { useWorkspaceStore, type MainView } from "../../stores/workspaceStore";
import { useI18n } from "../../lib/i18n";

interface SessionViewToggleProps {
	workspaceKey: string;
	mainView: MainView;
}

const VIEWS = ["terminal", "files", "editor"] as const satisfies readonly MainView[];

export function SessionViewToggle({
	workspaceKey,
	mainView,
}: SessionViewToggleProps) {
	const { t } = useI18n();
	const setMainView = useWorkspaceStore((s) => s.setMainView);
	const segments = useRef<(HTMLButtonElement | null)[]>([]);

	function handleArrow(event: KeyboardEvent<HTMLButtonElement>, index: number) {
		const { key } = event;
		const step = key === "ArrowRight" || key === "ArrowDown" ? 1
			: key === "ArrowLeft" || key === "ArrowUp" ? -1 : 0;
		if (!step) return;

		const next = (index + step + VIEWS.length) % VIEWS.length;
		const view = VIEWS[next];
		if (view === undefined) return;
		event.preventDefault();
		setMainView(workspaceKey, view);
		segments.current[next]?.focus();
	}

	return (
		<div
			className="session-view-toggle"
			role="radiogroup"
			aria-label={t("view.label")}
		>
			{VIEWS.map((view, index) => (
				<button
					key={view}
					ref={(el) => { segments.current[index] = el; }}
					type="button"
					className="session-view-toggle-btn"
					role="radio"
					aria-checked={mainView === view}
					tabIndex={mainView === view ? 0 : -1}
					aria-label={t(`view.${view}`)}
					title={t(`view.${view}`)}
					onClick={() => setMainView(workspaceKey, view)}
					onKeyDown={(event) => handleArrow(event, index)}
				>
					<svg
						width="16"
						height="16"
						viewBox="0 0 24 24"
						fill="none"
						stroke="currentColor"
						strokeWidth="1.75"
						strokeLinecap="round"
						strokeLinejoin="round"
						aria-hidden="true"
					>
						{view === "terminal" ? (
							<path d="m4 6 6 6-6 6m9 0h7" />
						) : view === "files" ? (
							<path d="M3 7V5h7l2 3h9v12H3V7Z" />
						) : (
							<>
								<path d="M5 3h9l5 5v13H5V3Zm9 0v5h5" />
								<path d="M9 12h6m-6 4h6" />
							</>
						)}
					</svg>
					<span className="session-view-toggle-label">{t(`view.${view}`)}</span>
				</button>
			))}
		</div>
	);
}
