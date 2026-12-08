use std::collections::BTreeSet;

use rocky_proto::pipe::{
    ConsentState, PendingRepo, RepoDecisionState, RepoEntry, ServerMsg, SetupAction, SetupTarget,
    TargetState,
};

use super::super::node::{AutoResult, RepoVerdict, RunError};
use super::super::{Effect, Guard, GuardConsts, Job, Observation};
use super::{CFG, OTHER, applied, approved, consent, target};

/// A `Job::ConfigDir` for one harness and location.
fn config_job(harness: &str, location: &str) -> Job {
    Job::ConfigDir {
        harness: harness.to_string(),
        location: location.to_string(),
    }
}

fn verdict(key: &str, main: &str, decision: RepoDecisionState) -> RepoVerdict {
    RepoVerdict {
        key: key.to_string(),
        main: main.to_string(),
        decision,
    }
}

fn pending_repo(key: &str, main: &str, name: &str) -> PendingRepo {
    PendingRepo {
        key: key.to_string(),
        main: main.to_string(),
        name: name.to_string(),
    }
}

/// A Node result that carries a repo verdict and nothing else.
fn with_repo(verdict: RepoVerdict) -> Result<AutoResult, RunError> {
    Ok(AutoResult {
        consent: ConsentState::Approved,
        targets: Vec::new(),
        notes: Vec::new(),
        cleanup_errors: 0,
        repo: Some(verdict),
        harness_off: Vec::new(),
        shell_hook: true,
        propose_rule_enabled: false,
        propose_rule_env_override: None,
        legacy_hooks: Vec::new(),
        repos: Vec::new(),
    })
}

/// A Node result with the given targets and notes.
fn result_with(targets: Vec<SetupTarget>, notes: &[&str]) -> Result<AutoResult, RunError> {
    Ok(AutoResult {
        consent: ConsentState::Approved,
        targets,
        notes: notes.iter().map(|note| note.to_string()).collect(),
        cleanup_errors: 0,
        repo: None,
        harness_off: Vec::new(),
        shell_hook: true,
        propose_rule_enabled: false,
        propose_rule_env_override: None,
        legacy_hooks: Vec::new(),
        repos: Vec::new(),
    })
}

/// A guard whose startup apply has run, so only jobs queued later are left.
fn settled(obs: Observation) -> Guard {
    let mut guard = Guard::new(GuardConsts::default(), 0);
    guard.observe(obs, 0);
    assert_eq!(guard.next_job(0), Some(Job::Apply));
    guard.finish(&Job::Apply, applied(Vec::new()), 0);
    guard
}

/// Hands out every job due now, finishing each with an empty result.
fn drain(guard: &mut Guard, now_ms: u64) -> Vec<Job> {
    let mut jobs = Vec::new();
    while let Some(job) = guard.next_job(now_ms) {
        guard.finish(&job, applied(Vec::new()), now_ms);
        jobs.push(job);
    }
    jobs
}

#[test]
fn discovered_location_queues_once() {
    let mut guard = settled(approved(&[]));
    for _ in 0..50 {
        guard.discovered("codex", "/x/.codex");
    }
    let job = config_job("codex", "/x/.codex");
    assert_eq!(guard.next_job(0), Some(job.clone()));
    assert!(guard.finish(&job, applied(Vec::new()), 1).is_empty());
    assert_eq!(guard.next_job(1), None);
}

#[test]
fn discovered_pair_already_recorded_queues_nothing() {
    let mut obs = approved(&[]);
    obs.consent
        .locations
        .insert(("codex".to_string(), "/x/.codex".to_string()));
    let mut guard = settled(obs);
    guard.discovered("codex", "/x/.codex");
    assert_eq!(guard.next_job(0), None);
}

#[test]
fn discovery_ignores_empty_and_unknown_input() {
    let mut guard = settled(approved(&[]));
    guard.discovered("", "/x/.codex");
    guard.discovered("codex", "");
    assert_eq!(guard.next_job(0), None);
    guard.discovered("devin", "/x/.devin");
    assert_eq!(guard.next_job(0), None);
}

#[test]
fn discovery_stops_at_the_seen_cap() {
    let consts = GuardConsts {
        seen_cap: 2,
        ..GuardConsts::default()
    };
    let mut guard = Guard::new(consts, 0);
    guard.observe(approved(&[]), 0);
    assert_eq!(guard.next_job(0), Some(Job::Apply));
    guard.finish(&Job::Apply, applied(Vec::new()), 0);
    for location in ["/a", "/b", "/c"] {
        guard.discovered("codex", location);
    }
    assert_eq!(drain(&mut guard, 0).len(), 2);
}

