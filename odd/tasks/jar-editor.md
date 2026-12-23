# Edit .jar files on the server

Open a .jar from the SFTP browser, change what is inside and save it back, like WinRAR.
Branch `feat/jar-editor`. Archives are processed on the user's computer; the server needs no Java or zip tool.

## Specs

- S1 (user, verbatim): "poder editar archivos jar en los servidores y poder modificar los jar ahi mismo cambiando lo que tienen dentro asi como permite winrar".
- S2 (user choices): what changes inside is "Archivos de configuración", "Clases compiladas (.class)" and "Librerías .jar que van adentro". The largest files weigh "Menos de 50 MB".
- S3 Open: a .jar, .war, .ear or .zip opened from the SFTP browser shows its content as folders and files, with size and a filter by name.
- S4 Edit text: configuration and other text files open in the existing editor and are changed in place. A binary file is never opened as text.
- S5 Replace, add, delete, extract: any entry, .class files and inner libraries included, can be replaced with a local file, added, deleted or extracted to the computer.
- S6 Nested archives: a .jar inside another opens the same way, and its changes are written back into the outer archive.
- S7 Nothing changes on the server until the user saves. Pending changes are listed and can be discarded; closing with pending changes asks first.
- S8 Fidelity: untouched entries keep their exact compressed bytes, order, method, dates, attributes and comments. A STORED entry stays STORED (Spring Boot requires it for inner libraries). META-INF/MANIFEST.MF keeps its place.
- S9 Safe save: the new archive is verified before upload; the original is kept as a backup next to it; the replacement uses the existing guarded overwrite, keeps the file mode and never leaves a partial .jar. If the remote file changed since it was opened, saving stops and asks.
- S10 A signed archive shows a warning before saving, because the change invalidates its signature. NexTerm does not remove or redo signatures.
- S11 Hostile or damaged archives: path traversal, absolute paths, duplicate names, encrypted entries, oversized or highly compressed content and invalid structures are refused or limited with a clear message. Nothing is written outside the chosen folder.
- S12 After saving, tell the user that a running application must be restarted. NexTerm restarts nothing.
- S13 Texts in English and Spanish, usable with the keyboard, same look as the rest of the app.

Out of scope: editing or decompiling .class as text, compiling Java, signing archives, restarting services, archives far above the stated size.

## Design

- D1 Engine: new module `src-tauri/src/archive/`, pure functions over bytes in memory, no file or network access. It parses the ZIP structure and copies untouched entries as byte ranges (local header, data and descriptor), then writes a new central directory. Any prefix before the first entry (executable Spring Boot jars start with a shell script) and the archive comment are kept. New compressed content uses `flate2`. The `zip` crate is used only in tests, as an independent reader.
- D2 Interface: open with limits; list entries (raw name, display name, sizes, method, date, directory, encrypted, signature file); read one entry; apply a set of changes (put, delete) and return new bytes; re-open and verify the result. A nested archive is addressed by a chain of entry names, and a change inside it rebuilds each level outwards.
- D3 Default limits: archive 200 MB, one expanded entry 200 MB, text editing 5 MB, 65,535 entries, 3 nested levels, bounded total expansion per operation. ZIP64, split and encrypted archives open read-only or are refused with a clear reason; they are never rewritten.
- D4 Safe replacement: new function next to the existing overwrite, which stays unchanged. Input: the bytes read at opening and the new bytes. Order: resolve links to the real file; read the remote file again and compare it with the opened bytes; upload the new content to an exclusive sibling and read it back; set the original mode, owner and group; write the backup `<name>.nexterm-<UTC date>-<time>.bak` exclusively with the same mode; check again; publish with an atomic rename. A running Java process keeps its old file open. Without POSIX rename, move the original to the backup name and restore it if publishing fails.
- D5 Outcomes: saved (with backup path), changed on the server, ownership or mode cannot be kept, no permission or space, cancelled, uncertain (with the paths to check). The two that need a decision return before anything is replaced and accept an explicit confirmation.
- D6 State: archives open in memory in the backend, tied to their SSH session; no temporary files. Closing the archive or the session drops them. The window asks before losing pending changes.
- D7 Text: strict UTF-8 only, with its BOM and line endings kept; Latin-1 is offered explicitly for .properties. Anything else is binary and is replaced, not edited.

