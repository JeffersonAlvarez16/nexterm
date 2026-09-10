// features/sftp/SftpBanners.tsx — External download progress + error banners

import type { ExternalDownloadState } from "./useExternalDownload";

interface SftpBannersProps {
	externalDownload: ExternalDownloadState | null;
	tooLargeMessage: string | null;
	onDismissError: () => void;
}

export function SftpBanners({
	externalDownload,
	tooLargeMessage,
	onDismissError,
}: SftpBannersProps) {
	const progressPercent =
		externalDownload && externalDownload.totalBytes > 0
			? (externalDownload.bytesTransferred / externalDownload.totalBytes) * 100
			: 0;

	return (
		<>
			{/* Download progress banner (open external / save as) */}
			{externalDownload && (
				<div className="sftp-too-large-banner sftp-download-progress-banner">
					<div className="sftp-download-progress-info">
						<span>{externalDownload.label}</span>
						{externalDownload.totalBytes > 0 && (
							<span className="sftp-download-progress-pct">
								{Math.round(progressPercent)}%
							</span>
						)}
					</div>
					<div className="sftp-download-progress-bar">
						<div
							className="sftp-download-progress-fill"
							style={{ width: `${progressPercent}%` }}
						/>
					</div>
				</div>
			)}

			{/* Too-large file banner / error banner */}
			{tooLargeMessage && !externalDownload && (
				<div className="sftp-too-large-banner">
					<span>{tooLargeMessage}</span>
					<button className="sftp-too-large-banner-close" onClick={onDismissError}>
						{"\u00D7"}
					</button>
				</div>
			)}
		</>
	);
}
