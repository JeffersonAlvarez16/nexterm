// features/sftp/FilePane.tsx — Single file listing pane (used for both local and remote)
//
// Shows: PathBar (nav + always-editable path input), sortable table columns,
// file rows with icons, loading state, empty state, error state.
// Supports keyboard navigation: Arrow Up/Down, Home/End, Enter, Backspace.

import { useState, useMemo, useCallback, useRef, useEffect, useLayoutEffect } from "react";
import { defaultRangeExtractor, observeElementOffset, observeElementRect, useVirtualizer } from "@tanstack/react-virtual";
import { Spinner } from "../../components/ui/Spinner";
import { PathBar } from "./PathBar";
import { FilePaneRow } from "./FilePaneRow";
import { REMOTE_LISTING_PREVIEW_LIMIT } from "./remoteListing";
import { useI18n, type TranslationKey } from "../../lib/i18n";
import { hasOpenDialog } from "../../lib/useGlobalShortcuts";
import type { FileEntry, SearchResult } from "../../lib/types";
import { isCompact, listingPath, materializeEntry, remoteEntryName, type ListingEntry } from "./listingEntries";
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
    sortEntriesInSlices,
    SORT_RUN_SIZE,
} from "./filePaneLogic";

export type { SearchMode };

const TYPE_SEARCH_RESET_MS = 1500;
const INITIAL_RECT = { width: 0, height: 240 };
const ROW_HEIGHT = 28;
const SEARCH_ROW_HEIGHT = 42;
// Leaves room for overscan and partially visible rows under the 200-row ceiling.
const MAX_VIEWPORT_HEIGHT = ROW_HEIGHT * 180;
const ignore = () => {};
const EMPTY_ROWS: ListingEntry[] = [];

