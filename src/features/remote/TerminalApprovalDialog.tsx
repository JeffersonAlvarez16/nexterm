import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { useI18n } from "../../lib/i18n";

interface Approval {
  id: string;
  device: string;
  sessionLabel: string;
  downloadPath?: string;
  upload?: { path: string; size: string; overwrite: boolean };
}

interface ApprovalStatus {
  devices: { id: string; name: string }[];
  terminalApprovals: Approval[];
}

export function TerminalApprovalDialog() {
  const [status, setStatus] = useState<ApprovalStatus>();
  const revision = useRef(0);
  const mounted = useRef(false);

  const refresh = useCallback(async () => {
    if (!mounted.current) return;
    const request = ++revision.current;
    const result = await invoke<ApprovalStatus>("remote_status").catch(() => undefined);
    if (request === revision.current) setStatus(result);
  }, []);

  useEffect(() => {
    mounted.current = true;
    // Subscribe before the first snapshot to cover both already-pending requests
    // and new requests/cancellations during the snapshot.
    let active = true;
    let unlisten: (() => void) | undefined;
    void listen("remote-terminal-approvals-changed", () => {
      if (active) void refresh();
    }, { target: { kind: "WebviewWindow", label: "main" } }).then(stop => {
      if (!active) {
        stop();
        return;
      }
      unlisten = stop;
      void refresh();
    }, () => {});
    return () => {
      active = false;
      mounted.current = false;
      revision.current++;
      unlisten?.();
    };
  }, [refresh]);

  const pending = status?.terminalApprovals?.[0];
  if (!pending) return null;
  const deviceName = status?.devices.find(device => device.id === pending.device)?.name ?? pending.device;
  return <ApprovalPrompt key={pending.id} pending={pending} deviceName={deviceName} refresh={refresh} />;
}

function ApprovalPrompt({ pending, deviceName, refresh }: {
  pending: Approval;
  deviceName: string;
  refresh: () => Promise<void>;
}) {
  const { t } = useI18n();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);

  async function decide(approve: boolean) {
    if (busy) return;
    setBusy(true);
    setError(false);
    try {
      await invoke("remote_terminal_decide", { id: pending.id, approve });
    } catch {
      setError(true);
    } finally {
      await refresh();
      setBusy(false);
    }
  }

  const upload = pending.upload;
  const title = t(upload ? "remote.uploadApprovalTitle" : pending.downloadPath ? "remote.downloadApprovalTitle" : "remote.terminalApprovalTitle");
  return (
    <Dialog open dismissable={false} title={title}
      aria-label={title} onClose={() => { void decide(false); }}>
      <p>{t(upload ? "remote.uploadApprovalHint" : pending.downloadPath ? "remote.downloadApprovalHint" : "remote.terminalApprovalHint")}</p>
      <p><bdi>{deviceName}</bdi>{" — "}<bdi>{pending.sessionLabel}</bdi></p>
      {pending.downloadPath && <p style={{ overflowWrap: "anywhere" }}><bdi>{pending.downloadPath}</bdi></p>}
      {upload && <>
        <p style={{ overflowWrap: "anywhere" }}><bdi>{upload.path}</bdi></p>
        <p><bdi>{upload.size}</bdi>{" "}{t("remote.uploadBytes")}</p>
        <p>{t(upload.overwrite ? "remote.uploadOverwriteYes" : "remote.uploadOverwriteNo")}</p>
      </>}
      {error && <p role="alert">{t(upload ? "remote.uploadApprovalError" : "remote.terminalApprovalError")}</p>}
      <div className="dialog-actions">
        <Button variant="secondary" data-autofocus="true" disabled={busy}
          onClick={() => void decide(false)}>{t("remote.deny")}</Button>
        <Button disabled={busy} onClick={() => void decide(true)}>{t("remote.approve")}</Button>
      </div>
    </Dialog>
  );
}
