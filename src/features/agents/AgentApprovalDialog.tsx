import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { Button } from "../../components/ui/Button";
import { useI18n } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import type { AgentApprovalRequest } from "../../lib/types";
import { useToastStore } from "../../stores/toastStore";
import { operationLabel, visibleText } from "./agentDisplay";

type Pending = AgentApprovalRequest & { deadline: number };
// Native double-click counting may reset when React replaces the button.
const REPLACEMENT_CLICK_GUARD_MS = 500;

export function AgentApprovalDialog({ onPendingChange }: { onPendingChange?: (pending: boolean) => void } = {}) {
  const [queue, setQueue] = useState<Pending[]>([]);
  const [now, setNow] = useState(Date.now);
  const waiting = queue.length > 0;

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    void listen<AgentApprovalRequest>("agent-approval-request", ({ payload }) => {
      if (!active) return;
      const deadline = Date.parse(payload.expires_at);
      const time = Date.now();
      if (!Number.isFinite(deadline) || deadline <= time) return;
      setNow(time);
      setQueue((previous) => {
        const live = previous.filter((request) => request.deadline > time);
        return live.some((request) => request.request_id === payload.request_id)
          ? live : [...live, { ...payload, deadline }];
      });
    }, { target: { kind: "WebviewWindow", label: "main" } }).then((stop) => {
      if (active) unlisten = stop;
      else stop();
    }, () => { /* Without a live listener the backend expires requests. */ });
    return () => { active = false; unlisten?.(); };
  }, []);

  useEffect(() => {
    onPendingChange?.(waiting);
  }, [waiting, onPendingChange]);

  useEffect(() => {
    if (!waiting) return;
    const tick = () => {
      const time = Date.now();
      setNow(time);
      setQueue((previous) => previous.some((request) => request.deadline <= time)
        ? previous.filter((request) => request.deadline > time) : previous);
    };
    const timer = window.setInterval(tick, 250);
    window.addEventListener("focus", tick);
    return () => { window.clearInterval(timer); window.removeEventListener("focus", tick); };
  }, [waiting]);

  const request = queue[0];
  const requestId = request?.request_id;
  const previousRequestId = useRef<string | undefined>(undefined);
  const replacing = previousRequestId.current !== undefined && previousRequestId.current !== requestId;
  useLayoutEffect(() => { previousRequestId.current = requestId; }, [requestId]);
  const consume = useCallback(() => setQueue((previous) => {
    const time = Date.now();
    return previous.filter((item) => item.request_id !== requestId && item.deadline > time);
  }), [requestId]);
  return request ? (
    <ApprovalPrompt key={request.request_id} request={request} now={now} count={queue.length} consume={consume} replacing={replacing} />
  ) : null;
}

