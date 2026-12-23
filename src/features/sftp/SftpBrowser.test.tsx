import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import { tauriInvoke } from "../../lib/tauri";
import { installNativeDialog } from "../../test/nativeDialog";
import type { FileEntry } from "../../lib/types";
import { SftpBrowser } from "./SftpBrowser";

vi.mock("../../lib/tauri", () => ({ tauriInvoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ Channel: class {} }));
vi.mock("@tauri-apps/api/path", () => ({ homeDir: async () => "/local" }));

const invoke = vi.mocked(tauriInvoke);
const localFile: FileEntry = { name:"local.txt", path:"/local/local.txt", fileType:"file", size:12, modified:null, permissions:0, permissionsStr:"", accessed:null, owner:null, group:null };

it("uses only visible selections for pane actions and never deletes a filtered-out context target", async () => {
    installNativeDialog();
    let local = [localFile];
    const names = ["a.jar", "b.txt", "c.txt", "d.txt"];
    invoke.mockReset().mockImplementation(async (command, args) => {
        if (command === "sftp_open") return "/remote";
        if (command === "list_local_dir") return local;
        if (command === "sftp_list_dir") {
            const channel = args?.onEntries as { onmessage: (message: object) => void };
            channel.onmessage({ type:"batch", entries:names.map(name => [name, 12, null, 0]) });
        }
        return null;
    });
    const commands = (command: string) => invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args);
    const { container } = render(<I18nProvider><SftpBrowser sessionId="visible-selection" /></I18nProvider>);
    const localRow = await screen.findByText("local.txt");
    const [localPane, remotePane] = Array.from(container.querySelectorAll<HTMLElement>(".sftp-pane"), pane => within(pane));
    const upload = localPane!.getByRole("button", { name:"Upload selected local files to remote" });
    const download = remotePane!.getByRole("button", { name:"Download selected remote files to local" });
    const archive = await remotePane!.findByText("a.jar");
    const filter = remotePane!.getByPlaceholderText("Filter by name...");

    fireEvent.click(localRow);
    expect(upload).toBeEnabled();
    local = [];
    fireEvent.click(localPane!.getByTitle("Refresh"));
    await waitFor(() => expect(localPane!.queryByText("local.txt")).toBeNull());
    expect.soft(upload).toBeDisabled();
    fireEvent.click(upload);
    expect(commands("sftp_upload")).toEqual([]);

    fireEvent.click(archive);
    fireEvent.change(filter, { target:{ value:".txt" } });
    expect.soft(download).toBeDisabled();
    fireEvent.change(filter, { target:{ value:"" } });
    fireEvent.click(remotePane!.getByText("b.txt"), { ctrlKey:true });
    fireEvent.change(filter, { target:{ value:".txt" } });
    expect(download).toBeEnabled();
    await act(async () => { fireEvent.click(download); });
    expect.soft(commands("sftp_download").map(args => args?.remotePath)).toEqual(["/remote/b.txt"]);

    fireEvent.change(filter, { target:{ value:"" } });
    fireEvent.contextMenu(remotePane!.getByText("a.jar"));
    expect(screen.getByRole("button", { name:"Delete" })).toBeVisible();
    fireEvent.change(filter, { target:{ value:".txt" } });
    expect.soft(screen.queryByRole("button", { name:"Delete" })).toBeNull();
    expect(commands("sftp_delete")).toEqual([]);

    fireEvent.contextMenu(remotePane!.getByText("d.txt"));
    fireEvent.click(screen.getByRole("button", { name:"Delete" }));
    expect(screen.getByRole("dialog")).toHaveTextContent('Delete "d.txt"?');
    await act(async () => { fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name:"Delete" })); });
    expect(commands("sftp_delete")).toEqual([{ sessionId:"visible-selection", path:"/remote/d.txt", recursive:false }]);
});
