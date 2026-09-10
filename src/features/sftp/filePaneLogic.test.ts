// filePaneLogic.test.ts — Pure FilePane presentation logic

import { describe, it, expect } from "vitest";
import type { FileEntry } from "../../lib/types";
import {
  emptyStateKey,
  filterEntries,
  findPrefixMatchIndex,
  formatSize,
  isNavigable,
  isOpenableFile,
  isTypeSearchKey,
  nextRowClickSelection,
  nextSortConfig,
  parseDragPayload,
  serializeDragPayload,
  sortEntries,
} from "./filePaneLogic";

function entry(overrides: Partial<FileEntry> & { name: string }): FileEntry {
  return {
    path: `/remote/${overrides.name}`,
    fileType: "file",
    size: 0,
    permissions: 0,
    permissionsStr: "",
    modified: null,
    accessed: null,
    owner: null,
    group: null,
    ...overrides,
  };
}

const noModifiers = {
  ctrlKey: false,
  metaKey: false,
  altKey: false,
  shiftKey: false,
};

describe("entry classification", () => {
  it("treats directories and symlinks-to-directories as navigable", () => {
    expect(isNavigable(entry({ name: "a", fileType: "directory" }))).toBe(true);
    expect(
      isNavigable(
        entry({ name: "b", fileType: "symlink", linkTarget: "directory" }),
      ),
    ).toBe(true);
    expect(isNavigable(entry({ name: "c" }))).toBe(false);
    expect(
      isNavigable(
        entry({ name: "d", fileType: "symlink", linkTarget: "broken" }),
      ),
    ).toBe(false);
  });

  it("treats files and symlinks-to-files as openable", () => {
    expect(isOpenableFile(entry({ name: "a" }))).toBe(true);
    expect(
      isOpenableFile(
        entry({ name: "b", fileType: "symlink", linkTarget: "file" }),
      ),
    ).toBe(true);
    expect(isOpenableFile(entry({ name: "c", fileType: "directory" }))).toBe(
      false,
    );
  });
});

describe("sortEntries", () => {
  it("keeps directories first regardless of sort field and direction", () => {
    const entries = [
      entry({ name: "zeta.txt", size: 10 }),
      entry({ name: "alpha", fileType: "directory", size: 0 }),
    ];
    const asc = sortEntries(entries, { field: "size", direction: "asc" });
    const desc = sortEntries(entries, { field: "size", direction: "desc" });
    expect(asc[0]?.name).toBe("alpha");
    expect(desc[0]?.name).toBe("alpha");
  });

  it("sorts by name case-insensitively and honours direction", () => {
    const entries = [entry({ name: "b.txt" }), entry({ name: "A.txt" })];
    expect(
      sortEntries(entries, { field: "name", direction: "asc" }).map(
        (e) => e.name,
      ),
    ).toEqual(["A.txt", "b.txt"]);
    expect(
      sortEntries(entries, { field: "name", direction: "desc" }).map(
        (e) => e.name,
      ),
    ).toEqual(["b.txt", "A.txt"]);
  });

  it("does not mutate the input array", () => {
    const entries = [entry({ name: "b" }), entry({ name: "a" })];
    sortEntries(entries, { field: "name", direction: "asc" });
    expect(entries.map((e) => e.name)).toEqual(["b", "a"]);
  });
});

describe("filterEntries", () => {
  const entries = [entry({ name: "README.md" }), entry({ name: "notes.txt" })];

  it("filters case-insensitively in filter mode", () => {
    expect(filterEntries(entries, "read", "filter").map((e) => e.name)).toEqual(
      ["README.md"],
    );
  });

  it("returns everything when the query is empty or the mode is search", () => {
    expect(filterEntries(entries, "", "filter")).toBe(entries);
    expect(filterEntries(entries, "read", "search")).toBe(entries);
    expect(filterEntries(entries, undefined, undefined)).toBe(entries);
  });
});

