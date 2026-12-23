import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { invoke as nativeInvoke } from "@tauri-apps/api/core";
import type { tauriInvoke } from "../../lib/tauri";
import { open } from "@tauri-apps/plugin-dialog";
import { copyText } from "../../lib/clipboard";
import { useGlobalShortcuts, QUICK_SWITCHER_EVENT } from "../../lib/useGlobalShortcuts";
import { escapeNativeDialog, installNativeDialog } from "../../test/nativeDialog";
import { ArchiveBrowser, openRemoteArchive } from "./ArchiveBrowser";
import contract from "./contract.fixture.json";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(), Channel: class { onmessage = () => {}; } }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn() }));
vi.mock("../../lib/clipboard", () => ({ copyText: vi.fn() }));

const invoke = vi.mocked(nativeInvoke as typeof tauriInvoke);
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
  localStorage.setItem("locale", "en");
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
    grid.focus();
    expect(grid).toHaveFocus();
    expect(grid).not.toHaveAttribute("aria-activedescendant");
    expect(grid).toHaveAttribute("data-empty", "true");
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
    const breadcrumb = screen.getByRole("navigation", { name:"Archive location" });
    expect(within(breadcrumb).getAllByRole("button").map(button => button.textContent)).toEqual(["app.jar", "lib", "dep.jar"]);
    click("lib");
    await screen.findByRole("row", { name: /dep.jar/ });
    expect(grid).toHaveFocus();
    expect(row(/dep.jar/)).toHaveAttribute("id", grid.getAttribute("aria-activedescendant"));
  });

  it("keeps the focused archive entry when its position changes and does not target a different row when filtered out", async () => {
    await ready({ entries: [entry("app", "app.jar", { archive: true }), entry("notes", "notes.txt"), entry("tail", "tail.txt")] });
    const grid = screen.getByRole("grid");
    const filter = screen.getByRole("searchbox");
    fireEvent.click(row(/notes.txt/));
    fireEvent.change(filter, { target: { value: ".txt" } });
    fireEvent.keyDown(grid, { key: "ArrowDown" });
    expect.soft(row(/tail.txt/)).toHaveAttribute("id", grid.getAttribute("aria-activedescendant"));

    fireEvent.change(filter, { target: { value: "app.jar" } });
    expect.soft(grid).not.toHaveAttribute("aria-activedescendant");
    for (const key of ["Enter", "ArrowRight", "ContextMenu", " ", "Delete"]) fireEvent.keyDown(grid, { key });
    expect.soft(calls("archive_level")).toEqual([]);
    expect.soft(calls("archive_read_text")).toEqual([]);
    expect.soft(calls("archive_delete")).toEqual([]);
    expect.soft(screen.queryByRole("menu")).not.toBeInTheDocument();
    expect.soft(row(/app.jar/)).toHaveAttribute("aria-selected", "false");
  });

  it("shows all folders that contain an inner library and each breadcrumb returns to its folder", async () => {
    const boot = level({ entries: [
      entry("nested", "BOOT-INF/lib/orders-core.jar", { archive: true }),
      entry("manifest", "META-INF/MANIFEST.MF"),
    ] });
    await ready(boot);
    double(/^BOOT-INF/);
    double(/^lib/);
    invoke.mockResolvedValueOnce(level({ chain: ["nested"], entries: [entry("inside", "inside.txt")] }));
    double(/orders-core.jar/);
    await screen.findByRole("row", { name:/inside.txt/ });
    const breadcrumb = screen.getByRole("navigation", { name:"Archive location" });
    expect(within(breadcrumb).getAllByRole("button").map(button => button.textContent)).toEqual(["app.jar", "BOOT-INF", "lib", "orders-core.jar"]);
    invoke.mockResolvedValueOnce(boot);
    click("BOOT-INF");
    expect(await screen.findByRole("row", { name:/^lib/ })).toBeVisible();
    expect(within(breadcrumb).getByRole("button", { name:"BOOT-INF" })).toHaveAttribute("aria-current", "location");
    click("app.jar");
    expect(row(/^META-INF/)).toBeVisible();
    expect(calls("archive_level").slice(-1)[0]).toEqual({ archiveId:a, chain:[] });
  });

  it.each([
    ["en", "1 entry", "2 entries", "1 selected", "2 selected", "Apply change", "Save to server"],
    ["es", "1 elemento", "2 elementos", "1 seleccionado", "2 seleccionados", "Aplicar cambio", "Guardar en el servidor"],
  ])("uses distinct labels and singular and plural counters in %s", async (locale, oneEntry, twoEntries, oneSelected, twoSelected, apply, save) => {
    localStorage.setItem("locale", locale);
    invoke.mockResolvedValueOnce(view({ entries:[entry("x", "one.txt"), entry("y", "two.txt")] }));
    launch();
    const one = await screen.findByRole("row", { name:/one.txt/ });
    expect(screen.getByText(twoEntries)).toBeVisible();
    fireEvent.click(one);
    expect(screen.getByText(oneSelected)).toBeVisible();
    fireEvent.click(row(/two.txt/), { ctrlKey:true });
    expect(screen.getByText(twoSelected)).toBeVisible();
    fireEvent.change(screen.getByRole("searchbox"), { target: { value:"one" } });
    expect(screen.getByText(oneEntry)).toBeVisible();
    invoke.mockResolvedValueOnce({ text:"original", encoding:"utf-8", bom:false, lineEnding:"lf" });
    double(/one.txt/);
    expect(await screen.findByRole("button", { name:apply })).toBeVisible();
    expect(screen.getByRole("button", { name:save })).toBeVisible();
  });

  it("opens only backend-confirmed text and sends normalized edits to Rust with Ctrl+S without saving the remote archive", async () => {
    await ready();
    double(/^config/);
    invoke.mockResolvedValueOnce({ text:"hello=world\r\nfoo=bar", encoding:"utf-8", bom:true, lineEnding:"crlf" });
    double(/app.properties/);
    const editor = await screen.findByRole("textbox", { name: /app.properties/ });
    expect(calls("archive_read_text")).toEqual([{ archiveId: a, chain: [], entryId: "cfg", encoding: "utf-8" }]);
    expect(editor).toHaveValue("hello=world\nfoo=bar");
    expect(screen.getByRole("button", { name:"Apply change" })).toBeDisabled();
    expect(screen.getByRole("button", { name:"Save to server" })).toBeDisabled();
    fireEvent.change(editor, { target: { value: "hello=earth\nfoo=bar" } });
    invoke.mockResolvedValueOnce(level({ revision: 2, editedEntryId: "cfg2", changes: [change("c", ["config/app.properties"])], entries: [entry("cfg2", "config/app.properties", { state: "changed" })] }));
    fireEvent.keyDown(editor, { key: "s", ctrlKey: true });
    expect(await screen.findByText("app.properties", { selector: ".archive-change-name" })).toBeVisible();
    expect(calls("archive_write_text")).toEqual([{ archiveId: a, chain: [], entryId: "cfg", text: "hello=earth\nfoo=bar", encoding: "utf-8" }]);
    expect(calls("archive_save")).toHaveLength(0);
    click("Close editor");
    expect(row(/app.properties/)).toHaveTextContent("Changed");
    expect(row(/app.properties/)).toHaveAttribute("id", screen.getByRole("grid").getAttribute("aria-activedescendant"));
  });

  it("applies text to the ID read and renews it from the response, never from an equal visible name", async () => {
    await ready({ entries: [entry("first", "café.txt"), entry("second", "café.txt")] });
    invoke.mockResolvedValueOnce({ text:"old", encoding:"utf-8", bom:false, lineEnding:"lf" });
    fireEvent.doubleClick(screen.getAllByRole("row", { name:/café.txt/ })[1]!);
    const editor = await screen.findByRole("textbox", { name:/café.txt/ });
    expect(calls("archive_read_text")[0]).toMatchObject({ entryId:"second" });
    fireEvent.change(editor, { target:{ value:"applied" } });
    invoke.mockResolvedValueOnce(level({ revision:2, editedEntryId:"renewed", entries:[entry("different", "café.txt"), entry("renewed", "café.txt")] }));
    click("Apply change");
    await waitFor(() => expect(screen.getByRole("button", { name:"Apply change" })).toBeDisabled());
    fireEvent.change(editor, { target:{ value:"keep this draft" } });
    invoke.mockRejectedValueOnce({ code:"stale" });
    click("Apply change");
    expect(await screen.findByRole("alert")).toHaveTextContent(/changed.*text.*kept/i);
    expect(editor).toHaveValue("keep this draft");
    expect(calls("archive_write_text").map(args => args?.entryId)).toEqual(["second", "renewed"]);
    expect(calls("archive_save")).toHaveLength(0);
  });

  it("offers explicit Latin-1 after not_utf8 for properties", async () => {
    await ready();
    double(/^config/);
    invoke.mockRejectedValueOnce({ code: "not_utf8" });
    double(/app.properties/);
    await screen.findByRole("dialog");
    expect(within(dialog()).getByRole("checkbox", { name: "Latin-1" })).toBeChecked();
    expect(calls("archive_read_text")).toHaveLength(1);
    invoke.mockResolvedValueOnce(contract.text[1]);
    confirm("Open as text");
    expect(await screen.findByRole("textbox", { name: /app.properties/ })).toHaveValue("café\n");
    expect(calls("archive_read_text")[1]).toMatchObject({ encoding: "latin-1" });
    expect(screen.getByText("Latin-1", { selector: ".editor-source-badge" })).toBeVisible();
  });

  it("does not offer Latin-1 for entries the backend cannot decode as Latin-1", async () => {
    await ready();
    const detail = contract.rejections.find(({ code }) => code === "io")?.detail;
    if (!detail) throw new Error("The IPC fixture must include an error detail");
    invoke.mockRejectedValueOnce({ code: "not_utf8", detail });
    double(/z-root.txt/);
    expect(await screen.findByRole("alert")).toHaveTextContent(detail);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(calls("archive_read_text")).toHaveLength(1);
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

  it("extends and contracts a keyboard range from the same anchor across repeated Shift+Arrow", async () => {
    await ready({ entries: [entry("a", "a.txt"), entry("b", "b.txt"), entry("c", "c.txt")] });
    const grid = screen.getByRole("grid");
    const selected = () => within(grid).getAllByRole("row", { selected: true }).map(item => item.querySelector(".archive-name")?.textContent);
    fireEvent.click(row(/a.txt/));
    fireEvent.keyDown(grid, { key:"ArrowDown", shiftKey:true });
    expect(selected()).toEqual(["a.txt", "b.txt"]);
    fireEvent.keyDown(grid, { key:"ArrowDown", shiftKey:true });
    expect.soft(selected()).toEqual(["a.txt", "b.txt", "c.txt"]);
    expect.soft(screen.queryByText("3 selected")).toBeVisible();
    expect(row(/c.txt/)).toHaveAttribute("id", grid.getAttribute("aria-activedescendant"));
    fireEvent.keyDown(grid, { key:"ArrowUp", shiftKey:true });
    expect(selected()).toEqual(["a.txt", "b.txt"]);
  });

  it("limits Delete and the counter to the visible archive selection after filtering", async () => {
    await ready({ entries: [entry("a", "a.jar"), entry("b", "b.txt"), entry("c", "c.txt"), entry("d", "d.txt")] });
    const grid = screen.getByRole("grid");
    fireEvent.click(row(/b.txt/));
    fireEvent.click(row(/a.jar/), { ctrlKey:true });
    expect(screen.getByText("2 selected")).toBeVisible();
    fireEvent.change(screen.getByRole("searchbox"), { target: { value:".txt" } });
    fireEvent.keyDown(grid, { key:"Delete" });
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(calls("archive_delete")).toEqual([]);
    fireEvent.click(row(/d.txt/), { shiftKey:true });
    expect(screen.getByText("1 selected")).toBeVisible();
    fireEvent.keyDown(grid, { key:"Delete" });
    invoke.mockResolvedValueOnce(level({ revision:2, entries: [] }));
    confirm("Delete selected");
    await waitFor(() => expect(calls("archive_delete")).toEqual([{ archiveId:a, chain:[], entryIds:["d"], folders:[] }]));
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
    invoke.mockResolvedValueOnce(contract.extract);
    click("Extract");
    expect(await screen.findByText("1 entry extracted.")).toBeVisible();
    expect(screen.getByText(/CON.txt.*cannot be used safely/)).toBeVisible();
    expect(nativeOpen).toHaveBeenCalledWith(expect.objectContaining({ directory:true, multiple:false }));
    expect(calls("archive_extract")).toEqual([{ archiveId:a, chain:[], entryIds:["class"], folders:["config"], destination:"/tmp/out", overwrite:false }]);
  });

  it("lists changes across levels, undoes individually and discards all without saving", async () => {
    await ready({ changes:staged });
    const filename = screen.getByText("a.conf", { selector: ".archive-change-name" });
    const pending = filename.closest("li")!;
    expect(within(pending).getByText("lib/dep.jar", { selector: ".archive-change-container" })).toBeVisible();
    expect(pending).not.toHaveTextContent("›");
    expect(within(pending).getByRole("button", { name:"Undo lib/dep.jar › a.conf" })).toBeVisible();
    expect(screen.getByText("Nothing is sent to the server until you save the archive.")).toBeVisible();
    invoke.mockResolvedValueOnce(level({ revision:2, changes:[staged[1]] }));
    click("Undo lib/dep.jar › a.conf");
    await waitFor(() => expect(screen.queryByText("a.conf", { selector: ".archive-change-name" })).not.toBeInTheDocument());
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
    expect(within(dialog()).getByText("2 changes will be saved to the server.")).toBeVisible();
    expect(within(dialog()).getByText(/backup copy.*next to the original/)).toBeVisible();
    expect(within(dialog()).getByText(/invalidates its signature/)).toBeVisible();
    fireEvent.keyDown(dialog(), { key:"k", code:"KeyK", ctrlKey:true, metaKey:true });
    expect(global).not.toHaveBeenCalled();
    window.removeEventListener(QUICK_SWITCHER_EVENT, global);
    const save = deferred();
    invoke.mockReturnValueOnce(save.promise);
    const saveButton = within(dialog()).getByRole("button", { name:"Save to server" });
    act(() => { saveButton.click(); saveButton.click(); });
    expect(calls("archive_save")).toHaveLength(1);
    const args = calls("archive_save")[0]!;
    const wire = args.onProgress as { onmessage: (event: unknown) => void };
    act(() => {
      for (const event of contract.events.slice(0, 3)) wire.onmessage({ ...event, data: { ...event.data, transferId: args.transferId } });
    });
    expect(screen.getByRole("progressbar")).toHaveAttribute("value", "42");
    expect(screen.queryByText(/Restart the application/)).not.toBeInTheDocument();
    await act(async () => { save.resolve({ ...contract.saved, backupPath:"/srv/app.jar.bak", view:view({revision:2}) }); });
    expect(screen.getByText("/srv/app.jar.bak")).toBeVisible();
    expect(screen.getByText("The archive signature is no longer valid.")).toBeVisible();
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
    await screen.findByText("SIGNATURE.SF", { selector: ".archive-change-name" });
    click("Save to server");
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
    click("Save to server");
    invoke.mockResolvedValueOnce(contract.remote);
    confirm("Save to server");
    expect(await screen.findByRole("dialog", { name:"Server file changed" })).toBeVisible();
    expect(within(dialog()).getByText(/replacing it removes the server version from the active file.*backup copy/i)).toBeVisible();
    expect(within(dialog()).queryByText(/check the changes/i)).toBeNull();
    expect(within(dialog()).getByRole("button", { name:"Cancel" })).toHaveFocus();
    invoke.mockResolvedValueOnce(contract.metadata);
    confirm("Replace server version");
    expect(await screen.findByRole("dialog", { name:"File metadata would change" })).toBeVisible();
    expect(within(dialog()).getByText("chown denied")).toBeVisible();
    expect(within(dialog()).getByText(/100.*200.*0600/)).toBeVisible();
    expect(within(dialog()).getByText(/100.*201.*0640/)).toBeVisible();
    expect(within(dialog()).getByRole("button", { name:"Cancel" })).toHaveFocus();
    invoke.mockResolvedValueOnce({ outcome:"cancelled" });
    confirm("Save without keeping metadata");
    expect(await screen.findByText("Save cancelled.")).toBeVisible();
    expect(calls("archive_save").map(args => [args?.allowRemoteChange, args?.allowMetadataChange])).toEqual([[false,false],[true,false],[true,true]]);
    expect(screen.queryByText(/Restart the application/)).not.toBeInTheDocument();
    expect(screen.getByText("a.conf", { selector: ".archive-change-name" })).toBeVisible();
  });

  it("does not offer to confirm a moved archive link", async () => {
    await ready({ changes:staged });
    click("Save to server");
    invoke.mockResolvedValueOnce(contract.moved);
    confirm("Save to server");
    expect(await screen.findByRole("alert")).toHaveTextContent(/link now points/i);
    expect(screen.queryByRole("button", { name:"Replace server version" })).not.toBeInTheDocument();
    expect(calls("archive_save")).toHaveLength(1);
  });

  it.each([["permission", /permission/], ["space", /space/], ["io", /I\/O/]])("keeps pending work when save fails for %s", async (reason, message) => {
    await ready({ changes:staged });
    click("Save to server");
    invoke.mockResolvedValueOnce({ outcome:"failed", reason, detail:"server detail", paths:[path] });
    confirm("Save to server");
    expect(await screen.findByText(message)).toBeVisible();
    expect(screen.getByText("server detail")).toBeVisible();
    expect(screen.getByText("a.conf", { selector: ".archive-change-name" })).toBeVisible();
    expect(screen.queryByText(/Restart the application/)).not.toBeInTheDocument();
  });

  it("reconfirms repeat conflicts, retains recovery backup paths, and waits on close during save", async () => {
    await ready({ changes:staged });
    click("Save to server");
    invoke.mockResolvedValueOnce({ ...contract.remote, backupPath:"/srv/first.bak" });
    confirm("Save to server");
    expect(await within(await screen.findByRole("dialog")).findByText("/srv/first.bak")).toBeVisible();
    invoke.mockResolvedValueOnce({ ...contract.remote, backupPath:"/srv/second.bak" });
    confirm("Replace server version");
    expect(await within(await screen.findByRole("dialog")).findByText("/srv/second.bak")).toBeVisible();
    expect(calls("archive_save")).toHaveLength(2);
    expect(within(dialog()).getByRole("button", { name:"Cancel" })).toHaveFocus();
    invoke.mockResolvedValueOnce({ ...contract.metadata, detail:"first mode" });
    confirm("Replace server version");
    expect(await within(await screen.findByRole("dialog")).findByText("first mode")).toBeVisible();
    invoke.mockResolvedValueOnce({ ...contract.metadata, detail:"second mode" });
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
    click("Save to server");
    const save = deferred();
    invoke.mockReturnValueOnce(save.promise).mockResolvedValueOnce(undefined);
    confirm("Save to server");
    click("Cancel transfer");
    expect(calls("sftp_cancel_transfer")).toEqual([{ sessionId:id, transferId: calls("archive_save")[0]?.transferId }]);
    await act(async () => { save.resolve(contract.uncertain); });
    expect(screen.getByText(/could not verify/)).toBeVisible();
    for (const path of contract.uncertain.paths) expect(within(screen.getByRole("alert")).getByText(path)).toBeVisible();
    expect(screen.queryByText(/Restart the application/)).not.toBeInTheDocument();
  });

  it("keeps uncertain save paths across undo and a later save result until explicitly dismissed", async () => {
    await ready({ changes:staged });
    click("Save to server");
    invoke.mockResolvedValueOnce(contract.uncertain);
    confirm("Save to server");
    await screen.findByText(/could not verify/);
    invoke.mockResolvedValueOnce(level({ revision:2, changes:[staged[1]] }));
    click("Undo lib/dep.jar › a.conf");
    await waitFor(() => expect(screen.queryByText("a.conf", { selector:".archive-change-name" })).not.toBeInTheDocument());
    for (const path of contract.uncertain.paths) expect(within(screen.getByRole("alert")).getByText(path)).toBeVisible();
    click("Save to server");
    invoke.mockResolvedValueOnce({ outcome:"cancelled" });
    confirm("Save to server");
    await screen.findByText("Save cancelled.");
    for (const path of contract.uncertain.paths) expect(within(screen.getByRole("alert")).getByText(path)).toBeVisible();
    click("Dismiss recovery paths");
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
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
