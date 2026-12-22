import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import type { FileEntry } from "../../lib/types";
import { useEditorStore } from "../../stores/editorStore";
import { FileContextMenu } from "./FileContextMenu";
import { FilePane } from "./FilePane";
import { useSftpFileActions } from "./useSftpFileActions";

vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {} }));

const invoke = vi.mocked(tauriInvoke);
const downloadEntry = vi.fn();
const openExternal = vi.fn();
const noop = () => {};
const sftp = { openExternal } as unknown as Parameters<typeof useSftpFileActions>[0]["sftp"];
const download = { startDownload: noop, handleTransferEvent: noop, failDownload: noop, showErrorFrom: noop } as unknown as Parameters<typeof useSftpFileActions>[0]["download"];
const transfers = { downloadEntry } as unknown as Parameters<typeof useSftpFileActions>[0]["transfers"];
const dialogs = {} as Parameters<typeof useSftpFileActions>[0]["dialogs"];
let next = 0;

function setup(name: string, source: "remote" | "local", size = 47 * 1024 * 1024) {
  const sessionId = `route-${++next}`;
  const entry: FileEntry = { path: `/demo/${name}`, name, size, fileType: "file", permissions: 0, permissionsStr: "", modified: null, accessed: null, owner: null, group: null };
  function Harness() {
    const { handleFileAction, handleLocalFileAction } = useSftpFileActions({ sessionId, workspaceKey: null, workspaceKeyProp: "profile/user", contextMenuSource: source, closeContextMenu: noop, sftp, download, dialogs, transfers });
    const handler = source === "remote" ? handleFileAction : handleLocalFileAction;
    return <><FilePane source={source} path="/demo" entries={[entry]} loading={false} error={null} onNavigate={noop} onNavigateUp={noop} onRefresh={noop} onFileAction={handler} />
      <div aria-label="test context menu"><FileContextMenu x={0} y={0} entry={entry} source={source} onAction={handler} onClose={noop} /></div></>;
  }
  const rendered = render(<I18nProvider><Harness /></I18nProvider>);
  return { sessionId, entry, menu: within(rendered.container.querySelector("[aria-label=\"test context menu\"]")!) };
}

beforeEach(() => { vi.resetAllMocks(); openExternal.mockResolvedValue(undefined); invoke.mockImplementation(() => new Promise(() => {})); });
afterEach(cleanup);

describe("archive routing from Files", () => {
  it.each([["app.jar", "dblclick"], ["web.WAR", "enter"], ["suite.ear", "menu"], ["data.zip", "dblclick"]] as const)("opens large remote %s by %s before the editor size limit", (name, mode) => {
    const { sessionId, entry, menu } = setup(name, "remote");
    const file = screen.getByText(name);
    if (mode === "dblclick") fireEvent.doubleClick(file);
    else if (mode === "menu") fireEvent.click(menu.getByRole("button", { name: "Open as archive" }));
    else { fireEvent.click(file); fireEvent.keyDown(document.activeElement!, { key:"Enter" }); }
    expect(invoke).toHaveBeenCalledExactlyOnceWith("archive_open", { sessionId, path: entry.path, transferId: expect.any(String), onProgress: expect.any(Object) });
    expect(openExternal).not.toHaveBeenCalled();
    expect(menu.getByRole("button", { name: /Open With/i })).toBeEnabled();
    fireEvent.click(menu.getByRole("button", { name: /Download/ }));
    expect(downloadEntry).toHaveBeenCalledExactlyOnceWith(entry);
  });

  it("continues opening local archives with the OS and offers no archive action", () => {
    const { entry, menu } = setup("data.zip", "local");
    fireEvent.doubleClick(screen.getByText(entry.name));
    expect(invoke).toHaveBeenCalledExactlyOnceWith("open_local_file", { path: entry.path });
    expect(menu.queryByRole("button", { name: "Open as archive" })).toBeNull();
  });

  it("still opens small non-archives in the existing editor and large non-archives externally", () => {
    const small = setup("notes.txt", "remote", 12);
    fireEvent.doubleClick(screen.getByText(small.entry.name));
    const doc = [...useEditorStore.getState().docs.values()].find(doc => doc.sessionId === small.sessionId);
    expect(doc).toMatchObject({ path:small.entry.path, source:"remote" });
    const large = setup("whole.log", "remote");
    fireEvent.doubleClick(screen.getByText(large.entry.name));
    expect(openExternal).toHaveBeenCalledExactlyOnceWith(large.entry.path, large.entry.name, expect.any(Function));
    expect(invoke).not.toHaveBeenCalled();
    act(() => { if (doc) useEditorStore.getState().closeDoc(doc.key, doc.sessionId); });
  });
});
