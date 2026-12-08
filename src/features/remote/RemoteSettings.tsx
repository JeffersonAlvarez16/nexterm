import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { useI18n } from "../../lib/i18n";
import { useSessionStore } from "../../stores/sessionStore";

interface Pending { id: string; name: string; code: string }
interface Invitation { id: string; svg: string }
interface Status {
  enabled: boolean;
  unlocked: boolean;
  invite: string | null;
  pending: Pending | null;
  devices: { id: string; name: string; connected: boolean }[];
  devicesUnavailable?: boolean;
  shares?: { device: string; session: string; terminal: boolean; sftp?: boolean; sftpWrite?: boolean }[];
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
  const sessions = useSessionStore(s => s.sessions);
  const liveSessions = [...sessions.values()].filter(s => s.state === "connected");
  const [state, setState] = useState<Status>();
  const [invite, setInvite] = useState<Invitation>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<"remote.error" | "remote.approvalError">();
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
      setError("remote.error");
    }
  }, []);

  useEffect(() => {
    void refresh();
    const timer = window.setInterval(() => { void refresh(); }, 1000);
    return () => { window.clearInterval(timer); version.current++; };
  }, [refresh]);

  async function act(action: () => Promise<unknown>, failure: "remote.error" | "remote.approvalError" = "remote.error") {
    version.current++;
    setBusy(true);
    setError(undefined);
    try { await action(); }
    catch { setError(failure); }
    finally { await refresh(); setBusy(false); }
  }

  function deny(id: string) {
    void act(() => invoke("remote_pair_decide", { id }));
  }

  const inviteId = state?.invite;
  const pending = state?.pending;

  return (
    <section className="settings-section" aria-label={t("remote.title")}>
      <h3 className="settings-heading">{t("remote.title")}</h3>
      <p className="settings-hint">{t("remote.hint")}</p>
      {state && !state.unlocked && <p className="settings-hint">{t("remote.unlockHint")}</p>}
      <label className="checkbox-label">
        <input type="checkbox" checked={state?.enabled ?? false}
          disabled={busy || (!state?.enabled && !state?.unlocked)}
          onChange={e => void act(() => invoke(e.target.checked ? "enable_remote_access" : "disable_remote_access"))} />
        {t("remote.toggle")}
      </label>
      {state?.devicesUnavailable && <p role="alert">{t("remote.devicesUnavailable")}</p>}
      {error && !pending && <p role="alert">{t(error)}</p>}
      {state?.enabled && (
        <>
          {liveSessions.length > 0 && state.devices.length > 0 && (
            <p className="settings-hint">{t("remote.shareHint")}</p>
          )}
          {invite && invite.id === inviteId && <InviteQr source={invite.svg} label={t("remote.inviteQr")} />}
          {inviteId ? (
            <Button size="sm" variant="secondary" disabled={busy || !state.unlocked} onClick={() => deny(inviteId)}>{t("general.cancel")}</Button>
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
              {state.enabled && liveSessions.map(session => {
                const share = state.shares?.find(s => s.device === device.id && s.session === session.id);
                return (
                  <div key={session.id}>
                  <label className="input-label">
                    <bdi>{session.profileName} ({session.host})</bdi>{" "}
                    <select className="input" disabled={busy || !state.unlocked} value={share ? share.sftp ? (share.terminal ? "terminal-files" : "files") : (share.terminal ? "terminal" : "read") : "none"}
                      onChange={event => {
                        const choice = event.target.value;
                        void act(() => invoke("remote_share_session", {
                          device: device.id, session: session.id,
                          terminal: choice === "none" ? null : choice.startsWith("terminal"),
                          ...(choice.endsWith("files") ? { sftp: true } : {}),
                          ...(choice !== "none" && share?.sftpWrite ? { sftpWrite: true } : {}),
                        }));
                      }}>
                      <option value="none">{t("remote.shareNone")}</option>
                      <option value="read">{t("remote.shareRead")}</option>
                      <option value="terminal">{t("remote.shareTerminal")}</option>
                      <option value="files">{t("remote.shareFiles")}</option>
                      <option value="terminal-files">{t("remote.shareTerminalFiles")}</option>
                    </select>
                  </label>
                  <label className="checkbox-label">
                    <input type="checkbox" checked={share?.sftpWrite ?? false} disabled={busy || !state.unlocked || !share}
                      onChange={event => {
                        const sftpWrite = event.target.checked;
                        void act(() => invoke("remote_share_session", {
                          device: device.id, session: session.id, terminal: share?.terminal,
                          sftp: share?.sftp ?? false, sftpWrite,
                        }));
                      }} />
                    {t("remote.shareUpload")}
                  </label>
                  </div>
                );
              })}
            </li>
          ))}
        </ul>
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
      {pending && (
        <ApproveDialog key={pending.id} pending={pending} busy={busy || !state?.unlocked} error={error}
          deny={() => deny(pending.id)}
          approve={(code, name) => void act(() => invoke("remote_pair_decide", { id: pending.id, code, name }), "remote.approvalError")} />
      )}
    </section>
  );
}

function ApproveDialog({ pending, busy, error, deny, approve }: {
  pending: Pending; busy: boolean; error?: "remote.error" | "remote.approvalError";
  deny: () => void; approve: (code: string, name: string) => void;
}) {
  const { t } = useI18n();
  const [name, setName] = useState(pending.name);
  const [code, setCode] = useState("");
  return (
    <Dialog open onClose={() => { if (!busy) deny(); }} title={t("remote.approvalTitle")} dismissable={false}>
      <p>{t("remote.compareHint")}</p>
      <strong>{pending.code}</strong>
      <form onSubmit={e => { e.preventDefault(); if (!busy && /^\d{6}$/.test(code) && name.trim()) approve(code, name.trim()); }}>
        <label className="input-label" htmlFor="remote-code">{t("remote.codeInput")}</label>
        <input className="input" id="remote-code" inputMode="numeric" autoComplete="off" maxLength={6}
          value={code} onChange={e => setCode(e.target.value)} disabled={busy} />
        <label className="input-label" htmlFor="remote-name">{t("remote.deviceName")}</label>
        <input className="input" id="remote-name" maxLength={64} value={name}
          onChange={e => setName(e.target.value)} disabled={busy} />
        {error && <p role="alert">{t(error)}</p>}
        <div className="dialog-actions">
          <Button type="button" variant="secondary" disabled={busy} onClick={deny}>{t("remote.deny")}</Button>
          <Button type="submit" disabled={busy || !/^\d{6}$/.test(code) || !name.trim()}>{t("remote.approve")}</Button>
        </div>
      </form>
    </Dialog>
  );
}
