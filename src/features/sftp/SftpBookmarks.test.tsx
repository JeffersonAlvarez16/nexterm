// features/sftp/SftpBookmarks.test.tsx — Unit tests for SFTP Directory Bookmarks
//
// Verifies:
// - Default bookmarks are present for remote and local panes
// - Adding and removing custom bookmarks (with localStorage persistence)
// - Selecting a bookmark invokes onNavigate / onSelect
// - Keyboard navigation (Escape closes, Enter selects)
// - Resetting to defaults

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";
import { SftpBookmarks } from "./SftpBookmarks.tsx";
import {
  getBookmarks,
  addBookmark,
  removeBookmark,
  resetBookmarks,
  isPathBookmarked,
  normalizeBookmarkPath,
  getDefaultBookmarkName,
  DEFAULT_REMOTE_BOOKMARKS,
  DEFAULT_LOCAL_BOOKMARKS,
} from "./sftpBookmarks.ts";

describe("sftpBookmarks utility functions", () => {
  beforeEach(() => {
    window.localStorage?.clear();
  });

  it("returns default remote bookmarks when storage is empty", () => {
    const bookmarks = getBookmarks("remote");
    expect(bookmarks).toEqual(DEFAULT_REMOTE_BOOKMARKS);
  });

  it("returns default local bookmarks when storage is empty", () => {
    const bookmarks = getBookmarks("local");
    expect(bookmarks).toEqual(DEFAULT_LOCAL_BOOKMARKS);
  });

  it("normalizes trailing slashes properly", () => {
    expect(normalizeBookmarkPath("/var/log/")).toBe("/var/log");
    expect(normalizeBookmarkPath("/")).toBe("/");
    expect(normalizeBookmarkPath("")).toBe("");
  });

  it("derives sensible default bookmark names from paths", () => {
    expect(getDefaultBookmarkName("/var/log")).toBe("log");
    expect(getDefaultBookmarkName("/var/www/html/")).toBe("html");
    expect(getDefaultBookmarkName("/")).toBe("/");
    expect(getDefaultBookmarkName("~")).toBe("~");
  });

  it("checks whether a path is already bookmarked", () => {
    const bookmarks = [{ id: "1", name: "Logs", path: "/var/log" }];
    expect(isPathBookmarked(bookmarks, "/var/log")).toBe(true);
    expect(isPathBookmarked(bookmarks, "/var/log/")).toBe(true);
    expect(isPathBookmarked(bookmarks, "/var/log/nginx")).toBe(false);
  });

  it("adds a new bookmark and persists to localStorage", () => {
    const updated = addBookmark("remote", {
      path: "/opt/custom-app",
      name: "Custom App",
    });
    expect(updated.some((b) => b.path === "/opt/custom-app")).toBe(true);

    const reloaded = getBookmarks("remote");
    expect(reloaded.some((b) => b.path === "/opt/custom-app" && b.name === "Custom App")).toBe(
      true,
    );
  });

  it("removes a bookmark and persists to localStorage", () => {
    const withAdded = addBookmark("remote", {
      id: "test-bm-1",
      path: "/opt/app",
      name: "App",
    });
    expect(withAdded.some((b) => b.id === "test-bm-1")).toBe(true);

    const afterRemove = removeBookmark("remote", "test-bm-1");
    expect(afterRemove.some((b) => b.id === "test-bm-1")).toBe(false);

    const reloaded = getBookmarks("remote");
    expect(reloaded.some((b) => b.id === "test-bm-1")).toBe(false);
  });

  it("resets bookmarks to defaults", () => {
    addBookmark("remote", { path: "/test/path" });
    const reset = resetBookmarks("remote");
    expect(reset).toEqual(DEFAULT_REMOTE_BOOKMARKS);

    const reloaded = getBookmarks("remote");
    expect(reloaded).toEqual(DEFAULT_REMOTE_BOOKMARKS);
  });
});

