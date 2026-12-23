import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import { useSessionStore, type SessionEntry } from "../../stores/sessionStore";
import { installNativeDialog } from "../../test/nativeDialog";
import { ArchiveBrowser, openRemoteArchive } from "./ArchiveBrowser";
import { ArchiveCloseCoordinator, protectArchiveClose } from "./ArchiveCloseCoordinator";
import { RemoteEditCoordinator } from "../sftp/RemoteEditCoordinator";
import { AppExitCoordinator } from "../lifecycle/AppExitCoordinator";
import { useAppExit, type ExitSnapshot, type ExitState } from "../lifecycle/exitModel";
import { UpdateDialog } from "../updater/UpdateDialog";
import { useRemoteEditStore } from "../../stores/remoteEditStore";
import { useUpdateStore } from "../../stores/updateStore";
import { buildDocKey, useEditorStore } from "../../stores/editorStore";
import { currentArchive, updateArchive, type ArchiveView, type Entry, type SaveOutcome } from "./archiveModel";

const { listenExit, stat } = vi.hoisted(() => ({ listenExit: vi.fn(), stat: vi.fn() }));
vi.mock("@tauri-apps/plugin-fs", () => ({ readTextFile: vi.fn(), stat }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenExit }));
vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {} }));
const invoke = vi.mocked(tauriInvoke);
const sessionId = "live-session";
const archiveId = "a1";
const path = "/mock/app.jar";
const entry: Entry = { id:"doc", name:"config", size:512, compressedSize:512, stored:true, signature:false, directory:false, archive:false, ambiguous:false, state:"same", modified:null };
const view = (dirty: boolean): ArchiveView => ({ archiveId, path, name:"app.jar", size:1024, level:{ revision:1, chain:[], signed:false, entries:[entry], changes:dirty ? [{ id:"p", path:["Main.class"], kind:"deleted", size:null }] : [] } });

async function setup(pending: boolean, showUpdater = false) {
  useSessionStore.setState({ sessions: new Map([[sessionId, { id:sessionId, profileId:"p", profileName:"Mock", host:"mock.test", userId:"u", username:"mock", port:22, connectedAt:0, state:"connected", terminals:[], activeTerminalId:null } satisfies SessionEntry]]) });
  render(<I18nProvider><ArchiveCloseCoordinator /><RemoteEditCoordinator /><ArchiveBrowser sessionId={sessionId} />{showUpdater && <UpdateDialog />}<AppExitCoordinator /></I18nProvider>);
  invoke.mockResolvedValueOnce(view(pending));
  await act(async () => openRemoteArchive(sessionId, path));
  expect(screen.getByRole("grid")).toBeVisible();
}
const accept = () => fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name:"Discard and close" }));

