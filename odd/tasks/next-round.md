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

## Tasks

- T1 — S1, S5 — worker: release.yml builds universal extra binaries (lipo) before bundling, signs them, keeps the verify step — pending
- T2 — S1 — parent+user: agent E2E on certificacion as Staging (df -h direct, uptime approval, "df -h; id" not direct, Esc, audit), push feat/header-ux, merge PR #4 — pending
- T3 — S2 — user+parent: updater keypair + notarization credentials as GitHub secrets (user creates them; never in agent context), tag v0.6.0 release — pending
- T4 — S3 — design decisions then workers — pending
- T5 — S4 — explorer: russh/russh-sftp upgrade feasibility, then workers — pending

- T6 — S6-S13 — worker: fix the credential review findings — 38ea6b8; second review pending
- T7 — S14 — parent: visible connect button, double click, Save & Connect

## Log

- L2 (explorer, T5): russh 0.63+ (latest 0.66.2) passes host certificates to check_server_key (6 impls to change; app must validate CA/signature/principals/validity) — 3–6 days, high risk. Protected Keychain possible with security-framework 3.7.0 feature OSX_10_15 + keychain-access-groups entitlement for app and nexterm-mcp under team RFMR899Y3Z, with migration from legacy items — 2–4 days, medium-high risk. Hung CHANNEL_OPEN NOT solved in russh 0.66.2 (keep current guard). Shared read_dir cancel NOT solved in russh-sftp 4.0.0. Recommendation: do Keychain + russh certificate upgrade as separate units; keep the other two deferred.
- L1 (user, verbatim): "que mas mejorar podemos hacer" → selected all four options (S1–S4).
- L3 (user, verbatim): "desde el sistema no lo deja" (profile 2.79 Backup-Hub, key id_ed25519_glituma_macmini works with `ssh -i`, not in NexTerm; no error text supplied). Found: resolve_auth_method/resolve_jump_auth turned EVERY key-load error into a passphrase prompt. Fixed with load_key_or_needs_passphrase (RED 3 failing tests, GREEN 710). Root cause on the coworker machine still unconfirmed.
- L4 (user, verbatim): "Revisa sigue el error" (profile NodoRed, path now correct). Cause observed: the key is encrypted and the form had no passphrase field, so the test always failed; "remember" also stored the passphrase as a password, which was never read. Fixed: passphrase field, stored as `passphrase`, vault lookup no longer depends on passphraseInKeychain, stale stored passphrase prompts again. Server acceptance of the key not verified (needs the user passphrase).
- L5 (verifier, cc17f59): not approved. High: remember stores before auth, test trims the passphrase, export/remove-user ignore passphrases (pre-existing). Medium: truncated headers prompt, permission error shown as not found, non-Zeroizing value. Low: re-pressing the active method clears the secret. Specs S6-S13.
- L6 (user, verbatim): "No sale nada el error ni muestra nada o que debo hacer" / "No se conecta nada desde el programa desde la terminal ya se conectó" / "Ahora se conectó directo". Cause: clicking a profile only expands it and the connect button was hidden until hover (user drives the Mac from a phone). Engine verified against a local sshd with an encrypted RSA-4096 key.