function ApprovalPrompt({ request, now, count, consume, replacing }: {
  request: Pending; now: number; count: number; consume: () => void; replacing: boolean;
}) {
  const { t } = useI18n();
  const title = useId();
  const hint = useId();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const responding = useRef(false);
  const approvePointer = useRef(false);
  const [guardReplacement] = useState(replacing);
  const acceptClicksAfter = useRef(guardReplacement ? Number.POSITIVE_INFINITY : 0);
  const [busy, setBusy] = useState(false);
  const operation = operationLabel(request.operation);

  useLayoutEffect(() => {
    const dialog = dialogRef.current!;
    dialog.showModal();
    if (guardReplacement) acceptClicksAfter.current = Date.now() + REPLACEMENT_CLICK_GUARD_MS;
    const deny = dialog.querySelector<HTMLButtonElement>("[data-agent-deny]");
    deny?.focus();

    // Native modals are ordered by when they enter the top layer, not z-index.
    // If another in-app modal opens asynchronously, put this prompt back on top.
    const observer = new MutationObserver((entries) => {
      const openedAnother = entries.some(({ target, oldValue }) =>
        oldValue === null && target instanceof HTMLDialogElement && target !== dialog && target.open);
      if (!openedAnother || !dialog.open) return;
      dialog.close();
      dialog.showModal();
      (responding.current ? dialog.querySelector("pre") : deny)?.focus();
    });
    observer.observe(document.body, { subtree: true, attributes: true, attributeFilter: ["open"], attributeOldValue: true });
    return () => { observer.disconnect(); if (dialog.open) dialog.close(); };
  }, [guardReplacement]);

  const decide = useCallback(async (approve: boolean) => {
    if (responding.current) return;
    if (Date.now() >= request.deadline) {
      consume();
      return;
    }
    responding.current = true;
    setBusy(true);
    dialogRef.current?.querySelector("pre")?.focus();
    try {
      await tauriInvoke("agent_approval_respond", { requestId: request.request_id, approve });
    } catch {
      if (Date.now() < request.deadline) {
        useToastStore.getState().showToast("error", t("agents.responseError"));
      }
    } finally {
      consume();
    }
  }, [consume, request.deadline, request.request_id, t]);

  useLayoutEffect(() => {
    const onEscape = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !dialogRef.current?.open) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!event.repeat) void decide(false);
    };
    // WKWebView can deliver Escape outside the dialog. Deny before the event
    // reaches a background control, while keeping native cancel as a fallback.
    window.addEventListener("keydown", onEscape, true);
    return () => window.removeEventListener("keydown", onEscape, true);
  }, [decide]);

  return (
    <dialog ref={dialogRef} className="dialog agent-approval" aria-labelledby={title} aria-describedby={hint}
      onCancel={(event) => { event.preventDefault(); void decide(false); }}
      onKeyDownCapture={(event) => {
        if (event.repeat && (event.key === "Enter" || event.key === " ")) {
          event.preventDefault();
          event.stopPropagation();
        }
      }}
      onKeyUpCapture={(event) => {
        // Space normally activates on keyup; never let a release begun on an
        // earlier request synthesize a click on the currently focused button.
        if (event.key === " ") event.preventDefault();
      }}
      onKeyDown={(event) => {
        if (event.key === "Tab") {
          const focusable = event.currentTarget.querySelectorAll<HTMLElement>("pre, button:not(:disabled)");
          const elements = [...focusable];
          const current = elements.indexOf(document.activeElement as HTMLElement);
          const next = current < 0 ? (event.shiftKey ? elements.length - 1 : 0)
            : (current + (event.shiftKey ? -1 : 1) + elements.length) % elements.length;
          event.preventDefault();
          elements[next]?.focus();
        }
      }}>
      <div className="dialog-content">
        <div className="dialog-header">
          <h3 id={title} className="dialog-title">{t("agents.approval")}</h3>
          {count > 1 && <span className="agent-badge">{t("agents.queue", { count })}</span>}
        </div>
        <div className="dialog-body">
          <dl className="agent-approval-meta">
            <dt>{t("agents.agent")}</dt><dd><bdi>{visibleText(request.agent_name)}</bdi></dd>
            <dt>{t("agents.host")}</dt><dd><bdi>{visibleText(request.host)}</bdi>{" "}
              {request.protected && <span className="agent-badge agent-badge-protected">{t("agents.protected")}</span>}</dd>
            <dt>{t("agents.operation")}</dt><dd>{operation ? t(operation) : <bdi>{visibleText(request.operation)}</bdi>}</dd>
          </dl>
          <p id={hint} className="settings-hint">{t("agents.targetHint")}</p>
          <pre className="agent-code agent-target" tabIndex={0}>{visibleText(request.target)}</pre>
          <span role="timer" className="agent-timer">{t("agents.expiry", {
            seconds: Math.max(0, Math.ceil((request.deadline - now) / 1000)),
          })}</span>
        </div>
        <div className="dialog-actions">
          <Button data-agent-deny type="button" variant="secondary" disabled={busy}
            onKeyDown={(event) => {
              if ((event.key !== "Enter" && event.key !== " ") || event.nativeEvent.isComposing) return;
              event.preventDefault();
              event.stopPropagation();
              if (!event.repeat) void decide(false);
            }}
            onClick={() => void decide(false)}>{t("agents.deny")}</Button>
          <Button type="button" disabled={busy}
            onKeyDown={(event) => {
              if ((event.key !== "Enter" && event.key !== " ") || event.nativeEvent.isComposing) return;
              event.preventDefault();
              event.stopPropagation();
              if (!event.repeat) void decide(true);
            }}
            onPointerDown={(event) => { approvePointer.current = event.button === 0 && Date.now() >= acceptClicksAfter.current; }}
            onPointerCancel={() => { approvePointer.current = false; }}
            onClick={(event) => {
              const startedHere = approvePointer.current;
              approvePointer.current = false;
              // A detail-zero accessibility activation has no pointerdown.
              // Physical clicks require a fresh pointer press on this request.
              if (Date.now() < acceptClicksAfter.current || event.detail > 1) return;
              if (event.detail === 0 || startedHere) void decide(true);
            }}>{t("agents.approve")}</Button>
        </div>
      </div>
    </dialog>
  );
}
