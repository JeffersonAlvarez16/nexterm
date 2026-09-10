// components/ui/Toaster.tsx — Bottom-right toast stack

import { useToastStore } from "../../stores/toastStore";
import { useI18n } from "../../lib/i18n";

export function Toaster() {
  const toasts = useToastStore((s) => s.toasts);
  const dismissToast = useToastStore((s) => s.dismissToast);
  const { t } = useI18n();

  return (
    <div className="toaster" aria-live="polite" aria-label={t("toast.region")}>
      {toasts.map((toast) => (
        <div
          key={toast.id}
          className={`toast toast-${toast.kind}`}
          role="status"
        >
          <span className="toast-message">{toast.message}</span>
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
