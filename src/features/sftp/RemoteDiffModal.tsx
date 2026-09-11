// features/sftp/RemoteDiffModal.tsx — Visual line-by-line diff modal for SFTP remote file edits

import { useMemo } from "react";
import { Dialog } from "../../components/ui/Dialog";
import { Button } from "../../components/ui/Button";

/* ─── Types ──────────────────────────────────────────── */

export type DiffLineType = "unchanged" | "added" | "removed";

export interface DiffLine {
  type: DiffLineType;
  text: string;
  originalLineNumber?: number;
  modifiedLineNumber?: number;
}

export interface DiffResult {
  lines: DiffLine[];
  addedCount: number;
  removedCount: number;
  unchangedCount: number;
}

export interface RemoteDiffModalProps {
  open?: boolean;
  filename?: string;
  fileName?: string;
  originalText: string;
  modifiedText: string;
  onClose: () => void;
  onConfirm?: () => void;
  onSave?: () => void;
  saving?: boolean;
  saveLabel?: string;
  confirmLabel?: string;
  title?: string;
}

/* ─── Diff Engine ────────────────────────────────────── */

/**
 * Computes a line-by-line diff between originalText and modifiedText
 * using prefix/suffix trimming and dynamic programming LCS.
 */
export function computeDiff(
  originalText: string,
  modifiedText: string,
): DiffResult {
  const lines1 = originalText.length === 0 ? [] : originalText.split(/\r?\n/);
  const lines2 = modifiedText.length === 0 ? [] : modifiedText.split(/\r?\n/);

  // 1. Common prefix trimming
  let start = 0;
  while (
    start < lines1.length &&
    start < lines2.length &&
    lines1[start] === lines2[start]
  ) {
    start++;
  }

  // 2. Common suffix trimming
  let end1 = lines1.length - 1;
  let end2 = lines2.length - 1;
  while (
    end1 >= start &&
    end2 >= start &&
    lines1[end1] === lines2[end2]
  ) {
    end1--;
    end2--;
  }

  const prefixLines: DiffLine[] = [];
  for (let i = 0; i < start; i++) {
    prefixLines.push({
      type: "unchanged",
      text: lines1[i] ?? "",
      originalLineNumber: i + 1,
      modifiedLineNumber: i + 1,
    });
  }

  const mid1 = lines1.slice(start, end1 + 1);
  const mid2 = lines2.slice(start, end2 + 1);
  const n = mid1.length;
  const m = mid2.length;

  const middleItems: Array<{ type: DiffLineType; text: string }> = [];

  if (n === 0 && m === 0) {
    // No middle lines
  } else if (n === 0) {
    for (let j = 0; j < m; j++) {
      middleItems.push({ type: "added", text: mid2[j] ?? "" });
    }
  } else if (m === 0) {
    for (let i = 0; i < n; i++) {
      middleItems.push({ type: "removed", text: mid1[i] ?? "" });
    }
  } else if (n * m > 1_000_000) {
    // Safety guard for massive files
    for (let i = 0; i < n; i++) {
      middleItems.push({ type: "removed", text: mid1[i] ?? "" });
    }
    for (let j = 0; j < m; j++) {
      middleItems.push({ type: "added", text: mid2[j] ?? "" });
    }
  } else {
    // LCS dynamic programming
    const dp: number[][] = Array.from({ length: n + 1 }, () => new Array(m + 1).fill(0));

    for (let i = 0; i < n; i++) {
      const row = dp[i + 1];
      const prevRow = dp[i];
      if (!row || !prevRow) continue;
      for (let j = 0; j < m; j++) {
        if (mid1[i] === mid2[j]) {
          row[j + 1] = (prevRow[j] ?? 0) + 1;
        } else {
          row[j + 1] = Math.max(row[j] ?? 0, prevRow[j + 1] ?? 0);
        }
      }
    }

    // Backtrack from dp[n][m]
    let i = n;
    let j = m;
    const rev: Array<{ type: DiffLineType; text: string }> = [];

    while (i > 0 || j > 0) {
      const line1 = mid1[i - 1];
      const line2 = mid2[j - 1];
      const row = dp[i];
      const prevRow = dp[i - 1];
      const valLeft = j > 0 && row ? (row[j - 1] ?? 0) : -1;
      const valUp = i > 0 && prevRow ? (prevRow[j] ?? 0) : -1;

      if (i > 0 && j > 0 && line1 === line2 && line1 !== undefined) {
        rev.push({ type: "unchanged", text: line1 });
        i--;
        j--;
      } else if (j > 0 && (i === 0 || valLeft >= valUp)) {
        rev.push({ type: "added", text: line2 ?? "" });
        j--;
      } else if (i > 0 && (j === 0 || valLeft < valUp)) {
        rev.push({ type: "removed", text: line1 ?? "" });
        i--;
      }
    }

    rev.reverse();
    middleItems.push(...rev);
  }

  // Assign accurate 1-indexed line numbers
  let currentOrig = start + 1;
  let currentMod = start + 1;
  const middleLines: DiffLine[] = [];

  for (const item of middleItems) {
    if (item.type === "unchanged") {
      middleLines.push({
        type: "unchanged",
        text: item.text,
        originalLineNumber: currentOrig++,
        modifiedLineNumber: currentMod++,
      });
    } else if (item.type === "removed") {
      middleLines.push({
        type: "removed",
        text: item.text,
        originalLineNumber: currentOrig++,
      });
    } else if (item.type === "added") {
      middleLines.push({
        type: "added",
        text: item.text,
        modifiedLineNumber: currentMod++,
      });
    }
  }

  // Common suffix lines
  const suffixLen = lines1.length - 1 - end1;
  const suffixLines: DiffLine[] = [];
  for (let k = 0; k < suffixLen; k++) {
    const origIdx = end1 + 1 + k;
    const modIdx = end2 + 1 + k;
    suffixLines.push({
      type: "unchanged",
      text: lines1[origIdx] ?? "",
      originalLineNumber: origIdx + 1,
      modifiedLineNumber: modIdx + 1,
    });
  }

  const allLines = [...prefixLines, ...middleLines, ...suffixLines];

  let addedCount = 0;
  let removedCount = 0;
  let unchangedCount = 0;

  for (const line of allLines) {
    if (line.type === "added") addedCount++;
    else if (line.type === "removed") removedCount++;
    else if (line.type === "unchanged") unchangedCount++;
  }

  return {
    lines: allLines,
    addedCount,
    removedCount,
    unchangedCount,
  };
}

