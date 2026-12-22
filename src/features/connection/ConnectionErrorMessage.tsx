import { useI18n } from "../../lib/i18n";

export function connectionErrorLabel(message: string) {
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

export function ConnectionErrorMessage({ message }: { message: string }) {
  const { t } = useI18n();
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
