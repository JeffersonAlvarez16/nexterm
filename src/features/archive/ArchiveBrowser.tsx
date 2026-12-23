import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { Button } from "../../components/ui/Button";
import { Input } from "../../components/ui/Input";
import { useI18n, type TranslationKey } from "../../lib/i18n";
import type { SessionId } from "../../lib/types";
import { hasOpenDialog } from "../../lib/useGlobalShortcuts";
import { TextEditorSurface } from "../editor/TextEditorSurface";
import { formatSize } from "../sftp/filePaneLogic";
import { ArchiveEntryGrid, ArchiveIcon, type SelectModifiers } from "./ArchiveEntryGrid";
import { ArchiveBreadcrumbs } from "./ArchiveBreadcrumbs";
import { archiveBaseName, archiveParent, archiveRows, type ArchiveRow } from "./archiveEntries";
import { ArchiveConfirm, ArchiveFeedback, ArchiveMetadata, ArchiveRecovery } from "./ArchiveFeedback";
import {
  affectsSignedArchive, isDraftDirty, isSaveQuestion, openRemoteArchive, requestArchiveCancel, saveArchive,
  SAFE_FLAGS, useArchiveState, type ArchiveRecord, type Level,
} from "./archiveModel";
import { useArchiveActions, type ArchivePrompt } from "./useArchiveActions";
import "../../styles/archive.css";

export { openRemoteArchive };
const NO_ENTRIES: Level["entries"] = [];
const NO_CHANGES: Level["changes"] = [];
const rowKey = (name: string, directory: boolean) => directory ? `folder:${name}` : `entry:0:${name}`;

export function ArchiveBrowser({ sessionId }: { sessionId: SessionId }) {
  const record = useArchiveState(state => state.archives[sessionId]);
  return record ? <ArchiveWorkspace key={record.token} sessionId={sessionId} record={record} /> : null;
}

