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

## Tasks

- T1 — S1-S13 — explorer and technical design D1-D7 — done
- T2 — S6, S8, S11, D1-D3 — worker, branch feat/jar-editor: archive engine in Rust — in progress
- T3 — S9, D4, D5 — worker, branch feat/jar-safe-replace (worktree): safe replacement over SFTP — in progress
- T4 — S3-S7, S10, D6, D7 — commands and open-archive state, after T2 and T3 — pending
- T5 — S3-S7, S10, S12, S13 — interface, after T4 — pending
- T6 — S8, S9, S11 — independent review of T2-T5 — pending

## Log

- L1 (user, verbatim): "te paso una lista de cosas que hay que hacer\n\n- poder editar archivos jar en los servidores y poder modificar los jar ahi mismo cambiando lo que tienen dentro asi como permite winrar".
- L2 (user choices): the three kinds of content in S2, less than 50 MB, and "No, empezá con los .jar" (the list has nothing else for now).
- L3 (parent): Risk: item 1 (replaces files on servers). Limits and safety rules S7-S11 are the parent's decisions.
- L4 (T1): `sftp_overwrite.rs` deletes its fallback backup, creates none with POSIX rename, writes the new file as 0600 and compares metadata taken while saving, so it cannot meet S9. The current editor checks only the first 8 KiB and falls back to Latin-1, so it cannot be reused without D7. `flate2 1.1.9` and `zip 4.6.1` are already in Cargo.lock.