#[test]
fn queued_config_dir_waits_for_approved_consent() {
    let mut guard = settled(approved(&[]));
    guard.discovered("codex", "/x/.codex");
    let mut later = approved(&[]);
    later.consent = consent(ConsentState::Later);
    guard.observe(later, 1);
    assert_eq!(guard.next_job(1), None);
    guard.observe(approved(&[]), 2);
    assert_eq!(guard.next_job(2), Some(config_job("codex", "/x/.codex")));
}

#[test]
fn undecided_repo_becomes_pending_once_per_main() {
    let mut guard = settled(approved(&[]));
    guard.session_root("/w/a");
    guard.session_root("/w/b");
    let undecided = RepoDecisionState::Undecided;
    let first = guard.next_job(0).expect("first root");
    let effects = guard.finish(&first, with_repo(verdict("k1", "/code/repo", undecided)), 1);
    assert_eq!(effects, vec![Effect::PendingChanged]);
    let second = guard.next_job(1).expect("second root");
    let effects = guard.finish(
        &second,
        with_repo(verdict("k2", "/code/repo", undecided)),
        2,
    );
    assert!(effects.is_empty());
    assert_eq!(
        guard.pending(),
        vec![pending_repo("k1", "/code/repo", "repo")]
    );
}

#[test]
fn pending_is_ordered_by_main_and_names_last_segment() {
    let mut guard = settled(approved(&[]));
    guard.session_root("/w/1");
    guard.session_root("/w/2");
    let undecided = RepoDecisionState::Undecided;
    let first = guard.next_job(0).expect("first root");
    guard.finish(
        &first,
        with_repo(verdict("k2", "C:\\a\\beta", undecided)),
        1,
    );
    let second = guard.next_job(1).expect("second root");
    guard.finish(&second, with_repo(verdict("k1", "/b/alpha/", undecided)), 2);
    assert_eq!(
        guard.pending(),
        vec![
            pending_repo("k1", "/b/alpha/", "alpha"),
            pending_repo("k2", "C:\\a\\beta", "beta"),
        ]
    );
}

#[test]
fn session_root_queues_each_root_once() {
    let mut guard = settled(approved(&[]));
    guard.session_root("/r");
    guard.session_root("/r");
    let status = Job::RepoStatus {
        root: "/r".to_string(),
    };
    assert_eq!(drain(&mut guard, 0), vec![status]);
    guard.session_root("/r");
    assert_eq!(guard.next_job(0), None);
}

#[test]
fn failed_repo_status_is_not_retried() {
    let mut guard = settled(approved(&[]));
    guard.session_root("/r");
    let job = guard.next_job(0).expect("status job");
    assert!(guard.finish(&job, Err(RunError::Timeout), 1).is_empty());
    guard.session_root("/r");
    assert_eq!(guard.next_job(1), None);
    assert!(guard.pending().is_empty());
}

#[test]
fn repo_decision_clears_pending_and_acks() {
    let mut guard = settled(approved(&[]));
    guard.session_root("/w/a");
    let status = guard.next_job(0).expect("status job");
    let undecided = verdict("k1", "/code/repo", RepoDecisionState::Undecided);
    guard.finish(&status, with_repo(undecided), 1);
    guard.repo_request(7, 42, "/w/a".to_string(), true);
    let decide = guard.next_job(1).expect("decision job");
    let request = Job::RepoDecision {
        token: 7,
        id: 42,
        root: "/w/a".to_string(),
        allow: true,
    };
    assert_eq!(decide, request);
    let allowed = verdict("k1", "/code/repo", RepoDecisionState::Allowed);
    let effects = guard.finish(&decide, with_repo(allowed), 2);
    let ack = ServerMsg::Ack {
        id: 42,
        ok: true,
        error: None,
        cleanup_errors: 0,
        notes: Vec::new(),
    };
    assert_eq!(
        effects,
        vec![Effect::PendingChanged, Effect::Reply { token: 7, msg: ack }]
    );
    assert!(guard.pending().is_empty());
    let cached = ("/code/repo".to_string(), RepoDecisionState::Allowed);
    assert_eq!(guard.root_verdicts.get("/w/a"), Some(&cached));
}

