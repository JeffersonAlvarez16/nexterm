# Exit transitions

Only the current request and its owner may answer. `—` means no transition. A stale ID, wrong owner, or wrong phase never changes the gate. Review is the only active phase that accepts new work. A native callback acknowledges only its own ID.

| State | Request / retry | Seen / webview reload | Approve / cancel | Finish | Timeout | Save result / drain completes | Restart result |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Idle | Quit or prepared restart creates a new Review and starts a watchdog | Read idle and any retained restart failure | — | — | — | Save normally | — |
| Review, webview | Replay same request and recheck the lease | Acknowledge or renew the current phase; reload reads the current snapshot, including completed saves | Approve → Draining; cancel → Idle, keep work | — | Fresh lease → wait; expired, certified clean quit → Leaving; otherwise rotate ID → native Review | Show completed saves without consuming the decision | — |
| Review, native | Keep one native confirmation | Reload observes native ownership and does not open a second confirmation | Approve → Draining; cancel → Idle, keep work | — | — | Keep results for Ready | — |
| Draining | Replay progress, no new exit | Reload observes progress | — | — | — | Close write admission; wait for archive leases and remote writes, including restore and cleanup, then Ready with archive results and recovery paths | — |
| Ready, webview | Replay results and recheck the lease | Acknowledge or renew Ready, independently of Review | — | Quit → Leaving; restart → Installing | Fresh lease → wait; expiration rotates the ID and shows native results (or proceeds if empty) | Results retained | — |
| Ready, native | Keep one native result dialog | Reload suppresses the competing web dialog | — | Acknowledge results, or skip if empty → Leaving / Installing | — | Results retained | — |
| Installing | Replay progress; never start another installer | Reload observes progress | — | — | — | Already drained | Success → Leaving; failure → reopen archive store and write admission, persist error and invalidated IDs, then Idle |
| Leaving | No new request | Reload cannot revoke authorization | — | — | — | Already drained or certified clean | — |

Automatic webview approval submits a fresh inventory: page instance and sequence, SSH session IDs, archive IDs with revision and pending state, and the IDs and dirty/syncing state of editor buffers and external temp-file leases. Rust compares all live backend IDs, not counts. An empty reload, one restored connection, or an unrelated clean archive cannot clear missing work. A retired page cannot update the inventory; an omitted editor from an earlier page remains unknown until a later page accounts for its ID or the user explicitly consents. A clean accounted archive and idle SSH session do not require a question.

Desktop uploads, folder uploads, editor saves, and phone uploads take a write ticket before modifying remote files. Approval seals admission and cancels staged work that has not entered publication. A write that already entered the publish section completes it (including a guarded restore, if needed); shutdown does not inject cancellation between its renames. Direct editor writes use their existing write/flush path and await close. The gate awaits transfer completions and archive leases without holding a session lock. Tauri's final `Exit` event runs the same drain before stopping the remote and agent services.

After a failed installation, the next webview reconciles only the invalidated archive IDs and shows the retained error. If it does not acknowledge the error within the grace period, the app shows it natively as well. A native failure notice does not consume the result needed on reload.

On macOS, `applicationShouldTerminate:` returns `NSTerminateNow` only for an authorized departure or a sealed, idle backend. Otherwise it cancels the OS termination and routes to the existing quit request. Tauri's normal `ExitRequested` and `Exit` paths still handle app-driven exits and final service cleanup.
