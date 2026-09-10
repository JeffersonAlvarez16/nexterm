## Review

- **Correct:** Read-only review performed. I did **not** write `/Users/desarrollo/Documents/Proyectos/Propios/vpn/security-frontend.md` because the task also said **“Do not edit files”**. Also, `plan.md` and `progress.md` were not present at the requested paths.

### Findings

- **Low — Secrets remain in React state after export/import password dialogs close**
  - **Files:** `src/components/layout/Sidebar.tsx:633-666`, `src/components/layout/Sidebar.tsx:714-720`, `src/components/layout/Sidebar.tsx:1444-1551`, `src/components/layout/Sidebar.tsx:1554-1618`
  - **Evidence:** Export/import passwords are cleared when opening the flow (`:625-627`, `:693-694`) or when unchecking “include passwords” (`:1477-1482`), but successful export/import and cancel/close only call `setExportDialog(false)` / `setImportPasswordDialog(null)` without clearing `exportPassword`, `exportPasswordConfirm`, or `importPassword`.
  - **Exploit scenario:** On a shared/unlocked workstation, browser/Tauri devtools, memory snapshots, or a later UI bug could expose the export/import password after the dialog is visually closed.
  - **Fix recommendation:** Centralize close handlers that clear sensitive state on every close/success/cancel path:
    - `setExportPassword(""); setExportPasswordConfirm("");`
    - `setImportPassword("");`
    - then close the dialog.

- **Low — Connection/auth passwords can linger in component state after close**
  - **Files:** `src/features/connection/ConnectionDialog.tsx:148-163`, `src/features/connection/ConnectionDialog.tsx:264-277`, `src/features/connection/ConnectionDialog.tsx:499-504`, `src/features/connection/AuthPrompt.tsx:38-47`, `src/features/connection/AuthPrompt.tsx:51-73`
  - **Evidence:** `ConnectionDialog` clears `passwords` only when `open` becomes true (`:148-163`), not after save/cancel/close. `AuthPrompt` clears password only on submit (`:43-46`), while `onClose={onCancel}` does not clear local password state.
  - **Exploit scenario:** A user types an SSH password, cancels/closes, and the password remains in mounted React state until the component is reopened/unmounted.
  - **Fix recommendation:** Clear local password state in close/cancel handlers and after successful vault storage. For `AuthPrompt`, wrap `onCancel` with a local `handleCancel` that resets `password` and `rememberPassword`.

- **Low — Silent copy-on-select can put terminal secrets on system clipboard indefinitely**
  - **File:** `src/features/terminal/useTerminal.ts:392-408`
  - **Evidence:** Ctrl/Cmd copy and mouse-up selection both call `navigator.clipboard.writeText(selection)` directly. `src/lib/clipboard.ts` has `copySecret()` with timeout clearing, but terminal selection uses raw clipboard writes.
  - **Exploit scenario:** User selects terminal output containing a token/private key/password; the app silently copies it to the OS clipboard, where other apps or later paste targets can read it.
  - **Fix recommendation:** Consider disabling copy-on-select by default, adding a visible setting, or adding “copied selection” feedback with a “clear clipboard” action. For known secret flows, use `copySecret()`.

### Positive evidence / no issue found

- **Terminal pastejacking is guarded:** right-click paste checks `isRiskyPaste()` before writing (`src/features/terminal/TerminalView.tsx:241-258`), and native keyboard/middle-click paste is intercepted before xterm handles it (`src/features/terminal/useTerminal.ts:439-466`). Risky paste requires confirmation (`src/features/terminal/TerminalView.tsx:317-345`).
- **Command history is opt-in:** capture defaults to `false` (`src/stores/commandHistoryStore.ts:61-68`) and the reducer refuses to accumulate typed data while disabled (`src/features/terminal/useTerminal.ts:662-670`).
- **Snippet secrets are handled carefully:** runtime values are not persisted (`src/stores/snippetStore.ts:87-90`), password variables are masked in preview and cleared after injection/close (`src/features/snippets/SnippetVariableModal.tsx:90-132`).
- **No obvious React XSS sink found:** grep found no `dangerouslySetInnerHTML`/HTML injection usage in `src`. File viewer renders remote file text as React children, not HTML (`src/features/sftp/FileViewer.tsx:489-498`), and startup command previews render commands inside `<code>{cmd}</code>` (`src/features/connection/StartupCommandsDialog.tsx:49-52`).