import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Button } from "../../components/ui/Button";
import { Dialog } from "../../components/ui/Dialog";
import { useI18n } from "../../lib/i18n";

interface Pending { id: string; name: string; code: string }

export function PairingApprovalDialog() {
  const [pending, setPending] = useState<Pending | null>();
  const revision = useRef(0);
  const mounted = useRef(false);

  const refresh = useCallback(async () => {
    if (!mounted.current) return;
    const request = ++revision.current;
    const status = await invoke<{ pending: Pending | null }>("remote_status").catch(() => undefined);
    if (request === revision.current) setPending(status?.pending);
  }, []);

  useEffect(() => {
    mounted.current = true;
    // Subscribe first so a redemption during the initial snapshot is not lost.
    let active = true;
    let unlisten: (() => void) | undefined;
    void listen("remote-pairing-changed", () => {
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

  return pending ? <PairingPrompt key={pending.id} pending={pending} refresh={refresh} /> : null;
}

function PairingPrompt({ pending, refresh }: { pending: Pending; refresh: () => Promise<void> }) {
  const { t } = useI18n();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);

  async function decide(approve: boolean) {
    if (busy) return;
    setBusy(true);
    setError(false);
    try {
      await invoke("remote_pair_decide", { id: pending.id, approve });
    } catch {
      setError(true);
    } finally {
      await refresh();
      setBusy(false);
    }
  }

  // Keep a phone-supplied RTL name from reordering the surrounding prompt.
  const title = t("remote.approvalTitle").replace("{name}", () => `\u2068${pending.name}\u2069`);
  return (
    <Dialog open dismissable={false} title={title} aria-label={title} onClose={() => { void decide(false); }}>
      <p>{t("remote.pairAccessHint")}</p>
      <p>{t("remote.compareHint")} <strong>{pending.code}</strong></p>
      {error && <p role="alert">{t("remote.approvalError")}</p>}
      <div className="dialog-actions">
        <Button variant="secondary" data-autofocus="true" disabled={busy}
          onClick={() => void decide(false)}>{t("remote.deny")}</Button>
        <Button disabled={busy} onClick={() => void decide(true)}>{t("remote.pairAllow")}</Button>
      </div>
    </Dialog>
  );
}
