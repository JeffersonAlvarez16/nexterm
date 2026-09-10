## Review

- Note: `/Users/desarrollo/Documents/Proyectos/Propios/vpn/plan.md` and `progress.md` were not present (`ENOENT`). I did not write `security-tauri.md` because the task also says “Do not edit files”; per review-only rules, no-edit wins.
- Note: Engram memory tools were not available in this subagent toolset, so I could not save discoveries there.

### Blocker — High: Rust IPC bypasses Tauri filesystem capability and allows arbitrary local file read/write

- **Evidence**
  - `src-tauri/capabilities/default.json:13-14` only grants Tauri FS plugin defaults plus temp metadata.
  - `src-tauri/src/commands/sftp.rs:1138-1144` explicitly states local file I/O uses Rust because Rust commands are “not subject to” the JS fs scope.
  - `src-tauri/src/commands/sftp.rs:1150-1158` exposes `local_read_text_file(path)` and `local_write_text_file(path, content)` directly over IPC with no path allowlist, canonicalization, file-size guard, symlink policy, or user-consent token.
  - Registered globally in `src-tauri/src/lib.rs:193-197`.
  - Frontend calls these directly in `src/features/editor/useFileEditor.ts:59-86`.
- **Exploit scenario**
  - Any renderer compromise/XSS can invoke `local_read_text_file({ path: "~/.ssh/id_ed25519" })`-style absolute paths if readable as UTF-8, or overwrite arbitrary user-writable text files via `local_write_text_file`, including shell startup files, project files, config files, or app data.
- **Fix recommendation**
  - Do not expose arbitrary Rust filesystem I/O. Bind local editing to paths selected through Tauri dialog + scoped FS permissions, or issue short-lived backend file grants after a user gesture.
  - Canonicalize paths, reject symlink escapes, enforce allowed roots, cap file size before reading, and require explicit overwrite confirmation.
  - If arbitrary local editing is a core feature, treat it as privileged: add a user-visible permission model and command-specific guardrails.

### Blocker — High: Broad IPC surface makes renderer compromise equivalent to local/remote control

- **Evidence**
  - `src-tauri/src/lib.rs:141-225` registers many commands on the main window, including local FS (`list_local_dir`, `open_local_file`, `local_write_text_file`), vault mutation (`vault_reset`, `store_credential`), SFTP delete/write/download, SSH exec, Docker/Proxmox lifecycle actions.
  - `src-tauri/src/commands/exec.rs:96-103` exposes `ssh_exec(session_id, command, timeout_secs)` with arbitrary command string.
- **Exploit scenario**
  - A malicious script running in the renderer can enumerate sessions, run arbitrary commands on connected hosts, delete remote files through SFTP, reset the vault, or manipulate credentials without a user gesture.
- **Fix recommendation**
  - Split capabilities/windows by privilege, remove nonessential commands from the main UI surface, and add backend authorization/confirmation for destructive or remote-exec commands.
  - For `ssh_exec`, require explicit interactive user action or restrict to controlled command templates where possible.

### Note — Medium: Unused/broad shell plugin capability expands attack surface

- **Evidence**
  - Shell plugin is installed in Rust: `src-tauri/src/lib.rs:128`.
  - Capability grants `"shell:default"`: `src-tauri/capabilities/default.json:15`.
  - Package depends on `@tauri-apps/plugin-shell`, but search found no frontend import/use of it.
- **Exploit scenario**
  - If `shell:default` permits opening/executing shell plugin actions beyond what the app needs, renderer compromise gets an additional native escape surface.
- **Fix recommendation**
  - Remove `tauri-plugin-shell`, `@tauri-apps/plugin-shell`, and `"shell:default"` if unused.
  - If needed, replace with a minimal shell allowlist.

### Note — Medium: SSH key generation accepts path traversal despite “bare filename only” contract

- **Evidence**
  - Comment says `filename` is “bare filename only, no path”: `src-tauri/src/commands/keygen.rs:47`.
  - Implementation directly does `ssh_dir.join(&filename)` and `ssh_dir.join(format!("{filename}.pub"))`: `src-tauri/src/commands/keygen.rs:62-65`.
  - Writes private/public key to those paths: `src-tauri/src/commands/keygen.rs:106-110`.
- **Exploit scenario**
  - A compromised renderer can pass `../somefile` and create new files outside `~/.ssh` if the destination does not already exist.
- **Fix recommendation**
  - Reject path separators, absolute paths, `.`/`..`, Windows drive prefixes, and reserved names. Accept only a strict filename regex such as `^[A-Za-z0-9._-]+$`, then verify canonical parent is exactly `~/.ssh`.

### Correct

- Vault and profile storage use app data paths and hardened writes:
  - Vault path is `{app_data_dir}/vault.json`: `src-tauri/src/vault.rs:161-172`.
  - Vault save uses `fs_secure::secure_write`: `src-tauri/src/vault.rs:531-532`.
  - Profiles path is `{app_data_dir}/profiles.json`: `src-tauri/src/profile.rs:284-291`.
  - Profiles are saved via `fs_secure::secure_write`: `src-tauri/src/profile.rs:347-365`.
- Updater config has signature key and GitHub endpoint:
  - `src-tauri/tauri.conf.json:42-47`.
- CSP blocks inline scripts and limits connect targets:
  - `src-tauri/tauri.conf.json:25-27`.
  - It still allows inline styles only, not inline scripts.