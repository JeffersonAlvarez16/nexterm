import { useId } from "react";
import { useI18n } from "../../../lib/i18n";

export function AgentsButton({ compact, enabled, active, onOpen }: {
  compact: boolean;
  enabled: boolean;
  active: boolean;
  onOpen: () => void;
}) {
  const { t } = useI18n();
  const description = useId();
  const label = t("agents.navigation");
  return (
    <button type="button" className={compact
      ? `sidebar-rail-btn${active ? " sidebar-rail-btn-active" : ""}`
      : `sidebar-footer-btn${active ? " sidebar-footer-btn-active" : ""}`}
      title={label} aria-label={label} aria-pressed={active}
      aria-describedby={enabled ? description : undefined} onClick={onOpen}>
      <span className={`agent-entry-icon${compact ? "" : " sidebar-footer-icon"}`} aria-hidden="true">
        <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor"
          strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round">
          <rect x="2.5" y="5" width="11" height="8.5" rx="2" />
          <path d="M8 5V2.5M6 2.5h4M1 8.5v2m14-2v2M5.5 8.5h.1m4.8 0h.1M6.5 11h3" />
        </svg>
        {enabled && <span className="agent-entry-dot" />}
      </span>
      {!compact && <span className="sidebar-footer-label">{label}</span>}
      {enabled && <span hidden id={description}>{t("agents.accessOn")}</span>}
    </button>
  );
}
