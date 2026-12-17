// features/sftp/FilePane.tsx — Single file listing pane (used for both local and remote)
//
// Shows: PathBar (nav + always-editable path input), sortable table columns,
// file rows with icons, loading state, empty state, error state.
// Supports keyboard navigation: Arrow Up/Down, Enter, Backspace.

import { useState, useMemo, useCallback, useRef, useEffect } from "react";
import { defaultRangeExtractor, observeElementRect, useVirtualizer } from "@tanstack/react-virtual";
import { Spinner } from "../../components/ui/Spinner";
import { PathBar } from "./PathBar";
import { FilePaneRow } from "./FilePaneRow";
import { useI18n } from "../../lib/i18n";
import type { FileEntry, SearchResult } from "../../lib/types";
import type { SortConfig, SortField } from "./sftp.types";
import type { FilePaneProps, SearchMode } from "./filePaneTypes";
import {
    draggedEntries,
    emptyStateKey,
    filterEntries,
    findPrefixMatchIndex,
    formatSize,
    isNavigable,
    isOpenableFile,
    isTypeSearchKey,
    nextRowClickSelection,
    nextSortConfig,
    parseDragPayload,
    searchResultEntry,
    serializeDragPayload,
    sortEntries,
} from "./filePaneLogic";

export type { SearchMode };

const TYPE_SEARCH_RESET_MS = 1500;
const INITIAL_RECT = { width: 0, height: 240 };
const ROW_HEIGHT = 28;
const SEARCH_ROW_HEIGHT = 42;
const EMPTY_ROWS: FileEntry[] = [];

// ─── Column Header ──────────────────────────────────────

function ColumnHeader({
    label,
    field,
    sort,
    onSort,
    className,
}: {
    label: string;
    field: SortField;
    sort: SortConfig;
    onSort: (field: SortField) => void;
    className?: string;
}) {
    const isActive = sort.field === field;
    const arrow = isActive
        ? sort.direction === "asc"
            ? " \u25B2"
            : " \u25BC"
        : "";
    return (
        <div
            className={`sftp-col-header ${className ?? ""} ${isActive ? "sftp-col-active" : ""}`}
            onClick={() => onSort(field)}
        >
            {label}
            {arrow}
        </div>
    );
}

// ─── Component ──────────────────────────────────────────

