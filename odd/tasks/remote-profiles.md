# All saved profiles on the linked phone

The linked phone (Jarvis) must list every saved NexTerm profile, not only the connected sessions, and open the closed ones. Two repositories: this desktop app and the Android launcher (worktree `/Users/desarrollo/Documents/TWS/launcher-nexterm-profiles`, branch `feat/nexterm-profiles`).

## Specs
- S1: "no le carga todos los perfiles y conexiones sino solo las abiertas y eso esta mal": the phone shows every saved profile and user, and which ones are connected, including with the vault locked.
- S2: the phone can open a closed profile with what is saved on the desktop, without touching the computer. The phone asks for biometrics for every open.
- S3: closed production and unclassified profiles open the same way: "Abrirlos igual, con aviso y huella". The phone shows the existing `Esto es PRODUCCIÓN` warning (the existing wording for unclassified) before biometrics.
- S4: no password, passphrase, key, key path, bastion or SSH configuration, startup command or vault content is ever sent to the phone or accepted from it. Only the fields in the contract leave the desktop.
- S5: the phone never answers a security question. Unknown or changed host keys, a missing password or passphrase, MFA and a denied known hosts file stop the attempt with `NEEDS_DESKTOP` and leave no prompt waiting on the desktop. Nothing is saved or trusted by a remote attempt.
- S6: with the vault locked, listing works and opening answers `VAULT_LOCKED`.
- S7: a session opened from the phone is a normal session: it appears in the desktop window without stealing the active tab or focus, counts for app exit, agents and disconnect like any other, and does not run or preview startup commands.
- S8: old and new versions keep working together. `sessions.list` is unchanged; a phone that gets `UNSUPPORTED` for `profiles.list` keeps showing the connected sessions as today.
- S9: revoking the device, turning remote access off, losing the link, canceling, or changing or deleting the profile stops a pending open. An SSH connection that finishes late is closed, never left orphaned.

## Contract (wire version 1, new operations)
Phone request, first page: `{"type":"request","rid":"p1","op":"profiles.list"}`. Next pages add `"params":{"cursor":"<next>"}`.

Response: `{"type":"response","rid":"p1","result":{"locked":false,"next":null,"profiles":[{"id":"70533dda-8e87-40ab-a78c-356d9875f08a","profileLabel":"Build box","user":"deploy","host":"build.example","port":22,"production":false,"protected":true,"connected":false,"sessions":[]}]}}`

- One row per saved profile and user, in the desktop's order. At most 50 rows per page and within the JSON frame limit. `next` is `null` on the last page or an opaque string of at most 128 characters. A cursor that no longer applies answers `INVALID_PARAMS`: the phone starts again from the first page.
- `id` is an opaque UUID per device and enablement epoch, stable while profile, user, host, port and environment do not change. It is not a session alias: other operations answer `FORBIDDEN` to it.
- `profileLabel`, `host` and `user` have at most 128 Unicode scalar values. `production` and `protected` mean the same as in `sessions.list`. `connected` is true when that profile and user have a live session. `sessions` lists the `sessions.list` aliases of those live sessions, at most 8, and is empty when `connected` is false: the phone uses it to show each connection once, with its user. `locked` is the vault state. Every member is always present.

Open: `{"type":"request","rid":"o1","op":"session.open","params":{"profile":"<id>"}}`. Success: `{"type":"response","rid":"o1","result":{"session":{…one sessions.list row…}}}`. If that profile and user already have a live session, it returns that one.

- Errors: `VAULT_LOCKED`; `PROFILE_GONE` (deleted or changed since listed: list again); `NEEDS_DESKTOP` with `"reason"` one of `host_key`, `credentials`, `mfa`, `known_hosts` next to `code`; `CONNECT_FAILED` (network, rejected login, bastion); `TIMEOUT` after 60 s; `BACKPRESSURE` if this device already has an open in progress; `FORBIDDEN` for an unknown id; `INVALID_PARAMS`. No server text or internal detail goes on the wire.
- `{"type":"cancel","rid":"o1"}` cancels a pending open: the response is `{"code":"CANCELED"}`. Losing the link cancels it too. Other requests keep working while an open is pending. The phone waits up to 75 s.

## Tasks
- T1 — S1-S9, Contract — desktop: protocol, policy, connection, window, tests, docs/REMOTE_CONTROL.md — in progress
- T2 — S1-S6, S8, S9, Contract — Android launcher: client, screen, texts, tests — in progress
- T3 — independent review of both sides, contract cross-check, CI, installers and APK — pending

## Log
- L1 (user, verbatim): "hay otro error ak vuncular nbextern remoto no le carga todos los perfiles y conexiones sino solo las abiertas y eso esta mal"
- L2 (user decisions): open closed profiles from the phone: "Sí, con huella en el teléfono"; production and unclassified: "Abrirlos igual, con aviso y huella"; changing Jarvis: "Sí, en una rama aparte". This supersedes the "no new target connections" and "no usernames" limits of docs/REMOTE_CONTROL.md.
- L3 (decision, conservative reading of S5): a keyboard-interactive server always answers `NEEDS_DESKTOP` with `mfa`, even when it only asks for the saved password.
- L4 (decision): profile rows carry `sessions` so the phone can match a connected session with its profile and user instead of guessing by name or showing it twice.
- L5 (review decisions): (a) a remote open never starts keyboard-interactive, not even a round without questions; it answers `NEEDS_DESKTOP` with `mfa`. (b) A live session belongs to a profile row only when its profile, user, host, port and username all match the saved ones. (c) Listing, cancel and timeouts keep progressing while an open is pending. (d) The phone shows what it can instead of dropping the whole list: past 40 pages it keeps the rows already loaded and says the list is incomplete, it accepts up to 256 sessions, and a saved port 0 is a valid row.
