// features/sftp/SftpBookmarks.tsx — SFTP Directory Bookmarks dropdown component
//
// Provides a popover dropdown anchored next to the SFTP PathBar, allowing users
// to quickly jump to bookmarked paths, add the current path, or remove custom bookmarks.

import { useState, useRef, useEffect, useCallback } from "react";
import type { PaneSource } from "./sftp.types";
import {
  type SftpBookmark,
  getBookmarks,
  addBookmark,
  removeBookmark,
  resetBookmarks,
  isPathBookmarked,
} from "./sftpBookmarks.ts";

export interface SftpBookmarksProps {
  source: PaneSource;
  currentPath: string;
  onNavigate?: (path: string) => void;
  onSelect?: (path: string) => void;
  scope?: string;
}

export function SftpBookmarks({
  source,
  currentPath,
  onNavigate,
  onSelect,
  scope,
}: SftpBookmarksProps) {
  const [isOpen, setIsOpen] = useState(false);
  const [bookmarks, setBookmarks] = useState<SftpBookmark[]>(() =>
    getBookmarks(source, scope),
  );

  const containerRef = useRef<HTMLDivElement>(null);
  const triggerButtonRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  // Sync bookmarks when source or scope changes
  useEffect(() => {
    setBookmarks(getBookmarks(source, scope));
  }, [source, scope]);

  const isBookmarked = isPathBookmarked(bookmarks, currentPath);

  // Close dropdown on click outside
  useEffect(() => {
    if (!isOpen) return;

    const handlePointerDown = (e: MouseEvent | TouchEvent) => {
      if (
        containerRef.current &&
        !containerRef.current.contains(e.target as Node)
      ) {
        setIsOpen(false);
      }
    };

    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("touchstart", handlePointerDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("touchstart", handlePointerDown);
    };
  }, [isOpen]);

  const handleSelectBookmark = useCallback(
    (path: string) => {
      onSelect?.(path);
      onNavigate?.(path);
      setIsOpen(false);
    },
    [onNavigate, onSelect],
  );

  const handleAddCurrentPath = useCallback(() => {
    if (!currentPath) return;
    const updated = addBookmark(source, { path: currentPath }, scope);
    setBookmarks(updated);
  }, [source, currentPath, scope]);

  const handleDeleteBookmark = useCallback(
    (e: React.MouseEvent, id: string) => {
      e.stopPropagation();
      const updated = removeBookmark(source, id, scope);
      setBookmarks(updated);
    },
    [source, scope],
  );

  const handleResetDefaults = useCallback(() => {
    const updated = resetBookmarks(source, scope);
    setBookmarks(updated);
  }, [source, scope]);

  // Keyboard navigation inside the popover menu
  const handleMenuKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLDivElement>) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        setIsOpen(false);
        triggerButtonRef.current?.focus();
        return;
      }

      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        if (!menuRef.current) return;
        const focusable = Array.from(
          menuRef.current.querySelectorAll<HTMLButtonElement>(
            "button:not(:disabled)",
          ),
        );
        if (focusable.length === 0) return;
        const currentIndex = focusable.indexOf(
          document.activeElement as HTMLButtonElement,
        );
        let nextIndex = 0;
        if (e.key === "ArrowDown") {
          nextIndex =
            currentIndex >= 0 && currentIndex < focusable.length - 1
              ? currentIndex + 1
              : 0;
        } else {
          nextIndex =
            currentIndex > 0 ? currentIndex - 1 : focusable.length - 1;
        }
        focusable[nextIndex]?.focus();
      }
    },
    [],
  );

  return (
    <div
      ref={containerRef}
      className="sftp-bookmarks-container"
      data-source={source}
    >
      <button
        ref={triggerButtonRef}
        type="button"
        className={`sftp-nav-btn sftp-bookmarks-btn ${isOpen ? "active" : ""} ${isBookmarked ? "bookmarked" : ""}`}
        onClick={() => setIsOpen((prev) => !prev)}
        aria-label="Directory bookmarks"
        aria-expanded={isOpen}
        aria-haspopup="dialog"
        title={isBookmarked ? "Bookmarked directory" : "Directory bookmarks"}
      >
        <svg
          width="14"
          height="14"
          viewBox="0 0 24 24"
          fill={isBookmarked ? "currentColor" : "none"}
          stroke="currentColor"
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2" />
        </svg>
      </button>

      {isOpen && (
        <div
          ref={menuRef}
          className="sftp-bookmarks-popover"
          role="dialog"
          aria-label="Directory bookmarks"
          onKeyDown={handleMenuKeyDown}
        >
          <div className="sftp-bookmarks-header">
            <span>Bookmarks</span>
            <span className="sftp-bookmark-badge">{source}</span>
          </div>

          {!isBookmarked && currentPath && (
            <button
              type="button"
              className="sftp-bookmark-add-btn"
              onClick={handleAddCurrentPath}
            >
              <span className="sftp-bookmark-add-icon" aria-hidden="true">
                +
              </span>
              <span>Bookmark current path</span>
            </button>
          )}

          <ul className="sftp-bookmarks-list" role="list">
            {bookmarks.length === 0 ? (
              <li className="sftp-bookmarks-empty">No bookmarks saved</li>
            ) : (
              bookmarks.map((b) => (
                <li key={b.id} className="sftp-bookmark-row">
                  <button
                    type="button"
                    className="sftp-bookmark-item-btn"
                    onClick={() => handleSelectBookmark(b.path)}
                  >
                    <span className="sftp-bookmark-name">{b.name}</span>
                    <span className="sftp-bookmark-path" title={b.path}>
                      {b.path}
                    </span>
                  </button>
                  {!b.isDefault && (
                    <button
                      type="button"
                      className="sftp-bookmark-delete-btn"
                      onClick={(e) => handleDeleteBookmark(e, b.id)}
                      title={`Delete bookmark ${b.name}`}
                      aria-label={`Delete bookmark ${b.name}`}
                    >
                      ✕
                    </button>
                  )}
                </li>
              ))
            )}
          </ul>

          <div className="sftp-bookmarks-footer">
            <button
              type="button"
              className="sftp-bookmarks-reset-btn"
              onClick={handleResetDefaults}
            >
              Reset to defaults
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

export default SftpBookmarks;

