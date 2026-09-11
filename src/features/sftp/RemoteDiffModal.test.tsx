// features/sftp/RemoteDiffModal.test.tsx — Unit tests for RemoteDiffModal component

import { describe, it, expect, vi, beforeAll } from "vitest";
import { render, screen, fireEvent } from "@testing-library/react";

// jsdom does not implement native <dialog> modal API
beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function showModal() {
    this.open = true;
  };
  HTMLDialogElement.prototype.close = function close() {
    this.open = false;
  };
});

import { RemoteDiffModal, computeDiff } from "./RemoteDiffModal";

describe("computeDiff algorithm", () => {
  it("returns empty lines and zero counts for empty texts", () => {
    const result = computeDiff("", "");
    expect(result.lines).toEqual([]);
    expect(result.addedCount).toBe(0);
    expect(result.removedCount).toBe(0);
    expect(result.unchangedCount).toBe(0);
  });

  it("calculates unchanged lines correctly for identical text", () => {
    const original = "alpha\nbeta\ngamma";
    const modified = "alpha\nbeta\ngamma";
    const result = computeDiff(original, modified);

    expect(result.addedCount).toBe(0);
    expect(result.removedCount).toBe(0);
    expect(result.unchangedCount).toBe(3);
    expect(result.lines).toHaveLength(3);
    expect(result.lines.every((l) => l.type === "unchanged")).toBe(true);
    expect(result.lines[0]).toEqual({
      type: "unchanged",
      text: "alpha",
      originalLineNumber: 1,
      modifiedLineNumber: 1,
    });
    expect(result.lines[2]).toEqual({
      type: "unchanged",
      text: "gamma",
      originalLineNumber: 3,
      modifiedLineNumber: 3,
    });
  });

  it("calculates added lines when starting from empty", () => {
    const original = "";
    const modified = "first line\nsecond line";
    const result = computeDiff(original, modified);

    expect(result.addedCount).toBe(2);
    expect(result.removedCount).toBe(0);
    expect(result.unchangedCount).toBe(0);
    expect(result.lines).toHaveLength(2);
    expect(result.lines[0]).toEqual({
      type: "added",
      text: "first line",
      modifiedLineNumber: 1,
    });
    expect(result.lines[1]).toEqual({
      type: "added",
      text: "second line",
      modifiedLineNumber: 2,
    });
  });

  it("calculates removed lines when deleting all content", () => {
    const original = "line 1\nline 2";
    const modified = "";
    const result = computeDiff(original, modified);

    expect(result.addedCount).toBe(0);
    expect(result.removedCount).toBe(2);
    expect(result.unchangedCount).toBe(0);
    expect(result.lines).toHaveLength(2);
    expect(result.lines[0]).toEqual({
      type: "removed",
      text: "line 1",
      originalLineNumber: 1,
    });
    expect(result.lines[1]).toEqual({
      type: "removed",
      text: "line 2",
      originalLineNumber: 2,
    });
  });

  it("accurately calculates added, removed, and unchanged lines in mixed edits", () => {
    const original = [
      "import React from 'react';",
      "const App = () => {",
      "  console.log('old');",
      "  return <div>Hello</div>;",
      "};",
    ].join("\n");

    const modified = [
      "import React from 'react';",
      "const App = () => {",
      "  console.log('new');",
      "  console.log('extra');",
      "  return <div>Hello</div>;",
      "};",
    ].join("\n");

    const result = computeDiff(original, modified);

    // Unchanged lines: import, const App, return, }; (4 lines)
    // Removed lines: console.log('old'); (1 line)
    // Added lines: console.log('new'); console.log('extra'); (2 lines)
    expect(result.unchangedCount).toBe(4);
    expect(result.removedCount).toBe(1);
    expect(result.addedCount).toBe(2);
    expect(result.lines).toHaveLength(7);

    // Verify ordering: deletions before additions for replaced lines
    const removedIndex = result.lines.findIndex((l) => l.type === "removed");
    const firstAddedIndex = result.lines.findIndex((l) => l.type === "added");
    expect(removedIndex).toBeLessThan(firstAddedIndex);
    expect(result.lines[removedIndex]?.text).toBe("  console.log('old');");
    expect(result.lines[firstAddedIndex]?.text).toBe("  console.log('new');");
  });

  it("handles CRLF line endings cleanly", () => {
    const original = "header\r\nrow 1\r\nfooter";
    const modified = "header\r\nrow 1 modified\r\nfooter";
    const result = computeDiff(original, modified);

    expect(result.unchangedCount).toBe(2);
    expect(result.removedCount).toBe(1);
    expect(result.addedCount).toBe(1);
    expect(result.lines.find((l) => l.type === "removed")?.text).toBe("row 1");
    expect(result.lines.find((l) => l.type === "added")?.text).toBe("row 1 modified");
  });
});

