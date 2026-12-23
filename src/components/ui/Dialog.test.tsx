// a11y invariant: Dialog exposes role="dialog" and derives its accessible name
// from an aria-labelledby (and/or aria-label) prop, so assistive tech and
// getByRole('dialog', { name }) can identify it.

import { describe, it, expect, beforeAll, vi } from "vitest";
import { act, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { Dialog } from "./Dialog";
import { escapeNativeDialog, flushNativeDialogEvents, installNativeDialog } from "../../test/nativeDialog";

beforeAll(installNativeDialog);

describe("Dialog dismissal", () => {
  it("does not report a parent-driven close", async () => {
    const onClose = vi.fn();
    const { container, rerender } = render(
      <Dialog open onClose={onClose} title="Example">Content</Dialog>,
    );
    const dialog = container.querySelector("dialog")!;
    const nativeClose = vi.fn();
    dialog.addEventListener("close", nativeClose);
    rerender(<Dialog open={false} onClose={onClose} title="Example">Content</Dialog>);
    expect(dialog.open).toBe(false);
    await act(flushNativeDialogEvents);
    expect(nativeClose).toHaveBeenCalledOnce();
    expect(onClose).not.toHaveBeenCalled();
  });

  it.each(["Escape", "backdrop", "close button"])("reports %s dismissal exactly once", async (action) => {
    const onClose = vi.fn();
    function ControlledDialog() {
      const [open, setOpen] = useState(true);
      return <Dialog open={open} closeOnBackdrop title="Example" onClose={() => { onClose(); setOpen(false); }}>Content</Dialog>;
    }
    const { container } = render(<ControlledDialog />);
    const dialog = container.querySelector("dialog")!;
    if (action === "Escape") act(() => escapeNativeDialog(dialog));
    else if (action === "backdrop") { fireEvent.mouseDown(dialog); fireEvent.click(dialog); }
    else fireEvent.click(screen.getByRole("button", { name: "×" }));
    await act(flushNativeDialogEvents);
    expect(dialog.open).toBe(false);
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("keeps the dialog open when clicking outside by default", () => {
    const onClose = vi.fn();
    const { container } = render(<Dialog open onClose={onClose} title="Example">Content</Dialog>);
    const dialog = container.querySelector("dialog")!;
    fireEvent.mouseDown(dialog);
    fireEvent.click(dialog);
    expect(dialog.open).toBe(true);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("does not take a text selection released outside for a backdrop click", () => {
    const onClose = vi.fn();
    const { container } = render(<Dialog open closeOnBackdrop onClose={onClose} title="Example"><input /></Dialog>);
    fireEvent.mouseDown(container.querySelector("input")!);
    fireEvent.click(container.querySelector("dialog")!);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("ignores a delayed close event after reopening", async () => {
    const onClose = vi.fn();
    const makeDialog = (open: boolean) => <Dialog open={open} title="Example" onClose={onClose}>Content</Dialog>;
    const { container, rerender } = render(makeDialog(true));
    rerender(makeDialog(false));
    rerender(makeDialog(true));
    await act(flushNativeDialogEvents);
    expect(container.querySelector("dialog")?.open).toBe(true);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("dismisses only the inner dialog on Escape", async () => {
    const onOuterClose = vi.fn();
    const onInnerClose = vi.fn();
    function Nested() {
      const [open, setOpen] = useState(true);
      return (
        <Dialog open title="Parent" onClose={onOuterClose} dismissable={false}>
          <Dialog open={open} title="Child" onClose={() => { onInnerClose(); setOpen(false); }}>Content</Dialog>
        </Dialog>
      );
    }
    const { container } = render(<Nested />);
    const [outer, inner] = Array.from(container.querySelectorAll("dialog"));
    act(() => escapeNativeDialog(inner!));
    await act(flushNativeDialogEvents);
    expect(inner?.open).toBe(false);
    expect(outer?.open).toBe(true);
    expect(onInnerClose).toHaveBeenCalledOnce();
    expect(onOuterClose).not.toHaveBeenCalled();
  });

  it("keeps blocking Escape and backdrop clicks for a non-dismissable dialog", async () => {
    const onClose = vi.fn();
    const { container } = render(
      <Dialog open dismissable={false} closeOnBackdrop onClose={onClose} title="Example">Content</Dialog>,
    );
    const dialog = container.querySelector("dialog")!;
    act(() => escapeNativeDialog(dialog));
    fireEvent.mouseDown(dialog);
    fireEvent.click(dialog);
    await act(flushNativeDialogEvents);
    expect(dialog.open).toBe(true);
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "×" }));
    expect(onClose).toHaveBeenCalledOnce();
  });
});

describe("Dialog — focus management", () => {
  it("focuses the last enabled action instead of the close button", () => {
    render(
      <Dialog open onClose={() => {}} title="Confirm action">
        <div className="dialog-actions">
          <button type="button">Cancel</button>
          <button type="button" disabled>
            Unavailable
          </button>
          <button type="button">Confirm</button>
        </div>
      </Dialog>,
    );

    expect(screen.getByRole("button", { name: "Confirm" })).toHaveFocus();
  });

  it("focuses the last enabled action in cd-actions containers", () => {
    render(
      <Dialog open onClose={() => {}} title="Confirm action">
        <div className="cd-actions">
          <button type="button">Cancel</button>
          <button type="button" disabled>
            Unavailable
          </button>
          <button type="button">Accept</button>
        </div>
      </Dialog>,
    );

    expect(screen.getByRole("button", { name: "Accept" })).toHaveFocus();
  });

  it("focuses the last enabled action in pw-entry-actions containers", () => {
    render(
      <Dialog open onClose={() => {}} title="Save entry">
        <div className="pw-entry-actions">
          <button type="button">Cancel</button>
          <button type="button">Save</button>
        </div>
      </Dialog>,
    );

    expect(screen.getByRole("button", { name: "Save" })).toHaveFocus();
  });

  it("preserves explicit input autofocus over the action buttons", () => {
    render(
      <Dialog open onClose={() => {}} title="Search">
        <input aria-label="Search query" autoFocus />
        <div className="dialog-actions">
          <button type="button">Cancel</button>
          <button type="button">Search</button>
        </div>
      </Dialog>,
    );

    expect(screen.getByRole("textbox", { name: "Search query" })).toHaveFocus();
  });

  it("restores explicit input autofocus after native focus lands on close", () => {
    const showModal = HTMLDialogElement.prototype.showModal;
    HTMLDialogElement.prototype.showModal = function showModal() {
      this.open = true;
      this.querySelector<HTMLButtonElement>(".dialog-close")?.focus();
    };

    try {
      render(
        <Dialog open onClose={() => {}} title="Search">
          <input aria-label="Search query" autoFocus />
          <div className="dialog-actions">
            <button type="button">Cancel</button>
            <button type="button">Search</button>
          </div>
        </Dialog>,
      );

      expect(
        screen.getByRole("textbox", { name: "Search query" }),
      ).toHaveFocus();
    } finally {
      HTMLDialogElement.prototype.showModal = showModal;
    }
  });

  it("restores explicit button autofocus after native focus lands on close", () => {
    const showModal = HTMLDialogElement.prototype.showModal;
    HTMLDialogElement.prototype.showModal = function showModal() {
      this.open = true;
      this.querySelector<HTMLButtonElement>(".dialog-close")?.focus();
    };

    try {
      render(
        <Dialog open onClose={() => {}} title="Confirm action">
          <div className="dialog-actions">
            <button type="button" autoFocus>
              Keep focus
            </button>
            <button type="button">Fallback</button>
          </div>
        </Dialog>,
      );

      expect(screen.getByRole("button", { name: "Keep focus" })).toHaveFocus();
    } finally {
      HTMLDialogElement.prototype.showModal = showModal;
    }
  });

  it("focuses the first editable form field when no explicit autofocus is provided", () => {
    const showModal = HTMLDialogElement.prototype.showModal;
    HTMLDialogElement.prototype.showModal = function showModal() {
      this.open = true;
      this.querySelector<HTMLButtonElement>(".dialog-close")?.focus();
    };

    try {
      render(
        <Dialog open onClose={() => {}} title="Change Master Password">
          <input aria-label="Current Password" type="password" />
          <input aria-label="New Password" type="password" />
          <div className="pw-entry-actions">
            <button type="button">Close</button>
          </div>
        </Dialog>,
      );

      expect(screen.getByLabelText("Current Password")).toHaveFocus();
    } finally {
      HTMLDialogElement.prototype.showModal = showModal;
    }
  });

  it("focuses the last enabled action in pw-reauth-actions containers", () => {
    render(
      <Dialog open onClose={() => {}} title="Re-authenticate">
        <div className="pw-reauth-actions">
          <button type="button">Cancel</button>
          <button type="button" disabled>
            Disabled Confirm
          </button>
          <button type="submit">Confirm</button>
        </div>
      </Dialog>,
    );

    expect(screen.getByRole("button", { name: "Confirm" })).toHaveFocus();
  });

  it("clears close button focus when dialog has no inputs or action buttons", () => {
    const showModal = HTMLDialogElement.prototype.showModal;
    HTMLDialogElement.prototype.showModal = function showModal() {
      this.open = true;
      this.querySelector<HTMLButtonElement>(".dialog-close")?.focus();
    };

    try {
      render(
        <Dialog open onClose={() => {}} title="Info only">
          <p>Some informational text</p>
        </Dialog>,
      );

      expect(screen.getByRole("button", { name: "×" })).not.toHaveFocus();
    } finally {
      HTMLDialogElement.prototype.showModal = showModal;
    }
  });
});

describe("Dialog — accessible name", () => {
  it("exposes role=dialog and is named by aria-labelledby", () => {
    render(
      <Dialog open onClose={() => {}} title="" aria-labelledby="dlg-title">
        <h3 id="dlg-title">Edit Profile</h3>
      </Dialog>,
    );

    const dialog = screen.getByRole("dialog", { name: "Edit Profile" });
    expect(dialog).toBeInTheDocument();
  });

  it("accepts an aria-label fallback", () => {
    render(
      <Dialog open onClose={() => {}} title="" aria-label="Settings">
        <div>body</div>
      </Dialog>,
    );

    expect(
      screen.getByRole("dialog", { name: "Settings" }),
    ).toBeInTheDocument();
  });
});
