import { useState } from "react";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";

const KNOWN_HOSTS_DENIED = "Your user cannot read the OpenSSH known hosts file: ";

export function knownHostsPermissionPath(message: string) {
  const technical = message.replace(/^AppError: /, "");
  return technical.startsWith(KNOWN_HOSTS_DENIED)
    ? technical.slice(KNOWN_HOSTS_DENIED.length) || null
    : null;
}

export function connectionErrorLabel(message: string) {
  if (knownHostsPermissionPath(message)) return "connection.errorKnownHostsDenied";
  // Match the backend's operation-specific messages, not generic auth/key
  // prefixes which also cover cancelled attempts and unsupported formats.
  const technical = message.replace(/^AppError: /, "").replace(/^Authentication failed: Bastion connection failed: /, "");
  const keyError = "Key error: ";
  const detail = technical.startsWith(keyError) ? technical.slice(keyError.length) : "";
  if (/^(Failed to read key file |Key file not found: )/.test(detail)) {
    return "connection.errorUnreadableKey";
  }
  if (/^Failed to decrypt key .+: cryptographic error$/i.test(detail)) {
    return "connection.errorPassphrase";
  }
  if (/^Failed to load key .+: Invalid PuTTY key or passphrase$/.test(detail)) {
    return "connection.errorPuttyKey";
  }
  if (/^(?:Authentication failed: )?Server rejected (?:authentication|public key) for user '[^\r\n]*'$/.test(technical) ||
      /^Authentication failed: Bastion .+:\d+ rejected authentication for user '[^\r\n]*'$/.test(technical)) {
    return "connection.errorLoginRejected";
  }
  return null;
}

function KnownHostsPermissionOffer({ path, onRetry }: { path: string; onRetry?: () => void }) {
  const { t } = useI18n();
  const [pending, setPending] = useState(false);
  const [accepted, setAccepted] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  async function accept() {
    setPending(true);
    setActionError(null);
    try {
      await tauriInvoke<void>("use_nexterm_known_hosts");
      setAccepted(true);
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    } finally {
      setPending(false);
    }
  }

  return accepted ? (
    <div>
      <p>{t("connection.ownKnownHostsEnabled")}</p>
      {onRetry && (
        <Button type="button" size="sm" onClick={onRetry}>{t("connection.retryKnownHosts")}</Button>
      )}
    </div>
  ) : (
    <div>
      <p>{t("connection.errorKnownHostsDenied")} <code>{path}</code></p>
      <p>{t("connection.ownKnownHostsWarning")}</p>
      <Button type="button" size="sm" disabled={pending} onClick={accept}>
        {t("connection.useOwnKnownHosts")}
      </Button>
      {actionError && <p role="alert">{t("connection.ownKnownHostsFailed")} {actionError}</p>}
    </div>
  );
}

export function ConnectionErrorMessage({ message, onRetry }: { message: string; onRetry?: () => void }) {
  const { t } = useI18n();
  const path = knownHostsPermissionPath(message);
  if (path) return <KnownHostsPermissionOffer key={path} path={path} onRetry={onRetry} />;
  const label = connectionErrorLabel(message);
  if (!label) return <>{message}</>;
  return (
    <>
      <span>{t(label)}</span>
      <details>
        <summary>{t("connection.errorDetails")}</summary>
        <span>{message}</span>
      </details>
    </>
  );
}
