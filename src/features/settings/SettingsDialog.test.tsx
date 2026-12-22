// features/settings/SettingsDialog.test.tsx
//
// The global settings dialog renders every section and writes through to the
// stores that own each preference — no local shadow state.

import { describe, it, expect, vi, beforeAll, beforeEach } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function close() {
    this.open = false;
  };
});

const setLocale = vi.fn();

vi.mock("../../lib/i18n", () => ({
  useI18n: () => ({
    t: (k: string, p?: Record<string, string | number>) =>
      p ? `${k}:${JSON.stringify(p)}` : k,
    locale: "en",
    setLocale,
  }),
  I18nProvider: ({ children }: { children: React.ReactNode }) => children,
}));

// themeStore and terminalSettingsStore apply their side-effects through useTerminal,
// which pulls in xterm — stub the two exported appliers.
vi.mock("../terminal/useTerminal", () => ({
  applyThemeToAllTerminals: vi.fn(),
  applyFontSizeToAllTerminals: vi.fn(),
}));

vi.mock("../agents/AgentsSettings", () => ({ AgentsSettings: () => <div>Agent panel loaded</div> }));

import { SettingsDialog } from "./SettingsDialog";
import { THEME_IDS } from "../../lib/themes";
import { useThemeStore } from "../../stores/themeStore";
import { useTerminalSettingsStore } from "../../stores/terminalSettingsStore";
import { usePasswordStore } from "../../stores/passwordStore";
import {
  TERMINAL_FONT_SIZE,
  TERMINAL_FONT_SIZE_MAX,
} from "../../lib/constants";

beforeEach(() => {
  vi.clearAllMocks();
  document.documentElement.removeAttribute("data-theme");
  useThemeStore.setState({ themeId: "lamplight" });
  useTerminalSettingsStore.setState({
    fontSize: TERMINAL_FONT_SIZE,
    copyOnSelect: false,
    rightClickPaste: false,
  });
  usePasswordStore.setState({ status: null } as never);
});

describe("SettingsDialog — sections", () => {
  it("renders theme, language, font size and auto-lock sections", () => {
    render(<SettingsDialog open onClose={() => {}} />);

    expect(screen.getByText("settings.theme")).toBeInTheDocument();
    expect(screen.getByText("settings.languageHint")).toBeInTheDocument();
    expect(screen.getByText("settings.fontSize")).toBeInTheDocument();
    expect(screen.getByText("settings.mouse")).toBeInTheDocument();
    expect(screen.getByText("settings.autoLock")).toBeInTheDocument();
  });

  it("renders nothing when closed", () => {
    render(<SettingsDialog open={false} onClose={() => {}} />);
    expect(screen.queryByText("settings.theme")).not.toBeInTheDocument();
  });

  it("calls onClose from the close action", () => {
    const onClose = vi.fn();
    render(<SettingsDialog open onClose={onClose} />);
    fireEvent.click(screen.getByText("general.close"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});

it("opens Agents from Settings, returns to the existing settings, and resets the view on close", () => {
  const props = { open: true, onClose: vi.fn() };
  const { rerender } = render(<SettingsDialog {...props} />);
  fireEvent.click(screen.getByRole("button", { name: "agents.title" }));
  expect(screen.getByText("Agent panel loaded")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "agents.backSettings" }));
  expect(screen.getByText("settings.theme")).toBeInTheDocument();
  expect(screen.queryByText("Agent panel loaded")).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "agents.title" }));
  rerender(<SettingsDialog {...props} open={false} />);
  rerender(<SettingsDialog {...props} />);
  expect(screen.getByText("settings.theme")).toBeInTheDocument();
  expect(screen.queryByText("Agent panel loaded")).not.toBeInTheDocument();
});

describe("SettingsDialog — theme", () => {
  it("seeds the select from the theme store", () => {
    useThemeStore.setState({ themeId: "nord" });
    render(<SettingsDialog open onClose={() => {}} />);
    expect(
      (document.getElementById("settings-theme") as HTMLSelectElement).value,
    ).toBe("nord");
  });

  it("selecting a theme writes it to the theme store", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    fireEvent.change(document.getElementById("settings-theme")!, {
      target: { value: "gruvbox-dark" },
    });
    expect(useThemeStore.getState().themeId).toBe("gruvbox-dark");
  });

  it("lists every registered theme", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    const select = document.getElementById(
      "settings-theme",
    ) as HTMLSelectElement;
    expect(Array.from(select.options, (option) => option.value)).toEqual(THEME_IDS);

    fireEvent.change(select, { target: { value: "graphite-blue" } });
    expect(document.documentElement.dataset.theme).toBe("graphite-blue");
    expect(select.value).toBe("graphite-blue");
  });
});

