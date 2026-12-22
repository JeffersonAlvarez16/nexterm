// features/quickswitcher/QuickSwitcher.test.tsx — palette behavior

import { describe, it, expect, vi, beforeAll } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";
import { QuickSwitcher } from "./QuickSwitcher";
import type { SessionEntry } from "../../stores/sessionStore";
import type { ConnectionProfile } from "../../lib/types";

beforeAll(() => {
	HTMLDialogElement.prototype.showModal = function () {
		this.open = true;
	};
	HTMLDialogElement.prototype.close = function () {
		this.open = false;
	};
	// jsdom implements no layout, so scrolling is a no-op here.
	HTMLElement.prototype.scrollIntoView = () => {};
});

const { mockT } = vi.hoisted(() => ({ mockT: vi.fn((key: string) => key) }));
vi.mock("../../lib/i18n", () => ({ useI18n: () => ({ t: mockT }) }));

const SESSION: SessionEntry = {
	id: "s1",
	profileId: "p1",
	profileName: "Prod DB",
	host: "db.example.com",
	userId: "u1",
	username: "ana",
	port: 22,
	connectedAt: 0,
	state: "connected",
	terminals: [],
	activeTerminalId: null,
};

const PROFILE: ConnectionProfile = {
	id: "p2",
	name: "Staging",
	host: "stg.example.com",
	port: 22,
	users: [
		{
			id: "u2",
			username: "deploy",
			authMethod: { type: "password" },
			isDefault: true,
		},
	],
	tunnels: [],
	createdAt: "2024-01-01T00:00:00.000Z",
	updatedAt: "2024-01-01T00:00:00.000Z",
};

function renderPalette(
	overrides: Partial<React.ComponentProps<typeof QuickSwitcher>> = {},
) {
	const props = {
		open: true,
		sessions: [SESSION],
		profiles: [PROFILE],
		activeSessionId: null,
		onSelectSession: vi.fn(),
		onConnect: vi.fn(),
		onClose: vi.fn(),
		...overrides,
	};
	render(<QuickSwitcher {...props} />);
	return props;
}

function searchbox() {
	return screen.getByRole("searchbox");
}

