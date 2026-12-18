// features/sftp/FilePaneRow.tsx — Single file row of the FilePane listing
//
// Memoized so re-rendering the pane (selection, filter, focus changes) only
// re-renders the rows whose own props actually changed.

import { memo, useMemo, type CSSProperties } from "react";
import type { FileEntry } from "../../lib/types";
import { materializeEntry, type ListingEntry } from "./listingEntries";
import {
        formatDate,
        formatSize,
        getFileIcon,
        isNavigable,
} from "./filePaneLogic";

interface FilePaneRowProps {
        row: ListingEntry;
        directory: string;
        style: CSSProperties;
        isSelected: boolean;
        isKeyboardFocused: boolean;
        draggable: boolean;
        onRowClick: (entry: FileEntry, e: React.MouseEvent) => void;
        onRowDoubleClick: (entry: FileEntry) => void;
        onRowContextMenu: (
                entry: FileEntry,
                isSelected: boolean,
                e: React.MouseEvent,
        ) => void;
        onRowDragStart: (e: React.DragEvent, entry: FileEntry) => void;
}

export const FilePaneRow = memo(function FilePaneRow({
        row,
        directory,
        style,
        isSelected,
        isKeyboardFocused,
        draggable,
        onRowClick,
        onRowDoubleClick,
        onRowContextMenu,
        onRowDragStart,
}: FilePaneRowProps) {
        const entry = useMemo(() => materializeEntry(row, directory), [row, directory]);
        return (
                <div
                        style={style}
                        className={`sftp-row ${isSelected ? "sftp-row-selected" : ""} ${isKeyboardFocused ? "sftp-row-focused" : ""}`}
                        onClick={(e) => onRowClick(entry, e)}
                        onDoubleClick={() => onRowDoubleClick(entry)}
                        onContextMenu={(e) =>
                                onRowContextMenu(entry, isSelected, e)
                        }
                        draggable={draggable}
                        onDragStart={(e) => onRowDragStart(e, entry)}
                >
                        <div className="sftp-col-name">
                                <span className="sftp-file-icon">
                                        {getFileIcon(entry)}
                                </span>
                                <span
                                        className="sftp-file-name"
                                        title={entry.name}
                                >
                                        {entry.name}
                                </span>
                        </div>
                        <div className="sftp-col-size">
                                {isNavigable(entry)
                                        ? "\u2014"
                                        : formatSize(entry.size)}
                        </div>
                        <div className="sftp-col-date">
                                {formatDate(entry.modified)}
                        </div>
                        <div className="sftp-col-perms">
                                <span
                                        className="sftp-perms"
                                        title={`${entry.permissions.toString(8)}`}
                                >
                                        {entry.permissionsStr || "\u2014"}
                                </span>
                        </div>
                </div>
        );
});