let sequence = 0;
beforeEach(() => {
  sequence = 0;
  installNativeDialog();
  vi.resetAllMocks();
  invoke.mockImplementation(async command => {
    if (command === "archive_open") throw new Error("mock the archive view in setup");
    if (["archive_close", "app_exit_work", "app_exit_seen", "app_exit_failure_seen", "app_answer_exit"].includes(command)) return;
    if (command === "app_exit_state") return null;
    throw new Error(`Unexpected IPC command: ${command}`);
  });
  listenExit.mockResolvedValue(vi.fn());
});
afterEach(() => {
  const button = screen.queryByRole("button", { name:"Close archive" });
  if (button) fireEvent.click(button);
  const discards = screen.queryAllByRole("button", { name:"Discard and close" });
  const discard = discards[discards.length - 1];
  if (discard) fireEvent.click(discard);
  cleanup();
  useAppExit.setState({ snapshot: null });
  useRemoteEditStore.setState({ sessions: {}, promptSessionId: null });
  useSessionStore.setState({ sessions: new Map() });
  useEditorStore.setState({ docs:new Map(), activeDocs:new Map() });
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

function exitEvent(snapshot: (Omit<ExitSnapshot, "native"> & { native?: boolean }) | null, restartFailure: ExitState["restartFailure"] = null) {
  const payload: ExitState = { sequence: ++sequence, unknownWork: false, writing: false, snapshot: snapshot ? { native:false, ...snapshot } : null, restartFailure };
  act(() => listenExit.mock.calls[0]![1]({ payload }));
}

it("does not authorize unknown backend work merely because another session was restored", async () => {
  await setup(false);
  act(() => listenExit.mock.calls[0]![1]({ payload:{
    sequence:++sequence, backendWork:true, liveSessions:true,
    snapshot:{ request:{ id:"unknown", kind:"quit" }, phase:"review", native:false, reports:[] }, restartFailure:null,
  } }));
  expect(invoke).not.toHaveBeenCalledWith("app_answer_exit", expect.objectContaining({ allow:true }));
  expect(screen.getByRole("dialog", { name:"Close NexTerm?" })).toHaveTextContent(/cannot verify/i);
});

it("automatically approves only the accounted clean archive and idle SSH session", async () => {
  await setup(false);
  exitEvent({ request:{ id:"known-clean", kind:"quit" }, phase:"review", reports:[] });
  expect(invoke).toHaveBeenCalledWith("app_answer_exit", {
    requestId:"known-clean", allow:true,
    proof:expect.objectContaining({ sessions:[sessionId], archives:[{ id:archiveId, revision:1, pending:false }] }),
  });
  expect(screen.queryByRole("button", { name:"Continue to quit" })).not.toBeInTheDocument();
  exitEvent(null);
});

it.each(["local", "remote"] as const)("reviews an unsaved ordinary %s document and preserves it when cancelled", async source => {
  await setup(false);
  const key = buildDocKey(sessionId, source, "/file.txt");
  act(() => {
    const editor = useEditorStore.getState();
    editor.openDoc({ sessionId, source, path:"/file.txt", name:"file.txt" });
    editor.setContent(key, "unsaved text");
  });
  exitEvent({ request:{ id:"ordinary-editor", kind:"quit" }, phase:"review", reports:[] });
  expect(invoke).not.toHaveBeenCalledWith("app_answer_exit", expect.objectContaining({ allow:true }));
  const dialog = within(screen.getByRole("dialog", { name:"Close NexTerm?" }));
  expect(dialog.getByText(/unsaved text in the file editor/i)).toBeVisible();
  fireEvent.click(dialog.getByRole("button", { name:"Cancel" }));
  expect(invoke).toHaveBeenCalledWith("app_answer_exit", { requestId:"ordinary-editor", allow:false });
  expect(useEditorStore.getState().docs.get(key)?.content).toBe("unsaved text");
});

it.each(["unchanged", "saved after the last poll", "unreadable", "never checked"] as const)("checks an external edit again when leaving: %s", async state => {
  await setup(false);
  let hash = "first";
  const known = invoke.getMockImplementation()!;
  invoke.mockImplementation(async (command, args) => {
    if (command !== "edit_temp_file_sha256") return known(command, args);
    if (state === "unreadable" && hash !== "first") throw new Error("gone");
    return hash;
  });
  stat.mockResolvedValue({ mtime:new Date(1), size:1, birthtime:null, dev:1, ino:1 });
  act(() => useRemoteEditStore.getState().upsertSession({ id:"ext", sessionId, remotePath:"/other", localPath:"/tmp/fixture", fileName:"fixture", dirty:false, syncing:false, lastKnownMtime:null }));
  if (state !== "never checked") {
    const { readLocalVersion } = await import("../sftp/externalVersion");
    const version = await readLocalVersion("/tmp/fixture");
    act(() => useRemoteEditStore.getState().updateMtime("ext", version.mtime, version.key));
  }
  if (state !== "unchanged") hash = "second";
  const request = { id:"quit-external", kind:"quit" } as const;
  await act(async () => { exitEvent({ request, phase:"review", reports:[] }); });
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 20)); });
  const approved = expect.objectContaining({ requestId:request.id, allow:true });
  if (state === "unchanged") {
    expect(invoke).toHaveBeenCalledWith("app_answer_exit", approved);
  } else {
    expect(invoke).not.toHaveBeenCalledWith("app_answer_exit", approved);
    expect(screen.getByRole("dialog", { name:"Close NexTerm?" })).toHaveTextContent(/external editor/i);
  }
  act(() => exitEvent(null));
});

