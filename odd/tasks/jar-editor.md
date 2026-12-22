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

## Tasks

- T1 — S1-S13 — explorer: map the SFTP browser, editor and guarded overwrite; then fix the technical design — in progress
- T2 — S6, S8, S11 — archive engine in Rust — pending
- T3 — S3-S7, S9 — commands and remote session — pending
- T4 — S3-S7, S10, S12, S13 — interface — pending
- T5 — S8, S9, S11 — independent review — pending

## Log

- L1 (user, verbatim): "te paso una lista de cosas que hay que hacer\n\n- poder editar archivos jar en los servidores y poder modificar los jar ahi mismo cambiando lo que tienen dentro asi como permite winrar".
- L2 (user choices): the three kinds of content in S2, less than 50 MB, and "No, empezá con los .jar" (the list has nothing else for now).
- L3 (parent): Risk: item 1 (replaces files on servers). Limits and safety rules S7-S11 are the parent's decisions.
