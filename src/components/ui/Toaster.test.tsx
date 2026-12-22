// Toaster renders the live toast stack and lets each toast be dismissed.

import { describe, it, expect, beforeEach } from "vitest";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Toaster } from "./Toaster";
import { useToastStore } from "../../stores/toastStore";
import { I18nProvider } from "../../lib/i18n";

beforeEach(() => {
  useToastStore.setState({ toasts: [] });
});

function renderToaster() {
  return render(
    <I18nProvider>
      <Toaster />
    </I18nProvider>,
  );
}

describe("Toaster", () => {
  it("renders every toast message in a polite live region", () => {
    useToastStore.getState().showToast("info", "Restoring 3 sessions...");
    useToastStore.getState().showToast("success", "Restored 3 sessions");

    const { container } = renderToaster();

    expect(screen.getByText("Restoring 3 sessions...")).toBeInTheDocument();
    expect(screen.getByText("Restored 3 sessions")).toBeInTheDocument();
    expect(container.querySelector(".toaster")).toHaveAttribute(
      "aria-live",
      "polite",
    );
  });

  it("scrolls the newest notice into the visible region when the stack overflows", () => {
    const { container } = renderToaster();
    const viewport = container.querySelector<HTMLElement>(".toaster")!;
    Object.defineProperties(viewport, {
      clientHeight: { value: 120 },
      scrollHeight: { value: 480 },
    });
    act(() => { useToastStore.getState().showToast("error", "Newest failure", { persistent: true }); });
    expect(viewport.scrollTop).toBe(480);
    expect(screen.getByText("Newest failure")).toBeVisible();
  });

  it("removes a toast when its dismiss button is clicked", async () => {
    const user = userEvent.setup();
    useToastStore.getState().showToast("error", "Reconnect failed");
    renderToaster();

    await user.click(screen.getByRole("button", { name: /dismiss/i }));

    expect(screen.queryByText("Reconnect failed")).not.toBeInTheDocument();
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });
});