describe("SettingsDialog — language", () => {
  it("seeds the select from the active locale", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    expect(
      (document.getElementById("settings-locale") as HTMLSelectElement).value,
    ).toBe("en");
  });

  it("selecting Spanish calls setLocale", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    fireEvent.change(document.getElementById("settings-locale")!, {
      target: { value: "es" },
    });
    expect(setLocale).toHaveBeenCalledWith("es");
  });
});

describe("SettingsDialog — terminal font size", () => {
  it("shows the current font size", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    expect(
      screen.getByText(`settings.fontSizeValue:{"size":${TERMINAL_FONT_SIZE}}`),
    ).toBeInTheDocument();
  });

  it("increase writes the next size to the store", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    fireEvent.click(
      screen.getByRole("button", { name: "settings.fontSizeIncrease" }),
    );
    expect(useTerminalSettingsStore.getState().fontSize).toBe(
      TERMINAL_FONT_SIZE + 1,
    );
  });

  it("decrease writes the previous size to the store", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    fireEvent.click(
      screen.getByRole("button", { name: "settings.fontSizeDecrease" }),
    );
    expect(useTerminalSettingsStore.getState().fontSize).toBe(
      TERMINAL_FONT_SIZE - 1,
    );
  });

  it("reset restores the default size", () => {
    useTerminalSettingsStore.setState({ fontSize: TERMINAL_FONT_SIZE + 4 });
    render(<SettingsDialog open onClose={() => {}} />);
    fireEvent.click(screen.getByText("settings.fontSizeReset"));
    expect(useTerminalSettingsStore.getState().fontSize).toBe(
      TERMINAL_FONT_SIZE,
    );
  });

  it("disables increase at the upper bound", () => {
    useTerminalSettingsStore.setState({ fontSize: TERMINAL_FONT_SIZE_MAX });
    render(<SettingsDialog open onClose={() => {}} />);
    expect(
      screen.getByRole("button", { name: "settings.fontSizeIncrease" }),
    ).toBeDisabled();
  });
});

describe("SettingsDialog — terminal mouse behavior", () => {
  it("seeds both toggles from the store", () => {
    useTerminalSettingsStore.setState({
      copyOnSelect: true,
      rightClickPaste: false,
    });
    render(<SettingsDialog open onClose={() => {}} />);
    expect(
      screen.getByRole("checkbox", { name: "settings.copyOnSelect" }),
    ).toBeChecked();
    expect(
      screen.getByRole("checkbox", { name: "settings.rightClickPaste" }),
    ).not.toBeChecked();
  });

  it("checking copy-on-select writes it to the store", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    fireEvent.click(
      screen.getByRole("checkbox", { name: "settings.copyOnSelect" }),
    );
    expect(useTerminalSettingsStore.getState().copyOnSelect).toBe(true);
  });

  it("checking right-click paste writes it to the store", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    fireEvent.click(
      screen.getByRole("checkbox", { name: "settings.rightClickPaste" }),
    );
    expect(useTerminalSettingsStore.getState().rightClickPaste).toBe(true);
  });

  it("unchecking copy-on-select writes false back to the store", () => {
    useTerminalSettingsStore.setState({ copyOnSelect: true });
    render(<SettingsDialog open onClose={() => {}} />);
    fireEvent.click(
      screen.getByRole("checkbox", { name: "settings.copyOnSelect" }),
    );
    expect(useTerminalSettingsStore.getState().copyOnSelect).toBe(false);
  });

  it("toggling one behavior leaves the other untouched", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    fireEvent.click(
      screen.getByRole("checkbox", { name: "settings.copyOnSelect" }),
    );
    expect(useTerminalSettingsStore.getState().rightClickPaste).toBe(false);
  });
});

describe("SettingsDialog — password manager auto-lock", () => {
  it("shows the unavailable hint when the vault status is unknown", () => {
    render(<SettingsDialog open onClose={() => {}} />);
    expect(
      screen.getByText("settings.autoLockUnavailable"),
    ).toBeInTheDocument();
  });

  it("mirrors the timeout reported by the password store, in minutes", () => {
    usePasswordStore.setState({
      status: {
        exists: true,
        unlocked: true,
        idleTimeoutSecs: 900,
        secondsUntilLock: 900,
      },
    } as never);
    render(<SettingsDialog open onClose={() => {}} />);
    expect(
      screen.getByText('settings.autoLockCurrent:{"minutes":15}'),
    ).toBeInTheDocument();
  });
});
