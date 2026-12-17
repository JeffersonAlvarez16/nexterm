# Shell-style UI redesign and SFTP/terminal performance

Branch `feat/shell-ui-and-perf`. Two independent fronts: (A) a visual redesign of the Tauri/React UI that takes the layout language of Gentle Shell desktop (floating panels, integrated title bar, tree sidebar, dense neutral look) with theme-configurable accents; (B) the slowness with large files and heavy directories on macOS.

## Specs

- S1 (user, verbatim): "solo se usa en mac mismo en archivos grandes o directororios pesados es super lento" — transfers of large files and folders, and browsing/listing heavy directories, must stop being slow on macOS.
- S2 (user, verbatim): "quiero una ionterfaz como gentle shell desktop" — chosen scope: "Rediseño visual en Tauri (recomendado)": keep Tauri + React + xterm.js; redesign the look and layout, no native rewrite.
- S3 (user choice): performance fixes "Sí, en paralelo" — performance and redesign run as parallel fronts.
- S4 (user choice): accent color "Configurable por tema" — the accent/palette must be selectable among several themes in settings (extend the existing theme system, `src/lib/themes`, `themeStore`, `ThemePicker`).
- S5 (agreed design reference, from comparing both apps' screenshots): floating rounded panels inset from the window edge with gaps between sidebar, main content and right rail; title bar integrated with macOS traffic lights (overlay title bar, no separate wasted title strip); denser tree-style sidebar (groups → sessions, hover actions, pinned bottom actions); right icon rail as its own panel; neutral gray base with a single accent; quieter status bar and active-session highlight.
- S6 (agreed perf fixes, from code diagnosis): (a) SFTP transfers keep multiple read/write requests in flight per file instead of one sequential 64 KiB round-trip (`src-tauri/src/ssh/sftp.rs`), with bounded memory and cancellation preserved; (b) virtualize `FilePane` rows (`src/features/sftp/FilePane.tsx`) with `@tanstack/react-virtual`; (c) throttle transfer progress to ~5–10 Hz and use narrow Zustand selectors (`useSftp.ts`, `src/stores/transferStore.ts`); (d) walk a folder tree once for conflict check + transfer and allow bounded file-level concurrency; (e) batch terminal output to xterm (~8–16 ms / size cap) (`src-tauri/src/ssh/terminal.rs`, `src/features/terminal/useTerminal.ts`).

## Tasks

- T1 — S1, S3, S6 — worker (perf) — commit: ce7ab03 (worker: cargo test 640 ok, pnpm test 1391 ok, tsc ok); independent verify: REQUIRES FIXES (see L4); fixes in c2cfe46 (worker: cargo test 649 ok, pnpm test 1391 ok, tsc ok); re-verify (mxs3ktz7): APPROVED, defects 1-4 fixed, S6a/d/e pass, 338/338 offline; non-blocking: forced terminal close under extreme backpressure
- T2 — S2, S4, S5 — worker (redesign) — commit: 04a7d55 (focused vitest 222/222; full suite, build and visual check in T3)
- T3 — S1–S6 — parent: tsc ok, pnpm test 1391/1391, cargo test 649 ok (645 lib + 4 bridge), release .app built (updater signing skipped: no TAURI_SIGNING_PRIVATE_KEY); visual check on real app and real-server speed test pending on user

## Log

- L1 (user, original request in this thread): "revisa este proyecto y dime con que esta hecho?" → "es mejor tauri o migrar a rust para que sea mas fluida como gentle shell desktop" → "solo se usa en mac mismo en archivos grandes o directororios pesados es super lento y revisa como esta ahora mi UI" → "ya esta activado el permiso quiero una ionterfaz como gentle shell desktop"
- L2 (user answers): Enfoque = "Rediseño visual en Tauri (recomendado)"; Rendimiento = "Sí, en paralelo"; Acento = "Configurable por tema".
- L4 (verify mxs32f7a, on ce7ab03): S6b pass, S6c pass, S6a fail, S6d/S6e partial, S1 not proven (no real-server measurement). Defects: (1 high) cancel leaves queued pipelined writes in RawSftpSession; (2 high) pipeline handles lack guaranteed close on error/cancel; (3 medium) finish() result and cancel-during-close ignored -> Completed; (4 medium) disconnect aborts terminal task before OutputBatcher flush. Sent back to the T1 worker.
- L3 (evidence): explorer diagnosis ranked causes: sequential 64 KiB SFTP I/O (sftp.rs:32,647-683,755-786); double tree walk before folder download (useSftpTransfers.ts:66-78, sftp.rs:980-1001,1763); non-virtualized FilePane (FilePane.tsx:717-733); per-symlink sequential metadata (sftp.rs:248-280, commands/sftp.rs:1018-1045); per-chunk progress cloning Map (transferStore.ts:35-42, useSftp.ts:65); unbatched terminal output (ssh/terminal.rs:178-198, useTerminal.ts:560-568).
