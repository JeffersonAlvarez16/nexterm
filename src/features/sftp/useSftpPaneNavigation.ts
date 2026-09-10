// features/sftp/useSftpPaneNavigation.ts — Bootstrap + global pane shortcuts
//
// Mount-time SFTP init and initial directory listing, plus the window-level
// keyboard shortcuts that drive the active pane (Alt+Arrows, Tab).

import { useEffect, type RefObject } from "react";
import { homeDir } from "@tauri-apps/api/path";
import type { PaneSource } from "./sftp.types";
import type { useSftp } from "./useSftp";

type SftpApi = ReturnType<typeof useSftp>;

/** Initialize the SFTP channel and load the first directory of each pane. */
export function useSftpBootstrap(
	sftp: SftpApi,
	startupDirectory: string | undefined,
) {
	useEffect(() => {
		void sftp.initSftp();
	}, [sftp.initSftp]);

	// Load initial directories once SFTP is ready
	useEffect(() => {
		if (sftp.sftpInitialized) {
			const initialRemotePath =
				sftp.remotePane.path || startupDirectory || sftp.remoteHome;
			if (initialRemotePath) {
				if (sftp.remotePane.path === initialRemotePath) {
					sftp.refreshRemote();
				} else {
					void sftp.listRemoteDir(initialRemotePath);
				}
			}
			// Load local home directory (use Tauri path API for cross-platform support)
			if (sftp.localPane.path) {
				sftp.refreshLocal();
			} else {
				void homeDir()
					.then((home) => sftp.listLocalDir(home))
					.catch(() => sftp.listLocalDir("/"));
			}
		}
	}, [
		sftp.sftpInitialized,
		sftp.remoteHome,
		sftp.remotePane.path,
		sftp.localPane.path,
		sftp.listRemoteDir,
		sftp.listLocalDir,
		sftp.refreshLocal,
		sftp.refreshRemote,
		startupDirectory,
	]);
}

interface UseSftpShortcutsParams {
	sftp: SftpApi;
	activePane: PaneSource;
	setActivePane: (pane: PaneSource) => void;
	localPaneRef: RefObject<HTMLDivElement | null>;
	remotePaneRef: RefObject<HTMLDivElement | null>;
}

/** Global keyboard shortcuts (PR3): Alt+Left/Right/Up navigation and Tab pane switch. */
export function useSftpShortcuts({
	sftp,
	activePane,
	setActivePane,
	localPaneRef,
	remotePaneRef,
}: UseSftpShortcutsParams) {
	useEffect(() => {
		const handler = (e: KeyboardEvent) => {
			// Ignore when typing in inputs
			if (
				e.target instanceof HTMLInputElement ||
				e.target instanceof HTMLTextAreaElement
			) {
				return;
			}

			// Alt+Left → Back
			if (e.altKey && e.key === "ArrowLeft") {
				e.preventDefault();
				if (activePane === "remote") {
					sftp.goRemoteBack();
				} else {
					sftp.goLocalBack();
				}
				return;
			}

			// Alt+Right → Forward
			if (e.altKey && e.key === "ArrowRight") {
				e.preventDefault();
				if (activePane === "remote") {
					sftp.goRemoteForward();
				} else {
					sftp.goLocalForward();
				}
				return;
			}

			// Alt+Up → Parent directory
			if (e.altKey && e.key === "ArrowUp") {
				e.preventDefault();
				if (activePane === "remote") {
					sftp.navigateRemoteUp();
				} else {
					sftp.navigateLocalUp();
				}
				return;
			}

			// Tab to switch panes (when not in an input)
			if (e.key === "Tab" && !e.ctrlKey && !e.metaKey && !e.altKey) {
				// Don't intercept Tab globally — let natural tab order work
				// unless the active element is the pane itself
				const paneEl =
					activePane === "local" ? localPaneRef.current : remotePaneRef.current;
				if (paneEl && paneEl.contains(e.target as Node)) {
					// If focus is on the pane container, tab switches to other pane
					const isOnPane =
						e.target === paneEl ||
						(e.target as HTMLElement).classList?.contains("sftp-pane");
					if (isOnPane) {
						e.preventDefault();
						setActivePane(activePane === "local" ? "remote" : "local");
						const otherPane =
							activePane === "local" ? remotePaneRef.current : localPaneRef.current;
						// Focus the pane container within the other pane-container
						const otherPaneFocusable =
							otherPane?.querySelector<HTMLElement>(".sftp-pane");
						otherPaneFocusable?.focus();
					}
				}
			}
		};

		window.addEventListener("keydown", handler);
		return () => window.removeEventListener("keydown", handler);
	}, [activePane, sftp]);
}
