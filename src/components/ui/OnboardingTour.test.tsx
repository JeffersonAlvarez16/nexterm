import { fireEvent, render, screen } from "@testing-library/react";
import { it, expect, vi } from "vitest";
import { OnboardingTour } from "./OnboardingTour";

vi.mock("../../lib/i18n", () => ({
  useI18n: () => ({ t: (key: string) => key }),
}));

it("marks the welcome and spotlight steps as blocking dialogs", () => {
  render(<OnboardingTour onClose={vi.fn()} />);
  expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
  expect(screen.getByRole("dialog")).toHaveAccessibleName();
  fireEvent.click(screen.getByRole("button", { name: "tour.next" }));
  expect(screen.getByRole("dialog")).toHaveAttribute("aria-modal", "true");
});

it.each(["sidebar-footer-new", "sidebar-rail-btn-primary"])(
  "places the New profile tour tip above the pinned %s button",
  (className) => {
    render(
      <>
        <button className={className}>New profile</button>
        <OnboardingTour onClose={vi.fn()} />
      </>,
    );
    const target = screen.getByRole("button", { name: "New profile" });
    vi.spyOn(target, "getBoundingClientRect").mockReturnValue(new DOMRect(18, 700, 32, 28));
    fireEvent.click(screen.getByRole("button", { name: "tour.next" }));
    fireEvent.click(screen.getByRole("button", { name: "tour.next" }));
    expect(screen.getByText("tour.newProfile.title").parentElement).toHaveStyle({
      left: "34px",
      bottom: `${window.innerHeight - 700 + 20}px`,
    });
  },
);