### Commands (contract between backend and interface)

Fields are camelCase. `chain` is the list of entry ids from the outer archive to the open level (empty = outer). Entry ids are opaque strings, valid for the revision that returned them. Rejections of these commands are `{ code, detail? }`: engine codes (D2) plus `not_found`, `session_closed`, `stale`, `binary`, `not_utf8`, `not_encodable`, `local_file`, `io`, `cancelled`, `busy`.

- `archive_open(sessionId, path, transferId, onProgress: Channel<TransferEvent>)` → `ArchiveView { archiveId, name, path, size, level: Level }`
- `archive_level(archiveId, chain)` → `Level { revision, chain, signed, entries: Entry[], changes: PendingChange[] }`
- `Entry { id, name (full path inside), directory, size, compressedSize, stored, modified: string | null, signature, archive: boolean, ambiguous, state: "same" | "added" | "changed" }`
- `PendingChange { id, path: string[] (names from the outer archive), kind: "added" | "changed" | "deleted", size: number | null }`: all pending changes, at every level
- `archive_read_text(archiveId, chain, entryId, encoding: "utf-8" | "latin-1")` → `{ text, encoding, bom, lineEnding: "lf" | "crlf" | "mixed" }`
- `archive_write_text(archiveId, chain, entryId, text, encoding)` → `Level`
- `archive_replace(archiveId, chain, entryId, localPath)` → `Level`
- `archive_add(archiveId, chain, folder, localPaths, replaceExisting)` → `Level`; `duplicate_name` when an entry exists and `replaceExisting` is false
- `archive_delete(archiveId, chain, entryIds, folders)` → `Level`
- `archive_extract(archiveId, chain, entryIds, folders, destination, overwrite)` → `{ written, skipped: { name, code }[] }`
- `archive_revert(archiveId, changeId)` and `archive_discard(archiveId)` → `Level` of the outer archive
- `archive_save(archiveId, allowRemoteChange, allowMetadataChange, transferId, onProgress)` → tagged by `outcome`: `saved { path, backupPath, view: ArchiveView, warning? }`, `remoteChanged {}`, `metadataChange { detail }`, `cancelled {}`, `failed { reason: "permission" | "space" | "io", detail, paths }`, `uncertain { paths, detail }`
- `archive_close(archiveId)`. Cancel uses the existing `sftp_cancel_transfer`.

## Tasks

- T1 — S1-S13 — explorer and technical design D1-D7 — done
- T2 — S6, S8, S11, D1-D3 — archive engine — done: c8c8406, 1eda4d0, 66742f4
- T3 — S9, D4, D5 — safe replacement over SFTP — done: 8029dd4, 833ed3c, db12c14; two review rounds (L6, L7), last fixes checked again in T6
- T4 — S3-S7, S10, D6, D7, commands contract — done: 1eda4d0, d11a972, 878421f, 126e03a
- T5 — S3-S7, S10, S12, S13 — interface — done: b8f37e0, a9dea03
- T6 — S8, S9, S11 — independent review of the whole feature, PR and CI — pending

## Log

