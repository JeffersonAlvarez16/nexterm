// features/sftp/useExternalDownload.ts — Progress banner + error banner state
//
// Backs the "open external", "open with app" and "save as and open" flows:
// a single-file download whose progress is shown in a banner, plus the
// transient error banner used by every failing SFTP action.

import { useCallback, useEffect, useRef, useState } from "react";
import type { TransferEvent } from "../../lib/types";

const ERROR_BANNER_MS = 4000;

export interface ExternalDownloadState {
	fileName: string;
	bytesTransferred: number;
	totalBytes: number;
	label: string;
}

export function useExternalDownload() {
	const [externalDownload, setExternalDownload] =
		useState<ExternalDownloadState | null>(null);
	const [tooLargeMessage, setTooLargeMessage] = useState<string | null>(null);
	const tooLargeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

	// Cleanup too-large timer on unmount
	useEffect(() => {
		return () => {
			if (tooLargeTimerRef.current) clearTimeout(tooLargeTimerRef.current);
		};
	}, []);

	const showError = useCallback((message: string) => {
		setTooLargeMessage(message);
		tooLargeTimerRef.current = setTimeout(() => {
			setTooLargeMessage(null);
			tooLargeTimerRef.current = null;
		}, ERROR_BANNER_MS);
	}, []);

	const showErrorFrom = useCallback(
		(err: unknown) => {
			showError(err instanceof Error ? err.message : String(err));
		},
		[showError],
	);

	const dismissError = useCallback(() => {
		setTooLargeMessage(null);
		if (tooLargeTimerRef.current) {
			clearTimeout(tooLargeTimerRef.current);
			tooLargeTimerRef.current = null;
		}
	}, []);

	const startDownload = useCallback((state: ExternalDownloadState) => {
		setExternalDownload(state);
	}, []);

	const clearDownload = useCallback(() => {
		setExternalDownload(null);
	}, []);

	/** Progress/completed/failed handler shared by every external download flow. */
	const handleTransferEvent = useCallback(
		(event: TransferEvent) => {
			switch (event.event) {
				case "progress":
					setExternalDownload((prev) =>
						prev
							? {
									...prev,
									bytesTransferred: event.data.bytesTransferred,
									totalBytes: event.data.totalBytes,
								}
							: null,
					);
					break;
				case "completed":
					setExternalDownload(null);
					break;
				case "failed":
					setExternalDownload(null);
					showError(event.data.error);
					break;
			}
		},
		[showError],
	);

	/** Rejection handler for external download promises. */
	const failDownload = useCallback(
		(err: unknown) => {
			setExternalDownload(null);
			showErrorFrom(err);
		},
		[showErrorFrom],
	);

	return {
		externalDownload,
		tooLargeMessage,
		showError,
		showErrorFrom,
		dismissError,
		startDownload,
		clearDownload,
		handleTransferEvent,
		failDownload,
	};
}

export type ExternalDownloadApi = ReturnType<typeof useExternalDownload>;
