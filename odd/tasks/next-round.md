# Next round: publish, auto-updates, UX polish, robustness

Branch base `feat/header-ux` (contains feat/agent-access + header/sidebar redesign + 0.6.0). Four tracks chosen by the user; executed in order, each in reviewable commits.

## Specs

- S1 (user choice, verbatim label): "Cerrar lo pendiente y publicar" — "Probar comandos del agente en certificación (Staging), mergear PR #4 y arreglar release.yml (binarios universales + firma)."
- S2 (user choice): "Releases automáticos y updater" — "Configurar la clave del updater y notarización en CI: tu compañero recibe actualizaciones solo, sin DMG ni xattr."
- S3 (user choice): "Pulido de UX" — "Favoritos, renombrar sesiones, atajos (⌘K para saltar a una sesión), Agentes en pantalla propia, arranque sin parpadeo."
- S4 (user choice): "Robustez y seguridad" — "Actualizar russh/russh-sftp para cerrar lo diferido (@cert-authority, canal colgado, cancelación de listado) y Llavero 'solo este dispositivo'."
- S5 (evidence): local universal build failed because Tauri only lipo-merges the main binary; `nexterm-mcp` and `nexterm-remote-bridge` were missing in `target/universal-apple-darwin/release/` and the bundle signing failed on the unsigned subcomponents. Manual fix: lipo both, codesign inner binaries then the app (hardened runtime), hdiutil DMG, codesign DMG.

