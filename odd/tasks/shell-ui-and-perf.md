# Shell-style UI redesign and SFTP/terminal performance

Branch `feat/shell-ui-and-perf`. Two independent fronts: (A) a visual redesign of the Tauri/React UI that takes the layout language of Gentle Shell desktop (floating panels, integrated title bar, tree sidebar, dense neutral look) with theme-configurable accents; (B) the slowness with large files and heavy directories on macOS.

## Specs

- S1 (user, verbatim): "solo se usa en mac mismo en archivos grandes o directororios pesados es super lento" — transfers of large files and folders, and browsing/listing heavy directories, must stop being slow on macOS.
- S2 (user, verbatim): "quiero una ionterfaz como gentle shell desktop" — chosen scope: "Rediseño visual en Tauri (recomendado)": keep Tauri + React + xterm.js; redesign the look and layout, no native rewrite.
- S3 (user choice): performance fixes "Sí, en paralelo" — performance and redesign run as parallel fronts.
- S4 (user choice): accent color "Configurable por tema" — the accent/palette must be selectable among several themes in settings (extend the existing theme system, `src/lib/themes`, `themeStore`, `ThemePicker`).
- S5 (agreed design reference, from comparing both apps' screenshots): floating rounded panels inset from the window edge with gaps between sidebar, main content and right rail; title bar integrated with macOS traffic lights (overlay title bar, no separate wasted title strip); denser tree-style sidebar (groups → sessions, hover actions, pinned bottom actions); right icon rail as its own panel; neutral gray base with a single accent; quieter status bar and active-session highlight.
- S6 (agreed perf fixes, from code diagnosis): (a) SFTP transfers keep multiple read/write requests in flight per file instead of one sequential 64 KiB round-trip (`src-tauri/src/ssh/sftp.rs`), with bounded memory and cancellation preserved; (b) virtualize `FilePane` rows (`src/features/sftp/FilePane.tsx`) with `@tanstack/react-virtual`; (c) throttle transfer progress to ~5–10 Hz and use narrow Zustand selectors (`useSftp.ts`, `src/stores/transferStore.ts`); (d) walk a folder tree once for conflict check + transfer and allow bounded file-level concurrency; (e) batch terminal output to xterm (~8–16 ms / size cap) (`src-tauri/src/ssh/terminal.rs`, `src/features/terminal/useTerminal.ts`).

- S7 (user choice, verbatim labels): "Resaltado suave estilo Gentle Shell" — "Sesión activa y fila seleccionada con tono suave + rayita de acento, sin caja naranja llena."; "Sidebar más limpia" — "Ocultar usuario@IP y el tiempo salvo al pasar el mouse o en la sesión activa."
- S8 (user choice): "Contador de archivos + teclas Inicio/Fin" — "\"74.567 elementos · 120 filtrados\" en el panel, y saltar al inicio/fin con el teclado."
- S9 (user choice): "Listado más liviano (carpetas 200k+)" — "Formato compacto para el listado: ~3 veces menos datos y RAM."
- S10 (user choice): "Merge primero fix/audit y luego PR a main".

## Tasks

- T1 — S1, S3, S6 — worker (perf) — commit: ce7ab03 (worker: cargo test 640 ok, pnpm test 1391 ok, tsc ok); independent verify: REQUIRES FIXES (see L4); fixes in c2cfe46 (worker: cargo test 649 ok, pnpm test 1391 ok, tsc ok); re-verify (mxs3ktz7): APPROVED, defects 1-4 fixed, S6a/d/e pass, 338/338 offline; non-blocking: forced terminal close under extreme backpressure
- T2 — S2, S4, S5 — worker (redesign) — commit: 04a7d55 (focused vitest 222/222; full suite, build and visual check in T3)
- T4 — S1, S6 — worker: large remote dir listing slow/hangs, `//` paths, persistent timing logs — commit: a44a5cb (worker: cargo test 656 ok, pnpm test 1397 ok, tsc ok; synthetic 75,123-entry stream test); independent verify: APPROVED after fixes cdd532a, f2fa48d (347/347 offline; limitations L10, L12); real-server timing pending on user
- T5 — S5, S6b — worker+parent: session view height, file pane scroll, row cap (<200), header gaps to drag region — commit: 6056b07 (tsc ok; AppLayout tests read CSS from disk, 12/12; full suite in T3); visual check on real app pending
- T6 — S5, S7 — worker (UI polish): soft active highlight, cleaner sidebar — pending
- T7 — S8, S9 — worker (sftp): entry counter + Home/End, compact listing payload — pending
- T8 — S10 — parent: merge fix/audit-2026-12 first, then PR to main — pending
- T3 — S1–S6 — parent: tsc ok, pnpm test 1391/1391, cargo test 649 ok (645 lib + 4 bridge), release .app built (updater signing skipped: no TAURI_SIGNING_PRIVATE_KEY); visual check on real app and real-server speed test pending on user

## Log

- L1 (user, original request in this thread): "revisa este proyecto y dime con que esta hecho?" → "es mejor tauri o migrar a rust para que sea mas fluida como gentle shell desktop" → "solo se usa en mac mismo en archivos grandes o directororios pesados es super lento y revisa como esta ahora mi UI" → "ya esta activado el permiso quiero una ionterfaz como gentle shell desktop"
- L2 (user answers): Enfoque = "Rediseño visual en Tauri (recomendado)"; Rendimiento = "Sí, en paralelo"; Acento = "Configurable por tema".
- L5 (user, on built app): "revisa los logs se demora en cargar full caprteas remotas con full archivos y se queda colgado en remoto sale" + screenshot path `/home/fitbank//BUZZSRI/errores`. No logs available (stderr only). T4 opened: slow/hanging large remote listing, `//` path join, persistent logs.
- L6 (user evidence): `ls -1 /home/fitbank/BUZZSRI/errores | wc -l` = 74567; files = 74566; `du -sh` = 1,4G; `time ls -la` real 0m1,125s; app takes ~1 minute. User: "y hay rutas con muchos mas". Targets sent to T4 worker: first rows < 1-2 s, full 75k listing in seconds, scale to 200k-500k, streamed batches, UI responsive.
- L7 (user, on a44a5cb build): "ya carga pero no deja scrolear ahora ahi revisa tu mismo" -> T5 opened (file panes overflow window, no scroll, status bar hidden).
- L8 (verify mxs4lfyk on a44a5cb): REQUIRES FIXES. (1 high) upload during pending navigation targets previous confirmed dir while UI shows new path; (2 high) cancel during CHANNEL_OPEN can orphan SSH channels; (3 medium) fallback read_dir spawned and not cancellable, unbounded residual work. READDIR pipelining, ACK/backpressure, stale-batch discard and logs pass. cargo test 344/344 offline. To be fixed after T5 worker finishes (shared src/features/sftp surface).
- L9 (user): "y ya se quedo bugueado de nuevo"; "al dar doble click arriba no se hace pantalla completa". Evidence: sftp log 28,865 entries first_batch_ms=135 total_ms=2249 (backend fast); WebKit.WebContent pid 21876 at ~98% CPU for 1m40s+ (frontend hang). Sent to T5 worker.
- L10 (decision, parent): L8 defect 3 (fallback read_dir not cancellable) deferred: fix needs RawSftpSession access via state.rs and touches remote access (src-tauri/src/remote/); its core behavior predates this branch. Defects 1-2 fixed in this branch.
- L11 (verify mxs59s1d on cdd532a): L8.1 fixed; L8.2 partial; listing integrity with row cap OK; 346/346 offline. Remaining: (high) never-arriving CHANNEL_OPEN confirmation starves later dedicated opens (15 s wait each); (medium, pre-existing) drop blocked during same-path refresh. Parent check on cdd532a build: double-click on title bar maximizes (1262x790 -> 1920x1050) on the vault screen.
- L12 (decision, parent): no vendored russh patch (dependency risk). Fix later-listing starvation with try_acquire + immediate fallback and same-path refresh drops; the lock held by a never-confirmed CHANNEL_OPEN stays a documented limitation of russh 0.50.4 (only with servers that keep SSH alive but never answer the open).
- L13 (evidence): defect fixes committed cdd532a (upload target, late CHANNEL_OPEN close) and f2fa48d (try_acquire fallback, same-path refresh drops); worker: cargo test 659 ok, pnpm test 1406 ok, tsc ok.
- L14 (real-server evidence on f2fa48d build): 74,567 entries first_batch_ms=35 total_ms=1056 (server ls -la 1.1 s); WebKit CPU 0.1% after load, RSS 320 MB; scroll works; status bar visible; double-click maximizes. Listing JSON 19.8 MB. End key had no visible effect (focus unclear). User chose S7-S10.
- L4 (verify mxs32f7a, on ce7ab03): S6b pass, S6c pass, S6a fail, S6d/S6e partial, S1 not proven (no real-server measurement). Defects: (1 high) cancel leaves queued pipelined writes in RawSftpSession; (2 high) pipeline handles lack guaranteed close on error/cancel; (3 medium) finish() result and cancel-during-close ignored -> Completed; (4 medium) disconnect aborts terminal task before OutputBatcher flush. Sent back to the T1 worker.
- L3 (evidence): explorer diagnosis ranked causes: sequential 64 KiB SFTP I/O (sftp.rs:32,647-683,755-786); double tree walk before folder download (useSftpTransfers.ts:66-78, sftp.rs:980-1001,1763); non-virtualized FilePane (FilePane.tsx:717-733); per-symlink sequential metadata (sftp.rs:248-280, commands/sftp.rs:1018-1045); per-chunk progress cloning Map (transferStore.ts:35-42, useSftp.ts:65); unbatched terminal output (ssh/terminal.rs:178-198, useTerminal.ts:560-568).
