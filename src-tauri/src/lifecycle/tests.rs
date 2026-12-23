use super::*;

fn begin(gate: &Gate, kind: ExitKind) -> Request {
    if kind == ExitKind::Quit {
        return gate.request_quit().unwrap();
    }
    Gate::start(&mut gate.inner.lock().unwrap(), kind, Instant::now())
        .snapshot
        .request
}

fn expired() -> Instant {
    Instant::now() + FRONTEND_GRACE
}

#[cfg(target_os = "macos")]
#[test]
fn the_terminate_selector_can_be_installed_on_a_fresh_class_only_once() {
    use objc2::{class, runtime::ClassBuilder, sel};
    let class = ClassBuilder::new(c"NexTermExitTestDelegate", class!(NSObject))
        .unwrap()
        .register();
    let selector = sel!(applicationShouldTerminate:);
    assert!(class.instance_method(selector).is_none());
    assert_eq!(macos::install_selector(class), Ok(()));
    let method = class.instance_method(selector).unwrap();
    assert_eq!(method.arguments_count(), 3);
    assert!(macos::install_selector(class).is_err());
    assert_eq!(class.instance_method(selector), Some(method));
}

#[test]
fn native_termination_is_immediate_only_when_clean_or_already_authorized() {
    for (authorized, clean, expected) in [
        (false, false, Termination::Review),
        (false, true, Termination::Now),
        (true, false, Termination::Now),
        (true, true, Termination::Now),
    ] {
        assert_eq!(termination(authorized, clean), expected);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn appkit_never_seals_a_live_approval_or_intercepts_a_completed_exit() {
    let gate = Gate::default();
    assert_eq!(gate.terminate(|| false), Termination::Review);
    let request = begin(&gate, ExitKind::Quit);
    assert_eq!(
        gate.terminate(|| panic!("review is live")),
        Termination::Review
    );
    assert!(gate.answer(request.id, false, false).is_some());
    assert_eq!(gate.terminate(|| true), Termination::Now);
    assert!(gate.rejects_new_work());
    assert!(gate.permits_exit_kind(ExitKind::Quit));
    assert_eq!(
        gate.terminate(|| panic!("already leaving")),
        Termination::Now
    );
}

#[test]
fn a_restart_review_recovers_after_seen_and_rechecks_on_retry() {
    let gate = Gate::default();
    let old = begin(&gate, ExitKind::Restart);
    let now = Instant::now();
    assert!(gate.heartbeat(old.id, Phase::Review, now));
    assert!(gate.request_quit().is_none());
    assert!(matches!(
        gate.timeout(old.id, Phase::Review, now, || panic!("alive")),
        Timeout::Wait
    ));
    // Reload and attach to the same Review before the lease expires.
    assert_eq!(gate.state().snapshot.unwrap().request, old);
    assert!(gate.heartbeat(old.id, Phase::Review, now + FRONTEND_GRACE / 2));
    assert!(matches!(
        gate.timeout(old.id, Phase::Review, now + FRONTEND_GRACE, || panic!(
            "alive"
        )),
        Timeout::Wait
    ));
    let Timeout::Native(next) =
        gate.timeout(old.id, Phase::Review, now + FRONTEND_GRACE * 2, || {
            panic!("never clean-restart")
        })
    else {
        panic!("expired review must offer native consent");
    };
    assert_ne!(old.id, next.request.id);
    assert_eq!(next.request.kind, ExitKind::Restart);
    assert!(next.native);
    assert!(!gate.heartbeat(old.id, Phase::Review, expired()));
    assert!(!gate.heartbeat(next.request.id, Phase::Review, expired()));
    assert!(gate.answer(old.id, false, true).is_none());
    assert!(gate.answer(old.id, true, false).is_none());
    assert!(gate.answer(next.request.id, false, true).is_none());
    assert!(gate.request_quit().is_none());
    assert!(matches!(
        gate.timeout(next.request.id, Phase::Review, expired(), || false),
        Timeout::Obsolete
    ));
    assert!(gate.answer(next.request.id, true, false).is_some());
    assert!(!gate.rejects_new_work());
    assert!(gate.state().snapshot.is_none());
    assert_ne!(begin(&gate, ExitKind::Quit).id, next.request.id);
}

#[test]
fn unanswered_quit_can_proceed_automatically_only_if_sealed_clean() {
    let gate = Gate::default();
    let quit = begin(&gate, ExitKind::Quit);
    let Timeout::Native(native) = gate.timeout(quit.id, Phase::Review, expired(), || false) else {
        panic!("needs consent");
    };
    assert!(!gate.rejects_new_work());
    assert!(gate.answer(native.request.id, true, false).is_some());
    let quit = begin(&gate, ExitKind::Quit);
    assert!(matches!(
        gate.timeout(quit.id, Phase::Review, expired(), || true),
        Timeout::Clean
    ));
    assert!(gate.permits_exit_kind(ExitKind::Quit));
}

#[test]
fn native_approval_still_waits_and_delivers_all_save_results_before_quit() {
    let gate = Gate::default();
    let quit = begin(&gate, ExitKind::Quit);
    let Timeout::Native(review) = gate.timeout(quit.id, Phase::Review, expired(), || false) else {
        panic!("needs consent");
    };
    let id = review.request.id;
    assert!(gate.answer(id, true, true).is_some());
    assert!(gate.rejects_new_work());
    assert!(gate.finish(id, true).is_none());
    assert!(!gate.permits_exit_kind(ExitKind::Quit));
    assert!(gate.ready(
        id,
        vec![SaveReport {
            transfer_id: Uuid::new_v4(),
            outcome: "uncertain",
            detail: Some("verification lost".into()),
            backup_path: Some("/backup".into()),
            paths: vec!["/original".into(), "/stage".into()],
        }],
        vec![]
    ));
    let ready = gate.state().snapshot.unwrap();
    assert!(ready.native);
    assert_eq!(ready.reports[0].backup_path.as_deref(), Some("/backup"));
    assert_eq!(ready.reports[0].paths, ["/original", "/stage"]);
    assert!(gate.finish(id, false).is_none());
    assert_eq!(gate.finish(id, true), Some(ExitKind::Quit));
    assert!(gate.permits_exit_kind(ExitKind::Quit));
    assert!(gate.finish(id, true).is_none());
}

#[test]
fn restart_failure_after_native_ready_reopens_and_retains_the_result_for_reload() {
    let gate = Gate::default();
    let store = crate::archive::store::Store::default();
    let restart = begin(&gate, ExitKind::Restart);
    assert!(gate.answer(restart.id, false, true).is_some());
    assert!(store.seal_if_idle());
    let archive_id = Uuid::new_v4();
    assert!(gate.ready(restart.id, vec![], vec![archive_id]));
    let now = Instant::now();
    assert!(gate.heartbeat(restart.id, Phase::Ready, now));
    assert!(!gate.heartbeat(restart.id, Phase::Review, now));
    assert!(matches!(
        gate.timeout(restart.id, Phase::Ready, now, || false),
        Timeout::Wait
    ));
    let Timeout::Native(ready) =
        gate.timeout(restart.id, Phase::Ready, now + FRONTEND_GRACE, || false)
    else {
        panic!("expired Ready needs a native owner");
    };
    let id = ready.request.id;
    assert_ne!(restart.id, id);
    assert!(gate.finish(restart.id, false).is_none());
    assert_eq!(gate.finish(id, true), Some(ExitKind::Restart));
    assert!(!gate.permits_exit_kind(ExitKind::Restart));
    assert!(gate.request_quit().is_none());
    assert!(gate.fail_restart(id, "installer refused".into(), || store
        .reopen_after_failed_update()));
    let state = gate.state();
    assert!(state.snapshot.is_none());
    let failure = state.restart_failure.unwrap();
    assert_eq!(failure.message, "installer refused");
    assert_eq!(failure.archive_ids, [archive_id]);
    assert!(!gate.rejects_new_work());
    gate.failure_seen(restart.id); // Wrong ID cannot silence the native error.
    assert_eq!(
        gate.take_unseen_failure(id).unwrap().message,
        failure.message
    );
    assert!(gate.take_unseen_failure(id).is_none());
    assert_eq!(gate.state().restart_failure.unwrap().id, id);
    let quit = begin(&gate, ExitKind::Quit);
    assert!(gate.answer(quit.id, false, true).is_some());
    assert!(gate.ready(quit.id, vec![], vec![]));
    assert_eq!(gate.finish(quit.id, false), Some(ExitKind::Quit));
}

#[test]
fn lifecycle_transition_matrix_rejects_out_of_phase_events() {
    for phase in [
        None,
        Some(Phase::Review),
        Some(Phase::Draining),
        Some(Phase::Ready),
        Some(Phase::Installing),
        Some(Phase::Leaving),
    ] {
        let in_phase = |kind| {
            let gate = Gate::default();
            let id = if let Some(phase) = phase {
                let mut inner = gate.inner.lock().unwrap();
                let active = Gate::start(&mut inner, kind, Instant::now());
                active.snapshot.phase = phase;
                active.snapshot.request.id
            } else {
                Uuid::new_v4()
            };
            (gate, id)
        };
        let (gate, id) = in_phase(ExitKind::Quit);
        assert_eq!(gate.state().snapshot.map(|s| s.phase), phase);
        assert_eq!(gate.request_quit().is_some(), phase.is_none());
        let (gate, id) = if phase.is_none() {
            in_phase(ExitKind::Quit)
        } else {
            (gate, id)
        };
        for heartbeat_phase in [
            Phase::Review,
            Phase::Draining,
            Phase::Ready,
            Phase::Installing,
            Phase::Leaving,
        ] {
            assert_eq!(
                gate.heartbeat(id, heartbeat_phase, Instant::now()),
                phase == Some(heartbeat_phase)
                    && matches!(heartbeat_phase, Phase::Review | Phase::Ready)
            );
        }
        for allow in [false, true] {
            let (gate, id) = in_phase(ExitKind::Quit);
            assert_eq!(
                gate.answer(id, false, allow).is_some(),
                phase == Some(Phase::Review)
            );
            if phase == Some(Phase::Review) {
                assert_eq!(
                    gate.state().snapshot.map(|s| s.phase),
                    allow.then_some(Phase::Draining)
                );
            }
        }
        let (gate, id) = in_phase(ExitKind::Quit);
        assert_eq!(
            gate.ready(id, vec![], vec![]),
            phase == Some(Phase::Draining)
        );
        let (gate, id) = in_phase(ExitKind::Quit);
        assert_eq!(
            gate.finish(id, false),
            (phase == Some(Phase::Ready)).then_some(ExitKind::Quit)
        );
        let (gate, id) = in_phase(ExitKind::Restart);
        assert_eq!(
            gate.fail_restart(id, "failed".into(), || {}),
            phase == Some(Phase::Installing)
        );
        #[cfg(desktop)]
        {
            let (gate, id) = in_phase(ExitKind::Restart);
            assert_eq!(gate.installed(id), phase == Some(Phase::Installing));
            assert_eq!(
                gate.permits_exit_kind(ExitKind::Restart),
                matches!(phase, Some(Phase::Installing | Phase::Leaving))
            );
        }
        let (gate, id) = in_phase(ExitKind::Quit);
        assert_eq!(
            matches!(
                gate.timeout(id, Phase::Review, expired(), || false),
                Timeout::Native(_)
            ),
            phase == Some(Phase::Review)
        );
        let (gate, id) = in_phase(ExitKind::Quit);
        assert_eq!(
            matches!(
                gate.timeout(id, Phase::Ready, expired(), || false),
                Timeout::Native(_)
            ),
            phase == Some(Phase::Ready)
        );
    }
}
