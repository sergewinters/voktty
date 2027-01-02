use super::*;
use crate::modules::workspace::WorkspaceRegistry;
use sha2::{Digest, Sha256};
use std::path::{Component, Path};

const VALIDITY: Duration = Duration::from_secs(120);

#[cfg(test)]
#[path = "delegation_limits.rs"]
mod limits;

#[cfg(test)]
#[path = "admission_simulation.rs"]
mod admission_simulation;

pub(in crate::modules::control) fn start(
    request: ControlRequest,
    state: &ControlState,
    workspace: &WorkspaceRegistry,
) -> ControlResponse {
    let Ok(params) =
        serde_json::from_value::<voktty_control_protocol::AgentStartParams>(request.params)
    else {
        return ControlResponse::failure(request.id, "invalid_params", "Invalid team start");
    };
    let project = params.project.as_deref().unwrap_or_default();
    let path = Path::new(project);
    let denied = || {
        ControlResponse::failure(
            request.id.clone(),
            "forbidden",
            "Team start requires a unique registered caller and an explicit authorized project",
        )
    };
    if !path.is_absolute()
        || path.components().any(|part| part == Component::ParentDir)
        || !workspace.is_authorized(path)
    {
        return denied();
    }
    let Ok(registry) = state.0.agent_tokens.lock() else {
        return denied();
    };
    if state.0.shutting_down.load(Ordering::Acquire)
        || registry.unique_agent(&request.caller, project).is_none()
    {
        return denied();
    }
    // Review receipts carry no execution authority. No adapter enforces all limits yet.
    ControlResponse::failure(
        request.id,
        "forbidden",
        "Desktop cannot enforce delegation limits. Review the split manually in Team Board.",
    )
}