#[test]
fn repo_decision_failure_acks_with_the_error() {
    let mut guard = settled(approved(&[]));
    guard.repo_request(7, 42, "/w/a".to_string(), false);
    let job = guard.next_job(0).expect("decision job");
    let effects = guard.finish(&job, Err(RunError::NoCli), 1);
    let msg = ServerMsg::Ack {
        id: 42,
        ok: false,
        error: Some(RunError::NoCli.to_string()),
        cleanup_errors: 0,
        notes: Vec::new(),
    };
    assert_eq!(effects, vec![Effect::Reply { token: 7, msg }]);
}

#[test]
fn plan_request_replies_consent_plan_without_touching_health() {
    let stored = vec![target("mcp", OTHER, TargetState::Ok, None)];
    let mut guard = Guard::new(GuardConsts::default(), 0);
    guard.observe(approved(&[]), 0);
    assert_eq!(guard.next_job(0), Some(Job::Apply));
    guard.finish(&Job::Apply, applied(stored), 0);
    assert!(guard.setup_request(3, 5, SetupAction::Plan).is_none());
    let job = guard.next_job(0).expect("plan job");
    let planned = vec![target("desk-hooks", CFG, TargetState::Missing, None)];
    let effects = guard.finish(&job, applied(planned.clone()), 1);
    let msg = ServerMsg::ConsentPlan {
        id: 5,
        consent: ConsentState::Approved,
        targets: planned,
        harness_off: Vec::new(),
        shell_hook: true,
        propose_rule_enabled: false,
        propose_rule_env_override: None,
        legacy_hooks: Vec::new(),
    };
    assert_eq!(effects, vec![Effect::Reply { token: 3, msg }]);
    let health = guard.health(1).targets;
    assert_eq!(health.len(), 1);
    assert_eq!(health[0].path, OTHER);
}

#[test]
fn propose_rule_and_legacy_hooks_flow_into_consent_plan_and_health() {
    use rocky_proto::pipe::LegacyHook;

    let stored = vec![target("mcp", OTHER, TargetState::Ok, None)];
    let mut guard = Guard::new(GuardConsts::default(), 0);
    guard.observe(approved(&[]), 0);
    assert_eq!(guard.next_job(0), Some(Job::Apply));
    let mut initial = applied(stored).unwrap();
    initial.propose_rule_enabled = true;
    guard.finish(&Job::Apply, Ok(initial), 0);
    assert!(guard.health(0).propose_rule_enabled);
    assert_eq!(guard.health(0).propose_rule_env_override, None);

    assert!(guard.setup_request(3, 10, SetupAction::Plan).is_none());
    let job = guard.next_job(1).expect("plan job");
    let legacy = vec![LegacyHook {
        kind: "claude_code_agent_event".into(),
        path: "/home/.claude/settings.json".into(),
    }];
    let mut plan_res = applied(Vec::new()).unwrap();
    plan_res.propose_rule_enabled = false;
    plan_res.propose_rule_env_override = Some(false);
    plan_res.legacy_hooks = legacy.clone();
    let effects = guard.finish(&job, Ok(plan_res), 2);
    assert_eq!(
        effects,
        vec![Effect::Reply {
            token: 3,
            msg: ServerMsg::ConsentPlan {
                id: 10,
                consent: ConsentState::Approved,
                targets: Vec::new(),
                harness_off: Vec::new(),
                shell_hook: true,
                propose_rule_enabled: false,
                propose_rule_env_override: Some(false),
                legacy_hooks: legacy,
            },
        }]
    );
    assert!(!guard.health(2).propose_rule_enabled);
    assert_eq!(guard.health(2).propose_rule_env_override, Some(false));

    assert!(
        guard
            .setup_request(3, 11, SetupAction::ProposeRule { enabled: true })
            .is_none()
    );
    let job = guard.next_job(3).expect("propose-rule job");
    assert_eq!(job.args(), ["propose-rule", "on"]);
    let mut toggled = applied(Vec::new()).unwrap();
    toggled.propose_rule_enabled = true;
    toggled.propose_rule_env_override = None;
    let effects = guard.finish(&job, Ok(toggled), 4);
    assert!(matches!(
        &effects[0],
        Effect::Reply {
            token: 3,
            msg: ServerMsg::Ack {
                id: 11,
                ok: true,
                ..
            },
        }
    ));
    let health = guard.health(4);
    assert!(health.propose_rule_enabled);
    assert_eq!(health.propose_rule_env_override, None);
    assert_eq!(health.targets.len(), 1);
    assert_eq!(health.targets[0].path, OTHER);
}

