// components/layout/StatusBar.tsx — Bottom status bar with language switcher + theme picker + update badge

import { useState, Fragment } from "react";
import { useSessionStore } from "../../stores/sessionStore";
import { useUpdateStore } from "../../stores/updateStore";
import { useI18n, type Locale } from "../../lib/i18n";
import { ThemePicker } from "../theme/ThemePicker";
import { AboutDialog } from "../../features/about/AboutDialog";
import { SettingsDialog } from "../../features/settings/SettingsDialog";

interface StatusBarProps {
  onStartTour?: () => void;
}

export function StatusBar({ onStartTour }: StatusBarProps) {
  const { t, locale, setLocale } = useI18n();
  const { sessions, activeSessionId } = useSessionStore();
  const { status, isCritical } = useUpdateStore();
  const [aboutOpen, setAboutOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);

  // Show badge when user dismissed a normal update
  const showUpdateBadge = status === "dismissed" && !isCritical;

  const connectedCount = Array.from(sessions.values()).filter(
    (s) => s.state === "connected",
  ).length;

  const totalTerminals = Array.from(sessions.values()).reduce(
    (sum, s) => sum + s.terminals.length,
    0,
  );

  // Active session target: host@username (right-side info)
  const activeSession = activeSessionId ? sessions.get(activeSessionId) : null;
  const activeTarget =
    activeSession && activeSession.state === "connected"
      ? `${activeSession.host}@${activeSession.username}`
      : null;

  const toggleLocale = () => {
    setLocale(locale === "en" ? "es" : ("en" as Locale));
  };

  const handleUpdateBadgeClick = () => {
    // Re-open the update dialog by setting status back to available
    useUpdateStore.getState().setStatus("available");
  };

  return (
    <Fragment>
      <footer className="statusbar">
        {/* ── Left cluster: live count + terminal count ── */}
        <div className="statusbar-cluster statusbar-cluster-left">
          <span className="statusbar-item">
            {/* Jade dot signals live connections — color is reinforcing, text is the load-bearing signal */}
            <span
              className="statusbar-dot statusbar-dot-live"
              aria-hidden="true"
            />
            {connectedCount === 1
              ? t("status.connection", { count: connectedCount })
              : t("status.connections", { count: connectedCount })}
          </span>
          <span className="statusbar-item">
            {/* Terminal glyph — decorative, aria-hidden */}
            <span className="statusbar-glyph" aria-hidden="true">
              ▣
            </span>
            {totalTerminals === 1
              ? t("status.terminal", { count: totalTerminals })
              : t("status.terminals", { count: totalTerminals })}
          </span>
        </div>

        {/* ── Hairline divider ── */}
        <div className="statusbar-divider" aria-hidden="true" />

        {/* ── Right cluster: active target + update badge + help + theme + lang ── */}
        <div className="statusbar-cluster statusbar-cluster-right">
          {activeTarget && (
            <span className="statusbar-target" title={activeTarget}>
              {activeTarget}
            </span>
          )}

          {showUpdateBadge && (
            <button
              className="statusbar-update-badge"
              onClick={handleUpdateBadgeClick}
              title={t("update.statusBadge")}
            >
              <span className="statusbar-update-dot" />
              {t("update.statusBadge")}
            </button>
          )}

          <button
            className="statusbar-about-btn"
            onClick={() => setAboutOpen(true)}
            title={t("about.button")}
          >
            ⓘ
          </button>

          <button
            className="statusbar-settings-btn"
            onClick={() => setSettingsOpen(true)}
            aria-label={t("settings.open")}
            title={t("settings.open")}
          >
            ⚙
          </button>

          {onStartTour && (
            <button
              className="statusbar-help-btn"
              onClick={onStartTour}
              title={t("tour.helpButton")}
            >
              ?
            </button>
          )}

          <ThemePicker />

          <button
            className="statusbar-lang-toggle"
            onClick={toggleLocale}
            title={t("settings.language")}
          >
            {t(`settings.${locale}`)}
          </button>
        </div>
      </footer>

      <AboutDialog open={aboutOpen} onClose={() => setAboutOpen(false)} />
      <SettingsDialog
        open={settingsOpen}
        onClose={() => setSettingsOpen(false)}
      />
    </Fragment>
  );
}