- L1 (user, verbatim): "te paso una lista de cosas que hay que hacer\n\n- poder editar archivos jar en los servidores y poder modificar los jar ahi mismo cambiando lo que tienen dentro asi como permite winrar".
- L2 (user choices): the three kinds of content in S2, less than 50 MB, and "No, empezá con los .jar" (the list has nothing else for now).
- L3 (parent): Risk: item 1 (replaces files on servers). Limits and safety rules S7-S11 are the parent's decisions.
- L4 (T1): `sftp_overwrite.rs` deletes its fallback backup, creates none with POSIX rename, writes the new file as 0600 and compares metadata taken while saving, so it cannot meet S9. The current editor checks only the first 8 KiB and falls back to Latin-1, so it cannot be reused without D7. `flate2 1.1.9` and `zip 4.6.1` are already in Cargo.lock.
- L5 (parent, checked): the engine opened 6527 real .jar files from this computer (read only). 6368 passed open, no-op and edit, and `unzip -t` accepted the 254 results sampled. 159 valid files were refused: 138 because "version needed" differs between the local and central headers, 19 because the local header carries a ZIP64 extra field although the sizes are classic (lombok, tomcat-embed-websocket), 1 duplicate name and 1 file/folder collision. S11 is read as: such names open and are marked ambiguous; they cannot be changed one by one.
- L6 (review of 8029dd4, changes required): cleanup could delete the only copy, stage and backup were not compared again, a link could move during the save, and a confirmed metadata change could widen or seal access. Fixed in 833ed3c.
- L7 (second review, changes required): the last comparison of the destination came before four long reads, the other bits could give access to an excluded group, an unknown identity could be confirmed, and the cleanup time was too short for large files. Fixed in db12c14.
- L8 (parent, checked): after 66742f4 all 6527 real .jar files open; 6526 pass the edit check and the other one refuses only the entry with an ambiguous name. `unzip -t` accepted the 261 results sampled. A Spring Boot shaped archive with 40 stored libraries kept every untouched entry identical after changing one library.
- L9 (measured by the worker): saving 48 MiB with 40 ms per request takes 185.65 s, mostly the two sequential writes.
- L10 (review of d11a972, changes required). Save and commands: L7 items confirmed; F1 closing the window drops the archives and exits without waiting for the confirmation, F2 Cmd+Q and the updater restart skip the wait for running saves, F3 without POSIX rename one failed read of the moved backup leaves the destination missing without trying to restore it, F4 (minor) verification reads drain for only 2 s. Engine and interface: F5 text can be applied to another entry with the same visible name, F6 extracting an inner library with pending changes returns the old one, F7 a failed extraction leaves a partial file with the final name, F8 an empty line is lost with mixed line endings, F9 Enter opens the previous archive after selecting another file, F10 a save that finishes while closing does not say so, F11 (minor) paths of an uncertain save disappear after an undo.
- L11 (fixes 217bd70, 878421f, 126e03a, d43d93f; re-check of 8f2f95c). Accepted: F3, F4, F5, F6, F7, F10, F11. Still open: F1 and F2 (Dock quit and logout skip the authorization; no exit with a locked vault or a dead webview; a failed update can leave the updater stuck), F8 (a CR and LF that meet rebuild every separator), F9 (Enter follows a position, not a file, after a refresh or sort), and line numbers drift from the text.
- L12 (parent, checked): extraction works on a real exFAT volume. 15 of 16 command tests pass with TMPDIR there; the other one requires an exclusive rename, which exFAT on macOS does not offer, so the app uses the exclusive create.
- L13 (review of 4eb0c01 and the exFAT change: approved). Four minor points fixed in ecdd9e6: focus kept visible after sorting, only visible files are acted on, range anchor in the archive list, lone CR in the line numbers.
- L14 (review of the exit in 5772f0e, changes required). Accepted: Dock quit and logout, authorization per request, waits for archive saves, failed installation. Open: E1 the native dialog can leave during the upload of a file edited with an external program, E2 after a webview reload unknown work counts as clean, E3 Retry after a reload does nothing, E4 unsaved text of the ordinary editor is not asked about (already so in 0.6.0; added to the scope by the parent because of S7).
- L15 (review of de5be16): E1-E4 confirmed as fixed. New finding E5: the automatic exit trusted the last 1.5 s poll of a file open in an external program, and there is no poll while the vault is locked. Fixed by the parent: the files are read again when leaving, and a changed, unreadable or never checked file asks first (AppExitExternalEdit.test.tsx, ArchiveCloseCoordinator.test.tsx; 3 cases failed before the fix).
- L16 (review of 100fa91): the polled cases are fixed; a file replaced while its hash or another file was being read was still approved. Fixed by the parent: metadata and sessions are compared again after all the reads, within the same 1.5 s (one test failed before the fix).
