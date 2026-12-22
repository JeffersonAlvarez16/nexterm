// features/settings/SettingsDialog.tsx — Global application settings
//
// Centralizes preferences that used to live in scattered controls:
//   1. Theme          -> themeStore.setTheme (same store the StatusBar picker drives)
//   2. Language       -> useI18n().setLocale (persisted under localStorage["locale"])
//   3. Terminal font  -> terminalSettingsStore increase/decrease/reset
//   4. Auto-lock      -> read-only mirror of passwordStore status; the write path stays
//      in PasswordSettingsDialog, which needs an unlocked vault to call pw_set_idle_timeout.

import { useEffect, useState } from "react";
import { Dialog } from "../../components/ui/Dialog";
import { Button } from "../../components/ui/Button";
import { RemoteSettings } from "../remote/RemoteSettings";
import { useRemoteAvailability } from "../remote/useRemoteAvailability";
import { AgentsSettings } from "../agents/AgentsSettings";
import { useI18n, type Locale } from "../../lib/i18n";
import { useThemeStore } from "../../stores/themeStore";
import { usePasswordStore } from "../../stores/passwordStore";
import { useTerminalSettingsStore } from "../../stores/terminalSettingsStore";
import { THEMES, THEME_IDS, isThemeId } from "../../lib/themes";
import {
  TERMINAL_FONT_SIZE_MIN,
  TERMINAL_FONT_SIZE_MAX,
} from "../../lib/constants";

interface SettingsDialogProps {
  open: boolean;
  onClose: () => void;
  startInAgents?: boolean;
  onAgentAccessChanged?: () => void;
}

const LOCALES: readonly Locale[] = ["en", "es"] as const;

