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
const POINTER_APPROVAL_GUARD_MS = 500;
type PointerApproval = { requestId: string; at: number };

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
  // Keep the gesture history even when there is no prompt mounted.
  const lastPointerApproval = useRef<PointerApproval | null>(null);
  const consume = useCallback(() => setQueue((previous) => {
    const time = Date.now();
    return previous.filter((item) => item.request_id !== requestId && item.deadline > time);
  }), [requestId]);
  return request ? (
    <ApprovalPrompt key={request.request_id} request={request} now={now} count={queue.length} consume={consume} lastPointerApproval={lastPointerApproval} />
  ) : null;
}

function ApprovalPrompt({ request, now, count, consume, lastPointerApproval }: {
  request: Pending; now: number; count: number; consume: () => void;
  lastPointerApproval: { current: PointerApproval | null };
}) {
  const { t } = useI18n();
  const title = useId();
  const hint = useId();
  const dialogRef = useRef<HTMLDialogElement>(null);
  const responding = useRef(false);
  const approvePointer = useRef<{ id: number; eligible: boolean; released: boolean } | null>(null);
  const previous = lastPointerApproval.current;
  const acceptsPointerAfter = previous && previous.requestId !== request.request_id
    ? previous.at + POINTER_APPROVAL_GUARD_MS : 0;
  const [pointerBlocked, setPointerBlocked] = useState(() => acceptsPointerAfter > performance.now());
  const [busy, setBusy] = useState(false);
  const operation = operationLabel(request.operation);

  useLayoutEffect(() => {
    const remaining = acceptsPointerAfter - performance.now();
    if (remaining <= 0) {
      setPointerBlocked(false);
      return;
    }
    setPointerBlocked(true);
    const timer = window.setTimeout(() => setPointerBlocked(false), Math.ceil(remaining));
    return () => window.clearTimeout(timer);
  }, [acceptsPointerAfter]);

  useLayoutEffect(() => {
    const dialog = dialogRef.current!;
    dialog.showModal();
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
  }, []);

  const decide = useCallback(async (approve: boolean, withPointer = false) => {
    if (responding.current) return;
    if (Date.now() >= request.deadline) {
      consume();
      return;
    }
    responding.current = true;
    if (approve && withPointer) {
      lastPointerApproval.current = { requestId: request.request_id, at: performance.now() };
    }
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
  }, [consume, lastPointerApproval, request.deadline, request.request_id, t]);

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
        if (event.key === " " || event.key === "Enter") event.preventDefault();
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
          <Button data-agent-approve type="button" disabled={busy} aria-disabled={pointerBlocked || undefined}
            onKeyDown={(event) => {
              if ((event.key !== "Enter" && event.key !== " ") || event.nativeEvent.isComposing) return;
              event.preventDefault();
              event.stopPropagation();
              if (!event.repeat) void decide(true);
            }}
            onPointerDown={(event) => {
              approvePointer.current = {
                id: event.pointerId,
                eligible: event.button === 0 && performance.now() >= acceptsPointerAfter,
                released: false,
              };
            }}
            onPointerUp={(event) => {
              const press = approvePointer.current;
              if (press && press.id === event.pointerId && event.button === 0) press.released = true;
            }}
            onPointerCancel={() => { approvePointer.current = null; }}
            onPointerLeave={() => {
              if (!approvePointer.current?.released) approvePointer.current = null;
            }}
            onClick={(event) => {
              const press = approvePointer.current;
              approvePointer.current = null;
              // Keyboard activation is handled on a fresh keydown. An
              // accessibility click has neither a pointer press nor a pointer type.
              const native = event.nativeEvent;
              const pointer = press || event.detail !== 0 || ("pointerType" in native && native.pointerType);
              if (!pointer) {
                void decide(true);
              } else if (press?.eligible && press.released && performance.now() >= acceptsPointerAfter) {
                void decide(true, true);
              }
            }}>{t("agents.approve")}</Button>
        </div>
      </div>
    </dialog>
  );
}