describe("RemoteDiffModal component rendering", () => {
  const defaultProps = {
    fileName: "config.json",
    originalText: '{\n  "version": "1.0",\n  "active": false\n}',
    modifiedText: '{\n  "version": "1.1",\n  "active": true,\n  "debug": true\n}',
    onClose: vi.fn(),
    onSave: vi.fn(),
  };

  it("renders null when open=false", () => {
    const { container } = render(
      <RemoteDiffModal {...defaultProps} open={false} />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("renders modal container, header, and filename", () => {
    render(<RemoteDiffModal {...defaultProps} />);

    expect(screen.getByTestId("diff-modal")).toBeDefined();
    expect(screen.getByText("config.json")).toBeDefined();
    expect(screen.getByText("Review Changes")).toBeDefined();
  });

  it("supports filename alias prop", () => {
    render(
      <RemoteDiffModal
        filename="server.conf"
        originalText="a"
        modifiedText="b"
        onClose={vi.fn()}
        onSave={vi.fn()}
      />,
    );

    expect(screen.getByText("server.conf")).toBeDefined();
  });

  it("displays diff stats in header (+X / -Y lines)", () => {
    render(<RemoteDiffModal {...defaultProps} />);

    const addedStat = screen.getByTestId("diff-stat-added");
    const removedStat = screen.getByTestId("diff-stat-removed");

    // config.json diff: 3 added, 2 removed, 2 unchanged
    expect(addedStat.textContent).toBe("+3");
    expect(removedStat.textContent).toBe("-2");
    expect(screen.getByText(/lines/i)).toBeDefined();
  });

  it("renders line-by-line comparison with unchanged, added, and removed classes", () => {
    render(<RemoteDiffModal {...defaultProps} />);

    const addedLines = screen.getAllByTestId("diff-line-added");
    const removedLines = screen.getAllByTestId("diff-line-removed");
    const unchangedLines = screen.getAllByTestId("diff-line-unchanged");

    expect(addedLines.length).toBe(3);
    expect(removedLines.length).toBe(2);
    expect(unchangedLines.length).toBe(2);

    // Added lines display '+' prefix
    for (const line of addedLines) {
      expect(line.querySelector(".diff-sign")?.textContent).toBe("+");
      expect(line.className).toContain("diff-line-added");
    }

    // Removed lines display '-' prefix
    for (const line of removedLines) {
      expect(line.querySelector(".diff-sign")?.textContent).toBe("-");
      expect(line.className).toContain("diff-line-removed");
    }

    // Gutter elements and content elements are properly rendered
    const gutters = screen.getAllByTestId("diff-gutter");
    const contents = screen.getAllByTestId("diff-content");
    expect(gutters.length).toBe(7);
    expect(contents.length).toBe(7);
  });

  it("renders empty state message when there are no lines", () => {
    render(
      <RemoteDiffModal
        fileName="empty.txt"
        originalText=""
        modifiedText=""
        onClose={vi.fn()}
        onSave={vi.fn()}
      />,
    );

    expect(screen.getByText("No changes detected")).toBeDefined();
    expect(screen.getByTestId("diff-stat-added").textContent).toBe("+0");
    expect(screen.getByTestId("diff-stat-removed").textContent).toBe("-0");
  });
});

describe("RemoteDiffModal user interactions", () => {
  it("Cancel button triggers onClose callback", () => {
    const onClose = vi.fn();
    render(
      <RemoteDiffModal
        fileName="test.txt"
        originalText="hello"
        modifiedText="world"
        onClose={onClose}
        onSave={vi.fn()}
      />,
    );

    const cancelBtn = screen.getByTestId("diff-cancel-btn");
    expect(cancelBtn.textContent).toBe("Cancel");
    fireEvent.click(cancelBtn);

    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("header close button (&times;) triggers onClose callback", () => {
    const onClose = vi.fn();
    render(
      <RemoteDiffModal
        fileName="test.txt"
        originalText="hello"
        modifiedText="world"
        onClose={onClose}
        onSave={vi.fn()}
      />,
    );

    const closeBtn = screen.getByLabelText("Close");
    fireEvent.click(closeBtn);

    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("Save button triggers onSave callback", () => {
    const onSave = vi.fn();
    render(
      <RemoteDiffModal
        fileName="test.txt"
        originalText="hello"
        modifiedText="world"
        onClose={vi.fn()}
        onSave={onSave}
      />,
    );

    const saveBtn = screen.getByTestId("diff-save-btn");
    expect(saveBtn.textContent).toBe("Save");
    fireEvent.click(saveBtn);

    expect(onSave).toHaveBeenCalledTimes(1);
  });

  it("Save button triggers onConfirm callback when provided", () => {
    const onConfirm = vi.fn();
    render(
      <RemoteDiffModal
        fileName="test.txt"
        originalText="hello"
        modifiedText="world"
        onClose={vi.fn()}
        onConfirm={onConfirm}
      />,
    );

    const saveBtn = screen.getByTestId("diff-save-btn");
    fireEvent.click(saveBtn);

    expect(onConfirm).toHaveBeenCalledTimes(1);
  });

  it("displays custom saveLabel or confirmLabel if provided", () => {
    render(
      <RemoteDiffModal
        fileName="test.txt"
        originalText="hello"
        modifiedText="world"
        onClose={vi.fn()}
        onSave={vi.fn()}
        confirmLabel="Confirm & Upload"
      />,
    );

    expect(screen.getByText("Confirm & Upload")).toBeDefined();
  });

  it("disables Save button and displays loading state when saving=true", () => {
    const onSave = vi.fn();
    render(
      <RemoteDiffModal
        fileName="test.txt"
        originalText="hello"
        modifiedText="world"
        onClose={vi.fn()}
        onSave={onSave}
        saving={true}
      />,
    );

    const saveBtn = screen.getByTestId("diff-save-btn");
    expect(saveBtn).toBeDisabled();
    expect(screen.getByText("Saving...")).toBeDefined();

    fireEvent.click(saveBtn);
    expect(onSave).not.toHaveBeenCalled();
  });
});
