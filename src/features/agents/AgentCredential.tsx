import { useState } from "react";
import { Button } from "../../components/ui/Button";
import { copySecret } from "../../lib/clipboard";
import { useI18n, type TranslationKey } from "../../lib/i18n";

// Keep the examples identical to docs/AGENT_ACCESS.md, including placeholders.
// Never interpolate an identity name or the actual credential into a snippet.
const saveCredential = `(
  umask 077
  mkdir -p "$HOME/.config/nexterm/agents" &&
  chmod 700 "$HOME/.config/nexterm/agents" &&
  set -C &&
  pbpaste > "$HOME/.config/nexterm/agents/<name>.cred"
)`;

const snippets: readonly [TranslationKey, string][] = [
  ["agents.setupClaude", "claude mcp add nexterm -- /Applications/NexTerm.app/Contents/MacOS/nexterm-mcp --credential-file ~/.config/nexterm/agents/<name>.cred"],
  ["agents.setupCodex", `[mcp_servers.nexterm]
command = "/Applications/NexTerm.app/Contents/MacOS/nexterm-mcp"
args = ["--credential-file", "~/.config/nexterm/agents/<name>.cred"]
tool_timeout_sec = 780`],
  ["agents.setupPi", `{
  "mcpServers": {
    "nexterm": {
      "command": "/Applications/NexTerm.app/Contents/MacOS/nexterm-mcp",
      "args": ["--credential-file", "~/.config/nexterm/agents/<name>.cred"],
      "timeout": 780
    }
  }
}`],
  ["agents.setupGeneric", `{
  "mcpServers": {
    "nexterm": {
      "command": "/Applications/NexTerm.app/Contents/MacOS/nexterm-mcp",
      "args": ["--credential-file", "~/.config/nexterm/agents/<name>.cred"]
    }
  }
}`],
];

export function AgentCredential({ credential, onClose }: { credential: string; onClose: () => void }) {
  const { t } = useI18n();
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">("idle");

  async function copy() {
    try {
      if (!navigator.clipboard?.writeText) throw new Error("Clipboard unavailable");
      await copySecret(credential);
      setCopyState("copied");
    } catch {
      setCopyState("failed");
    }
  }

  return (
    <section className="agent-stack" aria-label={t("agents.credential")}>
      <h3 className="settings-heading">{t("agents.credential")}</h3>
      <p className="agent-notice">{t("agents.credentialOnce")}</p>
      <pre className="agent-code">{credential}</pre>
      <div className="agent-actions">
        <Button type="button" onClick={() => void copy()}>{t("agents.copyCredential")}</Button>
        <Button type="button" variant="secondary" onClick={onClose}>{t("agents.closeCredential")}</Button>
      </div>
      {copyState === "copied" && <p role="status">{t("agents.copied")}</p>}
      {copyState === "failed" && <p role="alert">{t("agents.copyError")}</p>}
      <p className="settings-hint">{t("agents.credentialFile")}</p>
      <pre className="agent-code">{saveCredential}</pre>
      <p className="settings-hint">{t("agents.clearClipboard")} <code>pbcopy &lt;/dev/null</code></p>
      {snippets.map(([label, code]) => (
        <details className="agent-snippet" key={label}>
          <summary>{t(label)}</summary>
          <pre className="agent-code">{code}</pre>
        </details>
      ))}
    </section>
  );
}
