use super::*;
#[cfg(test)]
use sha2::{Digest, Sha256};
#[cfg(test)]
use voktty_memory_local::coordination::AutoClaimsGuard;

pub(in crate::modules::control::handoff) struct Proposal<'a> {
    pub project: &'a str,
    pub session: &'a str,
    pub agent: &'a str,
    pub task: &'a str,
}

impl Proposal<'_> {
    #[cfg(test)]
    fn digest(&self) -> String {
        let fields = [self.project, self.session, self.agent, self.task];
        hex::encode(Sha256::digest(serde_json::to_vec(&fields).unwrap()))
    }

    fn worker<'a>(&self, entries: &'a Registry) -> Option<&'a Arc<Registration>> {
        let mut matches = entries.sessions.iter().filter(|(_, entry)| {
            entry.project.as_deref() == Some(self.project)
                && entry.agent_name.as_deref() == Some(self.agent)
        });
        let (id, worker) = matches.next()?;
        (id == self.session && matches.next().is_none()).then_some(worker)
    }

    #[cfg(test)]
    pub(super) fn review(&self, entries: &mut Registry, lead: &CallerContext) -> String {
        entries
            .test_split(
                lead,
                self.project,
                self.digest(),
                (self.task, self.agent),
                None,
            )
            .unwrap()
    }
}

#[cfg(test)]
pub(super) fn register_lead(entries: &mut Registry, project: &str) -> CallerContext {
    let token = "c".repeat(32);
    assert!(entries.register_agent(
        "lead".into(),
        token.clone(),
        Some(project.into()),
        Some("lead".into()),
    ));
    CallerContext {
        session_id: Some("lead".into()),
        agent_token: Some(token),
        pane_id: None,
    }
}

#[cfg(test)]
pub(super) fn decide<T>(
    state: &ControlState,
    registry: &WorkspaceRegistry,
    lead: &CallerContext,
    proposal: &Proposal<'_>,
    receipt: &str,
    decision: impl FnOnce() -> T,
) -> Option<T> {
    let project = proposal.project;
    let digest = proposal.digest();
    let assignment = (proposal.task, proposal.agent);
    with_reservation(
        state,
        registry,
        lead,
        proposal,
        |entries| {
            entries.test_split(lead, project, digest.clone(), assignment, Some(receipt))?;
            Some(())
        },
        decision,
    )
}

pub(in crate::modules::control::handoff) fn matches_reservation(
    state: &ControlState,
    registry: &WorkspaceRegistry,
    lead: &CallerContext,
    proposal: &Proposal<'_>,
) -> bool {
    with_reservation(state, registry, lead, proposal, |_| Some(()), || ()).is_some()
}

fn with_reservation<T>(
    state: &ControlState,
    registry: &WorkspaceRegistry,
    lead: &CallerContext,
    proposal: &Proposal<'_>,
    check: impl Fn(&mut Registry) -> Option<()>,
    decision: impl FnOnce() -> T,
) -> Option<T> {
    let session = proposal.session;
    let project = proposal.project;
    let (owner, registration, proof) = {
        let mut entries = state.0.agent_tokens.lock().ok()?;
        if state.0.shutting_down.load(Ordering::Acquire) {
            return None;
        }
        check(&mut entries)?;
        let owner = entries.unique_agent(lead, project)?;
        let worker = proposal.worker(&entries)?;
        if Arc::ptr_eq(owner, worker) {
            return None;
        }
        (
            owner.clone(),
            worker.clone(),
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
            proposal.task,
            &proof,
            (session, registration.agent_name.as_deref()?),
        )
        .ok()?;
    let mut entries = state.0.agent_tokens.lock().ok()?;
    if state.0.shutting_down.load(Ordering::Acquire)
        || !Arc::ptr_eq(entries.unique_agent(lead, project)?, &owner)
        || !Arc::ptr_eq(proposal.worker(&entries)?, &registration)
        || entries.holdings.get(session)? != &proof
    {
        return None;
    }
    let _claim = finish().ok()?;
    check(&mut entries)?;
    if state.0.shutting_down.load(Ordering::Acquire) {
        return None;
    }
    Some(decision())
}

#[test]
fn waiting_for_a_claim_rechecks_both_registrations_and_review_before_spending() {
    for change in [
        "replace",
        "revoke",
        "duplicate",
        "proof",
        "shutdown",
        "lead revoked",
        "lead replaced",
        "review replaced",
        "review expired",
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
        let proposal = Proposal {
            project,
            session: "session",
            agent: "dev",
            task: "T-42",
        };
        if change == "unchanged" {
            let other = tempfile::tempdir().unwrap();
            let other_root = registry.authorize(other.path()).unwrap();
            let foreign = Proposal {
                project: other_root.to_str().unwrap(),
                ..proposal
            };
            let (lead, receipt) = {
                let mut entries = state.0.agent_tokens.lock().unwrap();
                let lead = register_lead(&mut entries, foreign.project);
                assert!(foreign.worker(&entries).is_none());
                let receipt = foreign.review(&mut entries, &lead);
                (lead, receipt)
            };
            assert!(decide(&state, &registry, &lead, &proposal, &receipt, || ()).is_none());
            state.0.agent_tokens.lock().unwrap().revoke("lead");
        }
        let (lead, receipt) = {
            let mut entries = state.0.agent_tokens.lock().unwrap();
            let lead = register_lead(&mut entries, project);
            let changed = Proposal {
                task: "T-43",
                ..proposal
            };
            let other = changed.review(&mut entries, &lead);
            drop(entries);
            assert!(decide(&state, &registry, &lead, &proposal, &other, || ()).is_none());
            let mut entries = state.0.agent_tokens.lock().unwrap();
            let receipt = proposal.review(&mut entries, &lead);
            (lead, receipt)
        };
        let claim = AutoClaimsGuard::acquire(&root, "other", None).unwrap();
        let original = state.0.agent_tokens.lock().unwrap().sessions["session"].clone();
        let baseline = Arc::strong_count(&original);
        let mut credits = 5;
        let mut consent = Some("T-42");
        let admitted = std::thread::scope(|scope| {
            let pending = scope.spawn(|| {
                decide(&state, &registry, &lead, &proposal, &receipt, || {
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
                    "lead revoked" => entries.revoke("lead"),
                    "lead replaced" => {
                        let split = entries.splits.remove("lead").unwrap();
                        register_lead(&mut entries, project);
                        entries.splits.insert("lead".into(), split);
                    }
                    "review replaced" => {
                        proposal.review(&mut entries, &lead);
                    }
                    "review expired" => entries.expire_test_split("lead"),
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
