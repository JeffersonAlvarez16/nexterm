import { useCallback, useEffect, useRef, useState } from "react";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import type { AgentGrant, AgentMetadata, AgentRegistry } from "../../lib/types";
import { useProfileStore } from "../../stores/profileStore";
import { AgentAudit } from "./AgentAudit";
import { AgentCredential } from "./AgentCredential";
import { AgentEditor } from "./AgentEditor";
import { visibleText } from "./agentDisplay";

type View =
  | { kind: "list" | "audit" }
  | { kind: "edit"; agent?: AgentMetadata }
  | { kind: "revoke"; agent: AgentMetadata }
  | { kind: "credential"; credential: string; offerEnable: boolean };

export function AgentsSettings({ onAccessChanged }: { onAccessChanged?: () => void } = {}) {
  const { t } = useI18n();
  const profiles = useProfileStore((state) => state.profiles);
  const [registry, setRegistry] = useState<AgentRegistry>();
  const [failed, setFailed] = useState(false);
  const [view, setView] = useState<View>({ kind: "list" });
  const [busy, setBusy] = useState(false);
  const [killBusy, setKillBusy] = useState(false);
  const [actionError, setActionError] = useState<"change" | "kill">();
  const revision = useRef(0);
  const active = useRef(false);
  const revokeActions = useRef<HTMLDivElement>(null);

  const refresh = useCallback(async () => {
    if (!active.current) return;
    const id = ++revision.current;
    setFailed(false);
    try {
      const data = await tauriInvoke<AgentRegistry>("agent_list");
      if (id === revision.current) setRegistry(data);
    } catch {
      if (id === revision.current) {
        setRegistry(undefined);
        setFailed(true);
      }
    }
  }, []);

  useEffect(() => {
    active.current = true;
    void refresh();
    return () => { active.current = false; revision.current++; };
  }, [refresh]);

  useEffect(() => {
    if (view.kind === "revoke") revokeActions.current?.querySelector("button")?.focus();
  }, [view]);

  async function change(work: () => Promise<void>) {
    if (busy) return;
    setBusy(true);
    setActionError(undefined);
    try {
      await work();
    } catch {
      setActionError((error) => error ?? "change");
    } finally {
      await refresh();
      setBusy(false);
    }
  }

  function setAccessEnabled(enabled: boolean) {
    void change(async () => {
      try {
        await tauriInvoke("agent_access_enabled", { enabled });
      } finally {
        onAccessChanged?.();
      }
    });
  }

  async function setKill(on: boolean) {
    if (killBusy) return;
    setKillBusy(true);
    setActionError(undefined);
    try {
      await tauriInvoke("agents_kill_switch", { on });
    } catch {
      setActionError("kill");
    } finally {
      onAccessChanged?.();
      await refresh();
      setKillBusy(false);
    }
  }

  function save(grant: AgentGrant) {
    if (view.kind !== "edit") return;
    const agent = view.agent;
    void change(async () => {
      if (agent) {
        await tauriInvoke("agent_update", { agentId: agent.id, update: grant });
        setView({ kind: "list" });
      } else {
        const { name, hosts, allowlist } = grant;
        const offerEnable = registry?.agents.length === 0 && registry.enabled === false && !registry.kill_switch;
        const { credential } = await tauriInvoke<{ agent_id: string; credential: string }>("agent_create", { name, hosts, allowlist });
        // The one-time credential view is the only frontend state that owns this value.
        if (active.current) setView({ kind: "credential", credential, offerEnable });
      }
    });
  }

  function revoke(agentId: string) {
    void change(async () => {
      await tauriInvoke("agent_revoke", { agentId });
      setView({ kind: "list" });
    });
  }

  const blocked = registry?.kill_switch === true;
  const effectiveEnabled = registry?.enabled === true && !blocked;
  const offerInCredential = view.kind === "credential" && view.offerEnable;
  const accessNotice = registry?.enabled === false && !blocked && (
    <div className="agent-notice agent-access-off">
      <p role="status">{t("agents.accessOff")}</p>
      <Button type="button" size="sm" disabled={busy || killBusy} onClick={() => setAccessEnabled(true)}>
        {t("agents.enableAccess")}
      </Button>
    </div>
  );
  const back = () => setView({ kind: "list" });

  return (
    <div className="agent-settings agent-stack">
      <section className="agent-access-card" aria-label={t("agents.title")}>
        <div className="agent-actions agent-actions-between">
          <label className="agent-switch">
            <input type="checkbox" role="switch" checked={effectiveEnabled} disabled={!registry || blocked || busy || killBusy}
              onChange={(event) => setAccessEnabled(event.target.checked)} />
            {t("agents.title")}
          </label>
          <Button type="button" variant="danger" disabled={killBusy} onClick={() => void setKill(true)}>
            {t("agents.kill")}
          </Button>
        </div>
        <p className="settings-hint">{t("agents.globalHint")}</p>
        {blocked && <div className="agent-actions agent-actions-between">
          <p role="status">{t("agents.killed")}</p>
          <Button type="button" size="sm" variant="secondary" disabled={killBusy || busy} onClick={() => void setKill(false)}>
            {t("agents.releaseKill")}
          </Button>
        </div>}
      </section>

      {!offerInCredential && accessNotice}
      {failed && <div role="alert" className="agent-notice">
        {t("agents.loadError")}{" "}
        <Button type="button" size="sm" variant="secondary" onClick={() => void refresh()}>{t("agents.refresh")}</Button>
      </div>}
      {actionError && <p role="alert" className="agent-notice">{t(actionError === "kill" ? "agents.killError" : "agents.changeError")}</p>}

      {view.kind === "list" && <>
        <div className="agent-actions">
          <Button type="button" disabled={!registry || busy} onClick={() => setView({ kind: "edit" })}>{t("agents.createAgent")}</Button>
          <Button type="button" variant="secondary" disabled={busy} onClick={() => setView({ kind: "audit" })}>{t("agents.audit")}</Button>
        </div>
        {registry ? (
          registry.agents.length ? (
            <ul className="agent-stack agent-list">
              {registry.agents.map((agent) => {
                const name = visibleText(agent.name);
                const status = !agent.enabled ? "agents.paused" : effectiveEnabled ? "agents.enabled" : "agents.blocked";
                return (
                  <li className="agent-access-card agent-actions agent-actions-between" key={agent.id}>
                    <div className="agent-stack agent-identity">
                      <strong><bdi>{name}</bdi></strong>
                      <span className="agent-badge">{t(status)}</span>
                    </div>
                    <div className="agent-actions">
                      <Button type="button" variant="secondary" size="sm" disabled={busy} aria-label={t("agents.editNamed", { name })}
                        onClick={() => setView({ kind: "edit", agent })}>{t("agents.edit")}</Button>
                      <Button type="button" variant="ghost" size="sm" disabled={busy} aria-label={t("agents.revokeNamed", { name })}
                        onClick={() => setView({ kind: "revoke", agent })}>{t("agents.revoke")}</Button>
                    </div>
                  </li>
                );
              })}
            </ul>
          ) : <p className="settings-hint">{t("agents.empty")}</p>
        ) : !failed && <p role="status">{t("agents.loading")}</p>}
      </>}

      {view.kind === "edit" && <AgentEditor agent={view.agent} profiles={profiles} busy={busy} onSave={save} onCancel={back} />}

      {view.kind === "credential" && <AgentCredential credential={view.credential} onClose={back}
        accessNotice={offerInCredential && accessNotice} />}

      {view.kind === "revoke" && <section className="agent-stack">
        <h3 className="settings-heading">{t("agents.revoke")} <bdi>{visibleText(view.agent.name)}</bdi></h3>
        <p className="agent-notice">{t("agents.revokePrompt")}</p>
        <div className="agent-actions" ref={revokeActions}>
          <Button type="button" variant="secondary" disabled={busy} onClick={back}>{t("agents.cancel")}</Button>
          <Button type="button" variant="danger" disabled={busy}
            onClick={() => revoke(view.agent.id)}>{t("agents.confirmRevoke")}</Button>
        </div>
      </section>}

      {view.kind === "audit" && <AgentAudit onClose={back} />}
    </div>
  );
}