/* ─── Component ───────────────────────────────────────── */

export function RemoteDiffModal({
  open = true,
  filename,
  fileName,
  originalText,
  modifiedText,
  onClose,
  onConfirm,
  onSave,
  saving = false,
  saveLabel,
  confirmLabel,
  title = "Review Changes",
}: RemoteDiffModalProps) {
  const displayName = fileName ?? filename ?? "Untitled";

  const diff = useMemo(
    () => computeDiff(originalText, modifiedText),
    [originalText, modifiedText],
  );

  const handleSave = () => {
    if (onSave) onSave();
    if (onConfirm) onConfirm();
  };

  if (!open) return null;

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title=""
      width="880px"
      className="diff-modal-dialog"
      aria-label={`Diff for ${displayName}`}
    >
      <div className="diff-modal" data-testid="diff-modal">
        {/* Header */}
        <div className="diff-modal-header">
          <div className="diff-header-left">
            <h3 className="diff-header-title">{title}</h3>
            <span className="diff-filename" title={displayName}>
              {displayName}
            </span>
          </div>

          <div
            className="diff-stats"
            aria-label={`+${diff.addedCount} / -${diff.removedCount} lines`}
          >
            <span className="diff-stat-added" data-testid="diff-stat-added">
              +{diff.addedCount}
            </span>
            <span className="diff-stat-separator"> / </span>
            <span className="diff-stat-removed" data-testid="diff-stat-removed">
              -{diff.removedCount}
            </span>
            <span className="diff-stat-label"> lines</span>
          </div>

          <button
            type="button"
            className="dialog-close diff-close-btn"
            onClick={onClose}
            aria-label="Close"
          >
            &times;
          </button>
        </div>

        {/* Diff content / lines view */}
        <div className="diff-body" data-testid="diff-body">
          {diff.lines.length === 0 ? (
            <div className="diff-empty-state">
              <p>No changes detected</p>
            </div>
          ) : (
            diff.lines.map((line, index) => (
              <div
                key={index}
                className={`diff-line diff-line-${line.type}`}
                data-line-type={line.type}
                data-testid={`diff-line-${line.type}`}
              >
                <div className="diff-gutter" data-testid="diff-gutter">
                  <span className="diff-gutter-num diff-gutter-orig">
                    {line.originalLineNumber != null ? line.originalLineNumber : ""}
                  </span>
                  <span className="diff-gutter-num diff-gutter-mod">
                    {line.modifiedLineNumber != null ? line.modifiedLineNumber : ""}
                  </span>
                </div>
                <div className="diff-content" data-testid="diff-content">
                  <span className="diff-sign" aria-hidden="true">
                    {line.type === "added" ? "+" : line.type === "removed" ? "-" : " "}
                  </span>
                  <span className="diff-text">{line.text || " "}</span>
                </div>
              </div>
            ))
          )}
        </div>

        {/* Footer actions */}
        <div className="diff-modal-footer">
          <Button
            variant="secondary"
            onClick={onClose}
            data-testid="diff-cancel-btn"
          >
            Cancel
          </Button>
          <Button
            variant="primary"
            onClick={handleSave}
            disabled={saving}
            data-testid="diff-save-btn"
          >
            {saving ? "Saving..." : (saveLabel ?? confirmLabel ?? "Save")}
          </Button>
        </div>
      </div>
    </Dialog>
  );
}