#[test]
fn plan_reply_carries_switches_and_repo_list_carries_repos() {
    let mut guard = settled(approved(&[]));
    assert!(guard.setup_request(3, 5, SetupAction::Plan).is_none());
    let job = guard.next_job(0).expect("plan job");
    let mut switched = applied(Vec::new());
    if let Ok(result) = switched.as_mut() {
        result.harness_off = vec!["codex".to_string()];
        result.shell_hook = false;
    }
    let effects = guard.finish(&job, switched, 1);
    let Effect::Reply { msg, .. } = &effects[0] else {
        panic!("no reply: {effects:?}");
    };
    assert!(matches!(
        msg,
        ServerMsg::ConsentPlan { harness_off, shell_hook: false, .. } if harness_off == &["codex"]
    ));

    assert!(guard.setup_request(3, 6, SetupAction::RepoList).is_none());
    let job = guard.next_job(2).expect("repo list job");
    let entry = RepoEntry {
        key: "k".to_string(),
        main: "/code/a".to_string(),
        name: "a".to_string(),
        decision: RepoDecisionState::Allowed,
        bytes: 1,
        worktrees: Vec::new(),
    };
    let mut listed = applied(Vec::new());
    if let Ok(result) = listed.as_mut() {
        result.repos = vec![entry.clone()];
    }
    let effects = guard.finish(&job, listed, 3);
    let msg = ServerMsg::RepoList {
        id: 6,
        repos: vec![entry],
    };
    assert_eq!(effects, vec![Effect::Reply { token: 3, msg }]);

    assert!(guard.setup_request(3, 7, SetupAction::ShellOff).is_none());
    let job = guard.next_job(4).expect("shell job");
    let effects = guard.finish(&job, applied(Vec::new()), 5);
    assert!(matches!(
        &effects[0],
        Effect::Reply {
            msg: ServerMsg::Ack {
                id: 7,
                ok: true,
                ..
            },
            ..
        }
    ));
}

#[test]
fn purge_and_shell_acks_keep_cached_health_targets() {
    let stored = vec![target("mcp", OTHER, TargetState::Ok, None)];
    let mut guard = Guard::new(GuardConsts::default(), 0);
    guard.observe(approved(&[]), 0);
    assert_eq!(guard.next_job(0), Some(Job::Apply));
    guard.finish(&Job::Apply, applied(stored), 0);
    let purge = SetupAction::RepoPurge {
        root: "/code/a".to_string(),
    };
    for (id, action) in [
        (1, purge),
        (2, SetupAction::ShellOn),
        (3, SetupAction::ShellOff),
    ] {
        assert!(guard.setup_request(3, id, action).is_none());
        let job = guard.next_job(1).expect("setup job");
        let partial = vec![target("shell", CFG, TargetState::Written, None)];
        let effects = guard.finish(&job, applied(partial), 2);
        assert!(matches!(
            &effects[0],
            Effect::Reply {
                msg: ServerMsg::Ack { ok: true, .. },
                ..
            }
        ));
        let health = guard.health(2).targets;
        assert_eq!(health.len(), 1, "action {id} changed the cache");
        assert_eq!(health[0].path, OTHER);
    }
}

#[test]
fn unknown_harness_is_refused_without_node() {
    let mut guard = settled(approved(&[]));
    let unknown = SetupAction::HarnessOn {
        harness: "devin".to_string(),
    };
    let refused = guard.setup_request(3, 9, unknown);
    let msg = ServerMsg::Ack {
        id: 9,
        ok: false,
        error: Some("unknown harness devin".to_string()),
        cleanup_errors: 0,
        notes: Vec::new(),
    };
    assert_eq!(refused, Some(Effect::Reply { token: 3, msg }));
    assert_eq!(guard.next_job(0), None);
    let codex = SetupAction::HarnessOff {
        harness: "codex".to_string(),
    };
    assert!(guard.setup_request(4, 10, codex.clone()).is_none());
    let queued = Job::Setup {
        token: 4,
        id: 10,
        action: codex,
    };
    assert_eq!(guard.next_job(0), Some(queued));
}

