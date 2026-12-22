import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Dialog } from "../../components/ui/Dialog";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import { useRemoteEditStore } from "../../stores/remoteEditStore";
import { useUpdateStore } from "../../stores/updateStore";
import { archiveCloseResult, CloseSaveResults } from "../archive/ArchiveCloseCoordinator";
import { hasPendingArchiveWork, loseArchive, useArchiveState } from "../archive/archiveModel";
import { useAppExit, type ExitSnapshot } from "./exitModel";

/** The backend owns the request ID and waits for all teardown. The webview
 * decides only whether that current request can discard frontend work. */
export function AppExitCoordinator() {
  const { t } = useI18n();
  const snapshot = useAppExit(state => state.snapshot);
  const archives = useArchiveState(state => state.archives);
  const remote = useRemoteEditStore(state => state.sessions);
  const externalEditor = Object.keys(remote).length > 0;
  const syncing = Object.values(remote).some(session => session.syncing);
  const externalPending = syncing || Object.values(remote).some(session => session.dirty);
  const targets = Object.values(archives);
  const recovery = targets.flatMap(record => record.recoveryPaths);
  const archiveWork = targets.some(record => hasPendingArchiveWork(record) || record.activity);
  const existingOutcomes = targets.flatMap(record => {
    const result = archiveCloseResult(record);
    return result?.outcome === "uncertain" ? [result] : [];
  });
  const needsReview = externalPending || archiveWork || recovery.length > 0 || existingOutcomes.length > 0;
  const reviewId = useRef<string | undefined>(undefined);
  const sent = useRef<string | undefined>(undefined);
  const [error, setError] = useState<string>();

  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;
    let eventCount = 0;
    const receive = (next: ExitSnapshot | null) => { if (live) useAppExit.setState({ snapshot: next }); };
    void listen<ExitSnapshot | null>("app-exit-state", event => {
      eventCount++;
      receive(event.payload);
    }).then(async (stop) => {
      if (!live) { stop(); return; }
      unlisten = stop;
      const observed = eventCount;
      const latest = await tauriInvoke<ExitSnapshot | null>("app_exit_state");
      if (eventCount === observed) receive(latest ?? null);
    }).catch(() => {}); // The backend owns the bounded fallback for a failed webview.
    return () => { live = false; unlisten?.(); };
  }, []);

  useEffect(() => {
    void tauriInvoke("app_external_editor", { present: externalEditor }).catch(() => {});
  }, [externalEditor]);

  const id = snapshot?.request.id;
  const phase = snapshot?.phase;
  const restart = snapshot?.request.kind === "restart";
  if (id && phase === "review" && needsReview) reviewId.current = id;
  const review = !!id && reviewId.current === id;

  // Events can be replayed when the window is focused or reloaded. Only act
  // on the currently displayed ID, and never submit the same phase twice.
  function submit(active: ExitSnapshot, action: "approve" | "cancel" | "finish") {
    const requestId = active.request.id;
    const current = useAppExit.getState().snapshot;
    const key = `${requestId}:${active.phase}`;
    if (current?.request.id !== requestId || current.phase !== active.phase || sent.current === key) return;
    if (action === "approve" && Object.values(useRemoteEditStore.getState().sessions).some(session => session.syncing)) return;
    sent.current = key;
    setError(undefined);
    const invocation = action === "finish" ? tauriInvoke("app_finish_exit", { requestId })
      : tauriInvoke("app_answer_exit", { requestId, allow: action === "approve" });
    void invocation.then(() => {
      if (action === "cancel" && active.request.kind === "restart") useUpdateStore.getState().setStatus("available");
    }, cause => {
      sent.current = undefined;
      const message = cause instanceof Error ? cause.message : String(cause);
      if (action === "finish" && active.request.kind === "restart") {
        for (const sessionId of Object.keys(useArchiveState.getState().archives)) loseArchive(sessionId);
        useUpdateStore.getState().setError(message);
      } else {
        setError(message);
      }
    });
  }

  useEffect(() => {
    if (!snapshot) { sent.current = undefined; setError(undefined); return; }
    if (snapshot.phase === "review" || snapshot.phase === "ready") {
      void tauriInvoke("app_exit_seen", { requestId: snapshot.request.id }).catch(() => {});
    }
  }, [id, phase]); // Acknowledging a snapshot is separate from consenting to exit.

  useEffect(() => {
    if (!snapshot || error) return;
    if (snapshot.phase === "review" && !review) submit(snapshot, "approve");
    if (snapshot.phase === "ready" && !snapshot.reports.length) submit(snapshot, "finish");
  }, [snapshot, review, error]);

  if (!snapshot) return null;
  const reviewing = phase === "review" && (review || !!error);
  const ready = phase === "ready" && (snapshot.reports.length > 0 || !!error);
  const title = t(restart ? "appExit.restartTitle" : "archive.closeWindowTitle");
  return <Dialog key={id} open title={title} aria-label={title} aria-modal={true} width="520px"
    dismissable={reviewing} onClose={() => { if (reviewing) submit(snapshot, "cancel"); }}>
    <div className="cd-stack archive-dialog">
      {reviewing ? <>
        {archiveWork && <p>{t("appExit.archiveWork")}</p>}
        {externalPending && <p>{t("appExit.externalWork")}</p>}
        {syncing && <p role="status">{t("appExit.waitExternal")}</p>}
        <CloseSaveResults results={existingOutcomes} recovery={recovery} />
      </> : ready ? <CloseSaveResults results={snapshot.reports} recovery={recovery} />
        : <p role="status">{t(phase === "leaving" && restart ? "update.installing" : "appExit.draining")}</p>}
      {error && <p role="alert">{error}</p>}
      {(reviewing || ready) && <div className="cd-actions">
        {reviewing && <Button data-autofocus="true" variant="secondary" onClick={() => submit(snapshot, "cancel")}>{t("general.cancel")}</Button>}
        <Button variant={reviewing ? "danger" : "primary"} disabled={reviewing && syncing}
          onClick={() => submit(snapshot, reviewing ? "approve" : "finish")}>
          {t(restart ? "appExit.continueRestart" : "appExit.continueQuit")}
        </Button>
      </div>}
    </div>
  </Dialog>;
}