// components/ui/Toaster.tsx — Bottom-right toast stack

import { useLayoutEffect, useRef } from "react";
import { ConnectionErrorMessage } from "../../features/connection/ConnectionErrorMessage";
import { useToastStore } from "../../stores/toastStore";
import { useI18n } from "../../lib/i18n";

export function Toaster() {
  const toasts = useToastStore((s) => s.toasts);
  const dismissToast = useToastStore((s) => s.dismissToast);
  const { t } = useI18n();
  const stackRef = useRef<HTMLDivElement>(null);
  const newest = toasts[toasts.length - 1];

  useLayoutEffect(() => {
    const stack = stackRef.current;
    const notice = stack?.lastElementChild;
    if (!newest || !stack || !(notice instanceof HTMLElement)) return;
    // If one notice is tall, keep its summary and dismiss control visible.
    stack.scrollTop = notice.offsetHeight > stack.clientHeight ? notice.offsetTop : stack.scrollHeight;
  }, [newest]);

  return (
    <div ref={stackRef} className="toaster" aria-live="polite" aria-label={t("toast.region")}>
      {toasts.map((toast) => (
        <div
          key={toast.id}
          className={`toast toast-${toast.kind}`}
          role="status"
        >
          <div className="toast-message">
            <span>{toast.message}</span>
            {toast.diagnostic && (toast.retryConnection ? (
              <ConnectionErrorMessage
                message={toast.diagnostic}
                onRetry={() => {
                  dismissToast(toast.id);
                  void toast.retryConnection?.();
                }}
              />
            ) : (
              <details>
                <summary>{t("connection.errorDetails")}</summary>
                <span>{toast.diagnostic}</span>
              </details>
            ))}
          </div>
          <button
            type="button"
            className="toast-dismiss"
            aria-label={t("toast.dismiss")}
            onClick={() => dismissToast(toast.id)}
          >
            ×
          </button>
        </div>
      ))}
    </div>
  );
}
