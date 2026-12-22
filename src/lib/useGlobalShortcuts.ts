// lib/useGlobalShortcuts.ts — Application-wide keyboard shortcuts
//
// Shortcuts:
//   mod+1..mod+9        activate the Nth session
//   mod+shift+[ / ]     previous / next session (wraps)
//   mod+shift+k         focus the sidebar search input
//   mod+k / mod+p       open the quick switcher (also while a terminal has focus)
//
// "mod" is Cmd on Apple platforms and Ctrl elsewhere, matching the platform
// detection used by the terminal key handler (features/terminal/useTerminal.ts).

import { useEffect } from "react";
import { useSessionStore } from "../stores/sessionStore";

export const FOCUS_SEARCH_EVENT = "nexterm:focus-search";
export const QUICK_SWITCHER_EVENT = "nexterm:quick-switcher";

function isApplePlatform(): boolean {
  return /Mac|iPhone|iPad|iPod/.test(window.navigator.platform);
}

function isInsideTerminal(target: EventTarget | null): boolean {
  return target instanceof Element && target.closest(".xterm") !== null;
}

export function hasOpenDialog(modalOnly = false): boolean {
  return [...document.querySelectorAll('dialog[open], [role="dialog"], [role="alertdialog"]')]
    .some((dialog) => {
      if (dialog instanceof HTMLDialogElement) {
        if (!dialog.open) return false;
      } else if (modalOnly && dialog.getAttribute("aria-modal") !== "true") {
        return false;
      }
      if (dialog.closest('[hidden], [aria-hidden="true"], [inert]')) return false;
      if (["hidden", "collapse"].includes(getComputedStyle(dialog).visibility)) return false;
      for (let node: Element | null = dialog; node; node = node.parentElement) {
        if (getComputedStyle(node).display === "none") return false;
      }
      return true;
    });
}

function activateSessionAt(index: number): boolean {
  const { sessions, setActiveSession } = useSessionStore.getState();
  const ids = Array.from(sessions.keys());
  const id = ids[index];
  if (id === undefined) return false;
  setActiveSession(id);
  return true;
}

function activateRelativeSession(offset: 1 | -1): boolean {
  const { sessions, activeSessionId, setActiveSession } =
    useSessionStore.getState();
  const ids = Array.from(sessions.keys());
  if (ids.length === 0) return false;
  const current = activeSessionId ? ids.indexOf(activeSessionId) : -1;
  let base = current;
  if (base === -1) base = offset === 1 ? -1 : 0;
  const next = (base + offset + ids.length) % ids.length;
  const id = ids[next];
  if (id === undefined) return false;
  setActiveSession(id);
  return true;
}

export function useGlobalShortcuts(enabled = true): void {
  useEffect(() => {
    if (!enabled) return;

    function handleKeyDown(event: KeyboardEvent) {
      const mod = isApplePlatform() ? event.metaKey : event.ctrlKey;
      if (!mod || event.altKey || hasOpenDialog(true)) return;

      let handled = false;

      if (event.shiftKey) {
        if (event.code === "BracketLeft") {
          handled = activateRelativeSession(-1);
        } else if (event.code === "BracketRight") {
          handled = activateRelativeSession(1);
        } else if (event.code === "KeyK" && !isInsideTerminal(event.target)) {
          window.dispatchEvent(new CustomEvent(FOCUS_SEARCH_EVENT));
          handled = true;
        }
      } else if (/^Digit[1-9]$/.test(event.code)) {
        handled = activateSessionAt(Number(event.code.slice(5)) - 1);
      } else if (event.code === "KeyK" || event.code === "KeyP") {
        if (hasOpenDialog()) return;
        window.dispatchEvent(new CustomEvent(QUICK_SWITCHER_EVENT));
        handled = true;
      }

      if (handled) {
        event.preventDefault();
        event.stopPropagation();
      }
    }

    window.addEventListener("keydown", handleKeyDown, true);
    return () => window.removeEventListener("keydown", handleKeyDown, true);
  }, [enabled]);
}
