import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import { useSessionStore, type SessionEntry } from "../../stores/sessionStore";
import { installNativeDialog } from "../../test/nativeDialog";
import { ArchiveBrowser, openRemoteArchive } from "./ArchiveBrowser";
import { ArchiveCloseCoordinator, protectArchiveClose } from "./ArchiveCloseCoordinator";
import { RemoteEditCoordinator } from "../sftp/RemoteEditCoordinator";

const { closeRequested, closeWindow } = vi.hoisted(() => ({ closeRequested: vi.fn(), closeWindow: vi.fn() }));
vi.mock("@tauri-apps/api/window", () => ({ getCurrentWindow: () => ({ onCloseRequested: closeRequested, close: closeWindow }) }));
vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {} }));
const invoke = vi.mocked(tauriInvoke);
const sessionId = "live-session";
const archiveId = "a1";
const path = "/mock/app.jar";
const entry = { id:"doc", name:"config", size:512, directory:false, archive:false, ambiguous:false, state:"same", modified:null };
const view = (dirty: boolean) => ({ archiveId, path, name:"app.jar", size:1024, level:{ revision:1, chain:[], signed:false, entries:[entry], changes:dirty ? [{ id:"p", path:["Main.class"], kind:"deleted", size:null }] : [] } });

async function setup(pending: boolean) {
  invoke.mockResolvedValueOnce(view(pending));
  useSessionStore.setState({ sessions: new Map([[sessionId, { id:sessionId, profileId:"p", profileName:"Mock", host:"mock.test", userId:"u", username:"mock", port:22, connectedAt:0, state:"connected", terminals:[], activeTerminalId:null } satisfies SessionEntry]]) });
  render(<I18nProvider><ArchiveCloseCoordinator /><RemoteEditCoordinator /><ArchiveBrowser sessionId={sessionId} /></I18nProvider>);
  await act(async () => openRemoteArchive(sessionId, path));
  expect(screen.getByRole("grid")).toBeVisible();
}
const accept = () => fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name:"Discard and close" }));

beforeEach(() => {
  installNativeDialog();
  vi.resetAllMocks();
  invoke.mockImplementation(async command => {
    if (command === "archive_close") return;
    throw new Error(`Unexpected IPC command: ${command}`);
  });
  closeRequested.mockResolvedValue(vi.fn());
  closeWindow.mockResolvedValue(undefined);
});
afterEach(() => {
  const button = screen.queryByRole("button", { name:"Close archive" });
  if (button) fireEvent.click(button);
  const discards = screen.queryAllByRole("button", { name:"Discard and close" });
  const discard = discards[discards.length - 1];
  if (discard) fireEvent.click(discard);
  cleanup();
  useSessionStore.setState({ sessions: new Map() });
});

it("protects session closure even when only the inner text editor has unapplied changes", async () => {
  await setup(false);
  invoke.mockResolvedValueOnce({ text:"old", encoding:"utf-8", bom:false, lineEnding:"lf" });
  fireEvent.doubleClick(screen.getByRole("row", { name:/config/ }));
  const editor = await screen.findByRole("textbox", { name:/config/ });
  fireEvent.change(editor, { target:{ value:"new" } });
  const disconnect = vi.fn();
  act(() => { if (!protectArchiveClose("session", disconnect, sessionId)) disconnect(); });
  expect(disconnect).not.toHaveBeenCalled();
  expect(screen.getByRole("dialog", { name:"Close this SSH session?" })).toBeVisible();
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name:"Cancel" }));
  expect(editor).toHaveValue("new");
  act(() => protectArchiveClose("session", disconnect, sessionId));
  invoke.mockResolvedValueOnce(undefined);
  accept();
  expect(disconnect).toHaveBeenCalledOnce();
  expect(invoke).toHaveBeenCalledWith("archive_close", { archiveId });
});

it("prevents native window closure while archive edits are pending and resumes only after confirmation", async () => {
  await setup(true);
  const preventDefault = vi.fn();
  act(() => closeRequested.mock.calls[0]![0]({ preventDefault }));
  expect(preventDefault).toHaveBeenCalledOnce();
  expect(closeWindow).not.toHaveBeenCalled();
  expect(screen.getByRole("dialog", { name:"Close NexTerm?" })).toBeVisible();
  invoke.mockResolvedValueOnce(undefined);
  accept();
  expect(closeWindow).toHaveBeenCalledOnce();
  expect(invoke).toHaveBeenCalledWith("archive_close", { archiveId });
});

it("explains that session loss discards pending changes and ignores a late entry revision", async () => {
  await setup(true);
  let complete!: (value: unknown) => void;
  invoke.mockImplementationOnce(() => new Promise(resolve => { complete = resolve; }));
  fireEvent.doubleClick(screen.getByRole("row", { name:/config/ }));
  act(() => useSessionStore.getState().updateSessionState(sessionId, "disconnected"));
  expect(screen.getByRole("dialog", { name:"Archive session lost" })).toHaveTextContent(/pending archive changes.*are gone/i);
  await act(async () => complete({ text:"late", encoding:"utf-8", bom:false, lineEnding:"lf" }));
  expect(screen.queryByRole("grid")).toBeNull();
  expect(screen.queryByRole("textbox")).toBeNull();
  expect(invoke).not.toHaveBeenCalledWith("archive_save", expect.anything());
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name:"Close" }));
});
