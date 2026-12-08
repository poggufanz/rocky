//! Client requests, config-dir discovery, and repo status for the guard.
//!
//! Each job queued here runs Node. The guard queues the jobs and turns each
//! outcome into replies, log lines, and pending-repo changes. It starts no
//! process itself.

use std::collections::BTreeSet;

use rocky_proto::pipe::{
    ConsentState, PendingRepo, RepoDecisionState, ServerMsg, SetupAction, SetupTarget, TargetState,
};

use super::node::{AutoResult, RepoVerdict, RunError};
use super::{Effect, Guard, Job};

/// Harness ids accepted by the Node automatic setup and discovery paths.
const HARNESS_IDS: [&str; 9] = [
    "claude-code",
    "codex",
    "opencode",
    "gemini-cli",
    "copilot-cli",
    "cursor",
    "antigravity",
    "pi",
    "omp",
];

/// Whether `harness` is one of the ids Node's `setup --auto` accepts.
fn is_known_harness(harness: &str) -> bool {
    HARNESS_IDS.contains(&harness)
}

impl Guard {
    /// Queues a client `setup` request. A harness outside the known list is
    /// refused at once: the reply is returned and no job is queued.
    pub fn setup_request(&mut self, token: u64, id: u64, action: SetupAction) -> Option<Effect> {
        if let Some(harness) = unknown_harness(&action) {
            let error = Some(format!("unknown harness {harness}"));
            let msg = ServerMsg::Ack {
                id,
                ok: false,
                error,
                cleanup_errors: 0,
                notes: Vec::new(),
            };
            return Some(Effect::Reply { token, msg });
        }
        self.requests.push_back(Job::Setup { token, id, action });
        None
    }

    /// Queues a client `repo_decision` request.
    pub fn repo_request(&mut self, token: u64, id: u64, root: String, allow: bool) {
        self.requests.push_back(Job::RepoDecision {
            token,
            id,
            root,
            allow,
        });
    }

    /// Queues a repo status job for a session's root. Each root is queued once.
    pub fn session_root(&mut self, root: &str) {
        if self.queued_roots.insert(root.to_string()) {
            let job = Job::RepoStatus {
                root: root.to_string(),
            };
            self.repo_status.push_back(job);
        }
    }

    /// Queues a config-dir job for a `(harness, location)` pair a harness reported.
    ///
    /// Queues only under approved consent, for a known harness id, and only for a
    /// pair that is not recorded yet and was not queued before in this daemon run.
    /// An empty location is ignored.
    pub fn discovered(&mut self, harness: &str, location: &str) {
        if !is_known_harness(harness) || location.is_empty() {
            return;
        }
        if self.observed.consent.state != ConsentState::Approved {
            return;
        }
        let pair = (harness.to_string(), location.to_string());
        if self.observed.consent.locations.contains(&pair) || self.queued_pairs.contains(&pair) {
            return;
        }
        if self.queued_pairs.len() >= self.c.seen_cap {
            return;
        }
        self.queued_pairs.insert(pair.clone());
        let (harness, location) = pair;
        self.config_dirs
            .push_back(Job::ConfigDir { harness, location });
    }

    /// Repos that still need a Listening decision, ordered by main path.
    pub fn pending(&self) -> Vec<PendingRepo> {
        self.pending_repos.values().cloned().collect()
    }

    /// Session roots whose cached repo verdict is `allowed`. A repo decision updates the cache,
    /// so a desk "allow" shows here as soon as its job finishes.
    pub fn allowed_roots(&self) -> BTreeSet<String> {
        self.root_verdicts
            .iter()
            .filter(|(_, (_, decision))| *decision == RepoDecisionState::Allowed)
            .map(|(root, _)| root.clone())
            .collect()
    }

