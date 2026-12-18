// The view switch stays reachable across all three workspace views.
import { beforeEach, describe, expect, it } from "vitest";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { I18nProvider } from "../../lib/i18n";
import { buildWorkspaceKey, useWorkspaceStore, type MainView } from "../../stores/workspaceStore";
import { SessionViewToggle } from "./SessionViewToggle";

const profileId = "profile-1";
const userId = "user-1";
const workspaceKey = buildWorkspaceKey(profileId, userId);

function ViewSwitch() {
  const mainView = useWorkspaceStore((s) => s.workspaces[workspaceKey]?.mainView ?? "terminal");
  return <SessionViewToggle workspaceKey={workspaceKey} mainView={mainView} />;
}

beforeEach(() => {
  localStorage.setItem("locale", "en");
  useWorkspaceStore.getState().getOrCreateWorkspace(profileId, userId);
  useWorkspaceStore.getState().setMainView(workspaceKey, "terminal");
});

describe("SessionViewToggle", () => {
  it.each<[MainView, string]>([
    ["terminal", "Terminal"],
    ["files", "Files"],
    ["editor", "Editor"],
  ])("shows one selected, tabbable segment in the %s view", (mainView, selected) => {
    useWorkspaceStore.getState().setMainView(workspaceKey, mainView);
    render(<I18nProvider><ViewSwitch /></I18nProvider>);
    const group = screen.getByRole("radiogroup", { name: "Session view" });
    expect(within(group).getAllByRole("radio")).toHaveLength(3);
    for (const label of ["Terminal", "Files", "Editor"]) {
      const segment = within(group).getByRole("radio", { name: label, checked: label === selected });
      expect(segment).toHaveTextContent(label);
      expect(segment).toHaveAttribute("title", label);
      expect(segment).toHaveAttribute("tabindex", label === selected ? "0" : "-1");
    }
  });

  it("preserves click-to-switch with localized visible labels", async () => {
    const user = userEvent.setup();
    localStorage.setItem("locale", "es");
    render(<I18nProvider><ViewSwitch /></I18nProvider>);
    const files = screen.getByRole("radio", { name: "Archivos", checked: false });
    expect(files).toHaveTextContent("Archivos");
    await user.click(files);
    expect(files).toBeChecked();
    await user.click(screen.getByRole("radio", { name: "Terminal", checked: false }));
    expect(screen.getByRole("radio", { name: "Terminal", checked: true })).toBeVisible();
  });

  it("moves focus and selection together with wrapping arrow navigation", async () => {
    const user = userEvent.setup();
    render(
      <I18nProvider>
        <ViewSwitch />
        <button>Next control</button>
      </I18nProvider>,
    );
    await user.tab();
    expect(screen.getByRole("radio", { name: "Terminal", checked: true })).toHaveFocus();
    for (const [key, name] of [
      ["ArrowLeft", "Editor"],
      ["ArrowRight", "Terminal"],
      ["ArrowDown", "Files"],
      ["ArrowUp", "Terminal"],
    ]) {
      await user.keyboard(`{${key}}`);
      expect(screen.getByRole("radio", { name, checked: true })).toHaveFocus();
    }
    await user.tab();
    expect(screen.getByRole("button", { name: "Next control" })).toHaveFocus();
  });
});
