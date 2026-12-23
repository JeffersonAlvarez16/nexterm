# Exit transitions

Only the current request and its owner may answer. `—` means no transition. A stale ID, wrong owner, or wrong phase never changes the gate. Review is the only active phase that accepts new work. A native callback acknowledges only its own ID.

| State | Request / retry | Seen / webview reload | Approve / cancel | Finish | Timeout | Save result / drain completes | Restart result |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Idle | Quit or prepared restart creates a new Review and starts a watchdog | Read idle and any retained restart failure | — | — | — | Save normally | — |
| Review, webview | Replay same request and recheck the lease | Acknowledge or renew the current phase; reload reads the current snapshot, including completed saves | Approve → Draining; cancel → Idle, keep work | — | Fresh lease → wait; expired, certified clean quit → Leaving; otherwise rotate ID → native Review | Show completed saves without consuming the decision | — |
| Review, native | Keep one native confirmation | Reload observes native ownership and does not open a second confirmation | Approve → Draining; cancel → Idle, keep work | — | — | Keep results for Ready | — |
| Draining | Replay progress, no new exit | Reload observes progress | — | — | — | Wait for all archive leases, then Ready with all results and recovery paths | — |
| Ready, webview | Replay results and recheck the lease | Acknowledge or renew Ready, independently of Review | — | Quit → Leaving; restart → Installing | Fresh lease → wait; expiration rotates the ID and shows native results (or proceeds if empty) | Results retained | — |
| Ready, native | Keep one native result dialog | Reload suppresses the competing web dialog | — | Acknowledge results, or skip if empty → Leaving / Installing | — | Results retained | — |
| Installing | Replay progress; never start another installer | Reload observes progress | — | — | — | Already drained | Success → Leaving; failure → reopen archive store, persist error and invalidated IDs, then Idle |
| Leaving | No new request | Reload cannot revoke authorization | — | — | — | Already drained or certified clean | — |

After a failed installation, the next webview reconciles only the invalidated archive IDs and shows the retained error. If it does not acknowledge the error within the grace period, the app shows it natively as well. A native failure notice does not consume the result needed on reload.

On macOS, `applicationShouldTerminate:` returns `NSTerminateNow` only for an authorized departure or a sealed, idle backend. Otherwise it cancels the OS termination and routes to the existing quit request. Tauri's normal `ExitRequested` and `Exit` paths still handle app-driven exits and final service cleanup.
