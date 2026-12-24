use super::*;
use crate::i18n::SetupMsg;
use rocky_proto::pipe::{TargetHealth, WorktreeEntry};

#[test]
fn final_review_connection_picker_covers_global_and_unassigned_notices() {
    use crate::view::{Conn, Model};
    use rocky_proto::pipe::Health;

    let mut model = Model::new();
    model.set_conn(Conn::Disconnected);
    let warnings = model.warnings(&hhmm);
    assert_eq!(
        unassigned_connection_notices(&[], &warnings),
        [Msg::ConnDisconnected]
    );

    let mut health = setup_with(vec![
        live("codex", TargetState::Error, None),
        live("", TargetState::Changed, None),
    ]);
    health.cli_found = true;
    health.version_mismatch = true;
    model.apply(ServerMsg::Health {
        health: Health {
            setup: health,
            ..Health::default()
        },
    });
    let warnings = model.warnings(&hhmm);
    let rows = SetupSettings::default().connection_rows(&model.health().setup);
    let unassigned = unassigned_connection_notices(&rows, &warnings);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].harness, "codex");
    assert_eq!(
        unassigned,
        [
            Msg::Setup(SetupMsg::NewVersion),
            Msg::Setup(SetupMsg::Changed {
                path: "C:/h/.json".into()
            }),
            Msg::ConnDisconnected,
        ]
    );
    assert_eq!(unassigned.len() + rows[0].diagnostics.len(), warnings.len());
}

#[test]
fn workspace_review_approval_routes_the_codex_trust_note() {
    let mut setup = SetupSettings::default();
    let trust = "Review and trust Rocky's command hooks through Codex /hooks before they run.";
    setup.route(
        RequestKind::Approve,
        Outcome::Done {
            ok: true,
            error: None,
            cleanup_errors: 0,
            notes: vec![trust.into()],
        },
        "late",
    );
    assert_eq!(setup.harness_notes("codex"), [trust]);
}

#[test]
fn workspace_picker_groups_live_harnesses_with_their_own_notes() {
    let mut targets = (0..27)
        .map(|n| live(&format!("harness-{n}"), TargetState::Ok, None))
        .collect::<Vec<_>>();
    targets[1].state = TargetState::Missing;
    targets[2].state = TargetState::Error;
    let error_path = targets[2].path.clone();
    let health = setup_with(targets);
    let off = ["harness-3".to_string()];
    let rows = harness_rows(&[], &off, &health, &crate::clock::utc_hhmm);
    assert_eq!(rows.len(), 27);
    let get = |name| rows.iter().find(|row| row.harness == name).unwrap();
    assert_eq!(get("harness-0").connection(), HarnessConnection::Connected);
    assert_eq!(get("harness-1").connection(), HarnessConnection::Detected);
    assert_eq!(
        get("harness-2").connection(),
        HarnessConnection::NeedsAttention
    );
    assert_eq!(get("harness-3").connection(), HarnessConnection::Off);
    assert_eq!(get("harness-2").paths, std::slice::from_ref(&error_path));
    assert_eq!(
        get("harness-2").diagnostics,
        [Msg::Setup(SetupMsg::RepairFailed {
            path: error_path,
            error: String::new()
        })]
    );
    assert!(get("harness-0").diagnostics.is_empty());
}

#[test]
fn workspace_setup_notes_follow_the_affected_harness() {
    let mut setup = SetupSettings::default();
    let trust = "Review and trust Rocky's command hooks through Codex /hooks before they run.";
    let done = |notes: Vec<String>| Outcome::Done {
        ok: true,
        error: None,
        cleanup_errors: 0,
        notes,
    };
    setup.route(
        RequestKind::HarnessOn("claude-code".into()),
        done(vec![trust.into()]),
        "late",
    );
    setup.route(
        RequestKind::HarnessOff("claude-code".into()),
        done(vec!["Claude config note.".into()]),
        "late",
    );
    assert_eq!(setup.harness_notes("codex"), [trust]);
    assert_eq!(setup.harness_notes("claude-code"), ["Claude config note."]);
    assert!(setup.notes().is_empty());
}

fn plan_target(harness: &str, state: TargetState) -> SetupTarget {
    SetupTarget {
        harness: harness.into(),
        kind: "mcp".into(),
        path: format!("C:/h/{harness}.json"),
        state,
        detail: None,
    }
}

