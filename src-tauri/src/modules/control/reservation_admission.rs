use super::*;
use voktty_memory_local::coordination::AutoClaimsGuard;

pub(super) fn decide<T>(
    state: &ControlState,
    registry: &WorkspaceRegistry,
    worker: &CallerContext,
    project: &str,
    task: &str,
    decision: impl FnOnce() -> T,
) -> Option<T> {
    let session = worker.session_id.as_deref()?;
    let (registration, proof) = {
        let entries = state.0.agent_tokens.lock().ok()?;
        if state.0.shutting_down.load(Ordering::Acquire) {
            return None;
        }
        (
            entries.unique_agent(worker, project)?.clone(),
            entries.holdings.get(session)?.clone(),
        )
    };
    let root = Path::new(project);
    let access = Access {
        registry,
        root,
        locks: root.join(".voktty/locks"),
    };
    let finish = DiscoveryControl::new(Duration::from_secs(4))
        .prepare_reservation_check(
            root,
            &access,
            task,
            &proof,
            (session, registration.agent_name.as_deref()?),
        )
        .ok()?;
    let entries = state.0.agent_tokens.lock().ok()?;
    if state.0.shutting_down.load(Ordering::Acquire)
        || !Arc::ptr_eq(entries.unique_agent(worker, project)?, &registration)
        || entries.holdings.get(session)? != &proof
    {
        return None;
    }
    let _claim = finish().ok()?;
    Some(decision())
}

#[test]
fn waiting_for_a_claim_rechecks_the_exact_worker_before_spending() {
    for change in [
        "replace",
        "revoke",
        "duplicate",
        "proof",
        "shutdown",
        "unchanged",
    ] {
        let (_dir, registry, root) = tests::workspace();
        let project = root.to_str().unwrap();
        let state = ControlState::default();
        let worker = CallerContext {
            session_id: Some("session".into()),
            agent_token: Some("a".repeat(32)),
            pane_id: None,
        };
        let register = |entries: &mut Registry, session: &str, digit: &str| {
            assert!(entries.register_agent(
                session.into(),
                digit.repeat(32),
                Some(project.into()),
                Some("dev".into()),
            ));
        };
        register(&mut state.0.agent_tokens.lock().unwrap(), "session", "a");
        let publish = |review| {
            execute(
                &state,
                &registry,
                &worker,
                tests::request(project, "session", review),
            )
            .unwrap()
        };
        let review = publish(None).review;
        assert!(publish(Some(review)).reserved);
        let claim = AutoClaimsGuard::acquire(&root, "other", None).unwrap();
        let original = state.0.agent_tokens.lock().unwrap().sessions["session"].clone();
        let baseline = Arc::strong_count(&original);
        let mut credits = 5;
        let mut consent = Some("T-42");
        let admitted = std::thread::scope(|scope| {
            let pending = scope.spawn(|| {
                decide(&state, &registry, &worker, project, "T-42", || {
                    assert!(root.join(".voktty/locks/claims.lock").exists());
                    assert!(state.0.agent_tokens.try_lock().is_err());
                    assert_eq!(consent.take(), Some("T-42"));
                    credits -= 5;
                })
            });
            let start = Instant::now();
            while Arc::strong_count(&original) == baseline {
                assert!(!pending.is_finished() && start.elapsed() < Duration::from_secs(2));
                std::thread::yield_now();
            }
            {
                let mut entries = state.0.agent_tokens.lock().unwrap();
                match change {
                    "replace" => {
                        // Equal publication bytes cannot restore the original registration.
                        let proof = entries.holdings["session"].clone();
                        register(&mut entries, "session", "a");
                        entries.holdings.insert("session".into(), proof);
                    }
                    "revoke" => entries.revoke("session"),
                    "duplicate" => register(&mut entries, "copy", "b"),
                    "proof" => entries.holdings.get_mut("session").unwrap().clear(),
                    "shutdown" => state.0.shutting_down.store(true, Ordering::Release),
                    "unchanged" => {}
                    _ => unreachable!(),
                }
            }
            claim.release().unwrap();
            pending.join().unwrap().is_some()
        });
        assert_eq!(admitted, change == "unchanged", "{change}");
        assert_eq!(credits, if admitted { 0 } else { 5 });
        assert_eq!(consent.is_none(), admitted);
        assert!(!root.join(".voktty/locks/claims.lock").exists());
    }
}