// Remove the fallback once all three keys are present in the shared catalog.
const COUNT_MESSAGES = {
    "sftp.entryCount": { en: "{count} items", es: "{count} elementos" },
    "sftp.filteredEntryCount": { en: "{count} items · {filtered} filtered", es: "{count} elementos · {filtered} filtrados" },
    "sftp.loadingEntryCount": { en: "Loading… {count}", es: "Cargando… {count}" },
} as const;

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
    listingPreview,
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
    transferDisabledReason,
    onNewFolder,
    selectedCount,
}: FilePaneProps & { transferDisabledReason?: string }) {
    const { t, locale } = useI18n();
    const numberFormat = useMemo(() => new Intl.NumberFormat(locale), [locale]);
    const countText = (key: keyof typeof COUNT_MESSAGES, total: number, filtered?: number) => {
        const count = numberFormat.format(total);
        const params: Record<string, string> = { count };
        if (filtered !== undefined) params.filtered = numberFormat.format(filtered);
        const translated = t(key as TranslationKey, params);
        return translated && translated !== key ? translated : COUNT_MESSAGES[key][locale]
            .replace("{count}", count).replace("{filtered}", params.filtered ?? "");
    };
    const [sort, setSort] = useState<SortConfig>({
        field: "name",
        direction: "asc",
    });
    const searchInputRef = useRef<HTMLInputElement>(null);
    const tableBodyRef = useRef<HTMLDivElement>(null);
    const [focus, setFocus] = useState<{ path: string; indexHint?: number }>();
    const lastFocusPosition = useRef<{ path: string; directory: string; filter?: string; index: number; visible: boolean }>(undefined);
    const [segmentStart, setSegmentStart] = useState(0);
    const [measuredHeight, setMeasuredHeight] = useState(INITIAL_RECT.height);
    const [sortedLarge, setSortedLarge] = useState<{ input: ListingEntry[]; order: SortConfig; rows: ListingEntry[] }>();
    const [typeSearchQuery, setTypeSearchQuery] = useState("");
    const typeSearchTimeoutRef = useRef<ReturnType<typeof setTimeout> | null>(
        null,
    );

    const handleSort = useCallback((field: SortField) => {
        setSort((prev) => nextSortConfig(prev, field));
    }, []);

    const input = loading ? listingPreview?.entries ?? EMPTY_ROWS : entries;
    const filteredEntries = useMemo(() => {
        // Only sort/filter the preview during streaming, not the accumulated list.
        const rows = loading && input.length > REMOTE_LISTING_PREVIEW_LIMIT
            ? input.slice(0, REMOTE_LISTING_PREVIEW_LIMIT) : input;
        return filterEntries(rows, searchQuery, searchMode);
    }, [input, loading, searchQuery, searchMode]);
    const needsSlices = source === "remote" && filteredEntries.length > SORT_RUN_SIZE;
    useEffect(() => {
        if (!needsSlices) {
            setSortedLarge(undefined);
            return;
        }
        const stop = new AbortController();
        void sortEntriesInSlices(filteredEntries, sort, stop.signal).then((rows) => {
            if (rows && !stop.signal.aborted) setSortedLarge({ input: filteredEntries, order: sort, rows });
        });
        return () => stop.abort();
    }, [filteredEntries, sort, needsSlices]);

    const sortedSmall = useMemo(
        () => sortEntries(needsSlices ? filteredEntries.slice(0, REMOTE_LISTING_PREVIEW_LIMIT) : filteredEntries, sort),
        [filteredEntries, sort, needsSlices],
    );
    const currentSort = sortedLarge?.input === filteredEntries && sortedLarge.order === sort ? sortedLarge.rows : undefined;
    const sorting = needsSlices && !currentSort;
    const sortedEntries = currentSort ?? sortedSmall;
    const readOnly = loading || sorting;
    const shownPath = listingPreview?.path ?? path;
    const listingStatus = loading
        ? listingPreview ? countText("sftp.loadingEntryCount", listingPreview.count) : t("general.loading")
        : searchMode === "filter" && searchQuery
            ? countText("sftp.filteredEntryCount", entries.length, filteredEntries.length)
            : countText("sftp.entryCount", entries.length);
    const canDrop = !!onDrop && (source === "local" || (!!path && shownPath === path));
    const transferTitle = source === "local" ? t("sftp.uploadTitle") : t("sftp.downloadTitle");
    const transferLabel = transferDisabledReason ? `${transferTitle} — ${transferDisabledReason}` : transferTitle;

    const visibleSearchResults = searchMode === "search" && searchResults?.length && !searchLoading && !loading
        ? searchResults : undefined;
    const items = visibleSearchResults ?? (searchLoading || error ? EMPTY_ROWS : sortedEntries);
    const rowActionsAvailable = !readOnly && !visibleSearchResults && !searchLoading && !error;
    const focusedIndex = useMemo(() => {
        if (!rowActionsAvailable || !focus) return -1;
        const name = remoteEntryName(shownPath, focus.path);
        const matches = (row: ListingEntry) => isCompact(row) ? row[0] === name : row.path === focus.path;
        // Keyboard movement already knows an index. Validate it by path to
        // keep large-directory navigation cheap without trusting stale positions.
        if (focus.indexHint !== undefined) {
            const hint = sortedEntries[focus.indexHint];
            if (hint && matches(hint)) return focus.indexHint;
        }
        return sortedEntries.findIndex(matches);
    }, [focus, rowActionsAvailable, shownPath, sortedEntries]);
    const rowHeight = visibleSearchResults ? SEARCH_ROW_HEIGHT : ROW_HEIGHT;
    // TanStack caches a measurement object for each index. Our rows are fixed
    // height, so only measure the segment around the viewport, with arithmetic
    // padding for the rest of the directory.
    const segmentSize = 128;
    const firstIndex = Math.min(segmentStart, Math.max(0, Math.floor((items.length - 1) / segmentSize - 1) * segmentSize));
    const count = Math.min(items.length - firstIndex, Math.ceil(measuredHeight / rowHeight) + segmentSize * 3);
    const virtualizer = useVirtualizer({
        count,
        paddingStart: firstIndex * rowHeight,
        paddingEnd: (items.length - firstIndex - count) * rowHeight,
        getScrollElement: () => tableBodyRef.current,
        getItemKey: useCallback((index: number) => {
            const row = items[firstIndex + index]!;
            return isCompact(row) ? row[0] : row.path;
        }, [items, firstIndex]),
        estimateSize: () => rowHeight,
        initialRect: INITIAL_RECT,
        observeElementRect: (instance, callback) => observeElementRect(instance, (rect) => {
            // Ignore runaway layout sizes and keep a small fallback for hidden panes.
            const height = Math.min(rect.height || INITIAL_RECT.height, MAX_VIEWPORT_HEIGHT);
            setMeasuredHeight(height);
            callback({ width: rect.width, height });
        }),
        observeElementOffset: (instance, callback) => observeElementOffset(instance, (offset, scrolling) => {
            setSegmentStart(Math.max(0, Math.floor(offset / rowHeight / segmentSize) - 1) * segmentSize);
            callback(offset, scrolling);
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
            if ((e.ctrlKey || e.metaKey) && e.key === "f" && !hasOpenDialog(true) && !searchInputRef.current?.closest("[inert]")) {
                e.preventDefault();
                searchInputRef.current?.focus();
            }
        };
        window.addEventListener("keydown", handler);
        return () => window.removeEventListener("keydown", handler);
    }, [onSearchQueryChange]);

    // Reset focus and type-search when navigating to a new directory.
    useEffect(() => {
        setFocus(undefined);
        setTypeSearchQuery("");
        virtualizer.scrollToOffset(0);
        setSegmentStart(0);
    }, [shownPath, virtualizer]);

    // Clean up type-search timeout on unmount
    useEffect(() => {
        return () => {
            if (typeSearchTimeoutRef.current)
                clearTimeout(typeSearchTimeoutRef.current);
        };
    }, []);

    const revealEntry = useCallback((index: number) => {
        const el = tableBodyRef.current;
        if (!el) return;
        const top = index * rowHeight;
        const bottom = top + rowHeight;
        const viewport = Math.min(el.clientHeight || measuredHeight, MAX_VIEWPORT_HEIGHT);
        if (top < el.scrollTop || bottom > el.scrollTop + viewport) {
            virtualizer.scrollToOffset(top < el.scrollTop ? top : bottom - viewport);
        }
    }, [virtualizer, rowHeight, measuredHeight]);

    const filter = searchMode === "filter" ? searchQuery : undefined;
    const recordFocusPosition = useCallback((el: HTMLDivElement) => {
        // A loading/sorting preview can replace the list and clamp its scroll
        // position. Remember the last complete listing instead.
        if (!rowActionsAvailable) return;
        const top = focusedIndex * rowHeight;
        const viewport = Math.min(el.clientHeight, MAX_VIEWPORT_HEIGHT);
        lastFocusPosition.current = focus && focusedIndex >= 0 ? {
            path: focus.path, directory: shownPath, filter, index: focusedIndex,
            visible: viewport > 0 && top + rowHeight > el.scrollTop && top < el.scrollTop + viewport,
        } : undefined;
    }, [focus, focusedIndex, rowHeight, rowActionsAvailable, shownPath, filter]);

    useLayoutEffect(() => {
        const el = tableBodyRef.current;
        if (!el || !rowActionsAvailable) return;
        const previous = lastFocusPosition.current;
        if (previous?.visible && previous.path === focus?.path && previous.directory === shownPath
            && previous.filter === filter && focusedIndex >= 0 && previous.index !== focusedIndex) {
            revealEntry(focusedIndex);
        }
        recordFocusPosition(el);
    }, [focus, focusedIndex, rowActionsAvailable, shownPath, filter, revealEntry, recordFocusPosition]);

    /** Move the keyboard cursor to an index: select the entry and scroll it into view. */
    const focusEntryAt = useCallback(
        (index: number, items: ListingEntry[]) => {
            const entry = items[index];
            if (!entry) return;
            const path = listingPath(entry, shownPath);
            setFocus({ path, indexHint: index });
            onSelectionChange?.(new Set([path]));
            revealEntry(index);
        },
        [onSelectionChange, shownPath, revealEntry],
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
        (key: string, items: ListingEntry[]) => {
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
            if (readOnly || items.length === 0) return;

            switch (e.key) {
                case "Home":
                case "End":
                case "ArrowDown":
                case "ArrowUp": {
                    if (!rowActionsAvailable) return;
                    e.preventDefault();
                    setTypeSearchQuery("");
                    const next = e.key === "Home" ? 0 : e.key === "End" ? items.length - 1
                        : e.key === "ArrowDown" ? Math.min(focusedIndex + 1, items.length - 1)
                        : Math.max(focusedIndex - 1, 0);
                    focusEntryAt(next, items);
                    break;
                }
                case "Enter": {
                    if (!rowActionsAvailable) return;
                    e.preventDefault();
                    setTypeSearchQuery("");
                    const entry = items[focusedIndex];
                    if (!entry) return;
                    openEntry(materializeEntry(entry, shownPath));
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
                    if (rowActionsAvailable && isTypeSearchKey(e.key, e)) {
                        e.preventDefault();
                        runTypeSearch(e.key, items);
                    }
                    break;
                }
            }
        },
        [
            sortedEntries,
            readOnly,
            rowActionsAvailable,
            shownPath,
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
            tableBodyRef.current?.focus({ preventScroll: true });
            if (readOnly) return;
            setFocus({ path: entry.path });
            if (!onSelectionChange) return;
            onSelectionChange(
                nextRowClickSelection(entry, e, selectedEntries, sortedEntries, shownPath),
            );
        },
        [readOnly, selectedEntries, onSelectionChange, sortedEntries, shownPath],
    );

    const handleRowContextMenu = useCallback(
        (entry: FileEntry, isSelected: boolean, e: React.MouseEvent) => {
            e.preventDefault();
            e.stopPropagation();
            setFocus({ path: entry.path });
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
                shownPath,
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
        [onDragStart, selectedEntries, sortedEntries, shownPath],
    );

    const handleDragOver = useCallback((e: React.DragEvent) => {
        e.preventDefault();
        e.dataTransfer.dropEffect = canDrop ? "copy" : "none";
    }, [canDrop]);

    const handleDrop = useCallback(
        (e: React.DragEvent) => {
            e.preventDefault();
            if (!canDrop || !onDrop) return;
            // SftpBrowser handles the actual cross-pane transfer logic; we just
            // reconstruct FileEntry objects from the dragged metadata.
            const syntheticEntries = parseDragPayload(
                e.dataTransfer.getData("text/plain"),
            );
            if (!syntheticEntries) return;
            onDrop(syntheticEntries);
        },
        [canDrop, onDrop],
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
    const typeSearchFound = useMemo(
        () => !typeSearchQuery || findPrefixMatchIndex(sortedEntries, typeSearchQuery) !== -1,
        [sortedEntries, typeSearchQuery],
    );

    return (
        <div
            className={`sftp-pane ${isFocused ? "sftp-pane-focused" : ""}`}
            onDragOver={handleDragOver}
            onDrop={handleDrop}
            onContextMenu={(e) => {
                e.preventDefault();
                if (!listingPreview) onContextMenu?.(e, null);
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
                        disabled={!shownPath || shownPath === "/"}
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
                        title={transferLabel}
                        aria-label={transferLabel}
                        disabled={!onTransfer || !selectedCount || !!listingPreview}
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
                            disabled={!!listingPreview}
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
            {(shownPath || source === "remote") && !visibleSearchResults && (
                <PathBar
                    source={source}
                    path={shownPath}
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

            <div className="sftp-search-count" role={loading ? "status" : undefined}
                style={{ display: "flex", alignItems: "center", gap: 6, padding: "4px 8px" }}>
                {loading && <span aria-hidden="true"><Spinner size={12} /></span>}
                {listingStatus}
            </div>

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
                                const result = visibleSearchResults[firstIndex + index]!;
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

                    {/* Status sits outside the fixed-height scroller. */}
                    {(!loading && (searchLoading || sorting)) && (
                        <div className="sftp-state-message" role="status" style={{ padding: "4px 8px", flexShrink: 0 }}>
                            <span aria-hidden="true"><Spinner size={16} /></span>
                            <span>{searchLoading ? t("sftp.searching") : t("general.loading")}</span>
                        </div>
                    )}
                    <div className="sftp-table-body" ref={tableBodyRef} tabIndex={-1}
                        onScroll={(event) => recordFocusPosition(event.currentTarget)}>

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

                        {!readOnly &&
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
                                    const row = sortedEntries[firstIndex + index]!;
                                    return (
                                        <FilePaneRow
                                            key={key}
                                            style={rowStyle}
                                            row={row}
                                            directory={shownPath}
                                            isSelected={selectedEntries?.has(listingPath(row, shownPath)) ?? false}
                                            isKeyboardFocused={firstIndex + index === focusedIndex}
                                            draggable={!readOnly && !!onDragStart}
                                            onRowClick={handleRowClick}
                                            onRowDoubleClick={readOnly ? ignore : openEntry}
                                            onRowContextMenu={readOnly ? ignore : handleRowContextMenu}
                                            onRowDragStart={readOnly ? ignore : handleDragStart}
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
                        !typeSearchFound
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
