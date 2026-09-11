// a11y invariant: Dialog exposes role="dialog" and derives its accessible name
// from an aria-labelledby (and/or aria-label) prop, so assistive tech and
// getByRole('dialog', { name }) can identify it.

import { describe, it, expect, beforeAll } from "vitest";
import { render, screen } from "@testing-library/react";
import { Dialog } from "./Dialog";

// jsdom does not implement the native <dialog> modal API.
beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function close() {
    this.open = false;
  };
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
