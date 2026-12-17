import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import type { FileEntry } from "../../lib/types";
import { FilePane } from "./FilePane";

function entry(name: string): FileEntry {
    return {
        name, path: `/remote/${name}`, fileType: "file", size: 1, modified: 0,
        permissions: 0, permissionsStr: "", accessed: null, owner: null, group: null,
    };
}

function setup(entries: FileEntry[]) {
    const onSelectionChange = vi.fn();
    const onFileAction = vi.fn();
    const onContextMenu = vi.fn();
    const view = render(
        <I18nProvider>
            <FilePane source="remote" path="/remote" entries={entries} loading={false}
                error={null} onNavigate={vi.fn()} onNavigateUp={vi.fn()} onRefresh={vi.fn()}
                onSelectionChange={onSelectionChange} onFileAction={onFileAction}
                onContextMenu={onContextMenu} />
        </I18nProvider>,
    );
    const pane = view.container.querySelector<HTMLElement>(".sftp-pane")!;
    const scroller = pane.querySelector<HTMLElement>(".sftp-table-body")!;
    return { pane, scroller, onSelectionChange, onFileAction, onContextMenu };
}

describe("FilePane", () => {
    it("mounts only a window of a heavy directory and scrolls to a keyboard match outside it", () => {
        const files = Array.from({ length: 2_000 }, (_, i) => entry(`file-${String(i).padStart(4, "0")}`));
        const target = entry("z-last");
        const { pane, scroller, onSelectionChange, onFileAction } = setup([...files, target]);
        expect(screen.getByText("file-0000")).toBeInTheDocument();
        expect(scroller.querySelectorAll(".sftp-row").length).toBeLessThan(50);
        expect(screen.queryByText(target.name)).toBeNull();
        Object.defineProperties(scroller, {
            scrollHeight: { value: 2_001 * 28 },
            clientHeight: { value: 240 },
        });
        scroller.scrollTo = vi.fn(({ top }: ScrollToOptions) => {
            scroller.scrollTop = top ?? 0;
            fireEvent.scroll(scroller);
        }) as typeof scroller.scrollTo;

        fireEvent.keyDown(pane, { key: "z" });

        expect(onSelectionChange).toHaveBeenLastCalledWith(new Set([target.path]));
        expect(scroller.scrollTo).toHaveBeenCalled();
        expect(screen.getByText(target.name).closest(".sftp-row")).toHaveClass("sftp-row-focused");
        expect(screen.queryByText("file-0000")).toBeNull();
        fireEvent.keyDown(pane, { key: "Enter" });
        expect(onFileAction).toHaveBeenCalledWith({ type: "open", entry: target });
    });

    it("still selects and opens the row context menu for a visible file", () => {
        const file = entry("visible");
        const { onSelectionChange, onContextMenu } = setup([file]);
        const name = screen.getByText(file.name);
        fireEvent.click(name);
        expect(onSelectionChange).toHaveBeenCalledWith(new Set([file.path]));
        fireEvent.contextMenu(name);
        expect(onContextMenu).toHaveBeenCalledWith(expect.anything(), file);
    });
});