#[test]
fn client_requests_jump_the_queue() {
    let mut guard = Guard::new(GuardConsts::default(), 0);
    guard.observe(approved(&[CFG]), 0);
    guard.session_root("/r");
    assert!(guard.setup_request(1, 2, SetupAction::Apply).is_none());
    let request = Job::Setup {
        token: 1,
        id: 2,
        action: SetupAction::Apply,
    };
    assert_eq!(guard.next_job(0), Some(request));
}

#[test]
fn next_job_order_is_request_apply_config_dir_repo() {
    let mut guard = Guard::new(GuardConsts::default(), 0);
    guard.observe(approved(&[]), 0);
    guard.discovered("codex", "/x/.codex");
    guard.session_root("/r");
    guard.repo_request(1, 2, "/r".to_string(), true);
    let decide = Job::RepoDecision {
        token: 1,
        id: 2,
        root: "/r".to_string(),
        allow: true,
    };
    let status = Job::RepoStatus {
        root: "/r".to_string(),
    };
    let order = drain(&mut guard, 0);
    assert_eq!(
        order,
        vec![decide, Job::Apply, config_job("codex", "/x/.codex"), status]
    );
}

#[test]
fn finish_for_a_job_not_in_flight_is_ignored() {
    let mut guard = Guard::new(GuardConsts::default(), 0);
    guard.observe(approved(&[]), 0);
    assert_eq!(guard.next_job(0), Some(Job::Apply));
    guard.session_root("/r");
    let stray = Job::RepoStatus {
        root: "/r".to_string(),
    };
    let undecided = verdict("k1", "/code/repo", RepoDecisionState::Undecided);
    assert!(guard.finish(&stray, with_repo(undecided), 1).is_empty());
    assert!(guard.pending().is_empty());
    assert_eq!(guard.next_job(1), None, "the apply is still out");
    guard.finish(&Job::Apply, applied(Vec::new()), 2);
    assert_eq!(guard.next_job(2), Some(stray));
}

/// Approved consent with no CLI found, as when setup has not written a CLI record.
fn without_cli() -> Observation {
    let mut obs = approved(&[]);
    obs.cli = None;
    obs.cli_found = false;
    obs.cli_missing = Some("/n/node".to_string());
    obs
}

#[test]
fn no_cli_finishes_client_requests_with_an_error() {
    let mut guard = Guard::new(GuardConsts::default(), 0);
    guard.observe(without_cli(), 0);
    guard.setup_request(1, 2, SetupAction::Apply);
    guard.repo_request(3, 4, "/w/a".to_string(), true);
    let no_cli = RunError::NoCli.to_string();

    let setup = guard.next_job(0).expect("setup job");
    let msg = ServerMsg::Ack {
        id: 2,
        ok: false,
        error: Some(no_cli.clone()),
        cleanup_errors: 0,
        notes: Vec::new(),
    };
    let effects = guard.finish(&setup, Err(RunError::NoCli), 0);
    assert_eq!(effects, vec![Effect::Reply { token: 1, msg }]);

    let decide = guard.next_job(0).expect("decision job");
    let msg = ServerMsg::Ack {
        id: 4,
        ok: false,
        error: Some(no_cli),
        cleanup_errors: 0,
        notes: Vec::new(),
    };
    let effects = guard.finish(&decide, Err(RunError::NoCli), 0);
    assert_eq!(effects, vec![Effect::Reply { token: 3, msg }]);
    assert_eq!(guard.next_job(0), None);
}

#[test]
fn config_dir_and_repo_jobs_wait_for_the_cli() {
    let mut guard = settled(approved(&[]));
    guard.observe(without_cli(), 1);
    guard.discovered("codex", "/x/.codex");
    guard.session_root("/r");
    assert_eq!(guard.next_job(1), None);
    guard.observe(approved(&[]), 2);
    let config = config_job("codex", "/x/.codex");
    assert_eq!(guard.next_job(2), Some(config.clone()));
    guard.finish(&config, applied(Vec::new()), 2);
    let status = Job::RepoStatus {
        root: "/r".to_string(),
    };
    assert_eq!(guard.next_job(2), Some(status));
}

