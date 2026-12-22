import { useEffect, useRef, useState, type ReactNode } from "react";
import type { Translate } from "./sidebarLogic";

export function SidebarRowOverflow({ children, t }: { children: ReactNode; t: Translate }) {
	const [open, setOpen] = useState(false);
	const wrapperRef = useRef<HTMLDivElement>(null);
	const buttonRef = useRef<HTMLButtonElement>(null);
	const label = t("sidebar.overflow");

	useEffect(() => {
		if (!open) return;
		function handleOutsideClick(event: MouseEvent) {
			if (!wrapperRef.current?.contains(event.target as Node)) setOpen(false);
		}
		document.addEventListener("mousedown", handleOutsideClick);
		return () => document.removeEventListener("mousedown", handleOutsideClick);
	}, [open]);

	function closeAndFocus() {
		setOpen(false);
		buttonRef.current?.focus();
	}

	return (
		<div
			className="lp-overflow-wrapper"
			ref={wrapperRef}
			onBlur={(event) => {
				if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
			}}
			onKeyDown={(event) => {
				if (event.key === "Escape" && open) {
					event.stopPropagation();
					closeAndFocus();
				}
			}}
		>
			<button
				type="button"
				ref={buttonRef}
				className="lp-action-btn lp-action-btn-overflow"
				onClick={() => setOpen((previous) => !previous)}
				title={label}
				aria-label={label}
				aria-expanded={open}
			>
				<span className="lp-overflow-dots" aria-hidden="true">···</span>
			</button>
			{open && <div className="lp-overflow-menu" onClick={closeAndFocus}>{children}</div>}
		</div>
	);
}
