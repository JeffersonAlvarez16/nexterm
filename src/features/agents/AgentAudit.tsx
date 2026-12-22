import { useEffect, useRef, useState } from "react";
import { Button } from "../../components/ui/Button";
import { useI18n, type TranslationKey } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import type { AgentAuditDecision, AgentAuditRecord } from "../../lib/types";
import { operationLabel, visibleText } from "./agentDisplay";

const AUDIT_LIMIT = 100;
const decisionLabels: Record<AgentAuditDecision, TranslationKey> = {
  allowed: "agents.decisionAllowed",
  approved: "agents.decisionApproved",
  denied: "agents.decisionDenied",
  needs_approval: "agents.decisionPending",
  expired: "agents.decisionExpired",
  rejected: "agents.decisionRejected",
};

const columns = [
  "agents.time", "agents.agent", "agents.host", "agents.operation", "agents.commandPath",
  "agents.decision", "agents.exitCode", "agents.duration", "agents.details",
] as const;

const agentKey = (row: AgentAuditRecord) => `agent:${row.agent_id}`;
const hostKey = (row: AgentAuditRecord) => row.profile_id ? `profile:${row.profile_id}` : `label:${row.host_label ?? ""}`;

export function AgentAudit({ onClose }: { onClose: () => void }) {
  const { t, locale } = useI18n();
  const [records, setRecords] = useState<AgentAuditRecord[]>();
  const [failed, setFailed] = useState(false);
  const [reload, setReload] = useState(0);
  const [agent, setAgent] = useState("");
  const [decision, setDecision] = useState("");
  const [host, setHost] = useState("");
  const [selected, setSelected] = useState<AgentAuditRecord>();
  const details = useRef<HTMLElement>(null);
  const detailOpener = useRef<HTMLButtonElement>(null);
  const dateFormat = new Intl.DateTimeFormat(locale, { dateStyle: "short", timeStyle: "medium" });
  const noValue = "—";
  const agentName = (row: AgentAuditRecord) => row.agent_name ? visibleText(row.agent_name) : t("agents.unauthenticated");
  const hostName = (row: AgentAuditRecord) => row.host_label ? visibleText(row.host_label) : t("agents.noHost");

  useEffect(() => {
    let active = true;
    void tauriInvoke<AgentAuditRecord[]>("agent_audit_recent", { limit: AUDIT_LIMIT }).then((result) => {
      if (active) setRecords(result);
    }, () => {
      if (active) setFailed(true);
    });
    return () => { active = false; };
  }, [reload]);

  useEffect(() => {
    if (selected) details.current?.focus();
  }, [selected]);

  function refresh() {
    setFailed(false);
    setRecords(undefined);
    setSelected(undefined);
    setAgent("");
    setDecision("");
    setHost("");
    setReload((value) => value + 1);
  }

  const agents = new Map<string, string>();
  const hosts = new Map<string, string>();
  for (const record of records ?? []) {
    const agentId = agentKey(record);
    const hostId = hostKey(record);
    if (!agents.has(agentId)) agents.set(agentId, agentName(record));
    if (!hosts.has(hostId)) hosts.set(hostId, hostName(record));
  }

  const filtered = records?.filter((record) => (!agent || agentKey(record) === agent)
    && (!decision || record.decision === decision) && (!host || hostKey(record) === host));
  const activeDetails = selected && filtered?.includes(selected) ? selected : undefined;

  return (
    <section className="agent-stack" aria-label={t("agents.audit")}>
      <div className="agent-actions agent-actions-between">
        <h3 className="settings-heading">{t("agents.audit")}</h3>
        <div className="agent-actions">
          <Button type="button" variant="secondary" size="sm" onClick={refresh}>{t("agents.refresh")}</Button>
          <Button type="button" variant="secondary" size="sm" onClick={onClose}>{t("agents.back")}</Button>
        </div>
      </div>
      <p className="settings-hint">{t("agents.auditHint", { limit: AUDIT_LIMIT })}</p>
      <div className="agent-filter">
        <label className="input-label">{t("agents.filterAgent")}
          <select className="input" value={agent} onChange={(event) => { setAgent(event.target.value); setSelected(undefined); }}>
            <option value="">{t("agents.all")}</option>
            {[...agents].map(([key, label]) => <option key={key} value={key}>{label}</option>)}
          </select>
        </label>
        <label className="input-label">{t("agents.filterDecision")}
          <select className="input" value={decision} onChange={(event) => { setDecision(event.target.value); setSelected(undefined); }}>
            <option value="">{t("agents.all")}</option>
            {Object.entries(decisionLabels).map(([key, label]) => <option key={key} value={key}>{t(label)}</option>)}
          </select>
        </label>
        <label className="input-label">{t("agents.filterHost")}
          <select className="input" value={host} onChange={(event) => { setHost(event.target.value); setSelected(undefined); }}>
            <option value="">{t("agents.all")}</option>
            {[...hosts].map(([key, label]) => <option key={key} value={key}>{label}</option>)}
          </select>
        </label>
      </div>
      {failed && <p role="alert" className="agent-notice">{t("agents.auditError")}</p>}
      {!failed && !records && <p role="status">{t("agents.loading")}</p>}
      {filtered && (
        <div className="agent-audit-layout">
          <div className="agent-table-scroll" tabIndex={0} role="region" aria-label={t("agents.auditRecords")}>
            <table className="agent-table" aria-label={t("agents.auditRecords")}>
              <thead><tr>{columns.map((label) => <th key={label} scope="col">{t(label)}</th>)}</tr></thead>
              <tbody>
                {filtered.length === 0 && <tr><td colSpan={columns.length}>{t("agents.auditEmpty")}</td></tr>}
                {filtered.map((row, index) => {
                  const op = operationLabel(row.request_kind);
                  const date = new Date(row.timestamp);
                  return (
                    <tr key={`${row.timestamp}:${index}`}>
                      <td><time dateTime={row.timestamp}>{Number.isFinite(date.getTime()) ? dateFormat.format(date) : noValue}</time></td>
                      <td><bdi>{agentName(row)}</bdi></td>
                      <td><bdi>{hostName(row)}</bdi></td>
                      <td>{op ? t(op) : <bdi>{visibleText(row.request_kind)}</bdi>}</td>
                      <td><code className="agent-target">{row.command_or_path == null ? noValue : visibleText(row.command_or_path)}</code></td>
                      <td>{t(decisionLabels[row.decision])}</td>
                      <td>{row.result?.exit_code ?? noValue}</td>
                      <td>{row.result?.duration_ms == null ? noValue : t("agents.milliseconds", { duration: row.result.duration_ms })}</td>
                      <td><Button type="button" variant="ghost" size="sm" aria-expanded={row === activeDetails}
                        onClick={(event) => { detailOpener.current = event.currentTarget; setSelected(row); }}>{t("agents.details")}</Button></td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          {activeDetails && <section className="agent-audit-drawer agent-stack" ref={details} tabIndex={-1} aria-label={t("agents.auditDetails")}>
            <div className="agent-actions agent-actions-between">
              <h4>{t("agents.auditDetails")}</h4>
              <Button type="button" variant="secondary" size="sm" onClick={() => {
                setSelected(undefined);
                detailOpener.current?.focus();
              }}>{t("agents.closeDetails")}</Button>
            </div>
            {activeDetails.result?.outcome && <p>{t("agents.outcome")}: <bdi>{visibleText(activeDetails.result.outcome)}</bdi></p>}
            <h5>{t("agents.maskedOutput")}</h5>
            {activeDetails.output_excerpt == null || activeDetails.output_excerpt === "" ?
              <p className="settings-hint">{t("agents.noOutput")}</p> :
              <pre className="agent-code agent-target" tabIndex={0}>{visibleText(activeDetails.output_excerpt)}</pre>}
            {activeDetails.output_excerpt_truncated && <p className="settings-hint">{t("agents.outputTruncated")}</p>}
          </section>}
        </div>
      )}
    </section>
  );
}
