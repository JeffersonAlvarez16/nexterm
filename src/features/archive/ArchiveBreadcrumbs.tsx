import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import { archiveBaseName, archiveParent } from "./archiveEntries";

function folderCrumbs(folder: string, depth: number) {
  if (!folder) return [];
  const parts = folder.split("/");
  return parts.map((label, i) => ({ label, depth, folder: parts.slice(0, i + 1).join("/") }));
}

export function ArchiveBreadcrumbs({ name, trail, folder, disabled, navigate }: {
  name: string;
  trail: string[];
  folder: string;
  disabled: boolean;
  navigate: (depth: number, folder: string) => void;
}) {
  const { t } = useI18n();
  const track = useRef<HTMLDivElement>(null);
  const measure = useRef<HTMLDivElement>(null);
  const overflow = useRef<HTMLButtonElement>(null);
  const popoverId = useId();
  const [collapsed, setCollapsed] = useState(false);
  const [expanded, setExpanded] = useState(false);
  const crumbs = [
    { label: name, depth: 0, folder: "" },
    ...trail.flatMap((part, depth) => [
      ...folderCrumbs(archiveParent(part), depth),
      { label: archiveBaseName(part), depth: depth + 1, folder: "" },
    ]),
    ...folderCrumbs(folder, trail.length),
  ];
  const crumbCount = crumbs.length;
  const last = crumbCount - 1;
  useLayoutEffect(() => {
    const visible = track.current;
    const full = measure.current;
    if (!visible || !full || crumbCount < 3) { setCollapsed(false); return; }
    const check = () => setCollapsed(visible.clientWidth > 0 && full.getBoundingClientRect().width > visible.clientWidth);
    check();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(check);
    observer.observe(visible);
    observer.observe(full);
    return () => observer.disconnect();
  }, [crumbCount]);

  useEffect(() => {
    if (!collapsed) setExpanded(false);
  }, [collapsed]);

  function choose(crumb: (typeof crumbs)[number]) {
    setExpanded(false);
    navigate(crumb.depth, crumb.folder);
  }

  function crumbButton(crumb: (typeof crumbs)[number], i: number) {
    return <span className="archive-crumb" key={`${crumb.depth}:${crumb.folder}`}>
      {i > 0 && <span aria-hidden="true">›</span>}
      <Button type="button" size="sm" variant="ghost" disabled={disabled} title={crumb.label}
        aria-current={i === last ? "location" : undefined} onClick={() => choose(crumb)}>{crumb.label}</Button>
    </span>;
  }

  return <nav className="archive-breadcrumbs" aria-label={t("archive.breadcrumbs")}
    onBlur={event => { if (!event.currentTarget.contains(event.relatedTarget)) setExpanded(false); }}
    onKeyDown={event => {
      if (event.key === "Escape" && expanded) {
        setExpanded(false);
        overflow.current?.focus();
        event.preventDefault();
        event.stopPropagation();
      }
    }}>
    <div className="archive-crumb-track" ref={track}>
      {collapsed ? <>
        {crumbButton(crumbs[0]!, 0)}
        <span className="archive-crumb archive-crumb-more">
          <span aria-hidden="true">›</span>
          <button type="button" className="btn btn-ghost btn-sm" ref={overflow} aria-label={t("archive.breadcrumbsMore")}
            aria-expanded={expanded} aria-controls={expanded ? popoverId : undefined} onClick={() => setExpanded(value => !value)}>…</button>
        </span>
        {crumbButton(crumbs[last]!, last)}
      </> : crumbs.map(crumbButton)}
    </div>
    <div className="archive-crumb-track archive-crumb-measure" ref={measure} aria-hidden="true">
      {crumbs.map((crumb, i) => <span className="archive-crumb" key={i}>
        {i > 0 && <span>›</span>}<span className="btn btn-ghost btn-sm">{crumb.label}</span>
      </span>)}
    </div>
    {collapsed && expanded && <div className="sftp-context-menu archive-crumb-popover" id={popoverId}>
      {crumbs.slice(1, last).map(crumb => <button type="button" className="sftp-context-item" key={`${crumb.depth}:${crumb.folder}`}
        disabled={disabled} onClick={() => choose(crumb)}>{crumb.label}</button>)}
    </div>}
  </nav>;
}
