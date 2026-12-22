use super::*;

#[test]
fn window_close_needs_current_approval_and_cancel_leaves_exit_blocked() {
    let gate = Gate::default();
    let first = gate.request(ExitKind::Quit).unwrap();
    assert!(!gate.permits_exit());
    assert!(!gate.rejects_new_work());
    assert!(!gate.drained(first.id));
    assert!(gate.request(ExitKind::Quit).is_none());
    assert!(gate.answer(first.id, false));
    assert!(!gate.permits_exit());
    let second = gate.request(ExitKind::Quit).unwrap();
    assert_ne!(first.id, second.id);
    assert!(!gate.answer(first.id, true));
    assert!(!gate.permits_exit());
    assert!(gate.answer(second.id, true));
    assert!(gate.rejects_new_work());
    assert!(gate.drained(second.id));
    assert_eq!(gate.finish(second.id), Some(ExitKind::Quit));
    assert!(gate.permits_exit());
}

#[test]
fn restart_cannot_begin_until_active_work_has_drained() {
    let gate = Gate::default();
    let restart = gate.request(ExitKind::Restart).unwrap();
    assert_eq!(gate.fallback(restart.id, true), Fallback::None);
    assert!(gate.answer(restart.id, true));
    assert!(gate.finish(restart.id).is_none());
    assert!(!gate.permits_exit());
    assert!(gate.request(ExitKind::Quit).is_none());
    assert!(gate.drained(restart.id));
    assert_eq!(gate.finish(restart.id), Some(ExitKind::Restart));
    assert!(gate.finish(restart.id).is_none());
}

#[test]
fn unanswered_quit_can_fall_back_only_when_certifiably_clean() {
    let gate = Gate::default();
    let quit = gate.request(ExitKind::Quit).unwrap();
    assert_eq!(gate.fallback(quit.id, false), Fallback::Notify);
    assert!(!gate.permits_exit());
    let quit = gate.request(ExitKind::Quit).unwrap();
    assert!(gate.seen(quit.id));
    assert_eq!(gate.fallback(quit.id, false), Fallback::None);
    assert!(gate.answer(quit.id, false));
    let quit = gate.request(ExitKind::Quit).unwrap();
    assert_eq!(gate.fallback(quit.id, true), Fallback::Clean);
    assert!(!gate.permits_exit());
    assert!(gate.drained(quit.id));
    assert_eq!(gate.finish(quit.id), Some(ExitKind::Quit));
}