pub(super) struct Split {
    digest: String,
    id: String,
    issued: Instant,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct AssignmentRef {
    id: String,
    owner: Option<String>,
    model: Option<String>,
}

fn review_digest(scope: &str, assignments: &[AssignmentRef]) -> Option<String> {
    let valid = |value: &str, limit| {
        !value.is_empty()
            && value == value.trim()
            && value.encode_utf16().count() <= limit
            && !value.bytes().any(|byte| byte.is_ascii_control())
    };
    if scope.len() != 64
        || !scope.bytes().all(|b| b.is_ascii_hexdigit())
        || !(2..=6).contains(&assignments.len())
    {
        return None;
    }
    for (index, task) in assignments.iter().enumerate() {
        if !valid(&task.id, 64)
            || assignments[..index]
                .iter()
                .any(|previous| previous.id == task.id)
            || task.owner.as_deref().is_some_and(|s| !valid(s, 128))
            || task.model.as_deref().is_some_and(|s| !valid(s, 128))
        {
            return None;
        }
    }
    let bytes = serde_json::to_vec(&("split-review-v1", scope, assignments)).ok()?;
    Some(hex::encode(Sha256::digest(bytes)))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Request {
    session_id: String,
    agent_token: String,
    project: String,
    digest: String,
    assignments: Vec<AssignmentRef>,
    action: Action,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum Action {
    Accept,
    Inspect(String),
    Revoke(String),
}

impl Registry {
    fn review_split(&mut self, input: Request, now: Instant) -> Option<String> {
        let session = input.session_id;
        let owner = self.sessions.get(&session)?;
        owner.agent_name.as_ref()?;
        if owner.project.as_ref() != Some(&input.project)
            || !constant_time_eq(owner.token.as_bytes(), input.agent_token.as_bytes())
        {
            return None;
        }
        let digest = review_digest(&input.digest, &input.assignments)?;
        self.splits.retain(|_, split| {
            now.checked_duration_since(split.issued)
                .is_some_and(|age| age < VALIDITY)
        });
        if !matches!(input.action, Action::Revoke(_))
            && self.sessions.values().any(|other| {
                !Arc::ptr_eq(owner, other)
                    && owner.project == other.project
                    && owner.agent_name == other.agent_name
            })
        {
            return None;
        }
        match input.action {
            Action::Accept => {
                let id = generate_token().ok()?;
                self.splits.insert(
                    session,
                    Split {
                        digest,
                        id: id.clone(),
                        issued: now,
                    },
                );
                Some(id)
            }
            Action::Inspect(ref id) | Action::Revoke(ref id) => {
                let split = self.splits.get(&session)?;
                if split.id != *id || split.digest != digest {
                    return None;
                }
                if matches!(input.action, Action::Revoke(_)) {
                    self.splits.remove(&session);
                }
                Some(id.clone())
            }
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
impl Registry {
    pub(super) fn test_split(
        &mut self,
        caller: &CallerContext,
        project: &str,
        digest: String,
        assignment: (&str, &str),
        receipt: Option<&str>,
    ) -> Option<String> {
        self.review_split(
            Request {
                session_id: caller.session_id.clone()?,
                agent_token: caller.agent_token.clone()?,
                project: project.into(),
                digest,
                assignments: tests::assignments(assignment),
                action: receipt.map_or(Action::Accept, |id| Action::Inspect(id.into())),
            },
            Instant::now(),
        )
    }

    pub(super) fn expire_test_split(&mut self, session: &str) {
        self.splits.get_mut(session).unwrap().issued -= VALIDITY;
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReservationQuery {
    session_id: String,
    agent_token: String,
    project: String,
    worker_session_id: String,
    agent: String,
    task_id: String,
}

impl ReservationQuery {
    fn valid(&self) -> bool {
        let path = Path::new(&self.project);
        valid_session_id(&self.session_id)
            && valid_agent_token(&self.agent_token)
            && valid_session_id(&self.worker_session_id)
            && self.worker_session_id != self.session_id
            && voktty_workspace_kit::handoff_plan::valid_team_agent_name(&self.agent)
            && self.project.len() <= 32768
            && path.is_absolute()
            && !path.components().any(|c| c == Component::ParentDir)
            && !self.task_id.is_empty()
            && self.task_id.trim() == self.task_id
            && self.task_id.encode_utf16().count() <= 64
            && !self.task_id.bytes().any(|byte| byte.is_ascii_control())
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn matches(self, state: &ControlState, registry: &WorkspaceRegistry) -> bool {
        use super::assignment::reservation_admission::{matches_reservation, Proposal};
        if !registry.is_authorized(Path::new(&self.project)) {
            return false;
        }
        matches_reservation(
            state,
            registry,
            &CallerContext {
                session_id: Some(self.session_id),
                agent_token: Some(self.agent_token),
                pane_id: None,
            },
            &Proposal {
                project: &self.project,
                session: &self.worker_session_id,
                agent: &self.agent,
                task: &self.task_id,
            },
        )
    }
}

#[tauri::command]
pub(crate) async fn control_check_reservation(
    window: tauri::Window,
    input: ReservationQuery,
) -> bool {
    if window.label() != "main" || !input.valid() {
        return false;
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use tauri::Manager;
        static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
        let Ok(slot) = SLOTS.try_acquire() else {
            return false;
        };
        tauri::async_runtime::spawn_blocking(move || {
            let _slot = slot;
            input.matches(
                &window.state::<ControlState>(),
                &window.state::<WorkspaceRegistry>(),
            )
        })
        .await
        .unwrap_or(false)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    false
}

#[tauri::command]
pub(crate) fn control_review_split(
    window: tauri::Window,
    state: tauri::State<'_, ControlState>,
    workspace: tauri::State<'_, WorkspaceRegistry>,
    input: Request,
) -> Option<String> {
    let path = Path::new(&input.project);
    if window.label() != "main"
        || !valid_session_id(&input.session_id)
        || !valid_agent_token(&input.agent_token)
        || input.project.len() > 32768
        || !path.is_absolute()
        || path.components().any(|part| part == Component::ParentDir)
        || !workspace.is_authorized(path)
    {
        return None;
    }
    let state = state.inner();
    let mut registry = state.0.agent_tokens.lock().ok()?;
    if state.0.shutting_down.load(Ordering::Acquire) {
        return None;
    }
    registry.review_split(input, Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn assignments((id, owner): (&str, &str)) -> Vec<AssignmentRef> {
        vec![
            AssignmentRef {
                id: id.into(),
                owner: Some(owner.into()),
                model: Some("local".into()),
            },
            AssignmentRef {
                id: "docs".into(),
                owner: None,
                model: None,
            },
        ]
    }

    pub(super) fn request(action: Action) -> Request {
        Request {
            session_id: "lead".into(),
            agent_token: "a".repeat(32),
            project: if cfg!(windows) { "C:/kit" } else { "/kit" }.into(),
            digest: "b".repeat(64),
            assignments: assignments(("T-42", "dev")),
            action,
        }
    }

    fn register(registry: &mut Registry, session: &str, digit: &str) {
        assert!(registry.register_agent(
            session.into(),
            digit.repeat(32),
            Some(request(Action::Accept).project),
            Some("lead".into()),
        ));
    }

    #[test]
    fn reservation_queries_reject_self_parent_paths_and_extra_authority() {
        let mut input = serde_json::json!({
            "sessionId":"lead", "agentToken":"a".repeat(32),
            "project":request(Action::Accept).project,
            "workerSessionId":"worker", "agent":"dev", "taskId":"T-42"
        });
        let valid = |value| {
            serde_json::from_value::<ReservationQuery>(value).is_ok_and(|query| query.valid())
        };
        assert!(valid(input.clone()));
        for (field, value) in [
            ("workerSessionId", "lead"),
            ("agent", "a/b"),
            ("taskId", " T-42"),
            ("project", "../other"),
            ("workerToken", "extra"),
            ("approved", "yes"),
        ] {
            let mut changed = input.clone();
            changed[field] = value.into();
            assert!(!valid(changed));
        }
        input["taskId"] = "x".repeat(65).into();
        assert!(!valid(input));
    }

    #[test]
    fn review_binds_ordered_task_references_even_with_the_same_client_digest() {
        let mut registry = Registry::default();
        register(&mut registry, "lead", "a");
        let now = Instant::now();
        let id = registry.review_split(request(Action::Accept), now).unwrap();
        let inspect = || request(Action::Inspect(id.clone()));
        for change in ["owner", "model", "id", "order"] {
            let mut input = inspect();
            match change {
                "owner" => input.assignments[0].owner = None,
                "model" => input.assignments[0].model = Some("other".into()),
                "id" => input.assignments[0].id = "T-43".into(),
                _ => input.assignments.reverse(),
            }
            assert!(registry.review_split(input, now).is_none());
        }
        let mut revoke = request(Action::Revoke(id.clone()));
        revoke.assignments[0].owner = Some("other".into());
        assert!(registry.review_split(revoke, now).is_none());
        assert_eq!(registry.review_split(inspect(), now), Some(id.clone()));
    }

    #[test]
    fn invalid_assignments_cannot_replace_a_review_or_supply_authority() {
        let mut registry = Registry::default();
        register(&mut registry, "lead", "a");
        let now = Instant::now();
        let id = registry.review_split(request(Action::Accept), now).unwrap();
        for change in ["one", "seven", "duplicate", "blank", "long", "control"] {
            let mut input = request(Action::Accept);
            match change {
                "one" => input.assignments.truncate(1),
                "seven" => {
                    for i in 0..5 {
                        input.assignments.push(AssignmentRef {
                            id: i.to_string(),
                            ..input.assignments[0].clone()
                        });
                    }
                }
                "duplicate" => input.assignments[0].id = "docs".into(),
                "blank" => input.assignments[0].owner = Some(" ".into()),
                "long" => input.assignments[0].id = "a".repeat(65),
                _ => input.assignments[0].model = Some("bad\nmodel".into()),
            }
            assert!(registry.review_split(input, now).is_none());
        }
        assert_eq!(registry.splits["lead"].id, id);
        for field in ["budget", "tools", "approved", "sessionId", "reservation"] {
            let mut value = serde_json::json!({"id":"T-42","owner":"dev","model":"local"});
            value[field] = true.into();
            assert!(serde_json::from_value::<AssignmentRef>(value).is_err());
        }
    }

    #[test]
    fn expiry_replacement_and_revocation_retire_only_the_matching_review() {
        let mut registry = Registry::default();
        let now = Instant::now();
        register(&mut registry, "lead", "a");
        let first = registry.review_split(request(Action::Accept), now).unwrap();
        let next = registry.review_split(request(Action::Accept), now).unwrap();
        assert!(registry
            .review_split(request(Action::Revoke(first)), now)
            .is_none());
        let inspect = || request(Action::Inspect(next.clone()));
        assert_eq!(registry.review_split(inspect(), now), Some(next.clone()));
        assert!(registry.review_split(inspect(), now + VALIDITY).is_none());
        let id = registry.review_split(request(Action::Accept), now).unwrap();
        assert!(registry
            .review_split(request(Action::Revoke(id)), now)
            .is_some());
        assert!(registry.splits.is_empty());
        registry.review_split(request(Action::Accept), now).unwrap();
        register(&mut registry, "lead", "a");
        assert!(registry.splits.is_empty());
    }

    #[test]
    fn start_never_converts_review_or_caller_claims_into_execution() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = WorkspaceRegistry::default();
        let project = workspace.authorize(dir.path()).unwrap();
        let state = ControlState::default();
        let mut registry = state.0.agent_tokens.lock().unwrap();
        let mut review = request(Action::Accept);
        review.project = project.to_str().unwrap().into();
        assert!(registry.register_agent(
            review.session_id.clone(),
            review.agent_token.clone(),
            Some(review.project.clone()),
            Some("lead".into()),
        ));
        let mut input = ControlRequest {
            protocol: voktty_control_protocol::PROTOCOL_VERSION,
            method: voktty_control_protocol::METHOD_AGENT_START.into(),
            token: String::new(),
            id: "start".into(),
            caller: CallerContext {
                session_id: Some(review.session_id.clone()),
                agent_token: Some(review.agent_token.clone()),
                pane_id: None,
            },
            params: serde_json::json!({"project":project,"agent":"worker","approved":true}),
        };
        let id = registry.review_split(review, Instant::now()).unwrap();
        drop(registry);
        input.params["receipt"] = id.clone().into();
        let rejection = |query, roots: &WorkspaceRegistry| {
            let error = start(query, &state, roots).error.unwrap();
            assert_eq!(error.code, "forbidden");
            error.message
        };
        for mode in ["new", "resume"] {
            input.params["mode"] = mode.into();
            assert!(rejection(input.clone(), &workspace).contains("limits"));
        }
        let mut claimed_free = input.clone();
        claimed_free.params["model"] = "local".into();
        claimed_free.params["copy"] = 1.into();
        claimed_free.params["limits"] = serde_json::json!({
            "credits": 0, "turns": 1, "duration": 1, "tools": []
        });
        assert!(rejection(claimed_free, &workspace).contains("limits"));
        assert!(rejection(input.clone(), &WorkspaceRegistry::default()).contains("registered"));
        let mut missing = input.clone();
        missing.params["project"] = serde_json::Value::Null;
        assert!(rejection(missing, &workspace).contains("registered"));
        input.caller.agent_token = Some("c".repeat(32));
        assert!(rejection(input, &workspace).contains("registered"));
        assert_eq!(state.0.agent_tokens.lock().unwrap().splits["lead"].id, id);
    }

    #[test]
    fn requires_exact_scope_and_unique_live_identity() {
        let mut registry = Registry::default();
        let now = Instant::now();
        register(&mut registry, "lead", "a");
        let id = registry.review_split(request(Action::Accept), now).unwrap();
        let inspect = || request(Action::Inspect(id.clone()));
        for bad in [
            Request {
                project: "/other".into(),
                ..inspect()
            },
            Request {
                agent_token: "c".repeat(32),
                ..inspect()
            },
            Request {
                digest: "d".repeat(64),
                ..inspect()
            },
            Request {
                digest: "z".repeat(64),
                ..request(Action::Accept)
            },
        ] {
            assert!(registry.review_split(bad, now).is_none());
        }
        register(&mut registry, "copy", "c");
        assert!(registry.review_split(inspect(), now).is_none());
        assert!(registry
            .review_split(request(Action::Accept), now)
            .is_none());
        registry.revoke("copy");
        assert!(registry.review_split(inspect(), now).is_none());
    }
}
