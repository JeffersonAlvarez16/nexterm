// Persistent icon switch in the unified chrome, outside the hidden terminal area.
import { useWorkspaceStore, type MainView } from "../../stores/workspaceStore";
import { useI18n } from "../../lib/i18n";

interface SessionViewToggleProps {
	workspaceKey: string;
	mainView: MainView;
}

export function SessionViewToggle({
	workspaceKey,
	mainView,
}: SessionViewToggleProps) {
	const { t } = useI18n();
	const setMainView = useWorkspaceStore((s) => s.setMainView);
	return (
		<div
			className="session-view-toggle"
			role="group"
			aria-label={t("view.label")}
		>
			{(["terminal", "files", "editor"] as const).map((view) => (
				<button
					key={view}
					type="button"
					className={`session-view-toggle-btn${mainView === view ? " session-view-toggle-btn-active" : ""}`}
					aria-pressed={mainView === view}
					aria-label={t(`view.${view}`)}
					title={t(`view.${view}`)}
					onClick={() => setMainView(workspaceKey, view)}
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
				</button>
			))}
		</div>
	);
}
