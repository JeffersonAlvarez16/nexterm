import { act, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { createElement } from "react";
import { expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import type { ConflictInfo, ConflictResolution } from "../../lib/types";
import { ConflictDialog } from "./ConflictDialog";
import { useSftpConflicts } from "./useSftpConflicts";

const conflict = (fileName: string): ConflictInfo => ({
  fileName,
  destinationPath: `/remote/${fileName}`,
  existingSize: 1,
  existingModified: 0,
  incomingSize: 2,
  direction: "upload",
});

it("shows concurrent conflicts in order and resolves only the active caller", async () => {
  const { result } = renderHook(() => useSftpConflicts("session"));
  const first = conflict("first");
  const second = conflict("second");
  const firstDecision = vi.fn();
  const secondDecision = vi.fn();
  act(() => {
    void result.current.askConflict(first).then(firstDecision);
    void result.current.askConflict(second).then(secondDecision);
  });

  expect(result.current.conflictDialog).toEqual(first);
  await act(async () => result.current.resolveDialog("overwrite"));
  expect(firstDecision).toHaveBeenCalledExactlyOnceWith("overwrite");
  expect(secondDecision).not.toHaveBeenCalled();
  expect(result.current.conflictDialog).toEqual(second);

  await act(async () => result.current.closeDialog());
  expect(secondDecision).toHaveBeenCalledExactlyOnceWith("skip");
  expect(result.current.conflictDialog).toBeNull();
});

it("opens the next prompt after the native dialog closes", async () => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  const outcome = vi.fn();

  function Harness() {
    const conflicts = useSftpConflicts("session");
    return createElement(I18nProvider, {
      children: [
        createElement("button", {
          key: "queue",
          onClick: () => {
            for (const name of ["first", "second"]) {
              void conflicts.askConflict(conflict(name)).then((decision) => outcome(name, decision));
            }
          },
        }, "Queue"),
        createElement(ConflictDialog, {
          key: "modal",
          open: conflicts.conflictDialog !== null,
          conflict: conflicts.conflictDialog,
          onClose: conflicts.closeDialog,
          onResolve: conflicts.resolveDialog,
        }),
      ],
    });
  }

  render(createElement(Harness));
  fireEvent.click(screen.getByRole("button", { name: "Queue" }));
  const first = screen.getByRole("dialog") as HTMLDialogElement;
  expect(first).toHaveTextContent("first");
  // Escape closes the platform dialog before dispatching the native close event.
  await act(async () => {
    first.open = false;
    fireEvent(first, new Event("close"));
  });
  expect(outcome.mock.calls).toEqual([["first", "skip"]]);
  expect(screen.getByRole("dialog")).toHaveTextContent("second");
});

it("settles the active and queued prompts as skipped on unmount", async () => {
  const { result, unmount } = renderHook(() => useSftpConflicts("session"));
  const outcome = vi.fn();
  act(() => {
    for (const name of ["first", "second"]) {
      void result.current.askConflict(conflict(name)).then((decision: ConflictResolution) => outcome(name, decision));
    }
  });
  await act(async () => unmount());
  expect(outcome.mock.calls).toEqual([["first", "skip"], ["second", "skip"]]);
});
