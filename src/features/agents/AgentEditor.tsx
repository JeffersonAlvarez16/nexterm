import { useRef, useState } from "react";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import type { AgentAllowlistRule, AgentGrant, AgentMetadata, ConnectionProfile } from "../../lib/types";
import { visibleText } from "./agentDisplay";

type RuleRow = AgentAllowlistRule & { id: number };

export function AgentEditor({ agent, profiles, busy, onSave, onCancel }: {
  agent?: AgentMetadata;
  profiles: ConnectionProfile[];
  busy: boolean;
  onSave: (settings: AgentGrant) => void;
  onCancel: () => void;
}) {
  const { t } = useI18n();
  const [name, setName] = useState(agent?.name ?? "");
  const [enabled, setEnabled] = useState(agent?.enabled ?? true);
  const [hosts, setHosts] = useState(agent?.hosts ?? []);
  const [rules, setRules] = useState<RuleRow[]>(() => (agent?.allowlist ?? []).map((rule, id) => ({ ...rule, id })));
  const nextRuleId = useRef(rules.length);
  const [acknowledged, setAcknowledged] = useState(false);
  const hasPrefix = rules.some((rule) => rule.kind === "prefix");
  const canSave = !busy && !!name.trim() && (!hasPrefix || acknowledged) &&
    rules.every(({ kind, pattern }) => !!pattern.trim() && (kind !== "prefix" || /^\S(?:.*\S)?[ \t]+\*$/u.test(pattern.trim())));
  const available = new Set(profiles.map(({ id }) => id));
  const missing = hosts.filter((id) => !available.has(id));

  function updateRule(id: number, update: Partial<AgentAllowlistRule>) {
    setRules((current) => current.map((rule) => rule.id === id ? { ...rule, ...update } : rule));
    if (update.kind === "prefix") setAcknowledged(false);
  }

  function toggleHost(id: string, checked: boolean) {
    setHosts((current) => checked ? [...current, id] : current.filter((host) => host !== id));
  }

  return (
    <form className="agent-stack" onSubmit={(event) => {
      event.preventDefault();
      if (canSave) onSave({ name: name.trim(), hosts, enabled, allowlist: rules.map(({ kind, pattern }) => ({ kind, pattern })) });
    }}>
      <h3 className="settings-heading">{t(agent ? "agents.edit" : "agents.createAgent")}</h3>
      <label className="input-label">{t("agents.name")}
        <input className="input" required maxLength={128} value={name} onChange={(event) => setName(event.target.value)} />
      </label>
      {agent && <label className="checkbox-label">
        <input type="checkbox" checked={enabled} onChange={(event) => setEnabled(event.target.checked)} />{t("agents.enabled")}
      </label>}
      <fieldset className="agent-group">
        <legend>{t("agents.grantedHosts")}</legend>
        <p className="settings-hint">{t("agents.hostsHint")}</p>
        {!profiles.length && !missing.length && <p className="settings-hint">{t("agents.noProfiles")}</p>}
        {profiles.map(({ id, name: label, environment }) => (
          <label className="checkbox-label agent-host" key={id}>
            <input type="checkbox" checked={hosts.includes(id)} onChange={(event) => toggleHost(id, event.target.checked)} />
            <bdi>{visibleText(label)}</bdi>{" "}
            {environment !== "development" && environment !== "staging" &&
              <span className="agent-badge agent-badge-protected">{t("agents.protected")}</span>}
          </label>
        ))}
        {missing.map((id) => (
          <label className="checkbox-label agent-host" key={id}>
            <input type="checkbox" checked onChange={() => toggleHost(id, false)} />
            <span>{t("agents.missingProfile", { id })}</span>
          </label>
        ))}
      </fieldset>
      <fieldset className="agent-group">
        <legend>{t("agents.allowlist")}</legend>
        <p className="settings-hint">{t("agents.rulesHint")}</p>
        {rules.map(({ id, kind, pattern }, i) => (
          <div className="agent-rule" key={id}>
            <select className="input" aria-label={t("agents.ruleType", { count: i + 1 })}
              value={kind} onChange={(event) => updateRule(id, { kind: event.target.value as AgentAllowlistRule["kind"] })}>
              <option value="exact">{t("agents.exact")}</option>
              <option value="prefix">{t("agents.prefix")}</option>
            </select>
            <input className="input" aria-label={t("agents.ruleCommand", { count: i + 1 })} required maxLength={4096}
              placeholder={kind === "exact" ? "git status" : "git status *"} value={pattern}
              onChange={(event) => updateRule(id, { pattern: event.target.value })} />
            <Button type="button" variant="ghost" size="sm" aria-label={t("agents.removeRule", { count: i + 1 })}
              onClick={() => setRules((current) => current.filter((rule) => rule.id !== id))}>×</Button>
          </div>
        ))}
        <Button type="button" variant="secondary" size="sm" disabled={rules.length >= 128} onClick={() => {
          const id = nextRuleId.current++;
          setRules((current) => [...current, { id, kind: "exact", pattern: "" }]);
        }}>{t("agents.addRule")}</Button>
        {hasPrefix && <div className="agent-notice">
          <p>{t("agents.prefixWarning")}</p>
          <label className="checkbox-label">
            <input type="checkbox" checked={acknowledged} onChange={(event) => setAcknowledged(event.target.checked)} />
            {t("agents.prefixAccept")}
          </label>
        </div>}
      </fieldset>
      <div className="agent-actions">
        <Button type="button" variant="secondary" disabled={busy} onClick={onCancel}>{t("agents.cancel")}</Button>
        <Button type="submit" disabled={!canSave}>{t(agent ? "agents.save" : "agents.create")}</Button>
      </div>
    </form>
  );
}