describe("SftpBookmarks UI component", () => {
  beforeEach(() => {
    window.localStorage?.clear();
  });

  it("renders trigger button and displays default remote bookmarks when opened", () => {
    render(
      <SftpBookmarks
        source="remote"
        currentPath="/var/log"
        onNavigate={vi.fn()}
      />,
    );

    const triggerBtn = screen.getByRole("button", {
      name: /directory bookmarks/i,
    });
    expect(triggerBtn).toBeInTheDocument();

    // Open dropdown
    fireEvent.click(triggerBtn);

    // Verify default remote bookmarks exist
    expect(screen.getByText("System Logs")).toBeInTheDocument();
    expect(screen.getByText("/var/log")).toBeInTheDocument();
    expect(screen.getByText("Configuration")).toBeInTheDocument();
    expect(screen.getByText("/etc")).toBeInTheDocument();
    expect(screen.getByText("Web Root")).toBeInTheDocument();
    expect(screen.getByText("/var/www")).toBeInTheDocument();
  });

  it("displays default local bookmarks when source is local", () => {
    render(
      <SftpBookmarks
        source="local"
        currentPath="~"
        onNavigate={vi.fn()}
      />,
    );

    const triggerBtn = screen.getByRole("button", {
      name: /directory bookmarks/i,
    });
    fireEvent.click(triggerBtn);

    expect(screen.getByText("User Home")).toBeInTheDocument();
    expect(screen.getByText("Downloads")).toBeInTheDocument();
    expect(screen.getByText("~/Downloads")).toBeInTheDocument();
    expect(screen.getByText("Documents")).toBeInTheDocument();
  });

  it("invokes onNavigate when a bookmark item is clicked and closes the dropdown", () => {
    const handleNavigate = vi.fn();
    render(
      <SftpBookmarks
        source="remote"
        currentPath="/home"
        onNavigate={handleNavigate}
      />,
    );

    // Open dropdown
    fireEvent.click(screen.getByRole("button", { name: /directory bookmarks/i }));

    // Click "Configuration" (/etc) bookmark
    const configBtn = screen.getByRole("button", { name: /configuration/i });
    fireEvent.click(configBtn);

    expect(handleNavigate).toHaveBeenCalledWith("/etc");
    // Popover closes after navigation
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("invokes onSelect when provided", () => {
    const handleSelect = vi.fn();
    render(
      <SftpBookmarks
        source="remote"
        currentPath="/home"
        onSelect={handleSelect}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /directory bookmarks/i }));
    const configBtn = screen.getByRole("button", { name: /configuration/i });
    fireEvent.click(configBtn);

    expect(handleSelect).toHaveBeenCalledWith("/etc");
  });

  it("shows 'Bookmark current path' only when current path is not bookmarked", () => {
    const { rerender } = render(
      <SftpBookmarks
        source="remote"
        currentPath="/var/log"
        onNavigate={vi.fn()}
      />,
    );

    // /var/log is a default bookmark, so add button should not be present
    fireEvent.click(screen.getByRole("button", { name: /directory bookmarks/i }));
    expect(
      screen.queryByRole("button", { name: /bookmark current path/i }),
    ).not.toBeInTheDocument();

    // Rerender with an unbookmarked path
    rerender(
      <SftpBookmarks
        source="remote"
        currentPath="/opt/my-app"
        onNavigate={vi.fn()}
      />,
    );

    // Should now show the 'Bookmark current path' button
    expect(
      screen.getByRole("button", { name: /bookmark current path/i }),
    ).toBeInTheDocument();
  });

  it("adds and removes custom bookmarks", () => {
    render(
      <SftpBookmarks
        source="remote"
        currentPath="/var/data/custom"
        onNavigate={vi.fn()}
      />,
    );

    // Open dropdown
    fireEvent.click(screen.getByRole("button", { name: /directory bookmarks/i }));

    const addBtn = screen.getByRole("button", {
      name: /bookmark current path/i,
    });
    fireEvent.click(addBtn);

    // New bookmark should now be in the list
    expect(screen.getByText("/var/data/custom")).toBeInTheDocument();
    // 'Bookmark current path' button should disappear since it is now bookmarked
    expect(
      screen.queryByRole("button", { name: /bookmark current path/i }),
    ).not.toBeInTheDocument();

    // Custom bookmark should have a delete button, while defaults do not
    const deleteBtn = screen.getByRole("button", {
      name: /delete bookmark custom/i,
    });
    expect(deleteBtn).toBeInTheDocument();

    // Delete the custom bookmark
    fireEvent.click(deleteBtn);

    // Now it should be gone and the add button returns
    expect(screen.queryByText("/var/data/custom")).not.toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /bookmark current path/i }),
    ).toBeInTheDocument();
  });

  it("does not trigger onNavigate when deleting a bookmark", () => {
    const handleNavigate = vi.fn();
    render(
      <SftpBookmarks
        source="remote"
        currentPath="/var/data/test"
        onNavigate={handleNavigate}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /directory bookmarks/i }));
    fireEvent.click(screen.getByRole("button", { name: /bookmark current path/i }));

    const deleteBtn = screen.getByRole("button", {
      name: /delete bookmark test/i,
    });
    fireEvent.click(deleteBtn);

    expect(handleNavigate).not.toHaveBeenCalled();
  });

  it("closes popover when Escape key is pressed", () => {
    render(
      <SftpBookmarks
        source="remote"
        currentPath="/home"
        onNavigate={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /directory bookmarks/i }));
    const popover = screen.getByRole("dialog");
    expect(popover).toBeInTheDocument();

    fireEvent.keyDown(popover, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("navigates keyboard focus with ArrowDown and ArrowUp", () => {
    render(
      <SftpBookmarks
        source="remote"
        currentPath="/unbookmarked"
        onNavigate={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /directory bookmarks/i }));
    const popover = screen.getByRole("dialog");
    const addBtn = screen.getByRole("button", { name: /bookmark current path/i });

    // Focus the first button
    addBtn.focus();
    expect(document.activeElement).toBe(addBtn);

    // Arrow down moves focus
    fireEvent.keyDown(popover, { key: "ArrowDown" });
    expect(document.activeElement).not.toBe(addBtn);

    // Arrow up moves focus back
    fireEvent.keyDown(popover, { key: "ArrowUp" });
    expect(document.activeElement).toBe(addBtn);
  });

  it("resets bookmarks when 'Reset to defaults' is clicked", () => {
    render(
      <SftpBookmarks
        source="remote"
        currentPath="/var/data/reset-test"
        onNavigate={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: /directory bookmarks/i }));
    fireEvent.click(screen.getByRole("button", { name: /bookmark current path/i }));
    expect(screen.getByText("/var/data/reset-test")).toBeInTheDocument();

    const resetBtn = screen.getByRole("button", { name: /reset to defaults/i });
    fireEvent.click(resetBtn);

    expect(screen.queryByText("/var/data/reset-test")).not.toBeInTheDocument();
    expect(screen.getByText("/var/log")).toBeInTheDocument();
  });
});