- S6 (review of cc17f59): "remember" persists the typed secret only after the connection succeeds and was not cancelled, for passwords and passphrases. A rejected secret never overwrites a stored one.
- S7: secrets are used and stored exactly as typed (no trim) in the profile form (user and bastion secrets), test_connection and AuthPrompt. Empty means "none"; whitespace-only is a value.
- S8: only a structurally valid encrypted key asks for a passphrase. Truncated headers (PKCS#8 `BEGIN ENCRYPTED PRIVATE KEY`, PEM `Proc-Type: 4,ENCRYPTED`, first PuTTY line) return KeyError. Valid encrypted OpenSSH, PKCS#8, PEM AES-128-CBC and PuTTY keys still ask.
- S9: "Key file not found" only for ErrorKind::NotFound; other read failures (for example an inaccessible parent directory) report the real error.
- S10: saving a profile after removing a user deletes that user's vault entries (all types) and nothing else. If users were removed while an existing vault is locked, return VaultLocked and change nothing, as delete_profile does. Saves that remove no user keep working with a locked vault.
- S11: encrypted export with credentials carries only the secret of the active auth type (password or passphrase) and import restores it under the same type for the new ids. Exports without credentials contain neither. Older exports still import.
- S12: store_credential wraps `value` in Zeroizing before any await.
- S13: pressing the already active auth method keeps the typed secret; switching method clears it, both ways.

- S14 (user confirmed connecting works once told where to click): the connect button is always visible, double click on a profile connects, and the profile form offers "Guardar y Conectar" next to "Guardar". Plain save never connects; a failed save never connects.

- S15: a dialog closed by its parent (`open` becomes false) never calls `onClose`. Only user dismissal does (Escape, backdrop, close button), exactly once. Submitting AuthPrompt or the MFA dialog must not cancel the running attempt.
- S16: "Guardar y Conectar" never stores the secret used to connect before authentication succeeds; it connects with "remember" semantics (S6). Secrets of other users are stored on save. A failed credential store is reported, keeps the form open and does not connect.
- S17: a failed save (VaultLocked included) shows a visible role="alert" message in the form, which stays open with its values.
- S18: the backend refuses to store a credential whose profile/user (or bastion id) no longer exists or whose type does not match the current auth method. Lock order: profiles, then vault.
- S19: every profile save with an unlocked vault removes the entries of that profile that belong to users no longer in it, so a cleanup that failed before is completed by the next save. With duplicated profile ids, a user still referenced by any entry keeps its secrets. Legacy `{profile_id}:{type}` entries are untouched.
- S20: valid encrypted PEM/PKCS#8 keys with leading blank lines or a preamble (`Bag Attributes`) still ask for the passphrase.
- S21: encrypted PEM with an unsupported cipher returns a clear KeyError naming the cipher and suggesting conversion with `ssh-keygen -p`.
- S22: exporting with credentials, or importing a file that contains them, with a locked vault returns VaultLocked and changes nothing. Partial import errors are shown to the user.

- S23: a remembered secret is stored after authentication only if the profile still has the same server, bastion and login as when the attempt started, and no newer secret for that user was saved meanwhile.
- S24: async work started in the profile form never changes the form after it was closed or loaded another profile. A cancelled save does not connect and reports late errors as a toast; a cancelled connection test saves nothing.

- S25: when the UI sends a typed secret to `connect`, it also sends the target it was typed for (host, port, username, auth method, bastion). The backend compares it with the profile copy it will use, before opening any connection. On a mismatch it returns a clear error, sends nothing and stores nothing. Calls without a typed secret behave as before.

- S26: profile saves run one at a time, in order. A connect waits for the saves of its profile already in progress, then uses the resulting profile. A failed or repeated save never leaves a profile unable to connect.
- S27: for one profile the latest connect request with a typed secret wins, even when an earlier attempt for it is already running: the earlier one is cancelled and the new one connects with its secret. A repeated request without a typed secret does not restart a running attempt.

- S28: the backend reads the stored secrets a connection may need (target user and bastion) together with the profile copy it will use, before any network activity. A running attempt never reads the vault again, so a later edit cannot reach it. Prompts, locked-vault and "no stored secret" behavior stay the same.
- S29: saving the profile form is one queued operation: the profile and its credential writes finish, or fail, before the next save of any form starts. If the save fails, the operation also reloads the profiles before it ends, so a later connect shows what the backend really holds.
- S30: a queued typed secret is dropped only when the server, login or bastion it was typed for changed, or a newer secret for that user was saved. Renaming the profile, or a failed save that changed nothing, keeps it.
- S31: a late key list response of a previous form does not change the key picker of the current one.
- S32: a remote command reports its exit code when the server sends it after the end of the output (OpenSSH order). A server that never sends one does not hold the result, and complete output is never lost to the timeout.
- S33: with Save & Connect, a bastion secret typed in the form is used for that attempt and stored only after the bastion accepts it. A rejected, cancelled or unreachable bastion leaves the stored secret as it was. S18, S23, S25 and S28 apply to it as they do to the target user secret. Plain Save keeps storing it on save. If the bastion accepts it but the target server then fails, the bastion secret is stored.

## Tasks

- T1 — S1, S5 — worker: release.yml builds universal extra binaries (lipo) before bundling, signs them, keeps the verify step — pending
- T2 — S1 — parent+user: agent E2E on certificacion as Staging (df -h direct, uptime approval, "df -h; id" not direct, Esc, audit), push feat/header-ux, merge PR #4 — done (000e284), see L18 and L20
- T3 — S2 — user+parent: updater keypair + notarization credentials as GitHub secrets (user creates them; never in agent context), tag v0.6.0 release — pending
- T4 — S3 — design decisions then workers — pending
- T5 — S4 — explorer: russh/russh-sftp upgrade feasibility, then workers — pending

- T6 — S6-S13 — worker: fix the credential review findings — 38ea6b8; second review pending
- T7 — S14 — parent: visible connect button, double click, Save & Connect
- T8 — S15-S22 — worker: fix the second review findings — f4727df; third review rejected it (B1, B2)
- T9 — S14, S23, S24 — parent: third and fourth review fixes and the connect button — b220912; two follow-ups open, see L11
- T10 — S23, S25-S31 — done (9aff48a), reviewed (L14-L16) and checked in the real app (L17): a password prompt opened while the profile reload is pending or failed names the previous server; a second Save & Connect queued for the same profile is ignored and prompts again
- T11 — S32 — done (f4f1dd2, 2235413), reviewed (L19, L21) and checked against OpenSSH (L20): `exitCode` was null for every agent command on `certificacion`; Docker and Proxmox actions that require exit 0 could report a failure after succeeding
- T12 — S33 — worker, then independent review: bastion secret stored after the bastion authenticates (follow-up of L8) — in progress

## Log

- L2 (explorer, T5): russh 0.63+ (latest 0.66.2) passes host certificates to check_server_key (6 impls to change; app must validate CA/signature/principals/validity) — 3–6 days, high risk. Protected Keychain possible with security-framework 3.7.0 feature OSX_10_15 + keychain-access-groups entitlement for app and nexterm-mcp under team RFMR899Y3Z, with migration from legacy items — 2–4 days, medium-high risk. Hung CHANNEL_OPEN NOT solved in russh 0.66.2 (keep current guard). Shared read_dir cancel NOT solved in russh-sftp 4.0.0. Recommendation: do Keychain + russh certificate upgrade as separate units; keep the other two deferred.
- L1 (user, verbatim): "que mas mejorar podemos hacer" → selected all four options (S1–S4).
- L3 (user, verbatim): "desde el sistema no lo deja" (profile 2.79 Backup-Hub, key id_ed25519_glituma_macmini works with `ssh -i`, not in NexTerm; no error text supplied). Found: resolve_auth_method/resolve_jump_auth turned EVERY key-load error into a passphrase prompt. Fixed with load_key_or_needs_passphrase (RED 3 failing tests, GREEN 710). Root cause on the coworker machine still unconfirmed.
- L4 (user, verbatim): "Revisa sigue el error" (profile NodoRed, path now correct). Cause observed: the key is encrypted and the form had no passphrase field, so the test always failed; "remember" also stored the passphrase as a password, which was never read. Fixed: passphrase field, stored as `passphrase`, vault lookup no longer depends on passphraseInKeychain, stale stored passphrase prompts again. Server acceptance of the key not verified (needs the user passphrase).
- L5 (verifier, cc17f59): not approved. High: remember stores before auth, test trims the passphrase, export/remove-user ignore passphrases (pre-existing). Medium: truncated headers prompt, permission error shown as not found, non-Zeroizing value. Low: re-pressing the active method clears the secret. Specs S6-S13.
- L6 (user, verbatim): "No sale nada el error ni muestra nada o que debo hacer" / "No se conecta nada desde el programa desde la terminal ya se conectó" / "Ahora se conectó directo". Cause: clicking a profile only expands it and the connect button was hidden until hover (user drives the Mac from a phone). Engine verified against a local sshd with an encrypted RSA-4096 key.
- L7 (verifier, d000bc7): not approved. Root cause of the silent failure found: Dialog.tsx calls onClose on the native close event after a programmatic close, so submitting AuthPrompt ran cancelConnect and the session was dropped without a message (pre-existing, also in 0.5.0). This corrects L6: the hidden connect button was a separate usability problem. Specs S15-S22.
- L8 (decision, parent): S16 covers the target user only. The bastion secret is still stored on save, as before, because connect resolves it from the vault only; deferring it is a follow-up (commands/connection.rs, ssh/session.rs).
- L9 (verifier, f4727df): S15 confirmed, but two credential races (S23, S24) and shell.css still hid the connect button. The real app (isolated copy, local sshd, encrypted RSA key) opened the session after typing the passphrase. Accepted follow-up: a dialog reopened and dismissed with Escape before the previous native close event may notify twice; no current consumer is affected.
- L10 (verifier, 7fabcab): S24 form retarget fixed; S23 still had two gaps (a queued connect kept an old secret; the reload after a save arrives later than the backend change). Fixed by counting profile and credential saves before the backend call and dropping a queued secret when they changed. Accepted follow-up: Escape pressed in the instant between the native cancel and close events does not yet mark the form as closed.
- L11 (verifier, b220912): not approved, two sequences left (T10). Both need another connection pending plus an edit of the queued profile, and both existed before. Decision (parent): hand over the build because it is strictly safer than the one in use, tell the user about the open cases, and fix T10 before merging PR #4. Real-app check of b220912 not possible: the Mac was locked and the window stayed blank; the compiled UI renders in a browser and the connect button has opacity 1 without hover.
- L12: the user installed b220912; the coworker confirmed it connects ("me dijo que ya funcionaba"). Decision (parent): close the race at its source in the backend (S25) instead of adding more UI cases.
- L13 (verifier, 0307505, partial): the review stopped before its final report because the provider safety filter flagged it. Two findings reproduced first: overlapping identical saves leave the profile marked unconfirmed and connect is never called (regression); a second Save & Connect is dropped when the queue advances while it still stores the bastion secret (pre-existing). Decision (parent): replace the pending/unconfirmed bookkeeping in profileStore.ts with S26 and S27, relying on the backend check of S25. A complete independent review is still owed.
- L14 (verifier, d03eb1c): cannot be merged. A replaced attempt could read the newly stored password after its handshake with the previous server (regression of S27); form credential writes were outside the save queue; a rename dropped a queued secret; a partly failed save showed the previous server. Decision (parent): fix the two causes, late vault reads (S28) and split form saves (S29), plus S30 and S31.
- L15 (verifier, 6525698): the backend part (S25, S28) is approved; two UI ordering defects left. Fixed by the parent: remembering the secret of an earlier connection no longer counts as a newer secret, and reorder, delete and import use the same queue as saves.
- L16 (verifier, 8eb018a): B1 and B2 fixed; queuing the import let a slow file hold a reconnect (regression from L15). Parent: import left the queue again, and only the latest reorder is reapplied; checked with the reviewer probes. Follow-up for T4: delete and reorder failures are not shown in the sidebar (pre-existing).
- L17 (real app, isolated copy of 9aff48a, local sshd, encrypted RSA-4096 key): connect button visible without hover; a wrong passphrase shows an error; the right one opens the session and is stored; double click connects once with the stored passphrase; Save & Connect with a wrong passphrase leaves the stored one intact; editing the server during a stalled connect opens exactly one session on the new server. Not covered here: password auth and bastion (automated tests only). The last import and reorder change had no independent review. For T4: the wrong-passphrase message is technical and in English.
- L18 (user at the Mac, certificacion set to Staging, 9aff48a installed): `df -h` ran through the exact rule without asking; `uptime` and `df -h; id` asked for approval and ran after the user approved them; the audit log matches. Rejecting with Escape is still to be checked. The exit code was null in every run (T11).
- L19 (verifier, f4f1dd2): not approved. Now that exit code 1 is seen, killing a process without permission was reported as success; repeated EOF extended the wait; successful runs never closed their channel (pre-existing). All three fixed with tests. Follow-up: the interactive terminal shows "Shell session ended" instead of the exit code for the same ordering reason.
- L20 (no app windows, at the user's request): against a local OpenSSH server 30 of 30 commands returned their exit code (0, 1 and 7), and `kill` without permission is told apart from a missing process. The real approval dialog in headless WebKit denied with Escape for every focus position and with Enter on the initial focus; one Escape denies only the first queued request; only the Approve button approves.
- L21 (verifier, 2235413): approved. Accepted low risk: a process still running after it closed its output, with no exit status within 2 s, may be affected when the channel closes; no current caller does this.
- L22: PR #4 merged (000e284) with CI green. Build 2235413 installed on the user's Mac. T12 starts on fix/bastion-secret-after-auth.