describe("QuickSwitcher", () => {
	it("lists open sessions and profiles under their section headers", () => {
		renderPalette();
		expect(screen.getByText("Prod DB")).toBeInTheDocument();
		expect(screen.getByText("Staging")).toBeInTheDocument();
		expect(screen.getByText("quickSwitcher.sessions")).toBeInTheDocument();
		expect(screen.getByText("quickSwitcher.profiles")).toBeInTheDocument();
	});

	it("highlights the first row by default", () => {
		renderPalette();
		const options = screen.getAllByRole("option");
		expect(options[0]).toHaveAttribute("aria-selected", "true");
		expect(options[1]).toHaveAttribute("aria-selected", "false");
	});

	it("narrows the list as the query is typed", () => {
		renderPalette();
		fireEvent.change(searchbox(), { target: { value: "stag" } });
		expect(screen.queryByText("Prod DB")).not.toBeInTheDocument();
		expect(screen.getByText("Staging")).toBeInTheDocument();
	});

	it("matches a folder for its profile and open sessions, and restores the origin on Escape", () => {
		const props = {
			open: true,
			sessions: [SESSION],
			profiles: [{ ...PROFILE, id: SESSION.profileId, name: "Database", folder: "Europe" }],
			activeSessionId: null,
			onSelectSession: vi.fn(),
			onConnect: vi.fn(),
			onClose: vi.fn(),
		};
		const renderView = (open: boolean) => <><button>Origin</button><QuickSwitcher {...props} open={open} /></>;
		const { rerender } = render(renderView(false));
		const origin = screen.getByRole("button", { name: "Origin" });
		origin.focus();
		rerender(renderView(true));
		fireEvent.change(searchbox(), { target: { value: "Europe" } });
		expect(screen.getAllByRole("option")).toHaveLength(2);
		fireEvent.keyDown(searchbox(), { key: "Escape" });
		expect(props.onClose).toHaveBeenCalledOnce();
		expect(props.onConnect).not.toHaveBeenCalled();
		expect(props.onSelectSession).not.toHaveBeenCalled();
		rerender(renderView(false));
		expect(origin).toHaveFocus();
	});

	it("does not restore the search origin when selecting the already active session", () => {
		const props = {
			sessions: [SESSION], profiles: [], activeSessionId: SESSION.id,
			onSelectSession: vi.fn(), onConnect: vi.fn(), onClose: vi.fn(),
		};
		const view = (open: boolean) => <><button>Sidebar search</button><QuickSwitcher {...props} open={open} /></>;
		const { rerender } = render(view(false));
		const origin = screen.getByRole("button", { name: "Sidebar search" });
		origin.focus();
		rerender(view(true));
		fireEvent.keyDown(searchbox(), { key: "Enter" });
		rerender(view(false));
		expect(props.onSelectSession).toHaveBeenCalledExactlyOnceWith(SESSION.id);
		expect(origin).not.toHaveFocus();
	});

	it("shows an empty message when nothing matches", () => {
		renderPalette();
		fireEvent.change(searchbox(), { target: { value: "zzzz" } });
		expect(screen.getByText("quickSwitcher.empty")).toBeInTheDocument();
		expect(screen.queryAllByRole("option")).toHaveLength(0);
	});

	it("Enter activates the selected session and closes", () => {
		const props = renderPalette();
		fireEvent.keyDown(searchbox(), { key: "Enter" });
		expect(props.onSelectSession).toHaveBeenCalledWith("s1");
		expect(props.onConnect).not.toHaveBeenCalled();
		expect(props.onClose).toHaveBeenCalledTimes(1);
	});

	it("ArrowDown moves the selection to the profile row", () => {
		const props = renderPalette();
		fireEvent.keyDown(searchbox(), { key: "ArrowDown" });
		expect(screen.getAllByRole("option")[1]).toHaveAttribute(
			"aria-selected",
			"true",
		);
		fireEvent.keyDown(searchbox(), { key: "Enter" });
		expect(props.onConnect).toHaveBeenCalledWith("p2");
	});

	it("ArrowUp from the first row wraps to the last", () => {
		renderPalette();
		fireEvent.keyDown(searchbox(), { key: "ArrowUp" });
		expect(screen.getAllByRole("option")[1]).toHaveAttribute(
			"aria-selected",
			"true",
		);
	});

	it("ArrowDown from the last row wraps to the first", () => {
		renderPalette();
		fireEvent.keyDown(searchbox(), { key: "ArrowDown" });
		fireEvent.keyDown(searchbox(), { key: "ArrowDown" });
		expect(screen.getAllByRole("option")[0]).toHaveAttribute(
			"aria-selected",
			"true",
		);
	});

	it("clicking a row activates it", () => {
		const props = renderPalette();
		fireEvent.click(screen.getByText("Staging"));
		expect(props.onConnect).toHaveBeenCalledWith("p2");
		expect(props.onClose).toHaveBeenCalledTimes(1);
	});

	it("Escape closes without activating anything", () => {
		const props = renderPalette();
		fireEvent.keyDown(searchbox(), { key: "Escape" });
		expect(props.onClose).toHaveBeenCalledTimes(1);
		expect(props.onSelectSession).not.toHaveBeenCalled();
		expect(props.onConnect).not.toHaveBeenCalled();
	});

	it("Enter does nothing when the list is empty", () => {
		const props = renderPalette();
		fireEvent.change(searchbox(), { target: { value: "zzzz" } });
		fireEvent.keyDown(searchbox(), { key: "Enter" });
		expect(props.onSelectSession).not.toHaveBeenCalled();
		expect(props.onClose).not.toHaveBeenCalled();
	});

	it("renders nothing while closed", () => {
		renderPalette({ open: false });
		expect(screen.queryByRole("searchbox")).not.toBeInTheDocument();
	});
});