it("reviews one exit ID and cancelling leaves archive drafts and IDs intact", async () => {
  await setup(true);
  invoke.mockResolvedValueOnce({ text:"old", encoding:"utf-8", bom:false, lineEnding:"lf" });
  fireEvent.doubleClick(screen.getByRole("row", { name:/config/ }));
  const editor = await screen.findByRole("textbox", { name:/config/ });
  fireEvent.change(editor, { target:{ value:"unsaved" } });
  const old = currentArchive(sessionId);
  const request = { id:"quit-1", kind:"quit" } as const;
  exitEvent({ request, phase:"review", reports:[] });
  exitEvent({ request, phase:"review", reports:[] });
  expect(screen.getAllByRole("dialog")).toHaveLength(1);
  expect(invoke).not.toHaveBeenCalledWith("archive_close", { archiveId });
  expect(invoke).not.toHaveBeenCalledWith("app_answer_exit", expect.anything());
  invoke.mockResolvedValueOnce(undefined);
  fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name:"Cancel" }));
  expect(invoke).toHaveBeenCalledWith("app_answer_exit", { requestId: "quit-1", allow:false });
  exitEvent(null);
  expect(currentArchive(sessionId)).toBe(old);
  expect(screen.getByRole("textbox", { name:/config/ })).toHaveValue("unsaved");
});

it("hides Review when native takes ownership and ignores an out-of-order old snapshot", async () => {
  await setup(true);
  const old = { request:{ id:"old", kind:"quit" as const }, phase:"review" as const, native:false, reports:[] };
  exitEvent(old);
  expect(screen.getByRole("dialog", { name:"Close NexTerm?" })).toBeVisible();
  const oldSequence = sequence;
  exitEvent({ ...old, native:true, request:{ ...old.request, id:"native" } });
  act(() => listenExit.mock.calls[0]![1]({ payload:{ sequence:oldSequence, unknownWork:false, writing:false, snapshot:old, restartFailure:null } }));
  expect(screen.queryByRole("dialog", { name:"Close NexTerm?" })).not.toBeInTheDocument();
  expect(invoke).not.toHaveBeenCalledWith("app_answer_exit", expect.anything());
  exitEvent(null);
});

it("waits for an external editor sync, then reviews the finished archive save before an update can install", async () => {
  await setup(true);
  act(() => useRemoteEditStore.setState({ sessions: { ext:{ id:"ext", sessionId, remotePath:"/other", localPath:"/tmp/editor-fixture", fileName:"editor-fixture", dirty:true, syncing:true, lastKnownMtime:null } } }));
  const record = currentArchive(sessionId)!;
  act(() => updateArchive(sessionId, record.token, { activity:{ id:"save", kind:"save" } }));
  const request = { id:"update-1", kind:"restart" } as const;
  exitEvent({ request, phase:"review", reports:[] });
  const review = within(screen.getByRole("dialog"));
  expect(review.getByRole("button", { name:"Continue to update and restart" })).toBeDisabled();
  expect(invoke).not.toHaveBeenCalledWith("sftp_cancel_transfer", expect.anything());
  act(() => useRemoteEditStore.getState().markSyncing("ext", false));
  invoke.mockResolvedValueOnce(undefined);
  fireEvent.click(review.getByRole("button", { name:"Continue to update and restart" }));
  expect(invoke).toHaveBeenCalledWith("app_answer_exit", { requestId:"update-1", allow:true, confirmed:true });
  exitEvent({ request, phase:"draining", reports:[] });
  expect(screen.getByRole("dialog")).toHaveTextContent(/waiting for archive saves/i);
  expect(invoke).not.toHaveBeenCalledWith("app_finish_exit", expect.anything());
  act(() => updateArchive(sessionId, record.token, { activity:undefined }));
  exitEvent({ request, phase:"ready", reports:[{ transferId:"save", outcome:"uncertain", detail:"reply lost", paths:[path,"/srv/current.jar","/srv/stage","/srv/backup"] }] });
  const ready = within(screen.getByRole("dialog"));
  expect(ready.getByText("reply lost")).toBeVisible();
  expect(ready.getByText("/srv/current.jar")).toBeVisible();
  expect(invoke).not.toHaveBeenCalledWith("app_finish_exit", expect.anything());
  invoke.mockResolvedValueOnce(undefined);
  fireEvent.click(ready.getByRole("button", { name:"Continue to update and restart" }));
  expect(invoke).toHaveBeenCalledWith("app_finish_exit", { requestId:"update-1" });
  exitEvent(null);
});