#[test]
fn no_cli_at_run_time_keeps_queued_discovery() {
    let mut guard = settled(approved(&[]));
    guard.discovered("codex", "/x/.codex");
    guard.session_root("/r");
    let config = config_job("codex", "/x/.codex");
    assert_eq!(guard.next_job(0), Some(config.clone()));
    assert!(guard.finish(&config, Err(RunError::NoCli), 0).is_empty());
    assert_eq!(guard.next_job(0), Some(config.clone()), "offered again");
    guard.finish(&config, applied(Vec::new()), 0);
    let status = Job::RepoStatus {
        root: "/r".to_string(),
    };
    assert_eq!(guard.next_job(0), Some(status.clone()));
    assert!(guard.finish(&status, Err(RunError::NoCli), 0).is_empty());
    assert_eq!(guard.next_job(0), Some(status), "offered again");
}

#[test]
fn config_dir_result_logs_note_count_and_replaces_targets() {
    let mut guard = settled(approved(&[]));
    guard.discovered("codex", "/x/.codex");
    let job = guard.next_job(0).expect("config dir job");
    let hooks = vec![target("desk-hooks", CFG, TargetState::Ok, None)];
    let notes = ["bad location", "harness not detected: codex"];
    let effects = guard.finish(&job, result_with(hooks, &notes), 1);
    assert_eq!(
        effects,
        vec![Effect::Log("config dir codex: 2 note(s)".to_string())]
    );
    assert_eq!(guard.health(1).targets[0].path, CFG);

    guard.discovered("opencode", "/y/.opencode");
    let job = guard.next_job(1).expect("second config dir job");
    let effects = guard.finish(&job, Err(RunError::Timeout), 2);
    let timeout = RunError::Timeout.to_string();
    assert_eq!(
        effects,
        vec![Effect::Log(format!("config dir opencode: {timeout}"))]
    );
}

#[test]
fn decided_status_clears_pending_for_its_main() {
    let mut guard = settled(approved(&[]));
    for root in ["/w/a", "/w/b", "/w/c", "/w/d"] {
        guard.session_root(root);
    }
    let undecided = RepoDecisionState::Undecided;
    let first = guard.next_job(0).expect("first root");
    guard.finish(&first, with_repo(verdict("k1", "/code/repo", undecided)), 1);
    let second = guard.next_job(1).expect("second root");
    guard.finish(
        &second,
        with_repo(verdict("k2", "/code/other", undecided)),
        2,
    );
    let third = guard.next_job(2).expect("third root");
    let allowed = verdict("k1", "/code/repo", RepoDecisionState::Allowed);
    let effects = guard.finish(&third, with_repo(allowed), 3);
    assert_eq!(effects, vec![Effect::PendingChanged]);
    assert_eq!(
        guard.pending(),
        vec![pending_repo("k2", "/code/other", "other")]
    );
    let cached = ("/code/repo".to_string(), RepoDecisionState::Allowed);
    assert_eq!(guard.root_verdicts.get("/w/c"), Some(&cached));
    let fourth = guard.next_job(3).expect("fourth root");
    let declined = verdict("k3", "/code/clean", RepoDecisionState::Declined);
    assert!(guard.finish(&fourth, with_repo(declined), 4).is_empty());
}

#[test]
fn allowed_roots_lists_allowed_verdicts() {
    let mut guard = settled(approved(&[]));
    assert!(guard.allowed_roots().is_empty());
    let cases = [
        ("/w/a", "/code/alpha", RepoDecisionState::Allowed),
        ("/w/b", "/code/beta", RepoDecisionState::Undecided),
        ("/w/c", "/code/gamma", RepoDecisionState::Declined),
    ];
    for (index, (root, main, decision)) in cases.into_iter().enumerate() {
        guard.session_root(root);
        let job = guard.next_job(index as u64).expect("status job");
        guard.finish(&job, with_repo(verdict("k", main, decision)), 1);
    }
    assert_eq!(guard.allowed_roots(), BTreeSet::from(["/w/a".to_string()]));

    // An allow decision for a main repo reaches every root cached under it.
    guard.repo_request(1, 1, "/w/b".to_string(), true);
    let decide = guard.next_job(9).expect("decision job");
    let allowed = verdict("k", "/code/beta", RepoDecisionState::Allowed);
    guard.finish(&decide, with_repo(allowed), 10);
    assert_eq!(
        guard.allowed_roots(),
        BTreeSet::from(["/w/a".to_string(), "/w/b".to_string()])
    );
}

/// A target of the given harness.
fn harness_target(harness: &str, path: &str, state: TargetState) -> SetupTarget {
    SetupTarget {
        harness: harness.to_string(),
        ..target("mcp", path, state, None)
    }
}

