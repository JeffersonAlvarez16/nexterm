import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import { open } from "@tauri-apps/plugin-dialog";
import { copyText } from "../../lib/clipboard";
import { useGlobalShortcuts, QUICK_SWITCHER_EVENT } from "../../lib/useGlobalShortcuts";
import { escapeNativeDialog, installNativeDialog } from "../../test/nativeDialog";
import { ArchiveBrowser, openRemoteArchive } from "./ArchiveBrowser";

vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class { onmessage = () => {}; } }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
vi.mock("../../lib/clipboard", () => ({ copyText: vi.fn() }));

const invoke = vi.mocked(tauriInvoke);
const nativeOpen = vi.mocked(open);
const path = "/srv/app.jar";
const a = "archive-1";
const entry = (id: string, name: string, props = {}) => ({ id, name, directory: false, size: 1024, compressedSize: 300, stored: false, modified: "2024-07-02T09:00:00Z", signature: false, archive: false, ambiguous: false, state: "same", ...props });
const rootEntries = [entry("class", "Main.class"), entry("lib", "lib/dep.jar", { archive: true }), entry("cfg", "config/app.properties"), entry("amb", "shared.bin", { ambiguous: true }), entry("root", "z-root.txt")];
const change = (id: string, names: string[], kind = "changed") => ({ id, path: names, kind, size: 1024 });
const staged = [change("c1", ["lib/dep.jar", "a.conf"]), change("c2", ["Main.class"], "deleted")];
const level = (overrides = {}) => ({ revision: 1, chain: [], signed: false, entries: rootEntries, changes: [], ...overrides });
const view = (overrides = {}) => ({ archiveId: a, name: "app.jar", path, size: 98765, level: level(overrides) });
let id: string;
let serial = 0;
const calls = (name: string) => invoke.mock.calls.filter(([command]) => command === name).map(([, args]) => args);
const click = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));
const row = (name: string | RegExp) => screen.getByRole("row", { name });
const double = (name: string | RegExp) => fireEvent.doubleClick(row(name));
const dialog = () => screen.getByRole("dialog");
const confirm = (name: string | RegExp) => fireEvent.click(within(dialog()).getByRole("button", { name }));
function Shortcuts() { useGlobalShortcuts(); return null; }
function launch() {
  render(<I18nProvider><Shortcuts /><button onClick={() => openRemoteArchive(id, path)}>Launch from Files</button><ArchiveBrowser sessionId={id} /></I18nProvider>);
  click("Launch from Files");
}
async function ready(overrides = {}) {
  invoke.mockResolvedValueOnce(view(overrides));
  launch();
  await screen.findByRole("grid", { name: "Archive contents" });
}
function deferred() {
  let resolve!: (result: unknown) => void;
  const promise = new Promise((done) => { resolve = done; });
  return { promise, resolve };
}

beforeEach(() => {
  installNativeDialog();
  invoke.mockReset().mockImplementation(async command => {
    if (command === "archive_close") return;
    throw new Error(`Unexpected IPC command: ${command}`);
  });
  nativeOpen.mockReset();
  vi.mocked(copyText).mockReset().mockResolvedValue(undefined);
  id = `s-${++serial}`;
});
afterEach(() => cleanup());