it("reconciles a native restart failure on reconnect and can open another archive and quit", async () => {
  await setup(true, true);
  const request = { id:"native-restart", kind:"restart" } as const;
  act(() => useUpdateStore.getState().setStatus("installing"));
  exitEvent({ request, phase:"draining", reports:[] });
  exitEvent(null, { id:request.id, message:"installer refused", archiveIds:[archiveId] });
  expect(useUpdateStore.getState().status).toBe("error");
  expect(screen.getByText("installer refused")).toBeVisible();
  expect(currentArchive(sessionId)?.lost).toBe(true);
  fireEvent.click(screen.getByRole("button", { name:"Later" }));
  invoke.mockResolvedValueOnce({ ...view(false), archiveId:"new-archive" });
  await act(async () => openRemoteArchive(sessionId, path));
  expect(currentArchive(sessionId)?.view?.archiveId).toBe("new-archive");
  exitEvent({ request:{ id:"next-quit", kind:"quit" }, phase:"review", reports:[] });
  expect(invoke).toHaveBeenCalledWith("app_answer_exit", expect.objectContaining({ requestId:"next-quit", allow:true, proof:expect.anything() }));
  useUpdateStore.getState().reset();
});

it("shows a completed save in exit Review without warning that saved changes will be lost", async () => {
  await setup(true);
  const record = currentArchive(sessionId)!;
  act(() => updateArchive(sessionId, record.token, { activity:{ id:"save", kind:"save" } }));
  exitEvent({ request:{ id:"quit-save", kind:"quit" }, phase:"review", reports:[] });
  act(() => updateArchive(sessionId, record.token, {
    activity:undefined, level:view(false).level,
    save:{ attempt:"save", result:{ outcome:"saved", path, backupPath:"/srv/review.bak", view:view(false) }, flags:{ allowMetadataChange:false, allowRemoteChange:false }, review:false },
  }));
  const dialog = screen.getByRole("dialog");
  expect(within(dialog).getByText("/srv/review.bak")).toBeVisible();
  expect(dialog).toHaveTextContent(/restart the application/i);
  expect(dialog).not.toHaveTextContent(/will be lost/i);
});

const closeResults: SaveOutcome[] = [
  { outcome:"saved", path, backupPath:"/srv/original.bak", view:view(false) },
  { outcome:"uncertain", detail:"rename unknown", paths:["/srv/original.jar", "/srv/stage", "/srv/original.bak"] },
  { outcome:"failed", reason:"io", detail:"write failed", paths:["/srv/original.jar", "/srv/stage"] },
];
it.each(closeResults)("shows the $outcome result and every path when the save finishes in the close dialog", async (result) => {
  await setup(true);
  const record = currentArchive(sessionId)!;
  invoke.mockResolvedValueOnce(undefined);
  act(() => {
    updateArchive(sessionId, record.token, { activity:{ id:"save", kind:"save" } });
    protectArchiveClose("session", vi.fn(), sessionId);
  });
  expect(screen.getByRole("dialog")).toHaveTextContent(/waiting/i);
  act(() => updateArchive(sessionId, record.token, {
    activity:undefined,
    level:result.outcome === "saved" ? result.view.level : record.level,
    save:{ attempt:"save", result, flags:{ allowMetadataChange:false, allowRemoteChange:false }, review:false },
    // The model keeps an uncertain result apart until the user dismisses it.
    ...(result.outcome === "uncertain" && { uncertainSave:{ detail:result.detail, paths:result.paths } }),
  }));
  const dialog = screen.getByRole("dialog");
  if (result.outcome === "saved") {
    expect(dialog).toHaveTextContent(/archive saved/i);
    expect(dialog).toHaveTextContent(/restart the application/i);
    expect(dialog).not.toHaveTextContent(/will be lost/i);
    expect(within(dialog).getByText(result.backupPath)).toBeVisible();
  } else if (result.outcome === "uncertain" || result.outcome === "failed") {
    expect(dialog).toHaveTextContent(result.detail);
    for (const p of result.paths) expect(within(dialog).getByText(p)).toBeVisible();
  }
  fireEvent.click(within(dialog).getByRole("button", { name:"Cancel" }));
});

it("still shows the paths of an earlier uncertain save after a later successful one", async () => {
  await setup(true);
  const record = currentArchive(sessionId)!;
  act(() => {
    updateArchive(sessionId, record.token, {
      level:view(false).level,
      uncertainSave:{ detail:"rename unknown", paths:["/srv/stage"] },
      save:{ attempt:"later", result:{ outcome:"saved", path, backupPath:"/srv/later.bak", view:view(false) }, flags:{ allowMetadataChange:false, allowRemoteChange:false }, review:false },
    });
    protectArchiveClose("session", vi.fn(), sessionId);
  });
  const dialog = within(screen.getByRole("dialog"));
  expect(dialog.getByText("rename unknown")).toBeVisible();
  expect(dialog.getByText("/srv/stage")).toBeVisible();
  fireEvent.click(dialog.getByRole("button", { name:"Cancel" }));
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
