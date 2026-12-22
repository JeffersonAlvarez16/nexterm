// components/layout/sidebar/icons.tsx — Presentational atoms for the sidebar
//
// Sizes and stroke weights stay caller-controlled so each call site keeps the
// exact markup it had before extraction.

interface GlyphProps {
	size: number;
	strokeWidth: number;
	hidden?: boolean;
}

export function ChevronIcon({ collapsed }: { collapsed: boolean }) {
	return (
		<svg
			className={`sidebar-chevron${collapsed ? " sidebar-chevron-collapsed" : ""}`}
			viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5"
			strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"
		>
			<path d="m4.5 6.5 3.5 3.5 3.5-3.5" />
		</svg>
	);
}

export function StarIcon() {
	return (
		<svg viewBox="0 0 16 16" width="13" height="13" fill="none"
			stroke="currentColor" strokeWidth="1.25" strokeLinejoin="round" aria-hidden="true">
			<path d="m8 1.75 1.9 3.85 4.25.62-3.08 3 0.73 4.23-3.8-2-3.8 2 .73-4.23-3.08-3 4.25-.62Z" />
		</svg>
	);
}

export function FolderIcon() {
	return (
		<svg className="sidebar-directory-icon" viewBox="0 0 16 16" fill="none" stroke="currentColor"
			strokeWidth="1.2" strokeLinejoin="round" aria-hidden="true">
			<path d="M2 4h4l1.5 1.5H14V12a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1Z" />
		</svg>
	);
}

export function TerminalIcon() {
	return (
		<svg className="sidebar-directory-icon" viewBox="0 0 16 16" fill="none" stroke="currentColor"
			strokeWidth="1.2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
			<rect x="2" y="3" width="12" height="10" rx="1.5" />
			<path d="m5 6 2 2-2 2m4 0h2" />
		</svg>
	);
}

// ─── Status dot ───────────────────────────────────────────
// idle = hollow ring (text-faint), connecting = copper pulse, live = jade
export function StatusDot({
	connected,
	connecting,
}: {
	connected: boolean;
	connecting: boolean;
}) {
	const state = connected ? "live" : connecting ? "connecting" : "idle";
	return <span className={`lp-status-dot lp-status-dot-${state}`} aria-hidden="true" />;
}

// ─── Padlock icon ─────────────────────────────────────────
// Top-level passwords section entry (independent of any SSH session).
export function PadlockIcon() {
	return (
		<svg
			width="15"
			height="15"
			viewBox="0 0 16 16"
			fill="none"
			aria-hidden="true"
		>
			<rect
				x="3"
				y="7"
				width="10"
				height="7"
				rx="1"
				stroke="currentColor"
				strokeWidth="1.2"
				fill="none"
			/>
			<path
				d="M5 7V5a3 3 0 0 1 6 0v2"
				stroke="currentColor"
				strokeWidth="1.2"
				strokeLinecap="round"
				fill="none"
			/>
			<circle
				cx="8"
				cy="10"
				r="1"
				stroke="currentColor"
				strokeWidth="1.1"
				fill="none"
			/>
			<line
				x1="8"
				y1="11"
				x2="8"
				y2="12.2"
				stroke="currentColor"
				strokeWidth="1.1"
				strokeLinecap="round"
			/>
		</svg>
	);
}

// ─── Line glyphs ──────────────────────────────────────────

export function PlusIcon({ size, strokeWidth, hidden }: GlyphProps) {
	return (
		<svg
			width={size}
			height={size}
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth={strokeWidth}
			strokeLinecap="round"
			strokeLinejoin="round"
			aria-hidden={hidden ? "true" : undefined}
		>
			<line x1="12" y1="5" x2="12" y2="19" />
			<line x1="5" y1="12" x2="19" y2="12" />
		</svg>
	);
}

export function ImportIcon({ size, strokeWidth, hidden }: GlyphProps) {
	return (
		<svg
			width={size}
			height={size}
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth={strokeWidth}
			strokeLinecap="round"
			strokeLinejoin="round"
			aria-hidden={hidden ? "true" : undefined}
		>
			<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
			<polyline points="7 10 12 15 17 10" />
			<line x1="12" y1="15" x2="12" y2="3" />
		</svg>
	);
}

export function ExportIcon({ size, strokeWidth, hidden }: GlyphProps) {
	return (
		<svg
			width={size}
			height={size}
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth={strokeWidth}
			strokeLinecap="round"
			strokeLinejoin="round"
			aria-hidden={hidden ? "true" : undefined}
		>
			<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
			<polyline points="17 8 12 3 7 8" />
			<line x1="12" y1="3" x2="12" y2="15" />
		</svg>
	);
}

export function PlayIcon() {
	return (
		<svg
			width="11"
			height="11"
			viewBox="0 0 24 24"
			fill="currentColor"
			aria-hidden="true"
		>
			<polygon points="5,3 19,12 5,21" />
		</svg>
	);
}

export function EditIcon() {
	return (
		<svg
			width="12"
			height="12"
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth="2"
			strokeLinecap="round"
			strokeLinejoin="round"
			aria-hidden="true"
		>
			<path d="M17 3a2.85 2.83 0 1 1 4 4L7.5 20.5 2 22l1.5-5.5Z" />
		</svg>
	);
}

export function TrashIcon() {
	return (
		<svg
			width="12"
			height="12"
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth="2"
			strokeLinecap="round"
			strokeLinejoin="round"
			aria-hidden="true"
		>
			<polyline points="3 6 5 6 21 6" />
			<path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6" />
			<path d="M10 11v6M14 11v6" />
			<path d="M9 6V4h6v2" />
		</svg>
	);
}

export function SearchIcon() {
	return (
		<svg
			className="sidebar-search-icon-svg"
			width="14"
			height="14"
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth="2"
			strokeLinecap="round"
			strokeLinejoin="round"
		>
			<circle cx="11" cy="11" r="8" />
			<line x1="21" y1="21" x2="16.65" y2="16.65" />
		</svg>
	);
}

export function LockIcon() {
	return (
		<svg
			width="20"
			height="20"
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth="1.5"
			strokeLinecap="round"
			strokeLinejoin="round"
		>
			<rect x="3" y="11" width="18" height="11" rx="2" ry="2" />
			<path d="M7 11V7a5 5 0 0 1 10 0v4" />
		</svg>
	);
}

export function DisconnectIcon() {
	return (
		<svg
			width="11"
			height="11"
			viewBox="0 0 24 24"
			fill="none"
			stroke="currentColor"
			strokeWidth="2.2"
			strokeLinecap="round"
			strokeLinejoin="round"
			aria-hidden="true"
		>
			<path d="M18.36 6.64a9 9 0 1 1-12.73 0" />
			<line x1="12" y1="2" x2="12" y2="12" />
		</svg>
	);
}

export function DragGripIcon() {
	return (
		<svg
			className="lp-drag-grip"
			width="6"
			height="12"
			viewBox="0 0 6 12"
			fill="currentColor"
			aria-hidden="true"
		>
			<circle cx="1.5" cy="2" r="1" />
			<circle cx="4.5" cy="2" r="1" />
			<circle cx="1.5" cy="6" r="1" />
			<circle cx="4.5" cy="6" r="1" />
			<circle cx="1.5" cy="10" r="1" />
			<circle cx="4.5" cy="10" r="1" />
		</svg>
	);
}