fn live(harness: &str, state: TargetState, repaired: Option<u64>) -> TargetHealth {
    TargetHealth {
        harness: harness.into(),
        kind: "mcp".into(),
        path: format!("C:/h/{harness}.json"),
        state,
        last_repair_ms: repaired,
        fights_10m: 0,
        error: None,
    }
}

fn setup_with(targets: Vec<TargetHealth>) -> SetupHealth {
    SetupHealth {
        consent_state: ConsentState::Approved,
        targets,
        ..SetupHealth::default()
    }
}

fn hhmm(_: u64) -> String {
    "09:41".to_string()
}

fn setup_msg(m: SetupMsg) -> Msg {
    Msg::Setup(m)
}

#[test]
fn harness_rows_include_switched_off_harnesses() {
    let rows = harness_rows(
        &[plan_target("claude-code", TargetState::Ok)],
        &["codex".to_string()],
        &SetupHealth::default(),
        &hhmm,
    );
    assert_eq!(rows.len(), 2);
    let claude = rows.iter().find(|r| r.harness == "claude-code").unwrap();
    assert!(claude.on);
    assert_eq!(claude.state, setup_msg(SetupMsg::HarnessOk));
    assert_eq!(claude.paths, vec!["C:/h/claude-code.json".to_string()]);
    let codex = rows.iter().find(|r| r.harness == "codex").unwrap();
    assert!(!codex.on);
    assert_eq!(codex.state, setup_msg(SetupMsg::HarnessOff));
}

#[test]
fn harness_state_prefers_live_health() {
    let plan = [plan_target("claude-code", TargetState::Ok)];
    let health = setup_with(vec![live("claude-code", TargetState::Ok, Some(1_000))]);
    let rows = harness_rows(&plan, &[], &health, &hhmm);
    assert_eq!(
        rows[0].state,
        setup_msg(SetupMsg::HarnessRestored {
            time: "09:41".into()
        })
    );
    let mut foreign = live("claude-code", TargetState::Foreign, None);
    foreign.error = None;
    let rows = harness_rows(&plan, &[], &setup_with(vec![foreign]), &hhmm);
    assert_eq!(rows[0].state, setup_msg(SetupMsg::HarnessForeign));
    let mut failed = live("claude-code", TargetState::Error, None);
    failed.error = Some("disk full".into());
    let rows = harness_rows(&plan, &[], &setup_with(vec![failed]), &hhmm);
    assert_eq!(
        rows[0].state,
        setup_msg(SetupMsg::HarnessFailed {
            error: "disk full".into()
        })
    );
    // A harness live health knows nothing about reads from the plan.
    let rows = harness_rows(
        &plan,
        &[],
        &setup_with(vec![live("codex", TargetState::Foreign, None)]),
        &hhmm,
    );
    let claude = rows.iter().find(|r| r.harness == "claude-code").unwrap();
    assert_eq!(claude.state, setup_msg(SetupMsg::HarnessOk));
}

#[test]
fn switch_shows_pending_until_answered() {
    let control = Control::Harness("codex".into());
    let mut requests = Requests::default();
    assert!(!control.busy(&requests));
    requests.start(RequestKind::HarnessOff("codex".into()), 1, 0);
    assert!(control.busy(&requests));
    assert!(!Control::Harness("gemini-cli".into()).busy(&requests));
    // The answer leaves the control and asks for a fresh plan.
    let (kind, outcome) = requests
        .on_message(&ServerMsg::Ack {
            id: 1,
            ok: true,
            error: None,
            cleanup_errors: 0,
            notes: Vec::new(),
        })
        .unwrap();
    let mut model = SetupSettings::default();
    let step = model.route(kind, outcome, "late");
    assert!(!control.busy(&requests));
    assert!(step.send_plan);
    assert_eq!(model.error(&control), None);
    // A lost answer leaves a retryable error on that control only.
    requests.start(RequestKind::HarnessOn("codex".into()), 2, 0);
    let expired = requests.expire(1_000_000);
    let (kind, outcome) = expired.into_iter().next().unwrap();
    let step = model.route(kind, outcome, "Rocky did not answer in time.");
    assert!(step.send_plan);
    assert_eq!(model.error(&control), Some("Rocky did not answer in time."));
    assert_eq!(model.error(&Control::Shell), None);
    model.clear_error(&control);
    assert_eq!(model.error(&control), None);
    assert_eq!(
        SetupSettings::harness_request("codex", true),
        RequestKind::HarnessOff("codex".into())
    );
    assert_eq!(
        SetupSettings::harness_request("codex", false),
        RequestKind::HarnessOn("codex".into())
    );
}

