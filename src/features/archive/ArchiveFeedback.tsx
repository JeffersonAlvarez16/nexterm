import { useId, useState, type ReactNode } from "react";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { copyText } from "../../lib/clipboard";
import { useI18n } from "../../lib/i18n";
import { errorKey, isSaveQuestion, type ArchiveRecord, type MetadataChange } from "./archiveModel";

export function ArchiveConfirm({ title, children, confirmLabel, danger, disabled, onCancel, onConfirm }: {
  title: string;
  children: ReactNode;
  confirmLabel: string;
  danger?: boolean;
  disabled?: boolean;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const { t } = useI18n();
  return <Dialog open onClose={onCancel} title={title} aria-label={title} aria-modal={true} width="510px">
    <div className="cd-stack archive-dialog">
      {children}
      <div className="cd-actions">
        <Button variant="secondary" data-autofocus="true" onClick={onCancel}>{t("general.cancel")}</Button>
        <Button variant={danger ? "danger" : "primary"} disabled={disabled} onClick={onConfirm}>{confirmLabel}</Button>
      </div>
    </div>
  </Dialog>;
}

export function ArchivePaths({ paths, backup, copyable }: { paths: string[]; backup?: boolean; copyable?: boolean }) {
  const { t } = useI18n();
  const [copied, setCopied] = useState("");
  const [error, setError] = useState(false);
  const heading = useId();
  if (!paths.length) return null;
  return <div className="archive-paths" aria-labelledby={heading}>
    <p id={heading}>{t(backup ? "archive.backupPath" : "archive.checkPaths")}</p>
    <ul>{paths.map(path => <li key={path}>
      <code>{path}</code>
      {copyable && <Button variant="secondary" size="sm" onClick={() => {
        setError(false);
        setCopied("");
        void copyText(path).then(() => setCopied(path), () => setError(true));
      }}>{t("archive.copyBackup")}</Button>}
    </li>)}</ul>
    {(copied || error) && <p role="status">{t(error ? "archive.copyFailed" : "archive.copied")}</p>}
  </div>;
}

export function ArchiveRecovery({ paths }: { paths: string[] }) {
  const { t } = useI18n();
  if (!paths.length) return null;
  return <div className="archive-recovery"><p>{t("archive.recoveryBackup")}</p><ArchivePaths paths={paths} backup copyable /></div>;
}

export function ArchiveMetadata({ change }: { change: MetadataChange }) {
  const { t } = useI18n();
  return <ul>{(["file", "backup"] as const).map(key => {
    const { uid, gid, mode } = change[key];
    return <li key={key}>{t(key === "file" ? "archive.metadataFile" : "archive.metadataBackup", {
      uid: uid ?? "—", gid: gid ?? "—", mode: mode.toString(8).padStart(4, "0"),
    })}</li>;
  })}</ul>;
}

export function ArchiveFeedback({ record, ambiguous, onCancel, onDismissUncertain }: {
  record: ArchiveRecord; ambiguous: boolean; onCancel: () => void; onDismissUncertain: () => void;
}) {
  const { t, locale } = useI18n();
  const { activity, error, extract, uncertainSave } = record;
  const result = record.save?.result;
  const conflict = record.save?.review && isSaveQuestion(result);
  const recovering = record.recoveryPaths.length > 0 && !conflict;
  if (!activity && !error && !extract && !result && !recovering && !uncertainSave && !ambiguous) return null;
  const errorText = error ? t(errorKey(error.code), { code: error.code }) : ambiguous ? t(errorKey("ambiguous")) : null;
  return <div className="archive-feedback">
    {activity && <div className="archive-progress">
      <div>
        <p role="status">{t(activity.cancelRequested ? "archive.cancelWaiting" : activity.kind === "open" ? "archive.opening" : activity.kind === "save" ? "archive.saving" : "archive.working")}</p>
        {activity.kind !== "entry" && <progress aria-label={t(activity.kind === "open" ? "archive.opening" : "archive.saving")}
          max={activity.progress?.total || undefined} value={activity.progress?.total ? activity.progress.bytes : undefined} />}
      </div>
      {activity.kind !== "entry" && <Button size="sm" variant="secondary" disabled={activity.cancelRequested} onClick={onCancel}>{t("archive.cancelTransfer")}</Button>}
    </div>}
    {errorText && <div role="alert" className="archive-notice archive-notice-error">
      <p>{errorText}</p>{error?.detail && <p>{error.detail}</p>}
    </div>}
    {extract && <div role="status" className="archive-notice">
      <p>{t(extract.written === 1 ? "archive.extracted.one" : "archive.extracted", { count: extract.written.toLocaleString(locale) })}</p>
      {!!extract.skipped.length && <ul>{extract.skipped.map(({ name, code }, i) => <li key={`${i}-${name}`}>{t("archive.skipped", { name, reason: t(errorKey(code), { code }) })}</li>)}</ul>}
    </div>}
    {result?.outcome === "saved" && <div className="archive-notice archive-notice-saved">
      <div role="status"><strong>{t("archive.saved")}</strong><p>{t("archive.restart")}</p>{result.warning === "signature_invalidated" && <p>{t("archive.signatureInvalidated")}</p>}</div>
      <ArchivePaths paths={[result.backupPath]} backup copyable />
    </div>}
    {result?.outcome === "cancelled" && <p className="archive-notice" role="status">{t("archive.saveCancelled")}</p>}
    {result?.outcome === "remoteChanged" && !conflict && <div className="archive-notice" role="alert"><strong>{t("archive.remoteTitle")}</strong><p>{t(result.linkMoved ? "archive.linkMoved" : result.canConfirm ? "archive.remoteBody" : "archive.remoteUnstable")}</p></div>}
    {result?.outcome === "metadataChange" && !conflict && <div className="archive-notice" role="alert"><strong>{t("archive.metadataTitle")}</strong><p>{t("archive.metadataBody")}</p><p>{result.detail}</p><ArchiveMetadata change={result.change} /></div>}
    {result?.outcome === "failed" && <div className="archive-notice archive-notice-error" role="alert">
      <strong>{t(result.reason === "permission" ? "archive.savePermission" : result.reason === "space" ? "archive.saveSpace" : "archive.saveIo")}</strong>
      {result.detail && <p>{result.detail}</p>}<ArchivePaths paths={result.paths} />
    </div>}
    {uncertainSave && <div className="archive-notice archive-notice-error" role="alert">
      <strong>{t("archive.uncertain")}</strong>
      {uncertainSave.detail && <p>{uncertainSave.detail}</p>}
      <ArchivePaths paths={uncertainSave.paths} />
      <Button size="sm" variant="ghost" onClick={onDismissUncertain}>{t("archive.dismissUncertain")}</Button>
    </div>}
    {recovering && <ArchiveRecovery paths={record.recoveryPaths} />}
  </div>;
}
