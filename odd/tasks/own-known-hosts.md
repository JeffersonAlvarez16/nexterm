# NexTerm's own list of known hosts when Windows denies the user's file

A Windows user cannot read their OpenSSH known hosts file (access denied on read, ACL query and rename) and is not an administrator. NexTerm must stay usable without administrator rights and without silently dropping host verification.

"The user's file" below is the OpenSSH known hosts file in the user's home, the one NexTerm uses today.

## Specs
- S1: connecting with an unreadable file shows today `AppError: Could not read known_hosts: Acceso denegado. (os error 5)`. "pero no tiene que pedir administrador": there must be a way to connect without administrator rights.
- S2: only when reading the user's file fails with permission denied, the connection stops with a distinct error that names the full path, says in plain words that this user cannot read it, and offers one explicit action to use NexTerm's own list, stored in the app data folder. Any other read error keeps failing as today, with no offer.
- S3: nothing is switched without that action. The text says that known servers will be asked about again, and that identities and revocations saved in the blocked file will not apply. Agents and the linked phone can never take the action; they get the error.
- S4: once accepted, it persists across restarts. While the user's file is denied, NexTerm reads and writes only its own list: unknown hosts ask for the fingerprint, saved ones match, changed keys warn, revoked entries reject. The blocked file is never modified.
- S5: when the user's file becomes readable again (or does not exist), NexTerm uses it again, exactly as before this change.
- S6: every path that verifies or saves a host key (direct, bastion, test connection, reconnect, agents, phone) resolves the same list. If its own list cannot be read or written, the connection fails; it never continues unverified.
- S7: with a readable or missing user's file, behavior is unchanged on macOS, Linux and Windows.

## Tasks
- T1 — S1-S7 — backend, interface (es/en), tests, docs/SSH_HOST_VERIFICATION.md — done
- T2 — independent review, CI on Linux and Windows, new Windows installer — in progress

## Log
- L1 (user, verbatim): "Certificacion: AppError: Could not read known_hosts: Acceso denegado. (os error 5)" and later "pero no tiene que pedir administrador". `takeown` without elevation, `icacls` and `Rename-Item` were all denied.
- L2 (review of 3553c06): fixed the concurrent retry in the connection dialog and a revocation added to the own list while the fingerprint is being confirmed. Not changed, by decision: the dialog's retry uses the current form, like its Test button; the presence of the own list is the stored consent, because whoever can write in the app data folder could also forge a separate mark.
- L3 (evidence): 5402707 approved by the review; installer built, installed, opened and uninstalled on Windows (run 51443159994). One unrelated terminal test missed its 24 ms deadline there because of the Windows timer step; its deadline is wider on Windows only.
