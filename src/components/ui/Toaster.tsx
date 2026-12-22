// components/ui/Toaster.tsx — Bottom-right toast stack

import { useToastStore } from "../../stores/toastStore";
import { useI18n } from "../../lib/i18n";

export function Toaster() {
  const toasts = useToastStore((s) => s.toasts);
  const dismissToast = useToastStore((s) => s.dismissToast);
  const { t } = useI18n();

  return (
    <div className={toasts.some((toast) => toast.persistent) ? "toaster toaster-with-persistent" : "toaster"} aria-live="polite" aria-label={t("toast.region")}>
      {toasts.map((toast) => (
        <div
          key={toast.id}
          className={`toast toast-${toast.kind}`}
          role="status"
        >
          <div className="toast-message">
            <span>{toast.message}</span>
            {toast.diagnostic && (
              <details>
                <summary>{t("connection.errorDetails")}</summary>
                <span>{toast.diagnostic}</span>
              </details>
            )}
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