describe("archive browser against mocked IPC", () => {
  it("opens with a transfer, lists folders first and filters the whole virtualized level of 20,000 entries", async () => {
    await ready({ entries: [...rootEntries, ...Array.from({length: 19994}, (_, i) => entry(`x${i}`, `z-row-${i}.txt`)), entry("deep", "log/file19994.txt")] });
    expect(calls("archive_open")).toEqual([{ sessionId: id, path, transferId: expect.any(String), onProgress: expect.any(Object) }]);
    expect(screen.getAllByRole("row")[1]).toHaveTextContent("config");
    expect(row(/Main.class/)).toHaveTextContent("1.0 KB");
    expect(row(/Main.class/)).toHaveTextContent(/2024/);
    const grid = screen.getByRole("grid");
    expect(grid).toHaveAttribute("aria-rowcount", "20001");
    expect(screen.getAllByRole("row").length).toBeLessThan(100);
    fireEvent.keyDown(grid, { key: "End" });
    const last = row(/z-row-19993.txt/);
    expect(last).toHaveAttribute("id", grid.getAttribute("aria-activedescendant"));
    expect(screen.getAllByRole("row").length).toBeLessThan(100);
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "file19994" } });
    expect(row(/log\/file19994.txt/)).toBeVisible();
    expect(screen.queryByRole("row", { name: /Main.class/ })).not.toBeInTheDocument();
    fireEvent.change(screen.getByRole("searchbox"), { target: { value: "does-not-exist" } });
    expect(screen.getByText("No entries match the filter.")).toBeVisible();
  });

  it("navigates folders and a nested library by breadcrumb, arrows, Enter and Backspace and restores focus", async () => {
    await ready();
    double(/^lib/);
    invoke.mockResolvedValueOnce(level({ chain: ["lib"], entries: [entry("in", "conf/a.conf")] }));
    const grid = screen.getByRole("grid");
    fireEvent.keyDown(grid, { key: "ArrowDown" });
    fireEvent.keyDown(grid, { key: "Enter" });
    await screen.findByRole("button", { name: "dep.jar" });
    expect(calls("archive_level")).toEqual([{ archiveId: a, chain: ["lib"] }]);
    double(/^conf/);
    expect(screen.getByRole("button", { name: "conf" })).toBeVisible();
    fireEvent.keyDown(grid, { key: "Backspace" });
    expect(row(/^conf/)).toHaveAttribute("id", grid.getAttribute("aria-activedescendant"));
    invoke.mockResolvedValueOnce(level());
    click("app.jar");
    await screen.findByRole("row", { name: /dep.jar/ });
    expect(grid).toHaveFocus();
    expect(row(/dep.jar/)).toHaveAttribute("id", grid.getAttribute("aria-activedescendant"));
  });

  it("opens only backend-confirmed text, keeps CRLF and stages it with Ctrl+S without saving the remote archive", async () => {
    await ready();
    double(/^config/);
    invoke.mockResolvedValueOnce({ text:"hello=world\r\nfoo=bar", encoding:"utf-8", bom:true, lineEnding:"crlf" });
    double(/app.properties/);
    const editor = await screen.findByRole("textbox", { name: /app.properties/ });
    expect(calls("archive_read_text")).toEqual([{ archiveId: a, chain: [], entryId: "cfg", encoding: "utf-8" }]);
    expect(editor).toHaveValue("hello=world\nfoo=bar");
    fireEvent.change(editor, { target: { value: "hello=earth\nfoo=bar" } });
    invoke.mockResolvedValueOnce(level({ revision: 2, changes: [change("c", ["config/app.properties"])], entries: [entry("cfg2", "config/app.properties", { state: "changed" })] }));
    fireEvent.keyDown(editor, { key: "s", ctrlKey: true });
    expect(await screen.findByText("config/app.properties", { selector: "li span" })).toBeVisible();
    expect(calls("archive_write_text")).toEqual([{ archiveId: a, chain: [], entryId: "cfg", text: "hello=earth\r\nfoo=bar", encoding: "utf-8" }]);
    expect(calls("archive_save")).toHaveLength(0);
    click("Close editor");
    expect(row(/app.properties/)).toHaveTextContent("Changed");
    expect(row(/app.properties/)).toHaveAttribute("id", screen.getByRole("grid").getAttribute("aria-activedescendant"));
  });

  it.each(["app.properties", "z-root.txt"])("offers explicit Latin-1 after not_utf8 for %s", async (name) => {
    await ready();
    if (name.endsWith("properties")) double(/^config/);
    invoke.mockRejectedValueOnce({ code: "not_utf8" });
    double(new RegExp(name));
    await screen.findByRole("dialog");
    const latin = within(dialog()).getByRole("checkbox", { name: "Latin-1" });
    expect((latin as HTMLInputElement).checked).toBe(name.endsWith("properties"));
    expect(calls("archive_read_text")).toHaveLength(1);
    if (!(latin as HTMLInputElement).checked) fireEvent.click(latin);
    invoke.mockResolvedValueOnce({ text:"olá", encoding:"latin-1", bom:false, lineEnding:"lf" });
    confirm("Open as text");
    expect(await screen.findByRole("textbox", { name: new RegExp(name) })).toHaveValue("olá");
    expect(calls("archive_read_text")[1]).toMatchObject({ encoding: "latin-1" });
    expect(screen.getByText("Latin-1", { selector: ".editor-source-badge" })).toBeVisible();
  });

  it.each([["binary", /binary file/i], ["text_limit", /too large to edit/i], ["wire_new_code", /wire_new_code/]])("explains %s and does not open a text editor", async (code, message) => {
    await ready();
    invoke.mockRejectedValueOnce({ code });
    double(/Main.class/);
    expect(await screen.findByText(message)).toBeVisible();
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Replace" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Extract" })).toBeEnabled();
  });

  it("adds native files and retries a duplicate only with explicit permission, then replaces by current revision ID", async () => {
    await ready();
    nativeOpen.mockResolvedValueOnce(["/tmp/new.txt"]);
    invoke.mockRejectedValueOnce({ code:"duplicate_name" });
    click("Add files");
    await screen.findByRole("dialog");
    expect(calls("archive_add")).toEqual([{ archiveId:a, chain:[], folder:"", localPaths:["/tmp/new.txt"], replaceExisting:false }]);
    expect(within(dialog()).getByRole("button", { name:"Cancel" })).toHaveFocus();
    invoke.mockResolvedValueOnce(level({ revision:2, changes:[change("c", ["new.txt"], "added")], entries:[entry("new2", "new.txt", { state:"added" })] }));
    confirm("Replace existing files");
    await screen.findByRole("row", { name: /new.txt.*Added/ });
    expect(calls("archive_add")[1]).toMatchObject({ replaceExisting: true });
    nativeOpen.mockResolvedValueOnce("/tmp/replace.txt");
    invoke.mockResolvedValueOnce(level({ revision:3 }));
    fireEvent.contextMenu(row(/new.txt/));
    fireEvent.click(within(screen.getByRole("menu")).getByRole("menuitem", { name: "Replace" }));
    await waitFor(() => expect(calls("archive_replace")).toEqual([{ archiveId:a, chain:[], entryId:"new2", localPath:"/tmp/replace.txt" }]));
    expect(calls("archive_save")).toHaveLength(0);
  });

  it("blocks ambiguous entries and confirms keyboard deletion of selected folders and files", async () => {
    await ready();
    double(/shared.bin/);
    expect(await screen.findByText(/more than one entry has this name/i)).toBeVisible();
    expect(screen.getByRole("button", { name:"Replace" })).toBeDisabled();
    fireEvent.click(row(/^config/));
    fireEvent.click(row(/Main.class/), { ctrlKey:true });
    fireEvent.keyDown(screen.getByRole("grid"), { key:"Delete" });
    expect(dialog()).toHaveAttribute("aria-modal", "true");
    confirm("Cancel");
    expect(calls("archive_delete")).toHaveLength(0);
    expect(screen.getByRole("grid")).toHaveFocus();
    fireEvent.keyDown(screen.getByRole("grid"), { key:"Delete" });
    invoke.mockResolvedValueOnce(level({ revision:2, changes:staged }));
    confirm("Delete selected");
    await screen.findByText("Main.class", { selector:"li span" });
    expect(calls("archive_delete")).toEqual([{ archiveId:a, chain:[], entryIds:["class"], folders:["config"] }]);
  });

  it("extracts a multi-selection through the native directory picker without silently overwriting and reports skipped files", async () => {
    await ready();
    fireEvent.click(row(/^config/));
    fireEvent.click(row(/Main.class/), { metaKey:true });
    nativeOpen.mockResolvedValueOnce("/tmp/out");
    invoke.mockResolvedValueOnce({ written:1, skipped:[{ name:"Main.class", code:"duplicate_name" }] });
    click("Extract");
    expect(await screen.findByText("1 extracted.")).toBeVisible();
    expect(screen.getByText(/Main.class.*already exists/)).toBeVisible();
    expect(nativeOpen).toHaveBeenCalledWith(expect.objectContaining({ directory:true, multiple:false }));
    expect(calls("archive_extract")).toEqual([{ archiveId:a, chain:[], entryIds:["class"], folders:["config"], destination:"/tmp/out", overwrite:false }]);
  });

  it("lists changes across levels, undoes individually and discards all without saving", async () => {
    await ready({ changes:staged });
    expect(screen.getByText("lib/dep.jar › a.conf")).toBeVisible();
    expect(screen.getByText("Nothing is sent to the server until you save the archive.")).toBeVisible();
    invoke.mockResolvedValueOnce(level({ revision:2, changes:[staged[1]] }));
    click("Undo lib/dep.jar › a.conf");
    await waitFor(() => expect(screen.queryByText("lib/dep.jar › a.conf")).not.toBeInTheDocument());
    expect(calls("archive_revert")).toEqual([{ archiveId:a, changeId:"c1" }]);
    click("Discard all");
    invoke.mockResolvedValueOnce(level({ revision:3 }));
    confirm("Discard all");
    expect(await screen.findByText("No pending changes.")).toBeVisible();
    expect(calls("archive_discard")).toEqual([{ archiveId:a }]);
    expect(calls("archive_save")).toHaveLength(0);
  });

  it("summarizes the signed save, blocks global shortcuts, saves once, shows progress and a copyable backup and restart notice", async () => {
    await ready({ changes:staged, signed:true });
    const global = vi.fn();
    window.addEventListener(QUICK_SWITCHER_EVENT, global, { once:true });
    fireEvent.keyDown(screen.getByRole("grid"), { key:"s", metaKey:true });
    expect(within(dialog()).getByText(/Changes to write to the server: 2\./)).toBeVisible();
    expect(within(dialog()).getByText(/backup copy.*next to the original/)).toBeVisible();
    expect(within(dialog()).getByText(/invalidates its signature/)).toBeVisible();
    fireEvent.keyDown(dialog(), { key:"k", code:"KeyK", ctrlKey:true, metaKey:true });
    expect(global).not.toHaveBeenCalled();
    window.removeEventListener(QUICK_SWITCHER_EVENT, global);
    const save = deferred();
    invoke.mockReturnValueOnce(save.promise);
    const saveButton = within(dialog()).getByRole("button", { name:"Save archive" });
    act(() => { saveButton.click(); saveButton.click(); });
    expect(calls("archive_save")).toHaveLength(1);
    const args = calls("archive_save")[0]!;
    act(() => (args.onProgress as { onmessage: (event: unknown) => void }).onmessage({event:"progress",data:{transferId:args.transferId,bytesTransferred:25,totalBytes:100}}));
    expect(screen.getByRole("progressbar")).toHaveAttribute("value", "25");
    await act(async () => { save.resolve({ outcome:"saved", path, backupPath:"/srv/app.jar.bak", view:view({revision:2}) }); });
    expect(screen.getByText("/srv/app.jar.bak")).toBeVisible();
    expect(screen.getByText(/restart the application to load the change/i)).toBeVisible();
    click("Copy backup path");
    expect(copyText).toHaveBeenCalledWith("/srv/app.jar.bak");
  });

  it("warns when a changed inner library was signed even if its signature entry is staged for deletion", async () => {
    await ready();
    double(/^lib/);
    const signature = entry("sig", "SIGNATURE.SF", { signature: true });
    invoke.mockResolvedValueOnce(level({ chain:["lib"], signed:true, entries:[signature] }));
    double(/dep.jar/);
    fireEvent.click(await screen.findByRole("row", { name:/SIGNATURE.SF/ }));
    click("Delete");
    invoke.mockResolvedValueOnce(level({ chain:["lib2"], revision:2, signed:false, entries:[], changes:[change("sig-delete", ["lib/dep.jar", "SIGNATURE.SF"], "deleted")] }));
    confirm("Delete selected");
    await screen.findByText("lib/dep.jar › SIGNATURE.SF");
    click("Save archive");
    expect(within(dialog()).getByText(/invalidates its signature/)).toBeVisible();
    expect(calls("archive_save")).toHaveLength(0);
  });

  it.each([
    ["structure", /invalid or damaged/], ["multiple_ends", /end records/], ["overlap", /entry ranges overlap/i],
    ["header_mismatch", /headers disagree/], ["size_mismatch", /size.*does not match/], ["crc_mismatch", /integrity check/],
    ["total_limit", /expansion limit/], ["unsupported_flags", /unsupported options/], ["unsafe_name", /cannot be used safely/],
    ["name_collision", /same path/], ["missing_entry", /no longer exists/], ["is_directory", /folder, not a file/],
    ["conflicting_change", /conflict with each other/], ["invalid_date", /invalid date/], ["verification", /could not be verified/],
    ["compression", /compression error/],
  ])("gives a specific localized explanation of engine code %s without opening or saving", async (code, message) => {
    invoke.mockRejectedValueOnce({ code });
    launch();
    expect(await screen.findByRole("alert")).toHaveTextContent(message);
    expect(screen.queryByRole("grid")).not.toBeInTheDocument();
    expect(calls("archive_save")).toHaveLength(0);
  });

  it("requires separate default-safe confirmations for remote and metadata changes and preserves flags on retry", async () => {
    await ready({ changes:staged });
    click("Save archive");
    invoke.mockResolvedValueOnce({ outcome:"remoteChanged" });
    confirm("Save archive");
    expect(await screen.findByRole("dialog", { name:"Server file changed" })).toBeVisible();
    expect(within(dialog()).getByRole("button", { name:"Cancel" })).toHaveFocus();
    invoke.mockResolvedValueOnce({ outcome:"metadataChange", detail:"chown denied" });
    confirm("Replace server version");
    expect(await screen.findByRole("dialog", { name:"File metadata would change" })).toBeVisible();
    expect(within(dialog()).getByText("chown denied")).toBeVisible();
    expect(within(dialog()).getByRole("button", { name:"Cancel" })).toHaveFocus();
    invoke.mockResolvedValueOnce({ outcome:"cancelled" });
    confirm("Save without keeping metadata");
    expect(await screen.findByText("Save cancelled.")).toBeVisible();
    expect(calls("archive_save").map(args => [args?.allowRemoteChange, args?.allowMetadataChange])).toEqual([[false,false],[true,false],[true,true]]);
    expect(screen.queryByText(/Restart the application/)).not.toBeInTheDocument();
    expect(screen.getByText("lib/dep.jar › a.conf")).toBeVisible();
  });

  it.each([["permission", /permission/], ["space", /space/], ["io", /I\/O/]])("keeps pending work when save fails for %s", async (reason, message) => {
    await ready({ changes:staged });
    click("Save archive");
    invoke.mockResolvedValueOnce({ outcome:"failed", reason, detail:"server detail", paths:[path] });
    confirm("Save archive");
    expect(await screen.findByText(message)).toBeVisible();
    expect(screen.getByText("server detail")).toBeVisible();
    expect(screen.getByText("lib/dep.jar › a.conf")).toBeVisible();
    expect(screen.queryByText(/Restart the application/)).not.toBeInTheDocument();
  });

  it("reconfirms repeat conflicts, retains recovery backup paths, and waits on close during save", async () => {
    await ready({ changes:staged });
    click("Save archive");
    invoke.mockResolvedValueOnce({ outcome:"remoteChanged", backupPath:"/srv/first.bak" });
    confirm("Save archive");
    expect(await within(await screen.findByRole("dialog")).findByText("/srv/first.bak")).toBeVisible();
    invoke.mockResolvedValueOnce({ outcome:"remoteChanged", backupPath:"/srv/second.bak" });
    confirm("Replace server version");
    expect(await within(await screen.findByRole("dialog")).findByText("/srv/second.bak")).toBeVisible();
    expect(calls("archive_save")).toHaveLength(2);
    expect(within(dialog()).getByRole("button", { name:"Cancel" })).toHaveFocus();
    invoke.mockResolvedValueOnce({ outcome:"metadataChange", detail:"first mode" });
    confirm("Replace server version");
    expect(await within(await screen.findByRole("dialog")).findByText("first mode")).toBeVisible();
    invoke.mockResolvedValueOnce({ outcome:"metadataChange", detail:"second mode" });
    confirm("Save without keeping metadata");
    expect(await within(await screen.findByRole("dialog")).findByText("second mode")).toBeVisible();
    expect(calls("archive_save")).toHaveLength(4);
    expect(within(dialog()).getByRole("button", { name:"Cancel" })).toHaveFocus();
    const save = deferred();
    invoke.mockReturnValueOnce(save.promise).mockResolvedValueOnce(undefined);
    confirm("Save without keeping metadata");
    click("Close archive");
    expect(calls("sftp_cancel_transfer")).toEqual([{ sessionId:id, transferId:calls("archive_save")[4]?.transferId }]);
    expect(calls("archive_close")).toHaveLength(0);
    await act(async () => { save.resolve({ outcome:"cancelled", backupPath:"/srv/cancelled.bak" }); });
    expect(screen.getByText("/srv/cancelled.bak")).toBeVisible();
    expect(screen.getByText(/may no longer exist elsewhere/)).toBeVisible();
    expect(calls("archive_close")).toHaveLength(0);
  });

  it("cancels by the save transfer ID and reports uncertain with paths, never success", async () => {
    await ready({ changes:staged });
    click("Save archive");
    const save = deferred();
    invoke.mockReturnValueOnce(save.promise).mockResolvedValueOnce(undefined);
    confirm("Save archive");
    click("Cancel transfer");
    expect(calls("sftp_cancel_transfer")).toEqual([{ sessionId:id, transferId: calls("archive_save")[0]?.transferId }]);
    await act(async () => { save.resolve({ outcome:"uncertain", paths:["/srv/original", "/srv/backup"], detail:"connection dropped" }); });
    expect(screen.getByText(/could not verify/)).toBeVisible();
    expect(screen.getByText("/srv/original")).toBeVisible();
    expect(screen.getByText("/srv/backup")).toBeVisible();
    expect(screen.queryByText(/Restart the application/)).not.toBeInTheDocument();
  });

  it("protects a dirty text tab and a pending archive view and Escape never discards", async () => {
    await ready({ changes:staged });
    invoke.mockResolvedValueOnce({ text:"old", encoding:"utf-8", bom:false, lineEnding:"lf" });
    double(/z-root.txt/);
    const editor = await screen.findByRole("textbox", { name:/z-root.txt/ });
    fireEvent.change(editor, { target: { value:"new" } });
    click("Close editor");
    act(() => escapeNativeDialog(dialog() as HTMLDialogElement));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(editor).toHaveValue("new");
    click("Close archive");
    confirm("Cancel");
    expect(calls("archive_close")).toHaveLength(0);
    expect(editor).toHaveValue("new");
    click("Close archive");
    confirm("Discard and close");
    expect(calls("archive_close")).toEqual([{ archiveId:a }]);
    expect(screen.queryByRole("textbox")).not.toBeInTheDocument();
  });

  it("ignores a late open and its events after closing and cleans up the backend handle", async () => {
    const opened = deferred();
    invoke.mockReturnValueOnce(opened.promise);
    launch();
    click("Close archive");
    expect(screen.queryByRole("grid")).not.toBeInTheDocument();
    await act(async () => { opened.resolve(view()); });
    expect(calls("archive_close")).toEqual([{ archiveId:a }]);
    expect(screen.queryByRole("grid")).not.toBeInTheDocument();
  });
});