fn repo(main: &str, decision: RepoDecisionState, bytes: u64) -> RepoEntry {
    RepoEntry {
        key: format!("key-{main}"),
        main: main.into(),
        name: main.rsplit('/').next().unwrap().into(),
        decision,
        bytes,
        worktrees: Vec::new(),
    }
}

#[test]
fn repo_rows_merge_pending_and_capture() {
    let repos = [
        repo(
            "C:/work/app",
            RepoDecisionState::Allowed,
            3 * 1_048_576 + 524_288,
        ),
        repo("C:/work/old", RepoDecisionState::Declined, 0),
    ];
    let pending = [
        PendingRepo {
            key: "key-C:/work/app".into(),
            main: "C:/work/app".into(),
            name: "app".into(),
        },
        PendingRepo {
            key: "key-new".into(),
            main: "C:/work/new".into(),
            name: "new".into(),
        },
    ];
    let capture = [CaptureHealth {
        root: if cfg!(windows) {
            "C:\\work\\app"
        } else {
            "C:/work/app"
        }
        .into(),
        state: CaptureState::Ok,
        last_reconcile_ms: None,
        error: None,
    }];
    let rows = repo_rows(&repos, &pending, &capture);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].decision, setup_msg(SetupMsg::RepoAllowed));
    assert!(rows[0].allowed);
    assert_eq!(rows[0].size, "3.5 MiB");
    assert_eq!(rows[0].capture, Some(setup_msg(SetupMsg::CaptureOk)));
    assert_eq!(rows[1].decision, setup_msg(SetupMsg::RepoDeclined));
    assert_eq!(rows[1].capture, None);
    assert_eq!(rows[2].main, "C:/work/new");
    assert_eq!(rows[2].decision, setup_msg(SetupMsg::RepoNotAsked));
    assert!(!rows[2].allowed);
    assert_eq!(format_mib(0), "0.0 MiB");
}

#[test]
fn missing_worktree_offers_delete() {
    let mut entry = repo("C:/work/app", RepoDecisionState::Allowed, 1_048_576);
    entry.worktrees = vec![
        WorktreeEntry {
            root: "C:/work/app-wt".into(),
            bytes: 2_097_152,
            exists: true,
        },
        WorktreeEntry {
            root: "C:/work/gone".into(),
            bytes: 524_288,
            exists: false,
        },
    ];
    let rows = repo_rows(&[entry], &[], &[]);
    let wts = &rows[0].worktrees;
    assert!(!wts[0].missing);
    assert_eq!(wts[0].size, "2.0 MiB");
    assert!(wts[1].missing);
    assert_eq!(wts[1].size, "0.5 MiB");
    assert!(!wts[0].offers_delete());
    assert!(wts[1].offers_delete());
    // The delete step belongs to the worktree's own root.
    let mut model = SetupSettings::default();
    model.ask_purge("C:/work/gone");
    assert_eq!(model.purge_asked(), Some("C:/work/gone"));
}