export function FilePane({
    source,
    path,
    entries,
    loading,
    error,
    onNavigate,
    onNavigateUp,
    onRefresh,
    onContextMenu,
    selectedEntries,
    onSelectionChange,
    onFileAction,
    onDragStart,
    onDrop,
    searchMode,
    searchQuery,
    searchResults,
    searchLoading,
    onSearchQueryChange,
    onSearchModeChange,
    onSearchSubmit,
    onSearchClear,
    canGoBack,
    canGoForward,
    onGoBack,
    onGoForward,
    onGoHome,
    isFocused,
    onPaneFocus,
    onTransfer,
    onNewFolder,
    selectedCount,
}: FilePaneProps) {
    const { t } = useI18n();
    const [sort, setSort] = useState<SortConfig>({
        field: "name",
        direction: "asc",
    });
    const searchInputRef = useRef<HTMLInputElement>(null);
    const tableBodyRef = useRef<HTMLDivElement>(null);
    const [focusedIndex, setFocusedIndex] = useState(-1);
    const [typeSearchQuery, setTypeSearchQuery] = useState("");
    const typeSearchTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(
        null,
    );

    const handleSort = useCallback((field: SortField) => {
        setSort((prev) => nextSortConfig(prev, field));
    }, []);

    const filteredEntries = useMemo(
        () => filterEntries(entries, searchQuery, searchMode),
        [entries, searchQuery, searchMode],
    );

    const sortedEntries = useMemo(
        () => sortEntries(filteredEntries, sort),
        [filteredEntries, sort],
    );

    const visibleSearchResults = searchMode === "search" && searchResults?.length && !searchLoading
        ? searchResults : undefined;
    const items = visibleSearchResults ?? (loading || searchLoading || error ? EMPTY_ROWS : sortedEntries);
    const rowHeight = visibleSearchResults ? SEARCH_ROW_HEIGHT : ROW_HEIGHT;
    const virtualizer = useVirtualizer({
        count: items.length,
        getScrollElement: () => tableBodyRef.current,
        getItemKey: useCallback((index: number) => items[index]!.path, [items]),
        estimateSize: () => rowHeight,
        initialRect: INITIAL_RECT,
        observeElementRect: (instance, callback) => observeElementRect(instance, (rect) => {
            // A layoutless/hidden pane still gets a small, bounded initial window.
            callback(rect.height ? rect : INITIAL_RECT);
        }),
        overscan: 8,
        rangeExtractor: (range) => {
            const indexes = defaultRangeExtractor(range);
            // Keep CSS :nth-child striping anchored to the full list.
            const first = indexes[0];
            if (first !== undefined && first % 2 === 1) indexes.unshift(first - 1);
            return indexes;
        },
    });
    const rows = virtualizer.getVirtualItems();
    const rowWindowStyle = {
        paddingTop: rows[0]?.start ?? 0,
        paddingBottom: virtualizer.getTotalSize() - (rows[rows.length - 1]?.end ?? 0),
    };
    const rowStyle = useMemo(() => ({ height: rowHeight, boxSizing: "border-box" as const }), [rowHeight]);

    // Focus search input on Ctrl+F / Cmd+F
    useEffect(() => {
        if (!onSearchQueryChange) return; // only for panes with search enabled
        const handler = (e: KeyboardEvent) => {
            if ((e.ctrlKey || e.metaKey) && e.key === "f") {
                e.preventDefault();
                searchInputRef.current?.focus();
            }
        };
        window.addEventListener("keydown", handler);
        return () => window.removeEventListener("keydown", handler);
    }, [onSearchQueryChange]);

    // Reset focusedIndex and type-search when navigating to a new directory
    useEffect(() => {
        setFocusedIndex(-1);
        setTypeSearchQuery("");
        virtualizer.scrollToOffset(0);
    }, [path, virtualizer]);

    // Clean up type-search timeout on unmount
    useEffect(() => {
        return () => {
            if (typeSearchTimeoutRef.current)
                clearTimeout(typeSearchTimeoutRef.current);
        };
    }, []);

    /** Move the keyboard cursor to an index: select the entry and scroll it into view. */
    const focusEntryAt = useCallback(
        (index: number, items: FileEntry[]) => {
            setFocusedIndex(index);
            const entry = items[index];
            if (entry && onSelectionChange) {
                onSelectionChange(new Set([entry.path]));
            }
            if (!visibleSearchResults) virtualizer.scrollToIndex(index, { align: "auto" });
        },
        [onSelectionChange, virtualizer, visibleSearchResults],
    );

    /** Open an entry: navigate into directories, delegate files to onFileAction. */
    const openEntry = useCallback(
        (entry: FileEntry) => {
            if (isNavigable(entry)) {
                onNavigate(entry.path);
            } else if (isOpenableFile(entry)) {
                onFileAction?.({ type: "open", entry });
            }
        },
        [onNavigate, onFileAction],
    );

    const runTypeSearch = useCallback(
        (key: string, items: FileEntry[]) => {
            const nextQuery = typeSearchQuery + key;
            setTypeSearchQuery(nextQuery);

            // Reset auto-clear timeout
            if (typeSearchTimeoutRef.current)
                clearTimeout(typeSearchTimeoutRef.current);
            typeSearchTimeoutRef.current = setTimeout(() => {
                setTypeSearchQuery("");
                typeSearchTimeoutRef.current = null;
            }, TYPE_SEARCH_RESET_MS);

            const matchIdx = findPrefixMatchIndex(items, nextQuery);
            if (matchIdx !== -1) {
                focusEntryAt(matchIdx, items);
            }
        },
        [typeSearchQuery, focusEntryAt],
    );

    // ─── Keyboard Navigation (PR3) ───────────────────────
    const handleKeyDown = useCallback(
        (e: React.KeyboardEvent<HTMLDivElement>) => {
            // Don't handle keyboard nav when search/filter input is focused
            if (
                e.target instanceof HTMLInputElement ||
                e.target instanceof HTMLTextAreaElement
            ) {
                return;
            }

            const items = sortedEntries;
            if (items.length === 0) return;

            switch (e.key) {
                case "ArrowDown": {
                    e.preventDefault();
                    setTypeSearchQuery("");
                    focusEntryAt(
                        Math.min(focusedIndex + 1, items.length - 1),
                        items,
                    );
                    break;
                }
                case "ArrowUp": {
                    e.preventDefault();
                    setTypeSearchQuery("");
                    focusEntryAt(Math.max(focusedIndex - 1, 0), items);
                    break;
                }
                case "Enter": {
                    e.preventDefault();
                    setTypeSearchQuery("");
                    const entry = items[focusedIndex];
                    if (!entry) return;
                    openEntry(entry);
                    break;
                }
                case "Escape": {
                    if (typeSearchQuery) {
                        e.preventDefault();
                        setTypeSearchQuery("");
                    }
                    break;
                }
                case "Backspace": {
                    e.preventDefault();
                    if (typeSearchQuery) {
                        setTypeSearchQuery((prev) => prev.slice(0, -1));
                    } else {
                        onNavigateUp();
                    }
                    break;
                }
                default: {
                    // Type-to-search: single printable characters (not modifier combos)
                    if (isTypeSearchKey(e.key, e)) {
                        e.preventDefault();
                        runTypeSearch(e.key, items);
                    }
                    break;
                }
            }
        },
        [
            sortedEntries,
            focusedIndex,
            typeSearchQuery,
            focusEntryAt,
            openEntry,
            onNavigateUp,
            runTypeSearch,
        ],
    );

    const handleRowClick = useCallback(
        (entry: FileEntry, e: React.MouseEvent) => {
            if (!onSelectionChange) return;
            onSelectionChange(
                nextRowClickSelection(entry, e, selectedEntries, sortedEntries),
            );
        },
        [selectedEntries, onSelectionChange, sortedEntries],
    );

    const handleRowContextMenu = useCallback(
        (entry: FileEntry, isSelected: boolean, e: React.MouseEvent) => {
            e.preventDefault();
            e.stopPropagation();
            // Select the entry if not already selected
            if (!isSelected && onSelectionChange) {
                onSelectionChange(new Set([entry.path]));
            }
            onContextMenu?.(e, entry);
        },
        [onSelectionChange, onContextMenu],
    );

    const handleDragStart = useCallback(
        (e: React.DragEvent, entry: FileEntry) => {
            if (!onDragStart) return;
            const selected = draggedEntries(
                entry,
                selectedEntries,
                sortedEntries,
            );
            // Serialize richer objects (not bare paths) so the receiving pane can
            // preserve fileType — folder transfers require fileType==="directory".
            e.dataTransfer.setData(
                "text/plain",
                serializeDragPayload(selected),
            );
            e.dataTransfer.effectAllowed = "copy";
            onDragStart(selected);
        },
        [onDragStart, selectedEntries, sortedEntries],
    );

    const handleDragOver = useCallback((e: React.DragEvent) => {
        e.preventDefault();
        e.dataTransfer.dropEffect = "copy";
    }, []);

    const handleDrop = useCallback(
        (e: React.DragEvent) => {
            e.preventDefault();
            if (!onDrop) return;
            // SftpBrowser handles the actual cross-pane transfer logic; we just
            // reconstruct FileEntry objects from the dragged metadata.
            const syntheticEntries = parseDragPayload(
                e.dataTransfer.getData("text/plain"),
            );
            if (!syntheticEntries) return;
            onDrop(syntheticEntries);
        },
        [onDrop],
    );

    // Handle search result double-click: navigate to containing directory
    const handleSearchResultDoubleClick = useCallback(
        (result: SearchResult) => {
            if (result.fileType === "directory") {
                onNavigate(result.path);
                onSearchClear?.();
            } else {
                // Navigate to the file's parent directory
                const parentDir = result.path.replace(/\/[^/]+$/, "") || "/";
                onNavigate(parentDir);
                onSearchClear?.();
                // Also open the file in the viewer
                onFileAction?.({
                    type: "open",
                    entry: searchResultEntry(result),
                });
            }
        },
        [onNavigate, onSearchClear, onFileAction],
    );

    const hasSearch = !!onSearchQueryChange;

    return (
        <div
            className={`sftp-pane ${isFocused ? "sftp-pane-focused" : ""}`}
            onDragOver={handleDragOver}
            onDrop={handleDrop}
            onContextMenu={(e) => {
                e.preventDefault();
                onContextMenu?.(e, null);
            }}
            onClick={onPaneFocus}
            onKeyDown={handleKeyDown}
            tabIndex={0}
        >
            {/* Header */}
            <div className="sftp-pane-header">
                <span className="sftp-pane-label">
                    {source === "local" ? t("sftp.local") : t("sftp.remote")}
                </span>
                <div className="sftp-pane-actions">
                    <button
                        className="sftp-icon-btn"
                        onClick={onNavigateUp}
                        title={t("sftp.goUp")}
                        disabled={!path || path === "/"}
                    >
                        <svg
                            width="14"
                            height="14"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="2"
                            strokeLinecap="round"
                            strokeLinejoin="round"
                        >
                            <path d="M12 19V5" />
                            <polyline points="5 12 12 5 19 12" />
                        </svg>
                    </button>
                    <button
                        className={`sftp-icon-btn sftp-action-btn ${!onTransfer || !selectedCount ? "" : "sftp-action-btn-active"}`}
                        onClick={onTransfer ?? undefined}
                        title={
                            source === "local"
                                ? t("sftp.uploadTitle")
                                : t("sftp.downloadTitle")
                        }
                        disabled={!onTransfer || !selectedCount}
                    >
                        {source === "local" ? (
                            <svg
                                width="14"
                                height="14"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                            >
                                <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
                                <polyline points="17 8 12 3 7 8" />
                                <line x1="12" y1="3" x2="12" y2="15" />
                            </svg>
                        ) : (
                            <svg
                                width="14"
                                height="14"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                            >
                                <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
                                <polyline points="7 10 12 15 17 10" />
                                <line x1="12" y1="15" x2="12" y2="3" />
                            </svg>
                        )}
                    </button>
                    <button
                        className="sftp-icon-btn"
                        onClick={onRefresh}
                        title={t("sftp.refresh")}
                    >
                        <svg
                            width="14"
                            height="14"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="2"
                            strokeLinecap="round"
                            strokeLinejoin="round"
                        >
                            <polyline points="23 4 23 10 17 10" />
                            <path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10" />
                        </svg>
                    </button>
                    {source === "remote" && onNewFolder && (
                        <button
                            className="sftp-icon-btn"
                            onClick={onNewFolder}
                            title={t("sftp.newFolderTitle")}
                        >
                            <svg
                                width="14"
                                height="14"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="2"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                            >
                                <path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z" />
                                <line x1="12" y1="11" x2="12" y2="17" />
                                <line x1="9" y1="14" x2="15" y2="14" />
                            </svg>
                        </button>
                    )}
                </div>
            </div>

            {/* PathBar (nav buttons + always-editable path input) */}
            {path && !visibleSearchResults && (
                <PathBar
                    source={source}
                    path={path}
                    onNavigate={onNavigate}
                    canGoBack={canGoBack ?? false}
                    canGoForward={canGoForward ?? false}
                    onGoBack={onGoBack ?? (() => {})}
                    onGoForward={onGoForward ?? (() => {})}
                    onGoHome={onGoHome ?? (() => {})}
                />
            )}

            {/* Search Bar (remote pane only) */}
            {hasSearch && (
                <div className="sftp-search-bar">
                    <div className="sftp-search-input-wrap">
                        <span className="sftp-search-icon">
                            {"\uD83D\uDD0D"}
                        </span>
                        <input
                            ref={searchInputRef}
                            className="sftp-search-input"
                            type="text"
                            placeholder={
                                searchMode === "search"
                                    ? t("sftp.searchRecursive")
                                    : t("sftp.filterByName")
                            }
                            value={searchQuery ?? ""}
                            onChange={(e) =>
                                onSearchQueryChange?.(e.target.value)
                            }
                            autoComplete="off"
                            autoCorrect="off"
                            autoCapitalize="off"
                            spellCheck={false}
                            data-form-type="other"
                            data-lpignore="true"
                            onKeyDown={(e) => {
                                if (
                                    e.key === "Enter" &&
                                    searchMode === "search"
                                ) {
                                    onSearchSubmit?.();
                                }
                                if (e.key === "Escape") {
                                    onSearchClear?.();
                                }
                            }}
                        />
                        {searchQuery && (
                            <button
                                className="sftp-search-clear"
                                onClick={onSearchClear}
                                title={t("sftp.clearSearch")}
                            >
                                {"\u2715"}
                            </button>
                        )}
                    </div>
                    <div className="sftp-search-mode-toggle">
                        <button
                            className={`sftp-search-mode-btn ${searchMode === "filter" ? "sftp-search-mode-active" : ""}`}
                            onClick={() => onSearchModeChange?.("filter")}
                            title={t("sftp.filter")}
                        >
                            {t("sftp.filter")}
                        </button>
                        <button
                            className={`sftp-search-mode-btn ${searchMode === "search" ? "sftp-search-mode-active" : ""}`}
                            onClick={() => onSearchModeChange?.("search")}
                            title={t("sftp.search")}
                        >
                            {t("sftp.search")}
                        </button>
                    </div>
                    {/* Match count for filter mode */}
                    {searchMode === "filter" && searchQuery && (
                        <span className="sftp-search-count">
                            {filteredEntries.length} of {entries.length} files
                        </span>
                    )}
                    {/* Result count for search mode */}
                    {searchMode === "search" &&
                        searchResults &&
                        !searchLoading && (
                            <span className="sftp-search-count">
                                {searchResults.length} result
                                {searchResults.length === 1 ? "" : "s"}
                            </span>
                        )}
                </div>
            )}

            {/* Search results view (recursive mode) */}
            {visibleSearchResults ? (
                <>
                    <div className="sftp-table-header">
                        <div className="sftp-col-header sftp-col-name">
                            {t("sftp.colName")}
                        </div>
                        <div className="sftp-col-header sftp-col-size">
                            {t("sftp.colSize")}
                        </div>
                    </div>
                    <div className="sftp-table-body" ref={tableBodyRef}>
                        <div style={rowWindowStyle}>
                            {rows.map(({ index, key }) => {
                                const result = visibleSearchResults[index]!;
                                return (
                                    <div
                                        key={key}
                                        style={rowStyle}
                                        className="sftp-row"
                                        onDoubleClick={() =>
                                            handleSearchResultDoubleClick(result)
                                        }
                                    >
                                        <div className="sftp-col-name">
                                            <span className="sftp-file-icon">
                                                {result.fileType === "directory"
                                                    ? "\u{1F4C1}"
                                                    : "\u{1F4C4}"}
                                            </span>
                                            <div className="sftp-search-result-name">
                                                <span
                                                    className="sftp-file-name"
                                                    title={result.fileName}
                                                >
                                                    {result.fileName}
                                                </span>
                                                <span
                                                    className="sftp-search-result-path"
                                                    title={result.relativePath}
                                                >
                                                    {result.relativePath}
                                                </span>
                                            </div>
                                        </div>
                                        <div className="sftp-col-size">
                                            {result.fileType === "directory"
                                                ? "\u2014"
                                                : formatSize(result.size)}
                                        </div>
                                    </div>
                                );
                            })}
                        </div>
                    </div>
                </>
            ) : (
                <>
                    {/* Column headers */}
                    <div className="sftp-table-header">
                        <ColumnHeader
                            label={t("sftp.colName")}
                            field="name"
                            sort={sort}
                            onSort={handleSort}
                            className="sftp-col-name"
                        />
                        <ColumnHeader
                            label={t("sftp.colSize")}
                            field="size"
                            sort={sort}
                            onSort={handleSort}
                            className="sftp-col-size"
                        />
                        <ColumnHeader
                            label={t("sftp.colModified")}
                            field="modified"
                            sort={sort}
                            onSort={handleSort}
                            className="sftp-col-date"
                        />
                        <ColumnHeader
                            label={t("sftp.colPerms")}
                            field="permissions"
                            sort={sort}
                            onSort={handleSort}
                            className="sftp-col-perms"
                        />
                    </div>

                    {/* Content */}
                    <div className="sftp-table-body" ref={tableBodyRef}>
                        {(loading || searchLoading) && (
                            <div className="sftp-state-message">
                                <Spinner size={20} />
                                <span>
                                    {searchLoading
                                        ? t("sftp.searching")
                                        : t("general.loading")}
                                </span>
                            </div>
                        )}

                        {error && !loading && (
                            <div className="sftp-state-message sftp-state-error">
                                <span>{error}</span>
                                <button
                                    className="sftp-icon-btn"
                                    onClick={onRefresh}
                                >
                                    {t("sftp.retry")}
                                </button>
                            </div>
                        )}

                        {!loading &&
                            !searchLoading &&
                            !error &&
                            sortedEntries.length === 0 && (
                                <div className="sftp-state-message">
                                    {t(emptyStateKey(searchQuery, searchMode))}
                                </div>
                            )}

                        {rows.length > 0 && (
                            <div style={rowWindowStyle}>
                                {rows.map(({ index, key }) => {
                                    const entry = sortedEntries[index]!;
                                    return (
                                        <FilePaneRow
                                            key={key}
                                            style={rowStyle}
                                            entry={entry}
                                            isSelected={selectedEntries?.has(entry.path) ?? false}
                                            isKeyboardFocused={index === focusedIndex}
                                            draggable={!!onDragStart}
                                            onRowClick={handleRowClick}
                                            onRowDoubleClick={openEntry}
                                            onRowContextMenu={handleRowContextMenu}
                                            onRowDragStart={handleDragStart}
                                        />
                                    );
                                })}
                            </div>
                        )}
                    </div>
                </>
            )}

            {/* Type-to-search badge */}
            {typeSearchQuery && (
                <div
                    className={`sftp-type-search-badge ${
                        findPrefixMatchIndex(sortedEntries, typeSearchQuery) ===
                        -1
                            ? "sftp-type-search-badge-no-match"
                            : ""
                    }`}
                >
                    {"\uD83D\uDD0D"}
                    {typeSearchQuery}
                </div>
            )}
        </div>
    );
}
