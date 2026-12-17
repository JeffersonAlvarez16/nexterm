// features/sftp/filePaneTypes.ts — Shared FilePane types
//
// Lives outside FilePane.tsx so the logic module and the row component can
// reference them without importing the component.

import type { FileEntry, SearchResult } from "../../lib/types";
import type { PaneSource, FileAction } from "./sftp.types";
import type { RemoteListingPreview } from "./remoteListing";
import type { ListingEntry } from "./listingEntries";

export type SearchMode = "filter" | "search";

export interface FilePaneProps {
  source: PaneSource;
  path: string;
  entries: ListingEntry[];
  loading: boolean;
  listingPreview?: RemoteListingPreview<ListingEntry> | null;
  error: string | null;
  onNavigate: (path: string) => void;
  onNavigateUp: () => void;
  onRefresh: () => void;
  onContextMenu?: (e: React.MouseEvent, entry: FileEntry | null) => void;
  selectedEntries?: Set<string>;
  onSelectionChange?: (selected: Set<string>) => void;
  // File actions (open, etc.)
  onFileAction?: (action: FileAction) => void;
  // Drag and drop
  onDragStart?: (entries: FileEntry[]) => void;
  onDrop?: (entries: FileEntry[]) => void;
  // Search (remote pane only)
  searchMode?: SearchMode;
  searchQuery?: string;
  searchResults?: SearchResult[];
  searchLoading?: boolean;
  onSearchQueryChange?: (query: string) => void;
  onSearchModeChange?: (mode: SearchMode) => void;
  onSearchSubmit?: () => void;
  onSearchClear?: () => void;
  // Navigation history (for PathBar)
  canGoBack?: boolean;
  canGoForward?: boolean;
  onGoBack?: () => void;
  onGoForward?: () => void;
  onGoHome?: () => void;
  // Focus management (PR3)
  isFocused?: boolean;
  onPaneFocus?: () => void;
  // Per-pane toolbar actions
  onTransfer?: () => void;
  onNewFolder?: () => void;
  selectedCount?: number;
}