function ArchiveWorkspace({ sessionId, record }: { sessionId: SessionId; record: ArchiveRecord }) {
  const { t, locale } = useI18n();
  const { level, trail, folder, view, draft, activity, lost } = record;
  const [filter, setFilter] = useState("");
  const [active, setActive] = useState<string>();
  const [selected, setSelected] = useState(new Set<string>());
  const rangeAnchor = useRef<string>(undefined);
  const [menu, setMenu] = useState<{ x: number; y: number }>();
  const [prompt, setPrompt] = useState<ArchivePrompt>();
  const [summary, setSummary] = useState<Level>();
  const [latin, setLatin] = useState(false);
  const grid = useRef<HTMLDivElement>(null);
  const initial = useRef<HTMLButtonElement>(null);
  const editor = useRef<HTMLDivElement>(null);
  const focusAfterRender = useRef(true);
  const sectionTitle = useId();
  const pendingTitle = useId();
  const previousRecord = useRef(level);
  const entries = level?.entries ?? NO_ENTRIES;
  const changes = level?.changes ?? NO_CHANGES;
  const allRows = useMemo(() => archiveRows(entries, locale), [entries, locale]);
  const term = filter.trim().toLocaleLowerCase(locale);
  const rows = useMemo(() => allRows.filter(row => term ? row.name.toLocaleLowerCase(locale).includes(term) : archiveParent(row.name) === folder), [allRows, folder, locale, term]);
  const targets = useMemo(() => rows.filter(row => selected.has(row.key)), [rows, selected]);
  const busy = !!activity;
  const dirty = isDraftDirty(draft);
  const usable = !!level && !draft && !busy;
  const ambiguous = targets.some(row => row.entry?.ambiguous);
  const saveReason = record.save?.review ? record.save.result : undefined;
  const saveConflict = !!level && isSaveQuestion(saveReason);
  const canSave = !!level && !!changes.length && !busy && !dirty;

  function focusGrid() {
    focusAfterRender.current = true;
    grid.current?.focus({ preventScroll: true });
  }

  useLayoutEffect(() => {
    if (!focusAfterRender.current || prompt || summary || saveConflict) return;
    const target = draft ? editor.current?.querySelector("textarea") : grid.current ?? initial.current;
    if (target) { target.focus({ preventScroll: true }); focusAfterRender.current = !level; }
  }, [level, folder, draft, prompt, summary, saveConflict]);

  useLayoutEffect(() => {
    // A confirmed save refreshes ids and returns the outer view, even when the
    // prior location was an inner library. Do not carry transient selection.
    if (previousRecord.current !== level && record.save?.result.outcome === "saved") {
      rangeAnchor.current = undefined;
      setActive(undefined); setSelected(new Set()); setFilter("");
      grid.current?.focus({ preventScroll: true });
    }
    previousRecord.current = level;
  }, [level, record.save]);

  function openPrompt(value: ArchivePrompt) {
    setLatin(value.latin ?? false);
    setPrompt(value);
  }

  const ops = useArchiveActions({ sessionId, record, prompt: openPrompt, focusGrid, onLocation(name, directory) {
    setFilter("");
    const key = name ? rowKey(name, !!directory) : undefined;
    rangeAnchor.current = key;
    setActive(key);
    setSelected(key ? new Set([key]) : new Set());
    focusGrid();
  } });

  function select(row: ArchiveRow, modifiers?: SelectModifiers) {
    grid.current?.focus({ preventScroll: true });
    const start = modifiers?.shiftKey ? rows.findIndex(item => item.key === rangeAnchor.current) : -1;
    if (start >= 0) {
      const end = rows.indexOf(row);
      setSelected(new Set(rows.slice(Math.min(start, end), Math.max(start, end) + 1).map(item => item.key)));
    } else {
      rangeAnchor.current = row.key;
      if (modifiers?.ctrlKey || modifiers?.metaKey) {
        const next = new Set(selected);
        if (next.has(row.key)) next.delete(row.key); else next.add(row.key);
        setSelected(next);
      } else setSelected(new Set([row.key]));
    }
    setActive(row.key);
  }

  function openRow(row: ArchiveRow) {
    select(row);
    ops.openRow(row);
  }

  function changeFilter(value: string) { setFilter(value); setSelected(new Set()); }
  function requestSave() { if (canSave) setSummary(level); }
  function onKeyDown(event: KeyboardEvent<HTMLElement>) {
    if (hasOpenDialog(true)) return;
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
      event.preventDefault();
      event.stopPropagation();
      if (editor.current?.contains(event.target as Node)) ops.writeText();
      else requestSave();
    }
  }

  function refocusAfterDialog() {
    focusAfterRender.current = true;
  }
  function closeMenu() { setMenu(undefined); focusGrid(); }
  const actions: { name: TranslationKey; cmd: () => void; disabled?: boolean; danger?: boolean }[] = [
    { name: "archive.add", cmd: () => ops.add(), disabled: !usable },
    { name: "archive.replace", cmd: () => { if (targets[0]) ops.replace(targets[0]); }, disabled: !usable || ambiguous || targets.length !== 1 || targets[0]?.directory },
    { name: "archive.delete", cmd: () => ops.remove(targets), disabled: !usable || ambiguous || !targets.length, danger: true },
    { name: "archive.extract", cmd: () => ops.extract(targets), disabled: !usable || ambiguous || !targets.length },
    { name: "archive.edit", cmd: () => { if (targets[0]) ops.read(targets[0]); }, disabled: !usable || ambiguous || targets.length !== 1 || targets[0]?.directory || targets[0]?.entry?.archive },
  ];
  const name = view?.name ?? archiveBaseName(record.path);

  return <section className="archive-browser" aria-labelledby={sectionTitle} onKeyDown={onKeyDown}>
    <header className="archive-titlebar">
      <ArchiveIcon kind="archive" />
      <h2 id={sectionTitle}>{name}</h2>
      {view && <span className="archive-outer-size">{formatSize(view.size)}</span>}
      <code title={record.path}>{record.path}</code>
      <button type="button" ref={initial} className="btn btn-ghost btn-sm archive-close" onClick={ops.close} aria-label={t("archive.close")} title={t("archive.close")}><span aria-hidden="true">×</span></button>
    </header>
    {level && !lost && <ArchiveBreadcrumbs name={name} trail={trail} folder={folder} disabled={!usable} navigate={ops.navigateLevel} />}
    <ArchiveFeedback record={record} ambiguous={ambiguous && !draft} onCancel={() => requestArchiveCancel(sessionId)} onDismissUncertain={() => ops.patch({ uncertainSave: undefined })} />
    {level && !lost && <div className="archive-split">
      <div className="archive-main">
        {draft ? <div className="file-editor archive-editor" ref={editor}>
          <div className="editor-tabs">
            <div className={`editor-tab editor-tab-active${dirty ? " editor-tab-dirty" : ""}`}>
              <span className="editor-tab-name">{dirty && <span className="editor-tab-dot" aria-hidden="true">●</span>}{archiveBaseName(draft.name)}</span>
              <button type="button" className="editor-tab-close" aria-label={t("archive.closeEditor")} onClick={ops.closeEditor} disabled={busy}>×</button>
            </div>
          </div>
          <div className="editor-header">
            <span className="editor-header-path" title={draft.name}>{draft.name}</span>
            <span className="editor-source-badge editor-source-badge-remote">{t(draft.source.encoding === "latin-1" ? "archive.latin1" : "archive.utf8")}</span>
            {dirty && <span className="editor-dirty-label">{t("editor.unsaved")}</span>}
            <Button size="sm" onClick={ops.writeText} disabled={!dirty || busy}>{t("archive.stageText")}</Button>
          </div>
          <div className="editor-body">
            <TextEditorSurface value={draft.content} label={t("archive.editorLabel", { name: draft.name })} autoFocus readOnly={busy}
              onChange={content => ops.patch({ draft: { ...draft, content } })} />
          </div>
        </div> : <>
          <div className="archive-toolbar" role="group" aria-label={t("archive.actions")}>
            <div className="archive-action-buttons">{actions.map(action => <Button key={action.name} size="sm" variant={action.name === "archive.add" ? "secondary" : "ghost"} disabled={action.disabled} onClick={action.cmd}>{t(action.name)}</Button>)}</div>
            <div className="archive-filter">
              <Input placeholder={t("archive.filter")} aria-label={t("archive.filter")} type="search" value={filter} onChange={event => changeFilter(event.target.value)} />
              {filter && <Button size="sm" variant="ghost" onClick={() => changeFilter("")}>{t("archive.clearFilter")}</Button>}
            </div>
          </div>
          <ArchiveEntryGrid rows={rows} activeKey={active} selected={selected} grid={grid} busy={busy} filtered={!!term}
            onSelect={select} onOpen={openRow} onUp={ops.up} onDelete={() => ops.remove(targets)}
            onContext={(row, x, y) => {
              if (!selected.has(row.key)) select(row);
              else { rangeAnchor.current = row.key; setActive(row.key); }
              setMenu({ x, y });
            }} />
          <div className="archive-list-footer">
            <span>{t(rows.length === 1 ? "archive.entries.one" : "archive.entries", { count: rows.length.toLocaleString(locale) })}</span>
            {!!targets.length && <span>{t(targets.length === 1 ? "archive.selection.one" : "archive.selection", { count: targets.length.toLocaleString(locale) })}</span>}
          </div>
        </>}
      </div>
      <aside className="archive-pending" aria-labelledby={pendingTitle}>
        <div className="archive-pending-heading"><h3 id={pendingTitle}>{t("archive.pending")}</h3><span aria-hidden="true">{changes.length.toLocaleString(locale)}</span></div>
        <p>{t("archive.pendingInfo")}</p>
        <div className="archive-changes">
          {changes.length ? <ul>{changes.map((change) => {
            const path = change.path.join(" › ");
            const entryPath = (change.path[change.path.length - 1] ?? "").replace(/\/+$/, "");
            const container = [...change.path.slice(0, -1), archiveParent(entryPath)].filter(Boolean).join(" ›\u00a0");
            return <li key={change.id}>
              <div>
                <div className="archive-change-heading">
                  <span className="archive-change-name" title={path}>{archiveBaseName(entryPath)}</span>
                  <span className={`archive-mark archive-mark-${change.kind}`}>{t(`archive.${change.kind}`)}</span>
                </div>
                {container && <span className="archive-change-container" title={container}>{container}</span>}
              </div>
              <Button size="sm" variant="ghost" aria-label={t("archive.undoNamed", { name: path })} disabled={busy || dirty} onClick={() => ops.revert(change.id)}>{t("archive.undo")}</Button>
            </li>;
          })}</ul> : <p className="archive-no-changes">{t("archive.noPending")}</p>}
        </div>
        {dirty && <p className="archive-signature-warning">{t("archive.applyTextFirst")}</p>}
        <div className="archive-pending-actions">
          <Button size="sm" variant="ghost" disabled={busy || (!changes.length && !dirty)} onClick={ops.discard}>{t("archive.discardAll")}</Button>
          <Button size="sm" disabled={!canSave} onClick={requestSave}>{t("archive.save")}</Button>
        </div>
      </aside>
    </div>}
    {menu && <ArchiveMenu position={menu} close={closeMenu} actions={actions.map(action => ({ ...action, cmd: () => { closeMenu(); action.cmd(); } }))} />}
    {prompt && !lost && <ArchiveConfirm title={t(prompt.title)} confirmLabel={t(prompt.button)} danger={prompt.danger}
      disabled={prompt.latin !== undefined && !latin}
      onCancel={() => { setPrompt(undefined); refocusAfterDialog(); }}
      onConfirm={() => { setPrompt(undefined); refocusAfterDialog(); prompt.confirm(); }}>
      <p>{t(prompt.body === "archive.deleteBody" && prompt.count === 1 ? "archive.deleteBody.one" : prompt.body, { count: (prompt.count ?? 0).toLocaleString(locale) })}</p>
      {prompt.latin !== undefined && <label className="archive-encoding-option"><input type="checkbox" checked={latin} onChange={event => setLatin(event.target.checked)} />{t("archive.latin1")}</label>}
    </ArchiveConfirm>}
    {summary && level === summary && !prompt && !saveConflict && <ArchiveConfirm title={t("archive.saveSummary")} confirmLabel={t("archive.save")}
      onCancel={() => { setSummary(undefined); refocusAfterDialog(); }}
      onConfirm={() => { setSummary(undefined); saveArchive(sessionId, summary, SAFE_FLAGS); }}>
      <p>{t(changes.length === 1 ? "archive.saveCount.one" : "archive.saveCount", { count: changes.length.toLocaleString(locale) })}</p>
      <p>{t("archive.backupInfo")}</p>
      {affectsSignedArchive(record) && <p className="archive-signature-warning" role="note">{t("archive.signedWarning")}</p>}
    </ArchiveConfirm>}
    {saveConflict && !prompt && record.save && saveReason && level && <ArchiveConfirm key={record.save.attempt}
      title={t(saveReason.outcome === "remoteChanged" ? "archive.remoteTitle" : "archive.metadataTitle")}
      confirmLabel={t(saveReason.outcome === "remoteChanged" ? "archive.confirmRemote" : "archive.confirmMetadata")} danger
      onCancel={() => { ops.patch({ save: record.save ? { ...record.save, review: false } : undefined }); refocusAfterDialog(); }}
      onConfirm={() => {
        const flags = record.save!.flags;
        saveArchive(sessionId, level, { allowRemoteChange: flags.allowRemoteChange || saveReason.outcome === "remoteChanged", allowMetadataChange: saveReason.outcome === "metadataChange" });
      }}>
      <p>{t(saveReason.outcome === "remoteChanged" ? "archive.remoteBody" : "archive.metadataBody")}</p>
      {saveReason.outcome === "metadataChange" && <><p>{saveReason.detail}</p><ArchiveMetadata change={saveReason.change} /></>}
      <ArchiveRecovery paths={record.recoveryPaths} />
    </ArchiveConfirm>}
  </section>;
}

