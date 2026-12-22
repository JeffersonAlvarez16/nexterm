import { useI18n } from "../../../lib/i18n";

export function SettingsButton({ compact, onOpen }: { compact: boolean; onOpen: () => void }) {
  const { t } = useI18n();
  const label = t("settings.open");
  return (
    <button type="button" className={compact ? "sidebar-rail-btn" : "sidebar-footer-btn"}
      title={label} aria-label={label} aria-haspopup="dialog" onClick={onOpen}>
      <span className={compact ? undefined : "sidebar-footer-icon"} aria-hidden="true">
        <svg width={compact ? 16 : 14} height={compact ? 16 : 14} viewBox="0 0 24 24" fill="none"
          stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
          <circle cx="12" cy="12" r="3.2" />
          <path d="M10.3 3h3.4l.5 2.6 1.9 1.1 2.5-.9 1.7 2.9-2 1.7v2.2l2 1.7-1.7 2.9-2.5-.9-1.9 1.1-.5 2.6h-3.4l-.5-2.6-1.9-1.1-2.5.9-1.7-2.9 2-1.7v-2.2l-2-1.7 1.7-2.9 2.5.9 1.9-1.1z" />
        </svg>
      </span>
      {!compact && <span className="sidebar-footer-label">{label}</span>}
    </button>
  );
}