/// A guard whose last apply stored `stored`.
fn guard_with_targets(stored: Vec<SetupTarget>) -> Guard {
    let mut guard = Guard::new(GuardConsts::default(), 0);
    guard.observe(approved(&[]), 0);
    assert_eq!(guard.next_job(0), Some(Job::Apply));
    guard.finish(&Job::Apply, applied(stored), 0);
    guard
}

/// Runs one setup action to its reply, finishing it with `result`.
fn run_setup(
    guard: &mut Guard,
    action: SetupAction,
    result: Result<AutoResult, RunError>,
) -> ServerMsg {
    assert!(guard.setup_request(7, 1, action).is_none());
    let job = guard.next_job(1).expect("setup job");
    let mut effects = guard.finish(&job, result, 2);
    match effects.remove(0) {
        Effect::Reply { msg, .. } => msg,
        other => panic!("not a reply: {other:?}"),
    }
}

fn ack(ok: bool, error: Option<&str>) -> ServerMsg {
    ServerMsg::Ack {
        id: 1,
        ok,
        error: error.map(str::to_string),
        cleanup_errors: 0,
        notes: Vec::new(),
    }
}

fn setup_ack(ok: bool, error: Option<&str>, cleanup_errors: u32, notes: &[&str]) -> ServerMsg {
    ServerMsg::Ack {
        id: 1,
        ok,
        error: error.map(str::to_string),
        cleanup_errors,
        notes: notes.iter().map(|note| note.to_string()).collect(),
    }
}

fn paths_of(guard: &Guard, harness: &str) -> Vec<String> {
    let health = guard.health(3).targets;
    health
        .into_iter()
        .filter(|t| t.harness == harness)
        .map(|t| t.path)
        .collect()
}

#[test]
fn remove_with_an_error_target_acks_false_with_a_count() {
    let mut guard = guard_with_targets(Vec::new());
    let one = result_with(
        vec![
            harness_target("codex", "/a", TargetState::Error),
            harness_target("codex", "/b", TargetState::Ok),
        ],
        &[],
    );
    assert_eq!(
        run_setup(&mut guard, SetupAction::Remove, one),
        ack(false, Some("1 entry was not removed."))
    );

    let mut guard = guard_with_targets(Vec::new());
    let two = result_with(
        vec![
            harness_target("codex", "/a", TargetState::Error),
            harness_target("gemini-cli", "/b", TargetState::Error),
        ],
        &[],
    );
    assert_eq!(
        run_setup(&mut guard, SetupAction::Remove, two),
        ack(false, Some("2 entries were not removed."))
    );
}

#[test]
fn remove_with_only_ok_and_refused_targets_acks_true() {
    let mut guard = guard_with_targets(Vec::new());
    let done = result_with(
        vec![
            harness_target("codex", "/a", TargetState::Ok),
            harness_target("codex", "/b", TargetState::Refused),
        ],
        &[],
    );
    assert_eq!(
        run_setup(&mut guard, SetupAction::Remove, done),
        ack(true, None)
    );
}

#[test]
fn remove_keeps_cleanup_errors_and_legacy_mcp_notes_distinct() {
    let mut guard = guard_with_targets(Vec::new());
    let legacy = [
        "A Rocky MCP registration may still need explicit removal from Codex config at /a/config.toml.",
    ];
    let removal = |state| result_with(vec![harness_target("codex", "/a", state)], &legacy);
    assert_eq!(
        run_setup(&mut guard, SetupAction::Remove, removal(TargetState::Ok)),
        setup_ack(true, None, 0, &legacy)
    );

    let mut failed = removal(TargetState::Error).unwrap();
    failed.cleanup_errors = 2;
    assert_eq!(
        run_setup(&mut guard, SetupAction::Remove, Ok(failed)),
        setup_ack(false, Some("1 entry was not removed."), 2, &legacy)
    );
}

#[test]
fn setup_preserves_codex_trust_notes() {
    let trust = ["Review and trust the Desk hooks in Codex with /hooks."];
    for action in [
        SetupAction::Apply,
        SetupAction::ConsentApprove,
        SetupAction::HarnessOn {
            harness: "codex".into(),
        },
    ] {
        let mut guard = guard_with_targets(Vec::new());
        assert_eq!(
            run_setup(&mut guard, action, result_with(Vec::new(), &trust)),
            setup_ack(true, None, 0, &trust)
        );
    }
}

