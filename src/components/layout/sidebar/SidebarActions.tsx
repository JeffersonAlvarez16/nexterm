// components/layout/sidebar/SidebarActions.tsx — Search box and profile actions
//
// The primary action ("New") stays inline; the low-frequency transfer actions
// (import/export) live behind an overflow menu so the row carries one clear weight.

import { useEffect, useRef, useState } from "react";
import { ExportIcon, ImportIcon, PlusIcon, SearchIcon } from "./icons";
import type { Translate } from "./sidebarLogic";

interface SidebarActionsProps {
	searchQuery: string;
	onSearchChange: (value: string) => void;
	searchInputRef: React.RefObject<HTMLInputElement | null>;
	onNewProfile: () => void;
	onImportClick: () => void;
	onExportClick: () => void;
	t: Translate;
}

export function SidebarActions({
	searchQuery,
	onSearchChange,
	searchInputRef,
	onNewProfile,
	onImportClick,
	onExportClick,
	t,
}: SidebarActionsProps) {
	const [menuOpen, setMenuOpen] = useState(false);
	const menuRef = useRef<HTMLDivElement>(null);
	const menuButtonRef = useRef<HTMLButtonElement>(null);

	useEffect(() => {
		if (!menuOpen) return;
		function handleClickOutside(e: MouseEvent) {
			if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
				setMenuOpen(false);
			}
		}
		function handleKeyDown(e: KeyboardEvent) {
			if (e.key === "Escape") {
				setMenuOpen(false);
				menuButtonRef.current?.focus();
			}
		}
		document.addEventListener("mousedown", handleClickOutside);
		document.addEventListener("keydown", handleKeyDown);
		return () => {
			document.removeEventListener("mousedown", handleClickOutside);
			document.removeEventListener("keydown", handleKeyDown);
		};
	}, [menuOpen]);

	return (
		<div className="sidebar-search">
			<div className="sidebar-search-wrapper">
				<SearchIcon />
				<input
					ref={searchInputRef}
					className="sidebar-search-input"
					type="text"
					placeholder={t("sidebar.search")}
					value={searchQuery}
					onChange={(e) => onSearchChange(e.target.value)}
					autoComplete="off"
					autoCorrect="off"
					autoCapitalize="off"
					spellCheck={false}
					data-form-type="other"
					data-lpignore="true"
				/>
			</div>

			<div className="sidebar-actions-row">
				<button
					type="button"
					className="sidebar-new-btn sidebar-action-btn-primary"
					onClick={onNewProfile}
					title={t("sidebar.newProfile")}
				>
					<PlusIcon size={12} strokeWidth={2.5} hidden />
					<span>{t("sidebar.newProfileShort")}</span>
				</button>

				<div className="sidebar-more-wrapper" ref={menuRef}>
					<button
						type="button"
						ref={menuButtonRef}
						className="sidebar-more-btn"
						onClick={() => setMenuOpen((prev) => !prev)}
						aria-haspopup="menu"
						aria-expanded={menuOpen}
						aria-label={t("sidebar.moreActions")}
						title={t("sidebar.moreActions")}
					>
						<span className="sidebar-more-dots" aria-hidden="true">
							&#xB7;&#xB7;&#xB7;
						</span>
					</button>

					{menuOpen && (
						<div className="sidebar-more-menu" role="menu">
							<button
								type="button"
								role="menuitem"
								className="sidebar-more-item"
								onClick={() => {
									setMenuOpen(false);
									onImportClick();
								}}
							>
								<ImportIcon size={12} strokeWidth={2} hidden />
								{t("sidebar.import")}
							</button>
							<button
								type="button"
								role="menuitem"
								className="sidebar-more-item"
								onClick={() => {
									setMenuOpen(false);
									onExportClick();
								}}
							>
								<ExportIcon size={12} strokeWidth={2} hidden />
								{t("sidebar.export")}
							</button>
						</div>
					)}
				</div>
			</div>
		</div>
	);
}
