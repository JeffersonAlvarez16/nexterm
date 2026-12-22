import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";

interface Invitation { id: string; svg: string }
interface Status {
  enabled: boolean;
  unlocked: boolean;
  invite: string | null;
  pending: { id: string } | null;
  devices: { id: string; name: string; connected: boolean }[];
  devicesUnavailable?: boolean;
  settingsUnavailable?: boolean;
  disablePending?: boolean;
  revoked?: string[];
  terminals?: { id: string; device: string; sessionLabel: string; openedAt: number }[];
}

function InviteQr({ source, label }: { source: string; label: string }) {
  // Project only the SVG geometry; never inject markup or load an external image.
  const svg = new DOMParser().parseFromString(source, "image/svg+xml").documentElement;
  const path = svg.querySelector("path")?.getAttribute("d");
  const size = svg.getAttribute("viewBox");
  return path && size ? (
    <svg role="img" aria-label={label} viewBox={size} width={240} height={240} shapeRendering="crispEdges">
      <rect width="100%" height="100%" fill="white" />
      <path d={path} fill="black" />
    </svg>
  ) : null;
}

export function RemoteSettings() {
  const { t, locale } = useI18n();
  const [state, setState] = useState<Status>();
  const [invite, setInvite] = useState<Invitation>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);
  const [disableError, setDisableError] = useState(false);
  const [confirmReset, setConfirmReset] = useState(false);
  const version = useRef(0);

  const refresh = useCallback(async () => {
    const request = ++version.current;
    try {
      const value = await invoke<Status>("remote_status");
      if (request !== version.current) return;
      setState(value);
      setInvite(previous => previous?.id === value.invite ? previous : undefined);
    } catch {
      if (request !== version.current) return;
      setState(undefined);
      setInvite(undefined);
      setError(true);
    }
  }, []);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => { void refresh(); }, 1000);
    return () => { window.clearInterval(timer); version.current++; };
  }, [refresh]);

  async function act(action: () => Promise<unknown>, turningOff = false) {
    version.current++;
    setBusy(true);
    setError(false);
    try {
      await action();
      if (turningOff) setDisableError(false);
    } catch {
      if (turningOff) setDisableError(true);
      else setError(true);
    } finally { await refresh(); setBusy(false); }
  }

  const canReset = state?.unlocked && (state.settingsUnavailable || state.devicesUnavailable);
  useEffect(() => {
    if (!canReset) setConfirmReset(false);
  }, [canReset]);
  const retryDisable = state?.disablePending || disableError;
  const inviteId = state?.invite;
  const pending = state?.pending;

  return (
    <section className="settings-section" aria-label={t("remote.title")}>
      <h3 className="settings-heading">{t("remote.title")}</h3>
      <p className="settings-hint">{t("remote.hint")}</p>
      {state && !state.unlocked && <p className="settings-hint">{t("remote.unlockHint")}</p>}
      <label className="checkbox-label">
        <input type="checkbox" checked={state?.enabled ?? false}
          disabled={busy || (!state?.enabled && (!state?.unlocked || canReset || retryDisable))}
          onChange={e => {
            const enabling = e.target.checked;
            void act(() => invoke(enabling ? "enable_remote_access" : "disable_remote_access"), !enabling);
          }} />
        {t("remote.toggle")}
      </label>
      {state?.settingsUnavailable && <p role="alert">{t("remote.settingsUnavailable")}</p>}
      {state?.devicesUnavailable && <p role="alert">{t("remote.devicesUnavailable")}</p>}
      {canReset && (confirmReset ? (
        <div role="group" aria-label={t("remote.resetAccess")}>
          <p>{t(state?.devicesUnavailable ? "remote.resetDevicesConfirm" : "remote.resetSettingsConfirm")}</p>
          <Button size="sm" variant="secondary" disabled={busy} onClick={() => setConfirmReset(false)}>{t("general.cancel")}</Button>
          <Button size="sm" variant="danger" disabled={busy} onClick={() => void act(async () => {
            await invoke("reset_remote_access");
            setConfirmReset(false);
            setDisableError(false);
          })}>{t("remote.resetConfirm")}</Button>
        </div>
      ) : (
        <Button size="sm" variant="secondary" disabled={busy} onClick={() => setConfirmReset(true)}>{t("remote.resetAccess")}</Button>
      ))}
      {retryDisable && <>
        <p role="alert">{t("remote.disableError")}</p>
        <Button size="sm" variant="secondary" disabled={busy}
          onClick={() => void act(() => invoke("disable_remote_access"), true)}>{t("remote.retryDisable")}</Button>
      </>}
      {error && <p role="alert">{t("remote.error")}</p>}
      {state?.enabled && (
        <>
          {invite && invite.id === inviteId && <InviteQr source={invite.svg} label={t("remote.inviteQr")} />}
          {inviteId ? (
            <Button size="sm" variant="secondary" disabled={busy || !state.unlocked} onClick={() => void act(() => invoke("remote_pair_decide", { id: inviteId, approve: false }))}>{t("general.cancel")}</Button>
          ) : (
            <Button size="sm" variant="secondary" disabled={busy || !state.unlocked || !!pending}
              onClick={() => void act(async () => { setInvite(await invoke<Invitation>("remote_pair_invite")); })}>
              {t("remote.pair")}
            </Button>
          )}
        </>
      )}
      {!!state?.devices.length && (
        <ul aria-label={t("remote.devices")}>
          {state.devices.map(device => (
            <li key={device.id}>
              <bdi>{device.name}</bdi>{" "}{t(device.connected ? "remote.connected" : "remote.disconnected")}{" "}
              <Button size="sm" variant="secondary" disabled={busy}
                onClick={() => void act(() => invoke("remote_revoke", { id: device.id }))}>{t("remote.revoke")}</Button>
            </li>
          ))}
        </ul>
      )}
      {!!state?.revoked?.length && (
        <>
          <h4>{t("remote.revokedDevices")}</h4>
          <ul aria-label={t("remote.revokedDevices")}>
            {state.revoked.map(id => <li key={id}><bdi>{id}</bdi></li>)}
          </ul>
        </>
      )}
      {state?.enabled && !!state.terminals?.length && (
        <>
          <h4>{t("remote.activeTerminals")}</h4>
          <ul aria-label={t("remote.activeTerminals")}>
            {state.terminals.map(terminal => (
              <li key={terminal.id}>
                <bdi>{state.devices.find(device => device.id === terminal.device)?.name ?? terminal.device}</bdi>
                {" — "}<bdi>{terminal.sessionLabel}</bdi>{" — "}
                <time dateTime={new Date(terminal.openedAt).toISOString()}>
                  {new Date(terminal.openedAt).toLocaleString(locale)}
                </time>{" "}
                <Button size="sm" variant="secondary" disabled={busy}
                  onClick={() => void act(() => invoke("remote_terminal_close", { id: terminal.id }))}>
                  {t("remote.closeTerminal")}
                </Button>
              </li>
            ))}
          </ul>
        </>
      )}
    </section>
  );
}