    /// The outcome of a `setup` job. A plan replies with the plan and leaves the
    /// stored targets alone. Any other action replaces them and acks.
    pub(super) fn finish_setup(
        &mut self,
        token: u64,
        id: u64,
        action: &SetupAction,
        out: Result<AutoResult, RunError>,
    ) -> Vec<Effect> {
        let result = match out {
            Ok(result) => result,
            Err(err) => return vec![ack_error(token, id, &err)],
        };
        self.record_propose_rule(&result);
        let msg = match action {
            SetupAction::Plan => ServerMsg::ConsentPlan {
                id,
                consent: result.consent,
                targets: result.targets,
                harness_off: result.harness_off,
                shell_hook: result.shell_hook,
                propose_rule_enabled: result.propose_rule_enabled,
                propose_rule_env_override: result.propose_rule_env_override,
                legacy_hooks: result.legacy_hooks,
            },
            SetupAction::RepoList => ServerMsg::RepoList {
                id,
                repos: result.repos,
            },
            // Node reports only the shell entry, or nothing, for these; the cached
            // targets stay as the last full apply left them. A purge that failed
            // still exits 0 and carries its reason as a note.
            SetupAction::RepoPurge { .. } => match result.notes.first() {
                Some(note) => ack(id, Err(note.clone())),
                None => ack(id, Ok(())),
            },
            SetupAction::ShellOn | SetupAction::ShellOff => ack(id, Ok(())),
            SetupAction::ProposeRule { .. } => setup_ack(id, Ok(()), 0, result.notes),
            SetupAction::Remove => {
                let outcome = removal_outcome(&result.targets);
                self.targets = result.targets;
                setup_ack(id, outcome, result.cleanup_errors, result.notes)
            }
            SetupAction::Apply | SetupAction::ConsentApprove | SetupAction::ConsentLater => {
                self.targets = result.targets;
                setup_ack(id, Ok(()), 0, result.notes)
            }
            // The result covers one harness. Other harnesses keep their cached entries.
            SetupAction::HarnessOn { harness } => {
                self.targets.retain(|t| t.harness != *harness);
                self.targets
                    .extend(result.targets.into_iter().filter(|t| t.harness == *harness));
                setup_ack(id, Ok(()), 0, result.notes)
            }
            SetupAction::HarnessOff { harness } => {
                let outcome = removal_outcome(&result.targets).map_err(|summary| {
                    let plugin_paths = result
                        .targets
                        .iter()
                        .filter(|target| {
                            target.harness == *harness
                                && matches!(harness.as_str(), "opencode" | "pi" | "omp")
                                && matches!(target.kind.as_str(), "agent-hooks" | "desk-hooks")
                                && incomplete_removal(target)
                        })
                        .map(|target| target.path.as_str())
                        .collect::<Vec<_>>();
                    if plugin_paths.is_empty() {
                        summary
                    } else {
                        format!("{summary} Review {}.", plugin_paths.join(", "))
                    }
                });
                self.targets.retain(|t| t.harness != *harness);
                self.targets
                    .extend(result.targets.into_iter().filter(incomplete_removal));
                setup_ack(id, outcome, 0, result.notes)
            }
        };
        vec![Effect::Reply { token, msg }]
    }

    /// The outcome of a `repo_decision` job. A success updates the cached verdicts
    /// of the main repo, drops its pending entry, and acks.
    pub(super) fn finish_repo_decision(
        &mut self,
        token: u64,
        id: u64,
        out: Result<AutoResult, RunError>,
    ) -> Vec<Effect> {
        let result = match out {
            Ok(result) => result,
            Err(err) => return vec![ack_error(token, id, &err)],
        };
        let mut effects = Vec::new();
        if let Some(RepoVerdict { main, decision, .. }) = result.repo {
            for cached in self.root_verdicts.values_mut() {
                if cached.0 == main {
                    cached.1 = decision;
                }
            }
            effects.extend(self.drop_pending(&main));
        }
        let msg = ServerMsg::Ack {
            id,
            ok: true,
            error: None,
            cleanup_errors: 0,
            notes: Vec::new(),
        };
        effects.push(Effect::Reply { token, msg });
        effects
    }