#[test]
fn repo_rows_group_by_capture_status_in_attention_order() {
    let capture = |root: &str, state: CaptureState| CaptureHealth {
        root: root.into(),
        state,
        last_reconcile_ms: None,
        error: (state == CaptureState::Failed).then(|| "Git could not list the files.".into()),
    };
    let repos = [
        repo("C:/work/ok", RepoDecisionState::Allowed, 0),
        repo("C:/work/bad", RepoDecisionState::Allowed, 0),
        repo("C:/work/part", RepoDecisionState::Allowed, 0),
        repo("C:/work/poll", RepoDecisionState::Allowed, 0),
        repo("C:/work/idle", RepoDecisionState::Declined, 0),
    ];
    let health = [
        capture("C:/work/ok", CaptureState::Ok),
        capture("C:/work/bad", CaptureState::Failed),
        capture("C:/work/part", CaptureState::Partial),
        capture("C:/work/poll", CaptureState::Polling),
    ];
    let rows = repo_rows(&repos, &[], &health);
    let groups = group_repo_rows(rows);
    let order: Vec<RepoCategory> = groups.iter().map(|(c, _)| *c).collect();
    assert_eq!(
        order,
        vec![
            RepoCategory::Failed,
            RepoCategory::Partial,
            RepoCategory::Capturing,
            RepoCategory::Other
        ]
    );
    assert_eq!(groups[0].1[0].main, "C:/work/bad");
    // The per-repo capture error survives grouping for the affected row.
    assert_eq!(
        groups[0].1[0].capture_error.as_deref(),
        Some("Git could not list the files.")
    );
    assert_eq!(groups[1].1[0].main, "C:/work/part");
    assert_eq!(groups[2].1[0].main, "C:/work/ok");
    // Polling and declined have no dedicated category: they share Other, in
    // input order.
    let other: Vec<&str> = groups[3].1.iter().map(|r| r.main.as_str()).collect();
    assert_eq!(other, vec!["C:/work/poll", "C:/work/idle"]);

    // Empty input yields no categories at all.
    assert!(group_repo_rows(Vec::new()).is_empty());
    // A single-status list renders exactly one category.
    let only_idle = repo_rows(
        &[repo("C:/work/x", RepoDecisionState::Declined, 0)],
        &[],
        &[],
    );
    let groups = group_repo_rows(only_idle);
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].0, RepoCategory::Other);

    // Category labels are sentence-cased in both languages.
    assert_eq!(
        repo_category_label(UiLang::En, RepoCategory::Failed),
        "Capture failed"
    );
    assert_eq!(
        repo_category_label(UiLang::En, RepoCategory::Partial),
        "Capture is partial"
    );
    assert_eq!(
        repo_category_label(UiLang::En, RepoCategory::Capturing),
        "Capturing"
    );
    assert_eq!(
        repo_category_label(UiLang::En, RepoCategory::Other),
        "Other"
    );
    assert_eq!(
        repo_category_label(UiLang::Id, RepoCategory::Failed),
        "Capture gagal"
    );
    assert_eq!(
        repo_category_label(UiLang::Id, RepoCategory::Capturing),
        "Merekam"
    );
    assert_eq!(
        repo_category_label(UiLang::Id, RepoCategory::Other),
        "Lainnya"
    );
}

#[test]
fn worktree_disclosure_defaults_collapsed_and_toggles_per_repo() {
    let mut entry = repo("C:/work/app", RepoDecisionState::Allowed, 0);
    entry.worktrees = vec![
        WorktreeEntry {
            root: "C:/work/app-wt1".into(),
            bytes: 2_097_152,
            exists: true,
        },
        WorktreeEntry {
            root: "C:/work/app-wt2".into(),
            bytes: 524_288,
            exists: true,
        },
    ];
    let rows = repo_rows(&[entry], &[], &[]);
    assert_eq!(rows[0].worktree_bytes_total(), 2_097_152 + 524_288);

    let mut model = SetupSettings::default();
    assert!(!model.worktrees_expanded("C:/work/app"));
    model.toggle_worktrees("C:/work/app");
    assert!(model.worktrees_expanded("C:/work/app"));
    // Expanding one repo never affects another.
    assert!(!model.worktrees_expanded("C:/work/other"));
    model.toggle_worktrees("C:/work/other");
    assert!(model.worktrees_expanded("C:/work/app"));
    assert!(model.worktrees_expanded("C:/work/other"));
    model.toggle_worktrees("C:/work/app");
    assert!(!model.worktrees_expanded("C:/work/app"));
    assert!(model.worktrees_expanded("C:/work/other"));
}

#[test]
fn repo_categories_start_expanded_except_other_and_toggle_independently() {
    let mut model = SetupSettings::default();
    // Defaults: Failed, Partial, and Capturing expanded; Other collapsed.
    assert!(model.repo_category_expanded(RepoCategory::Failed));
    assert!(model.repo_category_expanded(RepoCategory::Partial));
    assert!(model.repo_category_expanded(RepoCategory::Capturing));
    assert!(!model.repo_category_expanded(RepoCategory::Other));

    model.toggle_repo_category(RepoCategory::Other);
    assert!(model.repo_category_expanded(RepoCategory::Other));
    assert!(model.repo_category_expanded(RepoCategory::Failed));

    model.toggle_repo_category(RepoCategory::Failed);
    assert!(!model.repo_category_expanded(RepoCategory::Failed));
    assert!(model.repo_category_expanded(RepoCategory::Partial));
    assert!(model.repo_category_expanded(RepoCategory::Capturing));
    assert!(model.repo_category_expanded(RepoCategory::Other));

    model.toggle_repo_category(RepoCategory::Failed);
    assert!(model.repo_category_expanded(RepoCategory::Failed));
}

