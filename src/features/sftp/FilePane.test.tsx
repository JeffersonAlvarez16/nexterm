import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useState } from "react";
import { I18nProvider } from "../../lib/i18n";
import type { FileEntry } from "../../lib/types";
import { FilePane } from "./FilePane";
import type { CompactRemoteEntry } from "./listingEntries";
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
    it.each([
        ["en", "74,567 items", "74,567 items · 120 filtered", "Loading… 12,288"],
        ["es", "74.567 elementos", "74.567 elementos · 120 filtrados", "Cargando… 12.288"],
    ] as const)("shows the total, active filter and streaming count in %s", async (locale, total, filtered, live) => {
        const previousLocale = localStorage.getItem("locale");
        localStorage.setItem("locale", locale);
        const files = Array.from({ length: 74_567 }, (_, i) => entry(i < 120 ? "match-" + i : "file-" + i));
        const view = (source: "local" | "remote", query?: string, loading = false) => (
            <I18nProvider>
                <FilePane source={source} path="/remote" entries={files} loading={loading}
                    listingPreview={loading ? { path: "/remote", entries: files.slice(0, 128), count: 12_288 } : null}
                    error={null} onNavigate={vi.fn()} onNavigateUp={vi.fn()} onRefresh={vi.fn()}
                    searchMode="filter" searchQuery={query} onSearchQueryChange={vi.fn()} />
            </I18nProvider>
        );
        try {
            const { rerender } = render(view("local"));
            expect(screen.getByText(total)).toBeVisible();
            rerender(view("remote", "match-"));
            expect(screen.getByText(filtered)).toBeVisible();
            rerender(view("remote", "no-match"));
            expect(screen.getByText(filtered.replace(/120/, "0"))).toBeVisible();
            rerender(view("remote", "match-", true));
            expect(screen.getByRole("status")).toHaveTextContent(live);
            expect(screen.queryByText(filtered)).toBeNull();
        } finally {
            if (previousLocale === null) localStorage.removeItem("locale");
            else localStorage.setItem("locale", previousLocale);
        }
    });

    it("focuses the clicked list, then Home and End select and scroll in sorted order", () => {
        const files = Array.from({ length: 300 }, (_, i) => entry(`file-${String(i).padStart(3, "0")}`)).reverse();
        const { scroller, onSelectionChange, onFileAction } = setup(files);
        Object.defineProperties(scroller, {
            scrollHeight: { value: files.length * 28 },
            clientHeight: { value: 240 },
        });
        scroller.scrollTo = vi.fn(({ top }: ScrollToOptions) => {
            scroller.scrollTop = top ?? 0;
            fireEvent.scroll(scroller);
        }) as typeof scroller.scrollTo;
        fireEvent.click(screen.getByText("file-001"));
        expect(document.activeElement).toBe(scroller);
        expect(onSelectionChange).toHaveBeenLastCalledWith(new Set(["/remote/file-001"]));

        fireEvent.keyDown(document.activeElement!, { key: "End" });
        expect(onSelectionChange).toHaveBeenLastCalledWith(new Set(["/remote/file-299"]));
        expect(scroller.scrollTop).toBe(300 * 28 - 240);
        expect(screen.getByText("file-299").closest(".sftp-row")).toHaveClass("sftp-row-focused");
        fireEvent.keyDown(document.activeElement!, { key: "Enter" });
        expect(onFileAction).toHaveBeenCalledExactlyOnceWith({ type: "open", entry: files[0] });

        fireEvent.keyDown(document.activeElement!, { key: "Home" });
        expect(onSelectionChange).toHaveBeenLastCalledWith(new Set(["/remote/file-000"]));
        expect(scroller.scrollTop).toBe(0);
        expect(screen.getByText("file-000").closest(".sftp-row")).toHaveClass("sftp-row-focused");
        expect(screen.queryByText("file-299")).toBeNull();
    });

    it("reveals a previously visible focused row after sorting or refreshing without following it after manual scrolling", () => {
        const files = Array.from({ length: 300 }, (_, i) => entry(`f${String(i).padStart(3, "0")}`));
        const onSelectionChange = vi.fn();
        const onFileAction = vi.fn();
        const view = (entries: FileEntry[], loading = false) => <I18nProvider>
            <FilePane source="local" path="/remote" entries={entries} loading={loading} error={null}
                onNavigate={vi.fn()} onNavigateUp={vi.fn()} onRefresh={vi.fn()}
                onSelectionChange={onSelectionChange} onFileAction={onFileAction} />
        </I18nProvider>;
        const { container, rerender } = render(view(files));
        const scroller = container.querySelector<HTMLElement>(".sftp-table-body")!;
        Object.defineProperties(scroller, {
            scrollHeight: { get: () => Number(scroller.dataset.rows ?? files.length) * 28 },
            clientHeight: { value: 240 },
        });
        scroller.scrollTo = vi.fn(({ top }: ScrollToOptions) => {
            scroller.scrollTop = top ?? 0;
            fireEvent.scroll(scroller);
        }) as typeof scroller.scrollTo;
        const sort = container.querySelector(".sftp-col-header.sftp-col-name")!;
        fireEvent.click(screen.getByText("f000"));
        fireEvent.click(sort);
        expect.soft(scroller.scrollTop).toBe(300 * 28 - 240);
        expect.soft(screen.queryByText("f000")?.closest(".sftp-row")).toHaveClass("sftp-row-focused");
        fireEvent.keyDown(scroller, { key: "Enter" });
        expect(onFileAction).toHaveBeenCalledExactlyOnceWith({ type: "open", entry: files[0] });

        // A refresh can briefly replace the listing with an empty preview.
        rerender(view(files, true));
        scroller.scrollTop = 0;
        fireEvent.scroll(scroller);
        scroller.dataset.rows = "301";
        rerender(view([...files, entry("f300")]));
        expect.soft(scroller.scrollTop).toBe(301 * 28 - 240);
        expect.soft(screen.queryByText("f000")?.closest(".sftp-row")).toHaveClass("sftp-row-focused");

        scroller.scrollTop = 1_400;
        fireEvent.scroll(scroller);
        fireEvent.click(sort);
        expect(scroller.scrollTop).toBe(1_400);
        expect(screen.queryByText("f000")).toBeNull();
        expect(onSelectionChange).toHaveBeenCalledExactlyOnceWith(new Set([files[0]!.path]));
    });

    it.each(["local", "remote"] as const)("starts a new selection when the %s shift-click anchor is filtered out", (source) => {
        const files = ["a.jar", "b.txt", "c.txt", "d.txt"].map(entry);
        const onSelection = vi.fn();
        function Pane() {
            const [query, setQuery] = useState("");
            const [selected, setSelected] = useState(new Set<string>());
            return <FilePane source={source} path="/remote" entries={files} loading={false} error={null}
                onNavigate={vi.fn()} onNavigateUp={vi.fn()} onRefresh={vi.fn()}
                searchMode="filter" searchQuery={query} onSearchQueryChange={setQuery}
                selectedEntries={selected} onSelectionChange={next => { setSelected(next); onSelection(next); }} />;
        }
        const { container } = render(<I18nProvider><Pane /></I18nProvider>);
        fireEvent.click(screen.getByText("a.jar"));
        fireEvent.change(screen.getByPlaceholderText("Filter by name..."), { target: { value: ".txt" } });
        fireEvent.click(screen.getByText("d.txt"), { shiftKey: true });
        expect.soft(onSelection).toHaveBeenLastCalledWith(new Set([files[3]!.path]));
        expect([...container.querySelectorAll(".sftp-row-selected .sftp-file-name")].map(row => row.textContent)).toEqual(["d.txt"]);
    });

    it("opens the last clicked row on Enter after clicking an archive and a regular file", () => {
        const archive = entry("app.jar");
        const notes = entry("notes.txt");
        const { scroller, onFileAction } = setup([archive, notes]);
        fireEvent.click(screen.getByText("app.jar"));
        fireEvent.click(screen.getByText("notes.txt"));
        expect(scroller).toHaveFocus();
        fireEvent.keyDown(scroller, { key: "Enter" });
        expect(onFileAction).toHaveBeenCalledExactlyOnceWith({ type: "open", entry: notes });
        expect(screen.getByText("notes.txt").closest(".sftp-row")).toHaveClass("sftp-row-focused");
    });

    it.each(["local", "remote"] as const)("keeps %s keyboard focus on the same path through refresh and sorting", (source) => {
        const directory = `/${source}`;
        const file = (name: string, size: number) => ({ ...entry(name), path: `${directory}/${name}`, size });
        const notes = file("notes.txt", 1);
        const refreshedNotes = { ...notes, size: 2 };
        const archive = file("app.jar", 10);
        const last = file("tail.txt", 20);
        const onFileAction = vi.fn();
        const onNavigate = vi.fn();
        const onSelectionChange = vi.fn();
        const onRefresh = vi.fn();
        const view = (files: FileEntry[], loading = false) => <I18nProvider>
            <FilePane source={source} path={directory}
                entries={source === "remote" ? files.map(file => [file.name, file.size, 0, 0] as const) : files}
                loading={loading} error={null} onNavigate={onNavigate} onNavigateUp={vi.fn()} onRefresh={onRefresh}
                onSelectionChange={onSelectionChange} onFileAction={onFileAction} />
        </I18nProvider>;
        const { container, rerender } = render(view([notes, last]));
        const scroller = container.querySelector(".sftp-table-body")!;
        const key = (key: string) => fireEvent.keyDown(scroller, { key });
        const focused = () => container.querySelector(".sftp-row-focused .sftp-file-name")?.textContent;
        const expectOpen = (file: FileEntry) => {
            expect.soft(onFileAction).toHaveBeenCalledExactlyOnceWith({ type: "open", entry: expect.objectContaining({ path: file.path, size: file.size }) });
            onFileAction.mockClear();
        };
        fireEvent.click(screen.getByText(notes.name));
        fireEvent.click(screen.getByTitle("Refresh"));
        expect(onRefresh).toHaveBeenCalledOnce();
        rerender(view([notes, last], true));
        key("Enter");
        expect(onFileAction).not.toHaveBeenCalled();
        rerender(view([archive, refreshedNotes, last]));
        expect.soft(focused()).toBe(notes.name);
        key("Enter");
        expectOpen(refreshedNotes);
        key("ArrowDown");
        expect.soft(onSelectionChange).toHaveBeenLastCalledWith(new Set([last.path]));
        key("ArrowUp");
        expect.soft(focused()).toBe(notes.name);

        fireEvent.click(screen.getByText(notes.name));
        fireEvent.click(container.querySelector(".sftp-col-header.sftp-col-size")!);
        expect([...container.querySelectorAll(".sftp-file-name")].map(node => node.textContent)).toEqual([notes.name, archive.name, last.name]);
        expect.soft(focused()).toBe(notes.name);
        key("Enter");
        expectOpen(refreshedNotes);

        rerender(view([archive, last]));
        expect.soft(focused()).toBeUndefined();
        key("Enter");
        expect.soft(onFileAction).not.toHaveBeenCalled();
        expect(onNavigate).not.toHaveBeenCalled();
    });

    it("sorts and filters compact rows, preserving link navigation and file metadata", () => {
        const rows: CompactRemoteEntry[] = [
            ["a-file", 42, 1_700_000_000, 0o104755],
            ["z-directory-link", 0, null, 0o120777, 2],
            ["b-file-link", 7, null, 0o120777, 3],
            ["c-broken-link", 0, null, 0o120777, 4],
        ];
        const onNavigate = vi.fn();
        const onFileAction = vi.fn();
        const view = (query: string) => (
            <I18nProvider>
                <FilePane source="remote" path="/" entries={rows} loading={false} error={null}
                    searchMode="filter" searchQuery={query} onNavigate={onNavigate}
                    onNavigateUp={vi.fn()} onRefresh={vi.fn()} onFileAction={onFileAction} />
            </I18nProvider>
        );
        const { container, rerender } = render(view(""));
        const names = () => [...container.querySelectorAll(".sftp-file-name")].map((el) => el.textContent);
        expect(names()).toEqual(["z-directory-link", "a-file", "b-file-link", "c-broken-link"]);
        fireEvent.doubleClick(screen.getByText("z-directory-link"));
        expect(onNavigate).toHaveBeenCalledExactlyOnceWith("/z-directory-link");
        expect(screen.getByText("-rwsr-xr-x")).toBeVisible();
        fireEvent.click(container.querySelector(".sftp-col-header.sftp-col-size")!);
        expect(names()).toEqual(["z-directory-link", "c-broken-link", "b-file-link", "a-file"]);
        rerender(view("FILE"));
        expect(names()).toEqual(["b-file-link", "a-file"]);
        fireEvent.doubleClick(screen.getByText("b-file-link"));
        expect(onFileAction).toHaveBeenCalledExactlyOnceWith({ type: "open", entry: {
            ...entry("b-file-link"), path: "/b-file-link", fileType: "symlink", size: 7,
            modified: null, permissions: 0o120777, permissionsStr: "lrwxrwxrwx", linkTarget: "file",
        } });
    });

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
