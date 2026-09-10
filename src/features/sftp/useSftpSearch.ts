// features/sftp/useSftpSearch.ts — Remote pane filter/search state

import { useCallback, useEffect, useState } from "react";
import type { SearchResult } from "../../lib/types";
import type { SearchMode } from "./filePaneTypes";
import type { useSftp } from "./useSftp";

type SftpApi = ReturnType<typeof useSftp>;

interface UseSftpSearchParams {
	sftp: SftpApi;
	workspaceKey: string | null;
	initialSearchMode: SearchMode | undefined;
	initialSearchQuery: string | undefined;
}

export function useSftpSearch({
	sftp,
	workspaceKey,
	initialSearchMode,
	initialSearchQuery,
}: UseSftpSearchParams) {
	const [searchMode, setSearchMode] = useState<SearchMode>(
		() => initialSearchMode ?? "filter",
	);
	const [searchQuery, setSearchQuery] = useState(() => initialSearchQuery ?? "");
	const [searchResults, setSearchResults] = useState<SearchResult[]>([]);
	const [searchLoading, setSearchLoading] = useState(false);

	// Reset to the snapshot of the workspace we just switched to
	useEffect(() => {
		setSearchMode(initialSearchMode ?? "filter");
		setSearchQuery(initialSearchQuery ?? "");
		setSearchResults([]);
		setSearchLoading(false);
	}, [workspaceKey]);

	const handleSearchQueryChange = useCallback(
		(query: string) => {
			setSearchQuery(query);
			// In search mode, clear previous results when query changes
			if (searchMode === "search") {
				setSearchResults([]);
			}
		},
		[searchMode],
	);

	const handleSearchModeChange = useCallback((mode: SearchMode) => {
		setSearchMode(mode);
		setSearchResults([]);
		setSearchLoading(false);
	}, []);

	const handleSearchSubmit = useCallback(async () => {
		if (!searchQuery.trim() || searchMode !== "search") return;
		setSearchLoading(true);
		setSearchResults([]);
		try {
			const results = await sftp.searchFiles(
				sftp.remotePane.path,
				searchQuery.trim(),
			);
			setSearchResults(results);
		} catch (err) {
			console.error("Search failed:", err);
		} finally {
			setSearchLoading(false);
		}
	}, [searchQuery, searchMode, sftp]);

	const handleSearchClear = useCallback(() => {
		setSearchQuery("");
		setSearchResults([]);
		setSearchLoading(false);
	}, []);

	return {
		searchMode,
		searchQuery,
		searchResults,
		searchLoading,
		handleSearchQueryChange,
		handleSearchModeChange,
		handleSearchSubmit,
		handleSearchClear,
	};
}