#[test]
fn purge_needs_two_steps() {
    let mut model = SetupSettings::default();
    assert!(!model.confirm_purge("C:/work/app"));
    model.ask_purge("C:/work/app");
    assert!(!model.confirm_purge("C:/work/other"));
    assert!(model.confirm_purge("C:/work/app"));
    assert_eq!(model.purge_asked(), None);
    assert!(!model.confirm_purge("C:/work/app"));
    model.ask_purge("C:/work/app");
    model.cancel_purge();
    assert!(!model.confirm_purge("C:/work/app"));
}

#[test]
fn remove_needs_two_steps_and_disables_autostart_first() {
    let mut model = SetupSettings::default();
    let mut calls = 0;
    // Without the first step nothing runs.
    assert!(
        model
            .begin_remove(&mut || {
                calls += 1;
                Ok(())
            })
            .is_none()
    );
    assert_eq!(calls, 0);
    assert_eq!(model.remove, RemoveFlow::Idle);
    model.ask_remove();
    assert_eq!(model.remove, RemoveFlow::Confirm);
    let sent = model.begin_remove(&mut || {
        calls += 1;
        Ok(())
    });
    assert_eq!(calls, 1);
    assert!(matches!(sent, Some(None)));
    assert_eq!(model.remove, RemoveFlow::Removing);
    let step = model.route(
        RequestKind::Remove,
        Outcome::Done {
            ok: true,
            error: None,
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        "late",
    );
    assert!(step.show_removed);
}

#[test]
fn remove_keeps_cleanup_errors_while_advancing_to_removed() {
    let mut model = SetupSettings::default();
    model.ask_remove();
    assert!(model.begin_remove(&mut || Ok(())).is_some());
    let step = model.route(
        RequestKind::Remove,
        Outcome::Done {
            ok: true,
            error: None,
            cleanup_errors: 2,
            notes: Vec::new(),
        },
        "late",
    );
    assert!(step.show_removed);
    assert_eq!(model.removed_cleanup_errors(), 2);

    // Retrying or starting a fresh remove clears stale cleanup counts.
    model.ask_remove();
    assert!(model.begin_remove(&mut || Ok(())).is_some());
    assert_eq!(model.removed_cleanup_errors(), 0);
}

#[test]
fn remove_failure_keeps_settings_with_retry() {
    let mut model = SetupSettings::default();
    model.ask_remove();
    let mut calls = 0;
    model.begin_remove(&mut || {
        calls += 1;
        Ok(())
    });
    let step = model.route(
        RequestKind::Remove,
        Outcome::Done {
            ok: false,
            error: Some("node exited 1".into()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        "late",
    );
    assert!(!step.show_removed);
    assert_eq!(model.remove, RemoveFlow::Failed("node exited 1".into()));
    // Retry goes straight through and disables autostart again.
    let sent = model.begin_remove(&mut || {
        calls += 1;
        Ok(())
    });
    assert!(sent.is_some());
    assert_eq!(calls, 2);
    assert_eq!(model.remove, RemoveFlow::Removing);
    // A lost answer fails the same way, with the expiry text.
    let step = model.route(
        RequestKind::Remove,
        Outcome::Expired,
        "Rocky did not answer.",
    );
    assert!(!step.show_removed);
    assert_eq!(
        model.remove,
        RemoveFlow::Failed("Rocky did not answer.".into())
    );
    // A failed autostart write is returned for the log, not fatal.
    let sent = model.begin_remove(&mut || Err(io::Error::other("denied")));
    assert!(matches!(sent, Some(Some(_))));
    assert_eq!(model.remove, RemoveFlow::Removing);
    // A request that cannot be sent fails at once.
    model.remove_not_sent("not connected".into());
    assert_eq!(model.remove, RemoveFlow::Failed("not connected".into()));
}

#[test]
fn removed_view_quits_on_close() {
    assert_eq!(close_action(View::Removed), CloseAction::Quit);
    for view in [
        View::Agents,
        View::Settings,
        View::Onboarding,
        View::CardDetail,
        View::BlockDiff,
    ] {
        assert_eq!(close_action(view), CloseAction::Hide);
    }
}

fn row_of(decision: RepoDecisionState) -> RepoRow {
    let entry = repo("C:/work/app", decision, 0);
    repo_rows(&[entry], &[], &[]).remove(0)
}

#[test]
fn revoke_is_enabled_only_for_an_allowed_repo() {
    let allowed = row_of(RepoDecisionState::Allowed).buttons();
    assert!(!allowed.allow_enabled);
    assert_eq!(allowed.second, SetupMsg::RepoRevoke);
    assert!(allowed.second_enabled);

    let declined = row_of(RepoDecisionState::Declined).buttons();
    assert!(declined.allow_enabled);
    assert_eq!(declined.second, SetupMsg::RepoRevoke);
    assert!(!declined.second_enabled);

    let not_asked = row_of(RepoDecisionState::Undecided).buttons();
    assert!(not_asked.allow_enabled);
    assert_eq!(not_asked.second, SetupMsg::RepoBannerNo);
    assert!(not_asked.second_enabled);
}

#[test]
fn delete_history_is_offered_only_for_a_decided_repo() {
    assert!(row_of(RepoDecisionState::Allowed).offers_delete());
    assert!(row_of(RepoDecisionState::Declined).offers_delete());
    assert!(!row_of(RepoDecisionState::Undecided).offers_delete());
}

#[test]
fn agent_tools_show_only_after_an_approved_plan() {
    let mut model = SetupSettings::default();
    assert!(!model.shows_agent_tools());
    for (consent, shown) in [
        (ConsentState::Later, false),
        (ConsentState::Removed, false),
        (ConsentState::Approved, true),
    ] {
        model.route(
            RequestKind::Plan,
            Outcome::Plan {
                consent,
                targets: Vec::new(),
                harness_off: Vec::new(),
                shell_hook: true,
                propose_rule_enabled: true,
                propose_rule_env_override: None,
                legacy_hooks: Vec::new(),
            },
            "",
        );
        assert_eq!(model.shows_agent_tools(), shown, "{consent:?}");
    }
}

#[test]
fn shell_request_asks_for_the_opposite_state() {
    assert_eq!(SetupSettings::shell_request(true), RequestKind::ShellOff);
    assert_eq!(SetupSettings::shell_request(false), RequestKind::ShellOn);
}

#[test]
fn successful_repo_purge_requests_cards_refresh_while_failure_does_not() {
    let mut model = SetupSettings::default();
    let ok_purge = model.route(
        RequestKind::RepoPurge("C:/work/app".into()),
        Outcome::Done {
            ok: true,
            error: None,
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        "late",
    );
    assert!(ok_purge.send_repo_list);
    assert!(ok_purge.refresh_cards);
    assert!(!ok_purge.send_plan);

    let failed_purge = model.route(
        RequestKind::RepoPurge("C:/work/app".into()),
        Outcome::Done {
            ok: false,
            error: Some("busy".into()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        "late",
    );
    assert!(failed_purge.send_repo_list);
    assert!(!failed_purge.refresh_cards);
    assert_eq!(
        model.error(&Control::Purge("C:/work/app".into())),
        Some("busy")
    );

    let expired_purge = model.route(
        RequestKind::RepoPurge("C:/work/app".into()),
        Outcome::Expired,
        "timed out",
    );
    assert!(expired_purge.send_repo_list);
    assert!(!expired_purge.refresh_cards);

    let allow = model.route(
        RequestKind::RepoAllow("C:/work/app".into()),
        Outcome::Done {
            ok: true,
            error: None,
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        "late",
    );
    assert!(allow.send_repo_list);
    assert!(!allow.refresh_cards);
}

#[test]
fn harness_rows_carry_a_tone_and_the_foreign_path() {
    let plan = [plan_target("claude-code", TargetState::Ok)];
    let ok = harness_rows(&plan, &[], &SetupHealth::default(), &hhmm);
    assert_eq!(ok[0].tone, Tone::Ok);
    assert_eq!(ok[0].foreign_path, None);
    assert_eq!(ok[0].error, None);

    let foreign = harness_rows(
        &plan,
        &[],
        &setup_with(vec![live("claude-code", TargetState::Foreign, None)]),
        &hhmm,
    );
    assert_eq!(foreign[0].tone, Tone::Warn);
    assert_eq!(
        foreign[0].foreign_path.as_deref(),
        Some("C:/h/claude-code.json")
    );

    let mut failed = live("claude-code", TargetState::Error, None);
    failed.error = Some("disk full".into());
    let failed = harness_rows(&plan, &[], &setup_with(vec![failed]), &hhmm);
    assert_eq!(failed[0].tone, Tone::Bad);
    assert_eq!(failed[0].error.as_deref(), Some("disk full"));

    let off = harness_rows(
        &plan,
        &["claude-code".into()],
        &SetupHealth::default(),
        &hhmm,
    );
    assert_eq!(off[0].tone, Tone::Neutral);
    let missing = harness_rows(
        &[plan_target("codex", TargetState::Missing)],
        &[],
        &SetupHealth::default(),
        &hhmm,
    );
    assert_eq!(missing[0].tone, Tone::Neutral);
}

#[test]
fn shell_target_leaves_the_harness_rows() {
    let rows = harness_rows(
        &[
            plan_target("claude-code", TargetState::Ok),
            plan_target(SHELL_HARNESS, TargetState::Ok),
        ],
        &[],
        &SetupHealth::default(),
        &hhmm,
    );
    let (tools, shell) = split_shell(rows);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].harness, "claude-code");
    assert_eq!(shell.unwrap().paths, vec!["C:/h/shell.json".to_string()]);
    let (_, none) = split_shell(Vec::new());
    assert!(none.is_none());
}

#[test]
fn harness_names_read_like_the_tools() {
    assert_eq!(harness_name("claude-code"), "Claude Code");
    assert_eq!(harness_name("codex"), "Codex");
    assert_eq!(harness_name("copilot-cli"), "Copilot CLI");
    assert_eq!(harness_name("gemini-cli"), "Gemini CLI");
    assert_eq!(harness_name("cursor"), "Cursor");
    assert_eq!(harness_name("antigravity"), "Antigravity");
    assert_eq!(harness_name("vscode"), "VS Code Local");
    assert_eq!(harness_name("opencode"), "OpenCode");
    assert_eq!(harness_name("pi"), "Pi");
    assert_eq!(harness_name("omp"), "OMP");
    assert_eq!(harness_name("generic"), "Generic CLI");
    assert_eq!(harness_name("shell"), "Shell hook");
    assert_eq!(harness_name(""), "Agent");
    // A tool Rocky has never seen keeps its own id.
    assert_eq!(harness_name("new-tool"), "new-tool");
}

#[test]
fn disconnect_needs_its_own_confirmation() {
    let mut setup = SetupSettings::default();
    assert!(!setup.confirm_disconnect("codex"));
    setup.ask_disconnect("codex");
    assert_eq!(setup.disconnect_asked(), Some("codex"));
    assert!(!setup.confirm_disconnect("cursor"));
    assert_eq!(setup.disconnect_asked(), Some("codex"));
    setup.cancel_disconnect();
    assert_eq!(setup.disconnect_asked(), None);
    assert!(!setup.confirm_disconnect("codex"));
    setup.ask_disconnect(SHELL_HARNESS);
    assert!(setup.confirm_disconnect(SHELL_HARNESS));
    assert_eq!(setup.disconnect_asked(), None);
}

#[test]
fn banner_digest_tracks_identity_pending_and_error() {
    use rocky_proto::pipe::PendingRepo;

    let repo = |main: &str| PendingRepo {
        key: main.to_string(),
        main: main.to_string(),
        name: "demo".to_string(),
    };
    let pending = vec![repo("/work/a")];
    let model = SetupSettings::default();
    let requests = Requests::default();
    let base = repo_banner_digest(&pending, &requests, &model);
    assert_eq!(base, repo_banner_digest(&pending, &requests, &model));

    // Same count, different repository: the banner text changes.
    let other = vec![repo("/work/b")];
    assert_ne!(base, repo_banner_digest(&other, &requests, &model));

    // An in-flight decision switches a button to its working label.
    let mut allowing = Requests::default();
    allowing.start(RequestKind::RepoAllow("/work/a".into()), 1, 0);
    assert_ne!(base, repo_banner_digest(&pending, &allowing, &model));
    let mut declining = Requests::default();
    declining.start(RequestKind::RepoDecline("/work/a".into()), 2, 0);
    assert_ne!(base, repo_banner_digest(&pending, &declining, &model));
    assert_ne!(
        repo_banner_digest(&pending, &allowing, &model),
        repo_banner_digest(&pending, &declining, &model)
    );

    // An error line appears under the banner and changes with its text.
    let mut with_error = SetupSettings::default();
    with_error.show_error(Control::Repo("/work/a".into()), "daemon refused".into());
    assert_ne!(base, repo_banner_digest(&pending, &requests, &with_error));
    let mut other_error = SetupSettings::default();
    other_error.show_error(Control::Repo("/work/a".into()), "checker busy".into());
    assert_ne!(
        repo_banner_digest(&pending, &requests, &with_error),
        repo_banner_digest(&pending, &requests, &other_error)
    );

    // An unrelated harness request does not move the repo digest.
    let mut harness_req = Requests::default();
    harness_req.start(RequestKind::HarnessOn("codex".into()), 3, 0);
    assert_eq!(base, repo_banner_digest(&pending, &harness_req, &model));

    // No pending repos has its own stable digest.
    assert_eq!(
        repo_banner_digest(&[], &requests, &model),
        repo_banner_digest(&[], &requests, &model)
    );
    assert_ne!(base, repo_banner_digest(&[], &requests, &model));
}

#[test]
fn home_short_replaces_only_the_home_prefix() {
    let home = Some(r"C:\Users\me");
    assert_eq!(
        home_short(r"C:\Users\me\.codex\config.toml", home),
        r"~\.codex\config.toml"
    );
    // Case and separator differ on Windows paths; the rest keeps its spelling.
    if cfg!(windows) {
        assert_eq!(home_short("c:/users/me/work/App", home), "~/work/App");
    }
    // A sibling folder that only starts with the same letters stays whole.
    assert_eq!(
        home_short(r"C:\Users\me2\x.json", home),
        r"C:\Users\me2\x.json"
    );
    assert_eq!(home_short(r"C:\Users\me", home), "~");
    assert_eq!(home_short("/tmp/x", None), "/tmp/x");
    assert_eq!(home_short("/home/me/x", Some("/home/me/")), "~/x");
}

#[test]
fn home_short_text_shortens_every_home_path_in_a_sentence() {
    let home = Some(r"C:\Users\me");
    assert_eq!(
        home_short_text(r"C:\Users\me\.claude.json has a rocky server", home),
        r"~\.claude.json has a rocky server"
    );
    assert_eq!(
        home_short_text(r"C:\Users\me\a and C:\Users\me\b", home),
        r"~\a and ~\b"
    );
    assert_eq!(
        home_short_text(r"C:\Users\me2\x stays", home),
        r"C:\Users\me2\x stays"
    );
    assert_eq!(home_short_text("no path here", home), "no path here");
    assert_eq!(home_short_text(r"C:\Users\me\x", None), r"C:\Users\me\x");
}

#[test]
fn repo_rows_carry_capture_tone_and_error() {
    let repos = [
        repo("C:/work/ok", RepoDecisionState::Allowed, 0),
        repo("C:/work/bad", RepoDecisionState::Allowed, 0),
        repo("C:/work/part", RepoDecisionState::Allowed, 0),
        repo("C:/work/new", RepoDecisionState::Undecided, 0),
        repo("C:/work/no", RepoDecisionState::Declined, 0),
    ];
    let cap = |root: &str, state: CaptureState, error: Option<&str>| CaptureHealth {
        root: root.into(),
        state,
        last_reconcile_ms: None,
        error: error.map(str::to_string),
    };
    let capture = [
        cap("C:/work/ok", CaptureState::Ok, None),
        cap(
            "C:/work/bad",
            CaptureState::Failed,
            Some("Git could not list the files"),
        ),
        cap("C:/work/part", CaptureState::Partial, None),
    ];
    let rows = repo_rows(&repos, &[], &capture);
    assert_eq!(rows[0].tone, Tone::Ok);
    assert_eq!(rows[0].capture_error, None);
    assert_eq!(rows[1].tone, Tone::Bad);
    assert_eq!(rows[1].capture, Some(setup_msg(SetupMsg::CaptureFailed)));
    assert_eq!(
        rows[1].capture_error.as_deref(),
        Some("Git could not list the files")
    );
    assert_eq!(rows[2].tone, Tone::Warn);
    assert_eq!(rows[3].tone, Tone::Warn);
    assert_eq!(rows[4].tone, Tone::Neutral);
}

#[test]
fn translate_requests_have_no_setup_control_and_trigger_no_step() {
    use rocky_proto::translate::TranslatePair;

    assert_eq!(
        control_of(&RequestKind::TranslateInstall(TranslatePair::IdEn)),
        None
    );
    assert_eq!(control_of(&RequestKind::TranslateRemove), None);

    let mut model = SetupSettings::default();
    let step = model.route(
        RequestKind::TranslateInstall(TranslatePair::IdEn),
        Outcome::Done {
            ok: false,
            error: Some("busy".into()),
            cleanup_errors: 0,
            notes: Vec::new(),
        },
        "expired",
    );
    assert_eq!(step, Step::default());

    let step = model.route(RequestKind::TranslateRemove, Outcome::Expired, "expired");
    assert_eq!(step, Step::default());
}
