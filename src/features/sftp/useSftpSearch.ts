// features/sftp/useSftpSearch.ts — Remote pane filter/search state

import { useCallback, useLayoutEffect, useRef, useState } from "react";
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

	const generation = useRef(0);
	const { searchFiles, remotePane: { path } } = sftp;
	const pendingPath = sftp.remotePreview?.path;
	const searchPath = pendingPath ?? path;

	const invalidateSearch = useCallback(() => {
		generation.current++;
		setSearchResults([]);
		setSearchLoading(false);
	}, []);

	// Reset criteria only when switching workspaces, not when reconnecting or
	// navigating to another directory within the same workspace.
	useLayoutEffect(() => {
		setSearchMode(initialSearchMode ?? "filter");
		setSearchQuery(initialSearchQuery ?? "");
	}, [workspaceKey]);

	useLayoutEffect(() => {
		invalidateSearch();
		return () => { generation.current++; };
	}, [workspaceKey, searchPath, searchFiles, invalidateSearch]);

	const handleSearchQueryChange = useCallback(
		(query: string) => {
			invalidateSearch();
			setSearchQuery(query);
		},
		[invalidateSearch],
	);

	const handleSearchModeChange = useCallback((mode: SearchMode) => {
		invalidateSearch();
		setSearchMode(mode);
	}, [invalidateSearch]);

	const handleSearchSubmit = useCallback(async () => {
		if (!searchQuery.trim() || searchMode !== "search") return;
		const request = ++generation.current;
		setSearchLoading(true);
		setSearchResults([]);
		try {
			const results = await searchFiles(searchPath, searchQuery.trim());
			if (generation.current === request) setSearchResults(results);
		} catch (err) {
			if (generation.current === request) console.error("Search failed:", err);
		} finally {
			if (generation.current === request) setSearchLoading(false);
		}
	}, [searchQuery, searchMode, searchPath, searchFiles]);

	const handleSearchClear = useCallback(() => {
		invalidateSearch();
		setSearchQuery("");
	}, [invalidateSearch]);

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