    /// The outcome of a `RepoStatus` job. A verdict is cached for its root. An
    /// undecided main becomes one pending entry, and a decided main leaves the
    /// pending list. A failure or a missing verdict leaves the root unknown; the
    /// root is not queued again.
    pub(super) fn finish_repo_status(
        &mut self,
        root: &str,
        out: Result<AutoResult, RunError>,
    ) -> Vec<Effect> {
        let Ok(AutoResult {
            repo: Some(verdict),
            ..
        }) = out
        else {
            return Vec::new();
        };
        let RepoVerdict {
            key,
            main,
            decision,
        } = verdict;
        self.root_verdicts
            .insert(root.to_string(), (main.clone(), decision));
        if decision != RepoDecisionState::Undecided {
            return self.drop_pending(&main);
        }
        if self.pending_repos.contains_key(&main) {
            return Vec::new();
        }
        let name = last_segment(&main);
        self.pending_repos
            .insert(main.clone(), PendingRepo { key, main, name });
        vec![Effect::PendingChanged]
    }

    /// The outcome of a `ConfigDir` job. A success replaces the stored targets. When Node
    /// reported notes, the log records how many, never their text. A failure is logged.
    pub(super) fn finish_config_dir(
        &mut self,
        harness: &str,
        out: Result<AutoResult, RunError>,
    ) -> Vec<Effect> {
        match out {
            Ok(result) => {
                self.record_propose_rule(&result);
                self.targets = result.targets;
                let count = result.notes.len();
                if count == 0 {
                    return Vec::new();
                }
                vec![Effect::Log(format!(
                    "config dir {harness}: {count} note(s)"
                ))]
            }
            Err(err) => vec![Effect::Log(format!("config dir {harness}: {err}"))],
        }
    }

    /// Puts a config-dir or repo status job back at the front of its queue, for a run
    /// that found no CLI. Its pair or root stays marked as queued.
    pub(super) fn requeue(&mut self, job: &Job) {
        match job {
            Job::ConfigDir { .. } => self.config_dirs.push_front(job.clone()),
            Job::RepoStatus { .. } => self.repo_status.push_front(job.clone()),
            Job::Apply | Job::Setup { .. } | Job::RepoDecision { .. } => {}
        }
    }

    /// Drops the pending entry for `main`. Reports a change only when an entry was removed.
    fn drop_pending(&mut self, main: &str) -> Vec<Effect> {
        match self.pending_repos.remove(main) {
            Some(_) => vec![Effect::PendingChanged],
            None => Vec::new(),
        }
    }
}

/// The harness an `HarnessOn` or `HarnessOff` action names when it is not a known id.
fn unknown_harness(action: &SetupAction) -> Option<&str> {
    match action {
        SetupAction::HarnessOn { harness } | SetupAction::HarnessOff { harness }
            if !is_known_harness(harness) =>
        {
            Some(harness.as_str())
        }
        _ => None,
    }
}

/// An ack for `id`: `Ok` succeeds, `Err` carries the failure text.
fn ack(id: u64, outcome: Result<(), String>) -> ServerMsg {
    setup_ack(id, outcome, 0, Vec::new())
}

fn setup_ack(
    id: u64,
    outcome: Result<(), String>,
    cleanup_errors: u32,
    notes: Vec<String>,
) -> ServerMsg {
    ServerMsg::Ack {
        id,
        ok: outcome.is_ok(),
        error: outcome.err(),
        cleanup_errors,
        notes,
    }
}

fn incomplete_removal(target: &SetupTarget) -> bool {
    matches!(target.state, TargetState::Error | TargetState::Changed)
        || (target.state == TargetState::Refused
            && target.harness == "codex"
            && target.kind == "desk-hooks")
}

fn removal_outcome(targets: &[SetupTarget]) -> Result<(), String> {
    match targets
        .iter()
        .filter(|target| incomplete_removal(target))
        .count()
    {
        0 => Ok(()),
        1 => Err("1 entry was not removed.".to_string()),
        n => Err(format!("{n} entries were not removed.")),
    }
}

/// The reply for a request whose Node run failed.
fn ack_error(token: u64, id: u64, err: &RunError) -> Effect {
    let msg = ServerMsg::Ack {
        id,
        ok: false,
        error: Some(err.to_string()),
        cleanup_errors: 0,
        notes: Vec::new(),
    };
    Effect::Reply { token, msg }
}

/// The last segment of a repo's main path. Both `/` and `\` separate segments,
/// and trailing separators are ignored.
fn last_segment(main: &str) -> String {
    let trimmed = main.trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_string()
}
