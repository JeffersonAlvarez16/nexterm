import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { Dialog } from "../../components/ui/Dialog";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import { useRemoteEditStore } from "../../stores/remoteEditStore";
import { isDocDirty, useEditorStore } from "../../stores/editorStore";
import { useUpdateStore } from "../../stores/updateStore";
import { archiveCloseResults, CloseSaveResults } from "../archive/ArchiveCloseCoordinator";
import { hasPendingArchiveWork, loseArchive, useArchiveState } from "../archive/archiveModel";
import { useAppExit, type ExitSnapshot, type ExitState } from "./exitModel";
import { exitWork, reportExitWork } from "./exitWork";
import { externalEditsUnchanged } from "../sftp/externalVersion";

/** The backend owns the request ID and waits for all teardown. The webview
 * decides only whether that current request can discard frontend work. */
export function AppExitCoordinator() {
  const { t } = useI18n();
  const { snapshot, unknownWork, writing } = useAppExit();
  const archives = useArchiveState(state => state.archives);
  const remote = useRemoteEditStore(state => state.sessions);
  const syncing = Object.values(remote).some(session => session.syncing);
  const externalPending = syncing || Object.values(remote).some(session => session.dirty);
  const documents = useEditorStore(state => state.docs);
  const editorDirty = [...documents.values()].some(isDocDirty);
  const editorSaving = [...documents.values()].some(doc => doc.saving);
  const targets = Object.values(archives);
  const recovery = targets.flatMap(record => record.recoveryPaths);
  const archiveWork = targets.some(record => hasPendingArchiveWork(record) || record.activity);
  const reviewSaves = useRef<{ id?: string; ids: Set<string> }>({ ids: new Set() });
  const id = snapshot?.request.id;
  const phase = snapshot?.phase;
  const restart = snapshot?.request.kind === "restart";
  if (id !== reviewSaves.current.id) {
    reviewSaves.current = { id, ids: new Set(targets.flatMap(record => record.activity?.kind === "save" ? [record.activity.id] : [])) };
  }
  const localOutcomes = targets.flatMap(archiveCloseResults).filter(result => result.outcome === "uncertain" || reviewSaves.current.ids.has(result.transferId));
  const existingOutcomes = [...new Map([...localOutcomes, ...(snapshot?.phase === "review" ? snapshot.reports : [])]
    .map(result => [result.transferId, result])).values()];
  const needsReview = externalPending || archiveWork || editorDirty || editorSaving || unknownWork || writing || recovery.length > 0 || existingOutcomes.length > 0;
  const reviewId = useRef<string | undefined>(undefined);
  const sent = useRef<string | undefined>(undefined);
  const [error, setError] = useState<string>();
  const [externalChanged, setExternalChanged] = useState<string>();

  useEffect(() => {
    let live = true;
    let unlisten: (() => void) | undefined;
    let sequence = 0;
    let restartInProgress = false;
    let handledFailure: string | undefined;
    const receive = (state: ExitState | null) => {
      if (!live || !state || state.sequence <= sequence) return;
      sequence = state.sequence;
      const { snapshot: next, restartFailure: failure } = state;
      const updater = useUpdateStore.getState();
      if (next?.request.kind === "restart") {
        restartInProgress = true;
        if (updater.status !== "installing") updater.setStatus("installing");
      } else if (restartInProgress) {
        restartInProgress = false;
        if (!failure && updater.status === "installing") updater.setStatus(updater.updateInfo ? "available" : "idle");
      }
      if (failure && failure.id !== handledFailure) {
        handledFailure = failure.id;
        const invalidated = new Set(failure.archiveIds);
        for (const [sessionId, record] of Object.entries(useArchiveState.getState().archives)) {
          if (record.view && invalidated.has(record.view.archiveId)) loseArchive(sessionId);
        }
        updater.setError(failure.message);
        void tauriInvoke("app_exit_failure_seen", { requestId: failure.id }).catch(() => {});
      }
      useAppExit.setState({ snapshot: next, unknownWork: state.unknownWork !== false, writing: !!state.writing });
    };
    void listen<ExitState>("app-exit-state", event => receive(event.payload)).then(async (stop) => {
      if (!live) { stop(); return; }
      unlisten = stop;
      receive(await tauriInvoke<ExitState>("app_exit_state"));
    }).catch(() => {}); // The backend owns the bounded fallback for a failed webview.
    return () => { live = false; unlisten?.(); };
  }, []);

  useEffect(reportExitWork, []);

  if (id && phase === "review" && needsReview) reviewId.current = id;
  if (id && externalChanged === id) reviewId.current = id;
  const review = !!id && reviewId.current === id;

  // Events can be replayed when the window is focused or reloaded. Only act
  // on the currently displayed ID, and never submit the same phase twice.
  function submit(active: ExitSnapshot, action: "approve" | "auto" | "cancel" | "finish") {
    const requestId = active.request.id;
    const current = useAppExit.getState().snapshot;
    const key = `${requestId}:${active.phase}`;
    if (current?.request.id !== requestId || current.phase !== active.phase || current.native || sent.current === key) return;
    if ((action === "approve" || action === "auto") && Object.values(useRemoteEditStore.getState().sessions).some(session => session.syncing)) return;
    sent.current = key;
    setError(undefined);
    const invocation = action === "finish" ? tauriInvoke("app_finish_exit", { requestId })
      : tauriInvoke("app_answer_exit", action === "cancel" ? { requestId, allow: false }
        : action === "approve" ? { requestId, allow: true, confirmed: true }
        : { requestId, allow: true, proof: exitWork() });
    void invocation.catch(cause => {
      const latest = useAppExit.getState().snapshot;
      if (latest?.request.id !== requestId || latest.phase !== active.phase) return;
      sent.current = undefined;
      const message = cause instanceof Error ? cause.message : String(cause);
      if (message === "unverified_exit_work") {
        reviewId.current = requestId;
        useAppExit.setState({ unknownWork: true });
      } else {
        setError(message);
      }
    });
  }

  useEffect(() => {
    setError(undefined);
    if (!id) { sent.current = undefined; return; }
    if (snapshot?.native || (phase !== "review" && phase !== "ready")) return;
    const heartbeat = () => { void tauriInvoke("app_exit_seen", { requestId: id, phase }).catch(() => {}); };
    heartbeat();
    const timer = setInterval(heartbeat, 500);
    return () => clearInterval(timer);
  }, [id, phase, snapshot?.native]); // Acknowledging liveness is separate from consent.

  useEffect(() => {
    if (!snapshot || snapshot.native || error) return;
    let live = true;
    if (snapshot.phase === "review" && !review) {
      if (!Object.keys(useRemoteEditStore.getState().sessions).length) submit(snapshot, "auto");
      else void externalEditsUnchanged().then(unchanged => {
        if (!live) return;
        if (unchanged) submit(snapshot, "auto");
        else setExternalChanged(snapshot.request.id);
      });
    }
    if (snapshot.phase === "ready" && !snapshot.reports.length) submit(snapshot, "finish");
    return () => { live = false; };
  }, [snapshot, review, error]);

  if (!snapshot || (snapshot.native && (phase === "review" || phase === "ready"))) return null;
  const reviewing = phase === "review" && (review || !!error);
  const ready = phase === "ready" && (snapshot.reports.length > 0 || !!error);
  const title = t(restart ? "appExit.restartTitle" : "archive.closeWindowTitle");
  return <Dialog key={id} open title={title} aria-label={title} aria-modal={true} width="520px"
    dismissable={reviewing} onClose={() => { if (reviewing) submit(snapshot, "cancel"); }}>
    <div className="cd-stack archive-dialog">
      {reviewing ? <>
        {archiveWork && <p>{t("appExit.archiveWork")}</p>}
        {editorDirty && <p>{t("appExit.editorWork")}</p>}
        {(editorSaving || writing) && <p>{t("appExit.remoteWrites")}</p>}
        {unknownWork && <p>{t("appExit.unknownWork")}</p>}
        {(externalPending || externalChanged === id) && <p>{t("appExit.externalWork")}</p>}
        {syncing && <p role="status">{t("appExit.waitExternal")}</p>}
        <CloseSaveResults results={existingOutcomes} recovery={recovery} />
      </> : ready ? <CloseSaveResults results={snapshot.reports} recovery={recovery} />
        : <p role="status">{t(phase === "installing" || (phase === "leaving" && restart) ? "update.installing" : "appExit.draining")}</p>}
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