export function SettingsDialog({ open, onClose, startInAgents = false, onAgentAccessChanged }: SettingsDialogProps) {
  const { t, locale, setLocale } = useI18n();
  const [sectionOverride, setSectionOverride] = useState<boolean>();
  const showAgents = open && (sectionOverride ?? startInAgents);
  const remoteAvailable = useRemoteAvailability(open && !showAgents);

  useEffect(() => {
    if (!open) setSectionOverride(undefined);
  }, [open]);

  const themeId = useThemeStore((s) => s.themeId);
  const setTheme = useThemeStore((s) => s.setTheme);

  const fontSize = useTerminalSettingsStore((s) => s.fontSize);
  const increaseFontSize = useTerminalSettingsStore((s) => s.increaseFontSize);
  const decreaseFontSize = useTerminalSettingsStore((s) => s.decreaseFontSize);
  const resetFontSize = useTerminalSettingsStore((s) => s.resetFontSize);
  const copyOnSelect = useTerminalSettingsStore((s) => s.copyOnSelect);
  const setCopyOnSelect = useTerminalSettingsStore((s) => s.setCopyOnSelect);
  const rightClickPaste = useTerminalSettingsStore((s) => s.rightClickPaste);
  const setRightClickPaste = useTerminalSettingsStore(
    (s) => s.setRightClickPaste,
  );

  const idleTimeoutSecs = usePasswordStore((s) => s.status?.idleTimeoutSecs);

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={t(showAgents ? "agents.title" : "settings.title")}
      width={showAgents ? "min(960px, calc(100vw - 32px))" : "480px"}
    >
      {showAgents ? (
        <>
          <Button type="button" variant="secondary" size="sm" onClick={() => setSectionOverride(false)}>
            {t("agents.backSettings")}
          </Button>
          <AgentsSettings onAccessChanged={onAgentAccessChanged} />
        </>
      ) : <div className="settings-dialog">
        <section className="settings-section">
          <Button type="button" variant="secondary" onClick={() => setSectionOverride(true)}>
            {t("agents.title")}
          </Button>
        </section>

        {/* ── Theme ── */}
        <section className="settings-section">
          <h3 className="settings-heading">{t("settings.theme")}</h3>
          <p className="settings-hint">{t("settings.themeHint")}</p>
          <label htmlFor="settings-theme" className="input-label">
            {t("settings.themeLabel")}
          </label>
          <select
            id="settings-theme"
            className="input"
            value={themeId}
            onChange={(e) => {
              if (isThemeId(e.target.value)) setTheme(e.target.value);
            }}
          >
            {THEME_IDS.map((id) => (
              <option key={id} value={id}>
                {THEMES[id].label}
              </option>
            ))}
          </select>
        </section>

        {/* ── Language ── */}
        <section className="settings-section">
          <h3 className="settings-heading">{t("settings.language")}</h3>
          <p className="settings-hint">{t("settings.languageHint")}</p>
          <label htmlFor="settings-locale" className="input-label">
            {t("settings.language")}
          </label>
          <select
            id="settings-locale"
            className="input"
            value={locale}
            onChange={(e) => setLocale(e.target.value as Locale)}
          >
            {LOCALES.map((l) => (
              <option key={l} value={l}>
                {t(`settings.${l}`)}
              </option>
            ))}
          </select>
        </section>

        {/* ── Terminal font size ── */}
        <section className="settings-section">
          <h3 className="settings-heading">{t("settings.fontSize")}</h3>
          <p className="settings-hint">{t("settings.fontSizeHint")}</p>
          <div className="settings-stepper">
            <button
              type="button"
              className="settings-stepper-btn"
              aria-label={t("settings.fontSizeDecrease")}
              onClick={decreaseFontSize}
              disabled={fontSize <= TERMINAL_FONT_SIZE_MIN}
            >
              &minus;
            </button>
            <span className="settings-stepper-value" role="status">
              {t("settings.fontSizeValue", { size: fontSize })}
            </span>
            <button
              type="button"
              className="settings-stepper-btn"
              aria-label={t("settings.fontSizeIncrease")}
              onClick={increaseFontSize}
              disabled={fontSize >= TERMINAL_FONT_SIZE_MAX}
            >
              +
            </button>
            <Button
              type="button"
              variant="secondary"
              size="sm"
              onClick={resetFontSize}
            >
              {t("settings.fontSizeReset")}
            </Button>
          </div>
        </section>

        {/* ── Terminal mouse behavior ── */}
        <section className="settings-section">
          <h3 className="settings-heading">{t("settings.mouse")}</h3>
          <p className="settings-hint">{t("settings.mouseHint")}</p>
          <label className="checkbox-label">
            <input
              type="checkbox"
              aria-label={t("settings.copyOnSelect")}
              checked={copyOnSelect}
              onChange={(e) => setCopyOnSelect(e.target.checked)}
            />
            <span>{t("settings.copyOnSelect")}</span>
          </label>
          <p className="settings-hint">{t("settings.copyOnSelectHint")}</p>
          <label className="checkbox-label">
            <input
              type="checkbox"
              aria-label={t("settings.rightClickPaste")}
              checked={rightClickPaste}
              onChange={(e) => setRightClickPaste(e.target.checked)}
            />
            <span>{t("settings.rightClickPaste")}</span>
          </label>
          <p className="settings-hint">{t("settings.rightClickPasteHint")}</p>
        </section>

        {/* ── Password manager auto-lock (read-only mirror) ── */}
        <section className="settings-section">
          <h3 className="settings-heading">{t("settings.autoLock")}</h3>
          <p className="settings-hint">{t("settings.autoLockHint")}</p>
          <p className="settings-value">
            {idleTimeoutSecs === undefined
              ? t("settings.autoLockUnavailable")
              : t("settings.autoLockCurrent", {
                  minutes: Math.round(idleTimeoutSecs / 60),
                })}
          </p>
        </section>

        {open && remoteAvailable && <RemoteSettings />}

        <div className="dialog-actions">
          <Button type="button" variant="secondary" onClick={onClose}>
            {t("general.close")}
          </Button>
        </div>
      </div>}
    </Dialog>
  );
}
