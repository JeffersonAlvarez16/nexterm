import { useId, useLayoutEffect, useMemo, useRef, type KeyboardEvent, type RefObject } from "react";
import { defaultRangeExtractor, observeElementRect, useVirtualizer } from "@tanstack/react-virtual";
import { useI18n } from "../../lib/i18n";
import { formatSize } from "../sftp/filePaneLogic";
import { archiveBaseName, type ArchiveRow } from "./archiveEntries";
import { errorKey } from "./archiveModel";

const HEIGHT = 34;
export type SelectModifiers = { ctrlKey: boolean; metaKey: boolean; shiftKey: boolean };

export function ArchiveEntryGrid({ rows, activeKey, selected, grid, filtered, busy, onSelect, onOpen, onUp, onDelete, onContext }: {
  rows: ArchiveRow[];
  activeKey: string | undefined;
  selected: Set<string>;
  grid: RefObject<HTMLDivElement | null>;
  filtered: boolean;
  busy: boolean;
  onSelect: (row: ArchiveRow, modifiers?: SelectModifiers) => void;
  onOpen: (row: ArchiveRow) => void;
  onUp: () => void;
  onDelete: () => void;
  onContext: (row: ArchiveRow, x: number, y: number) => void;
}) {
  const { t, locale } = useI18n();
  const gridId = useId();
  const scroll = useRef<HTMLDivElement>(null);
  const index = rows.findIndex(row => row.key === activeKey);
  // The initial view may highlight the first entry, but never substitute it
  // for a focused entry that disappeared from this listing.
  const activeIndex = activeKey === undefined && !filtered && rows.length ? 0 : index;
  const virtual = useVirtualizer({
    count: rows.length, getScrollElement: () => scroll.current, estimateSize: () => HEIGHT, overscan: 6,
    initialRect: { width: 0, height: 384 },
    observeElementRect: (instance, callback) => observeElementRect(instance, rect => callback({ ...rect, height: rect.height || 384 })),
    rangeExtractor: (range) => {
      const indices = defaultRangeExtractor(range);
      if (activeIndex < 0 || indices.includes(activeIndex)) return indices;
      return [...indices, activeIndex].sort((a, b) => a - b);
    },
  });
  useLayoutEffect(() => {
    // Keep the originating row in view when a breadcrumb or the editor returns here.
    if (activeIndex >= 0) virtual.scrollToIndex(activeIndex, { align: "auto" });
  }, [activeIndex, rows, virtual]);
  const dates = useMemo(() => new Intl.DateTimeFormat(locale, { dateStyle: "medium" }), [locale]);
  function onKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (busy || event.defaultPrevented || event.altKey) return;
    const row = rows[activeIndex];
    const key = event.key;
    if (key === "ArrowDown" || key === "ArrowUp" || key === "Home" || key === "End") {
      const target = key === "Home" ? 0 : key === "End" ? rows.length - 1 : Math.max(0, Math.min(rows.length - 1, index + (key === "ArrowUp" ? -1 : 1)));
      const next = rows[target];
      if (next) { onSelect(next, event); virtual.scrollToIndex(target, { align: "auto" }); }
    } else if (key === "Enter" || key === "ArrowRight") {
      if (row && (key === "Enter" || row.directory)) onOpen(row);
    } else if (key === "Backspace" || key === "ArrowLeft") onUp();
    else if (key === "Delete") onDelete();
    else if (key === " " && row) onSelect(row, { ctrlKey: true, metaKey: false, shiftKey: event.shiftKey });
    else if ((key === "ContextMenu" || (key === "F10" && event.shiftKey)) && row) {
      const rect = document.getElementById(`${gridId}-${activeIndex}`)?.getBoundingClientRect();
      onContext(row, rect?.left ?? 0, rect?.bottom ?? 0);
    } else return;
    event.preventDefault();
    event.stopPropagation();
  }
  return (
    <div className="archive-grid" role="grid" aria-label={t("archive.contents")} aria-multiselectable="true"
      aria-rowcount={rows.length + 1} aria-colcount={3} aria-busy={busy} tabIndex={0} ref={grid}
      data-empty={rows.length === 0 ? "true" : undefined}
      aria-activedescendant={activeIndex < 0 ? undefined : `${gridId}-${activeIndex}`} onKeyDown={onKeyDown}>
      <div className="archive-columns archive-column-head" role="row" aria-rowindex={1}>
        <span role="columnheader">{t("sftp.colName")}</span><span role="columnheader">{t("sftp.colSize")}</span><span role="columnheader">{t("sftp.colModified")}</span>
      </div>
      <div className="archive-grid-scroll" ref={scroll}>
        {rows.length === 0 ? <p className="archive-empty">{t(filtered ? "archive.noMatches" : "archive.empty")}</p> : (
          <div style={{ height: virtual.getTotalSize(), position: "relative" }}>
            {virtual.getVirtualItems().map(({ index: i, start }) => {
              const row = rows[i];
              if (!row) return null;
              const entry = row.entry;
              const name = filtered ? row.name : archiveBaseName(row.name);
              const date = entry?.modified ? new Date(entry.modified) : null;
              const state = entry?.state;
              return <div key={row.key} id={`${gridId}-${i}`} role="row" aria-rowindex={i + 2} aria-selected={selected.has(row.key)}
                className={`archive-columns archive-row${i === activeIndex ? " archive-row-active" : ""}`}
                style={{ height: HEIGHT, top: start }}
                onClick={(event) => { if (!busy) onSelect(row, event); }}
                onDoubleClick={() => { if (!busy) onOpen(row); }}
                onContextMenu={(event) => { event.preventDefault(); if (!busy) onContext(row, event.clientX, event.clientY); }}>
                <span className="archive-name" role="gridcell" title={entry?.ambiguous ? t(errorKey("ambiguous")) : row.name}>
                  <ArchiveIcon kind={row.directory ? "folder" : entry?.archive ? "archive" : "file"} />
                  <span className="archive-ellipsis">{name}</span>
                  {entry?.ambiguous && <span className="archive-ambiguous" aria-label={t(errorKey("ambiguous"))}>⚠</span>}
                  {(state === "added" || state === "changed") && <span className={`archive-mark archive-mark-${state}`}>{t(`archive.${state}`)}</span>}
                </span>
                <span role="gridcell" className="archive-row-meta">{row.directory || !entry ? "—" : formatSize(entry.size)}</span>
                <span role="gridcell" className="archive-row-meta">{date && Number.isFinite(date.getTime()) ? dates.format(date) : "—"}</span>
              </div>;
            })}
          </div>
        )}
      </div>
    </div>
  );
}

export function ArchiveIcon({ kind }: { kind: "archive" | "folder" | "file" }) {
  return <svg className={`archive-icon archive-icon-${kind}`} width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.25" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
    {kind === "folder" ? <path d="M2 5V3.5h4l1.5 2H14v7.2H2z" /> : kind === "archive" ? <><rect x="2.5" y="2" width="11" height="12" rx="1.5" /><path d="M7.5 2v1.5h1v2h-1v2h1v2m-.5 0-1 2.5h2z" /></> : <><path d="M4 2h5l3 3v9H4zM9 2v3h3M6 8h4m-4 2h4" /></>}
  </svg>;
}