function ArchiveMenu({ position, actions, close }: {
  position: { x: number; y: number };
  actions: { name: TranslationKey; cmd: () => void; disabled?: boolean; danger?: boolean }[];
  close: () => void;
}) {
  const { t } = useI18n();
  const menu = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = menu.current;
    if (!element) return;
    const rect = element.getBoundingClientRect();
    element.style.left = `${Math.max(0, Math.min(position.x, innerWidth - rect.width))}px`;
    element.style.top = `${Math.max(0, Math.min(position.y, innerHeight - rect.height))}px`;
    element.querySelector<HTMLElement>("button:not(:disabled)")?.focus();
  }, [position]);
  useEffect(() => {
    const outside = (event: PointerEvent) => { if (!menu.current?.contains(event.target as Node)) close(); };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [close]);
  return <div ref={menu} className="sftp-context-menu" style={{ left: position.x, top: position.y }} role="menu" aria-label={t("archive.actions")}
    onKeyDown={event => {
      if (event.key === "Escape" || event.key === "Tab") { event.preventDefault(); close(); }
      else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        const buttons = Array.from(menu.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []);
        const next = (buttons.indexOf(document.activeElement as HTMLButtonElement) + (event.key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length;
        buttons[next]?.focus(); event.preventDefault();
      } else return;
      event.stopPropagation();
    }}>
    {actions.map(action => <button type="button" role="menuitem" className={`sftp-context-item${action.danger ? " sftp-context-danger" : ""}`} key={action.name} disabled={action.disabled} onClick={action.cmd}>{t(action.name)}</button>)}
  </div>;
}
