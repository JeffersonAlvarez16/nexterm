import { useI18n } from "../../../lib/i18n";

export function SettingsButton({ compact, onOpen }: { compact: boolean; onOpen: () => void }) {
  const { t } = useI18n();
  const label = t("settings.open");
  return (
    <button type="button" className={compact ? "sidebar-rail-btn" : "sidebar-footer-btn"}
      title={label} aria-label={label} aria-haspopup="dialog" onClick={onOpen}>
      <span className={compact ? undefined : "sidebar-footer-icon"} aria-hidden="true">⚙</span>
      {!compact && <span className="sidebar-footer-label">{label}</span>}
    </button>
  );
}
