// features/connection/AuthPrompt.test.tsx — Secret hygiene for the auth prompt
//
// SECURITY: the plaintext password must never survive the dialog. It is wiped
// on submit, on cancel, AND when the dialog closes externally (e.g. the connect
// flow is canceled elsewhere while the prompt is open and `open` flips false).

import { describe, it, expect, vi, beforeEach, beforeAll } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";

vi.mock("../../lib/i18n", () => ({
  useI18n: () => ({ t: (k: string) => k }),
}));

// jsdom has no HTMLDialogElement.showModal — Dialog calls it when open=true.
beforeAll(() => {
  if (typeof HTMLDialogElement !== "undefined") {
    HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
      this.open = true;
    };
    HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
      this.open = false;
    };
  }
});

import { AuthPrompt } from "./AuthPrompt";

const BASE_PROPS = {
  host: "example.com",
  username: "deploy",
  profileId: "profile-1",
  onSubmit: () => {},
  onCancel: () => {},
};

describe("AuthPrompt secret hygiene", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it.each([false, true])("accepts whitespace-only input (key passphrase: %s), but not empty input", (keyPassphrase) => {
    const onSubmit = vi.fn();
    render(<AuthPrompt open {...BASE_PROPS} keyPassphrase={keyPassphrase} onSubmit={onSubmit} />);
    const input = screen.getByLabelText(keyPassphrase ? "connection.keyPassphrase" : "auth.password");
    const connect = screen.getByRole("button", { name: "auth.connect" });
    expect(connect).toBeDisabled();
    fireEvent.submit(connect.closest("form")!);
    expect(onSubmit).not.toHaveBeenCalled();
    fireEvent.change(input, { target: { value: "  " } });
    expect(connect).toBeEnabled();
    fireEvent.click(connect);
    expect(onSubmit).toHaveBeenCalledExactlyOnceWith("  ", false);
    expect(input).toHaveValue("");
  });

  it("wipes the password after submit", () => {
    const onSubmit = vi.fn();
    render(<AuthPrompt open {...BASE_PROPS} onSubmit={onSubmit} />);
    const input = screen.getByLabelText("auth.password") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "s3cret" } });
    fireEvent.click(screen.getByRole("button", { name: "auth.connect" }));
    expect(onSubmit).toHaveBeenCalledWith("s3cret", false);
    expect(
      (screen.getByLabelText("auth.password") as HTMLInputElement).value,
    ).toBe("");
  });

  it("wipes the password on cancel", () => {
    const onCancel = vi.fn();
    const { rerender } = render(
      <AuthPrompt open {...BASE_PROPS} onCancel={onCancel} />,
    );
    const input = screen.getByLabelText("auth.password") as HTMLInputElement;
    fireEvent.change(input, { target: { value: "s3cret" } });
    fireEvent.click(screen.getByRole("button", { name: "auth.cancel" }));
    expect(onCancel).toHaveBeenCalled();
    // Reopening must not reveal the previously typed password.
    rerender(<AuthPrompt open {...BASE_PROPS} onCancel={onCancel} />);
    expect(
      (screen.getByLabelText("auth.password") as HTMLInputElement).value,
    ).toBe("");
  });

  it("wipes the password when the dialog closes externally (open flips false)", () => {
    const { rerender } = render(<AuthPrompt open {...BASE_PROPS} />);
    fireEvent.change(screen.getByLabelText("auth.password"), {
      target: { value: "s3cret" },
    });
    // External close: e.g. cancelConnect runs elsewhere, no handleCancel call.
    rerender(<AuthPrompt open={false} {...BASE_PROPS} />);
    rerender(<AuthPrompt open {...BASE_PROPS} />);
    expect(
      (screen.getByLabelText("auth.password") as HTMLInputElement).value,
    ).toBe("");
  });
});