describe("nextRowClickSelection", () => {
  const sorted = [
    entry({ name: "a" }),
    entry({ name: "b" }),
    entry({ name: "c" }),
  ];

  it("replaces the selection on a plain click", () => {
    const next = nextRowClickSelection(
      sorted[1]!,
      noModifiers,
      new Set(["/remote/a"]),
      sorted,
    );
    expect([...next]).toEqual(["/remote/b"]);
  });

  it("toggles the clicked entry with ctrl/meta", () => {
    const added = nextRowClickSelection(
      sorted[1]!,
      { ...noModifiers, ctrlKey: true },
      new Set(["/remote/a"]),
      sorted,
    );
    expect([...added]).toEqual(["/remote/a", "/remote/b"]);

    const removed = nextRowClickSelection(
      sorted[0]!,
      { ...noModifiers, metaKey: true },
      new Set(["/remote/a", "/remote/b"]),
      sorted,
    );
    expect([...removed]).toEqual(["/remote/b"]);
  });

  it("selects the range between the last selection and the click with shift", () => {
    const next = nextRowClickSelection(
      sorted[2]!,
      { ...noModifiers, shiftKey: true },
      new Set(["/remote/a"]),
      sorted,
    );
    expect([...next].sort()).toEqual(["/remote/a", "/remote/b", "/remote/c"]);
  });

  it("falls back to a single selection when shift is held with nothing selected", () => {
    const next = nextRowClickSelection(
      sorted[2]!,
      { ...noModifiers, shiftKey: true },
      new Set(),
      sorted,
    );
    expect([...next]).toEqual(["/remote/c"]);
  });
});

describe("drag payload", () => {
  it("round-trips entries preserving fileType and size", () => {
    const dragged = [
      entry({ name: "docs", fileType: "directory", size: 4096 }),
    ];
    const parsed = parseDragPayload(serializeDragPayload(dragged));
    expect(parsed).toHaveLength(1);
    expect(parsed![0]).toMatchObject({
      name: "docs",
      path: "/remote/docs",
      fileType: "directory",
      size: 4096,
    });
  });

  it("accepts the legacy bare-path format", () => {
    const parsed = parseDragPayload(JSON.stringify(["/remote/old.txt"]));
    expect(parsed![0]).toMatchObject({
      name: "old.txt",
      path: "/remote/old.txt",
      fileType: "file",
    });
  });

  it("returns null for invalid or non-array payloads", () => {
    expect(parseDragPayload("not json")).toBeNull();
    expect(parseDragPayload(JSON.stringify({ path: "/x" }))).toBeNull();
  });
});

describe("misc helpers", () => {
  it("formats sizes with unit-dependent precision", () => {
    expect(formatSize(0)).toBe("0 B");
    expect(formatSize(-1)).toBe("0 B");
    expect(formatSize(512)).toBe("512 B");
    expect(formatSize(1536)).toBe("1.5 KB");
  });

  it("toggles sort direction only when the field is unchanged", () => {
    const asc = { field: "name", direction: "asc" } as const;
    expect(nextSortConfig(asc, "name")).toEqual({
      field: "name",
      direction: "desc",
    });
    expect(nextSortConfig(asc, "size")).toEqual({
      field: "size",
      direction: "asc",
    });
  });

  it("picks the empty-state message from query and mode", () => {
    expect(emptyStateKey("q", "filter")).toBe("sftp.noFilterMatch");
    expect(emptyStateKey("q", "search")).toBe("sftp.noSearchResults");
    expect(emptyStateKey("", "filter")).toBe("sftp.emptyDir");
  });

  it("accepts printable keys without modifiers for type-to-search", () => {
    expect(isTypeSearchKey("a", noModifiers)).toBe(true);
    expect(isTypeSearchKey("-", noModifiers)).toBe(true);
    expect(isTypeSearchKey("ArrowDown", noModifiers)).toBe(false);
    expect(isTypeSearchKey("a", { ...noModifiers, ctrlKey: true })).toBe(false);
  });

  it("finds the first case-insensitive prefix match", () => {
    const entries = [entry({ name: "alpha" }), entry({ name: "Beta" })];
    expect(findPrefixMatchIndex(entries, "be")).toBe(1);
    expect(findPrefixMatchIndex(entries, "zz")).toBe(-1);
  });
});
