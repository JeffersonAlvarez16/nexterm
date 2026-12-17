import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { I18nProvider } from "../../lib/i18n";
import type { FileEntry } from "../../lib/types";
import { FilePane } from "./FilePane";
import { serializeDragPayload } from "./filePaneLogic";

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
    it("announces loading and keeps remote navigation available on the first listing", () => {
        const navigate = vi.fn();
        const view = (listingPreview?: { path: string; entries: FileEntry[]; count: number }) => (
            <I18nProvider>
                <FilePane source="remote" path="" entries={[]} loading listingPreview={listingPreview}
                    error={null} onNavigate={navigate} onNavigateUp={vi.fn()} onRefresh={vi.fn()} />
            </I18nProvider>
        );
        const { rerender } = render(view());
        expect(screen.getByRole("status")).toHaveTextContent(/loading|cargando/i);
        const files = [entry("invoice.txt"), ...Array.from({ length: 127 }, (_, i) =>
            entry(`part-${String(i).padStart(3, "0")}`),
        )];
        rerender(view({ path: "/remote", entries: files, count: 128 }));
        const status = screen.getByRole("status");
        expect(status).toHaveTextContent("128");
        const scroller = screen.getByText("invoice.txt").closest<HTMLElement>(".sftp-table-body")!;
        expect(scroller).not.toContainElement(status);
        expect(screen.queryByText("part-126")).toBeNull();
        fireEvent.scroll(scroller, { target: { scrollTop: 120 * 28 } });
        expect(scroller).toContainElement(screen.getByText("part-126"));
        expect(screen.queryByText("invoice.txt")).toBeNull();
        const path = screen.getByRole("textbox", { name: /navigate|navegar/i });
        expect(path).toHaveValue("/remote");
        fireEvent.change(path, { target: { value: "/light" } });
        fireEvent.keyDown(path, { key: "Enter" });
        expect(navigate).toHaveBeenCalledExactlyOnceWith("/light");
    });

    it.each([
        ["accepts drops during a refresh of the displayed directory", "/remote", true],
        ["rejects drops during navigation to a different directory", "/other", false],
    ] as const)("%s", (_rule, previewPath, accepts) => {
        const onDrop = vi.fn();
        const file = { ...entry("invoice.txt"), path: "/local/invoice.txt", modified: null };
        const dataTransfer = { getData: vi.fn(() => serializeDragPayload([file])), dropEffect: "none" };
        const { container } = render(
            <I18nProvider>
                <FilePane source="remote" path="/remote" entries={[]} loading
                    listingPreview={{ path: previewPath, entries: [], count: 0 }}
                    error={null} onNavigate={vi.fn()} onNavigateUp={vi.fn()} onRefresh={vi.fn()} onDrop={onDrop} />
            </I18nProvider>,
        );
        expect(screen.getByRole("textbox", { name: /navigate|navegar/i })).toHaveValue(previewPath);
        const pane = container.querySelector(".sftp-pane")!;
        fireEvent.dragOver(pane, { dataTransfer });
        fireEvent.drop(pane, { dataTransfer });
        if (accepts) {
            expect(onDrop).toHaveBeenCalledExactlyOnceWith([file]);
            expect(dataTransfer.getData).toHaveBeenCalledExactlyOnceWith("text/plain");
        } else {
            expect(onDrop).not.toHaveBeenCalled();
            expect(dataTransfer.getData).not.toHaveBeenCalled();
        }
        expect(dataTransfer.dropEffect).toBe(accepts ? "copy" : "none");
    });

    it("bounds row rendering and per-batch work when a 32k-entry stream reports a huge viewport", async () => {
        const batchSize = 1_024;
        const total = 32 * batchSize;
        let entryReads = 0;
        const files = Array.from({ length: total }, (_, i) => {
            const file = entry(`file-${String(i).padStart(5, "0")}`);
            return {
                ...file,
                get name() { entryReads++; return file.name; },
                get path() { entryReads++; return file.path; },
            };
        });
        const hugeHeight = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get")
            .mockImplementation(function (this: HTMLElement) {
                return this.matches(".sftp-table-body") ? total * 28 : 0;
            });
        const view = (received: number, loading: boolean) => (
            <I18nProvider>
                <FilePane source="remote" path="/remote" entries={loading ? [] : files} loading={loading}
                    listingPreview={loading ? { path: "/remote", entries: files.slice(0, received), count: received } : null}
                    error={null} onNavigate={vi.fn()} onNavigateUp={vi.fn()} onRefresh={vi.fn()} />
            </I18nProvider>
        );
        try {
            const { container, rerender } = render(view(0, true));
            const scroller = container.querySelector<HTMLElement>(".sftp-table-body")!;
            expect(scroller.offsetHeight).toBe(total * 28);
            expect(hugeHeight.mock.contexts).toContain(scroller);
            for (let received = batchSize; received <= total; received += batchSize) {
                rerender(view(received, true));
                expect(scroller.querySelectorAll(".sftp-row").length).toBeLessThan(200);
            }
            expect(entryReads).toBeLessThan(total * 3);
            expect(scroller).toContainElement(screen.getByText("file-00000"));
            expect(screen.getByRole("status")).toHaveTextContent(total.toLocaleString());

            rerender(view(total, false));
            await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
            expect(scroller.querySelectorAll(".sftp-row").length).toBeLessThan(200);
            expect(entryReads).toBeLessThan(total * 12);
            expect(screen.queryByText("file-32767")).toBeNull();
        } finally {
            hugeHeight.mockRestore();
        }
    });

    it("mounts and measures only a window of 75k+ entries, even when jumping to the last row", async () => {
        let keyReads = 0;
        const files = Array.from({ length: 75_000 }, (_, i) => {
            const file = entry(`file-${String(i).padStart(5, "0")}`);
            const path = file.path;
            return { ...file, get path() { keyReads++; return path; } };
        });
        const target = entry("z-last");
        const { pane, scroller, onSelectionChange, onFileAction } = setup([...files, target]);
        expect(screen.getByText("file-00000")).toBeInTheDocument();
        await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
        expect(keyReads).toBeLessThan(1_500);
        expect(scroller.querySelectorAll(".sftp-row").length).toBeLessThan(50);
        expect(screen.queryByText(target.name)).toBeNull();
        Object.defineProperties(scroller, {
            scrollHeight: { value: 75_001 * 28 },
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
        expect(screen.queryByText("file-00000")).toBeNull();
        expect(scroller.querySelectorAll(".sftp-row").length).toBeLessThan(50);
        expect(keyReads).toBeLessThan(1_500);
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