#[test]
fn purge_with_notes_acks_false_with_the_first_note() {
    let purge = || SetupAction::RepoPurge {
        root: "/code/a".to_string(),
    };
    let mut guard = guard_with_targets(Vec::new());
    let failed = result_with(Vec::new(), &["purge failed: busy", "second"]);
    assert_eq!(
        run_setup(&mut guard, purge(), failed),
        ack(false, Some("purge failed: busy"))
    );

    let mut guard = guard_with_targets(Vec::new());
    assert_eq!(
        run_setup(&mut guard, purge(), result_with(Vec::new(), &[])),
        ack(true, None)
    );
}

#[test]
fn harness_off_drops_only_that_harness_from_the_cache() {
    let mut guard = guard_with_targets(vec![
        harness_target("codex", "/c1", TargetState::Ok),
        harness_target("gemini-cli", "/g1", TargetState::Error),
    ]);
    let action = SetupAction::HarnessOff {
        harness: "codex".to_string(),
    };
    let result = result_with(vec![harness_target("codex", "/c1", TargetState::Ok)], &[]);
    assert_eq!(run_setup(&mut guard, action, result), ack(true, None));
    assert!(paths_of(&guard, "codex").is_empty());
    assert_eq!(paths_of(&guard, "gemini-cli"), ["/g1"]);
}

#[test]
fn harness_off_reports_incomplete_removal_and_keeps_the_failed_target() {
    let mut guard = guard_with_targets(vec![harness_target("codex", "/old", TargetState::Ok)]);
    let action = SetupAction::HarnessOff {
        harness: "codex".into(),
    };
    let notes = [
        "A Rocky MCP registration may still need explicit removal from Codex config at /a/config.toml.",
    ];
    for state in [
        TargetState::Error,
        TargetState::Changed,
        TargetState::Refused,
    ] {
        let failed = SetupTarget {
            kind: "desk-hooks".into(),
            ..harness_target("codex", "/a", state)
        };
        let result = result_with(
            vec![failed, harness_target("codex", "/b", TargetState::Ok)],
            &notes,
        );
        assert_eq!(
            run_setup(&mut guard, action.clone(), result),
            setup_ack(false, Some("1 entry was not removed."), 0, &notes)
        );
        assert_eq!(paths_of(&guard, "codex"), ["/a"]);
    }
}

#[test]
fn harness_off_reports_edited_plugin_path_and_ignores_foreign_plugins() {
    for (harness, path) in [
        ("opencode", "/config/plugins/rocky-opencode.js"),
        ("pi", "/pi/agent/extensions/rocky.ts"),
        ("omp", "/omp/agent/extensions/rocky.ts"),
    ] {
        let mut guard = guard_with_targets(vec![harness_target(harness, path, TargetState::Ok)]);
        let action = SetupAction::HarnessOff {
            harness: harness.into(),
        };
        let failed = SetupTarget {
            kind: "desk-hooks".into(),
            ..harness_target(harness, path, TargetState::Error)
        };
        let foreign = SetupTarget {
            kind: "desk-hooks".into(),
            ..harness_target(harness, "/foreign", TargetState::Foreign)
        };
        assert_eq!(
            run_setup(&mut guard, action, result_with(vec![failed, foreign], &[])),
            ack(
                false,
                Some(&format!("1 entry was not removed. Review {path}."))
            )
        );
        assert_eq!(paths_of(&guard, harness), [path]);
    }
}

#[test]
fn harness_on_replaces_only_that_harness_in_the_cache() {
    let mut guard = guard_with_targets(vec![
        harness_target("codex", "/old", TargetState::Missing),
        harness_target("gemini-cli", "/g1", TargetState::Error),
    ]);
    let action = SetupAction::HarnessOn {
        harness: "codex".to_string(),
    };
    let result = result_with(
        vec![
            harness_target("codex", "/new", TargetState::Written),
            harness_target("opencode", "/stray", TargetState::Ok),
        ],
        &[],
    );
    assert_eq!(run_setup(&mut guard, action, result), ack(true, None));
    assert_eq!(paths_of(&guard, "codex"), ["/new"]);
    assert_eq!(paths_of(&guard, "gemini-cli"), ["/g1"]);
    assert!(paths_of(&guard, "opencode").is_empty());
}
