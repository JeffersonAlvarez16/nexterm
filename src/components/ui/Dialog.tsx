// components/ui/Dialog.tsx — Modal dialog component
//
// Premium pattern: backdrop blur, slide-up animation, optional title.
// When title is empty string, header is hidden (for custom headers).
// `className` prop merges onto `.dialog-content` for per-dialog tweaks.

import { useLayoutEffect, useRef, type ReactNode } from "react";

interface DialogProps {
        open: boolean;
        onClose: () => void;
        title: string;
        children: ReactNode;
        width?: string;
        /** Extra class on the inner content wrapper */
        className?: string;
        /** ID of the element that labels the dialog (accessible name). */
        "aria-labelledby"?: string;
        /** Literal accessible name, used when there is no visible labelling element. */
        "aria-label"?: string;
        "aria-modal"?: boolean;
        /**
         * When false, the dialog only closes via the X button or a change to
         * the open prop. The Escape key is ignored. Default true.
         */
        dismissable?: boolean;
        /**
         * Clicking outside closes the dialog. Only for transient surfaces such as
         * the quick switcher: elsewhere a stray click would lose typed data.
         */
        closeOnBackdrop?: boolean;
}

export function Dialog({
        open,
        onClose,
        title,
        children,
        width = "480px",
        className = "",
        "aria-labelledby": ariaLabelledby,
        "aria-label": ariaLabel,
        "aria-modal": ariaModal,
        dismissable = true,
        closeOnBackdrop = false,
}: DialogProps) {
        const dialogRef = useRef<HTMLDialogElement>(null);
        const pressedBackdrop = useRef(false);

        // Sync the `open` prop with the native <dialog> modal state.
        // Sync in the same commit: a queued native close event from a previous
        // close must see the dialog reopened if the parent has reopened it.
        useLayoutEffect(() => {
                const dialog = dialogRef.current;
                if (!dialog) return;

                if (open && !dialog.open) {
                        // React applies autoFocus before this effect. Preserve an explicit
                        // focus target (input or button) if native showModal() changes focus.
                        const focusedBeforeOpen = document.activeElement;

                        dialog.showModal();

                        // 1. If an element inside the dialog already had focus (e.g. React autoFocus
                        // on an input before useEffect ran) and it's not the close button, preserve it.
                        if (
                                focusedBeforeOpen instanceof HTMLElement &&
                                dialog.contains(focusedBeforeOpen) &&
                                !focusedBeforeOpen.classList.contains("dialog-close")
                        ) {
                                focusedBeforeOpen.focus();
                                return;
                        }

                        // 2. Explicit autofocus target inside the dialog ([data-autofocus] or [autofocus])
                        const explicitAutofocus = dialog.querySelector<HTMLElement>(
                                "[data-autofocus='true']:not(:disabled), [autofocus]:not(:disabled)",
                        );
                        if (
                                explicitAutofocus &&
                                !explicitAutofocus.classList.contains("dialog-close")
                        ) {
                                explicitAutofocus.focus();
                                return;
                        }

                        // 3. First enabled interactive form control (input, textarea, select)
                        const firstField = dialog.querySelector<HTMLElement>(
                                "input:not([type='hidden']):not(:disabled), textarea:not(:disabled), select:not(:disabled)",
                        );
                        if (firstField) {
                                firstField.focus();
                                return;
                        }

                        // 4. Action buttons in action containers or submit buttons
                        const actions = Array.from(
                                dialog.querySelectorAll<HTMLButtonElement>(
                                        "[class*='-actions'] button, .dialog-actions button, button[type='submit'], .btn-primary",
                                ),
                        ).filter((btn) => !btn.classList.contains("dialog-close") && !btn.disabled);

                        if (actions.length > 0) {
                                const lastAction = actions[actions.length - 1];
                                if (lastAction) {
                                        lastAction.focus();
                                        return;
                                }
                        }

                        // 5. Fallback: if focus landed on the close button, remove programmatic focus outline
                        if (document.activeElement?.classList.contains("dialog-close")) {
                                (document.activeElement as HTMLElement).blur();
                        }
                } else if (!open && dialog.open) {
                        dialog.close();
                }
        }, [open]);

        return (
                <dialog
                        ref={dialogRef}
                        className="dialog"
                        style={{ width }}
                        aria-labelledby={ariaLabelledby}
                        aria-label={ariaLabel}
                        aria-modal={ariaModal}
                        onCancel={(e) => {
                                // Don't intercept Escape intended for a nested dialog.
                                if (e.target === e.currentTarget && !dismissable) e.preventDefault();
                        }}
                        onClose={(e) => {
                                // Escape closes the native dialog while React still wants it
                                // open. Ignore our own .close() event (including after reopening).
                                if (e.target === e.currentTarget && open && !e.currentTarget.open) {
                                        onClose();
                                }
                        }}
                        onMouseDown={(e) => {
                                pressedBackdrop.current = e.target === e.currentTarget;
                        }}
                        onClick={(e) => {
                                // Selecting text and releasing outside also reports a click
                                // on the dialog: require the press to start there too.
                                if (
                                        dismissable &&
                                        closeOnBackdrop &&
                                        pressedBackdrop.current &&
                                        e.target === dialogRef.current
                                ) {
                                        onClose();
                                }
                        }}
                >
                        {open && (
                                <div
                                        className={`dialog-content ${className}`.trim()}
                                >
                                        {title && (
                                                <div className="dialog-header">
                                                        <h3 className="dialog-title">
                                                                {title}
                                                        </h3>
                                                        <button
                                                                className="dialog-close"
                                                                onClick={
                                                                        onClose
                                                                }
                                                        >
                                                                &times;
                                                        </button>
                                                </div>
                                        )}
                                        <div
                                                className={
                                                        title
                                                                ? "dialog-body"
                                                                : "dialog-body-custom"
                                                }
                                        >
                                                {children}
                                        </div>
                                </div>
                        )}
                </dialog>
        );
}
