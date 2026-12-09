use rocky_proto::cards::{
    Block, BlockSymbol, BlockVia, CARD_VERSION, Card, CardStatus, Coverage, CoverageReason,
    CoverageState, FlowKind, FlowStep, Importance, Label, Quote, Sequence, SymbolKind,
};
use rocky_proto::pipe::{
    AttemptOutcome, BlockSnippet, ClientMsg, DiffLine, DiffLineKind, RelatedAttempt, SnippetLine,
};
use rocky_proto::translate::{QuoteLang, QuoteTranslation, quote_key};

use super::*;
use crate::i18n::UiLang;

pub(super) fn sample_card(id: &str, started_ms: u64, ended_ms: Option<u64>) -> Card {
    Card {
        v: CARD_VERSION,
        card_id: id.to_string(),
        rev: 1,
        repo_id: "repo-1".to_string(),
        root: "/work/rocky".to_string(),
        main_root: Some("/work/rocky".to_string()),
        branch: Some("feat/cards".to_string()),
        session_id: "sess-1".to_string(),
        agent_id: String::new(),
        agent_type: String::new(),
        parent_card_id: None,
        started_ms,
        ended_ms,
        status: CardStatus::Done,
        prompt: "Fix discount calculation".to_string(),
        prompt_truncated: false,
        importance: Importance::Medium,
        blocks: Vec::new(),
        more_count: 0,
        flow: Vec::new(),
        flow_more: 0,
        outside_count: 0,
        reads: Vec::new(),
        reads_more: 0,
        sequence: None,
        cwd: None,
        coverage: Coverage {
            state: CoverageState::Full,
            reasons: Vec::new(),
        },
    }
}

fn card_with_rev(id: &str, rev: u32) -> Card {
    Card {
        rev,
        ..sample_card(id, 1_000, Some(2_000))
    }
}

#[test]
fn related_attempts_show_only_for_loaded_card_and_rev() {
    let (mut detail, _) = DetailModel::open("c1".into(), 1, None);
    let items = [RelatedAttempt {
        date: "2026-11-12".into(),
        outcome: AttemptOutcome::SameFailure,
        files: vec!["src/a.ts".into()],
        more: 2,
    }];

    assert!(!detail.on_related("c1", 2, &items));
    assert!(detail.related_rows(UiLang::En).is_empty());
    detail.on_detail(
        1,
        card_with_rev("c1", 2),
        vec![],
        vec![],
        vec![],
        UiLang::En,
    );
    let rows = detail.related_rows(UiLang::En);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].date, "2026-11-12");
    assert_eq!(rows[0].outcome, "failed same way");
    assert_eq!(rows[0].files.as_deref(), Some("src/a.ts +2 more"));

    assert!(!detail.on_related("c2", 2, &[]));
    assert!(!detail.on_related("c1", 1, &[]));
    assert_eq!(detail.related_rows(UiLang::En), rows);
}

#[test]
fn early_related_for_other_rev_is_dropped_and_new_rev_clears_rows() {
    let (mut detail, _) = DetailModel::open("c1".into(), 1, None);
    let items = [RelatedAttempt {
        date: "2026-11-12".into(),
        outcome: AttemptOutcome::Passed,
        files: vec![],
        more: 0,
    }];

    detail.on_related("c1", 1, &items);
    detail.on_detail(
        1,
        card_with_rev("c1", 2),
        vec![],
        vec![],
        vec![],
        UiLang::En,
    );
    assert!(detail.related_rows(UiLang::En).is_empty());
    assert!(detail.on_related("c1", 2, &items));
    assert_eq!(detail.related_rows(UiLang::En)[0].files, None);

    detail.retarget(2, Some(QuoteLang::En));
    detail.on_detail(
        2,
        card_with_rev("c1", 3),
        vec![],
        vec![],
        vec![],
        UiLang::En,
    );
    assert!(detail.related_rows(UiLang::En).is_empty());
}

#[test]
fn reconnect_clears_displayed_and_buffered_related_attempts_at_same_rev() {
    let (mut detail, _) = DetailModel::open("c1".into(), 1, None);
    let card = card_with_rev("c1", 2);
    let items = [RelatedAttempt {
        date: "2026-11-12".into(),
        outcome: AttemptOutcome::Passed,
        files: vec![],
        more: 0,
    }];

    detail.on_detail(1, card.clone(), vec![], vec![], vec![], UiLang::En);
    assert!(detail.on_related("c1", card.rev, &items));
    assert_eq!(detail.related_rows(UiLang::En).len(), 1);
    detail.reopen(2, None);
    detail.on_detail(2, card.clone(), vec![], vec![], vec![], UiLang::En);
    assert!(matches!(detail.state(), DetailState::Ready(_)));
    assert!(detail.related_rows(UiLang::En).is_empty());

    detail.reopen(3, None);
    assert!(!detail.on_related("c1", card.rev, &items));
    detail.reopen(4, None);
    detail.on_detail(4, card, vec![], vec![], vec![], UiLang::En);
    assert!(matches!(detail.state(), DetailState::Ready(_)));
    assert!(detail.related_rows(UiLang::En).is_empty());
}

pub(super) fn sample_block(seq: u32, path: &str, labels: Vec<Label>) -> Block {
    Block {
        seq,
        path: path.to_string(),
        symbol: None,
        labels,
        importance: Importance::Medium,
        via: BlockVia::Edit,
        tool_use_ids: vec![format!("tu-{seq}")],
        bash: None,
        before: Some("sha-before".to_string()),
        after: Some("sha-after".to_string()),
        recorded: true,
        line: Some(12),
        added: Some(3),
        removed: Some(1),
        quote: None,
    }
}

#[test]
fn detail_request_and_ready() {
    let (mut model, req) = DetailModel::open("card-42".to_string(), 7, None);
    assert_eq!(
        req,
        ClientMsg::CardDetail {
            id: 7,
            card_id: "card-42".to_string(),
            translate_to: None,
        }
    );
    assert_eq!(model.card_id(), "card-42");
    assert_eq!(model.state(), &DetailState::Loading);

    let long_prompt = format!("{}\nSecond line\nThird line", "p".repeat(250));
    let mut card = sample_card("card-42", 10_000, Some(135_000));
    card.prompt = long_prompt.clone();
    card.main_root = Some("C:\\Work\\MyApp".to_string());
    card.root = "C:\\Work\\MyApp-wt".to_string();
    card.branch = Some("main".to_string());

    model.on_detail(
        7,
        card.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(view.prompt, long_prompt);
    assert_eq!(
        view.meta,
        "MyApp \u{00b7} main \u{00b7} 2 mnt \u{00b7} utama"
    );

    // Re-open in English with sub-minute duration and subagent type.
    let (mut en_model, en_req) = DetailModel::open("card-43".to_string(), 8, None);
    assert_eq!(
        en_req,
        ClientMsg::CardDetail {
            id: 8,
            card_id: "card-43".to_string(),
            translate_to: None,
        }
    );
    let mut sub = sample_card("card-43", 5_000, Some(50_000));
    sub.agent_id = "sub-1".to_string();
    sub.agent_type = "Explore".to_string();
    sub.branch = None;
    en_model.on_detail(8, sub, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(en_view) = en_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(en_view.meta, "rocky \u{00b7} 45 s \u{00b7} Explore");

    // Open card (no ended_ms) omits duration without extra separators.
    let (mut open_model, _) = DetailModel::open("card-44".to_string(), 9, None);
    let open_card = sample_card("card-44", 5_000, None);
    open_model.on_detail(9, open_card, Vec::new(), Vec::new(), Vec::new(), UiLang::Id);
    let DetailState::Ready(open_view) = open_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(open_view.meta, "rocky \u{00b7} feat/cards \u{00b7} utama");
}

#[test]
fn stale_reply_ignored() {
    let (mut detail, _) = DetailModel::open("c1".to_string(), 10, None);
    detail.on_detail(
        9,
        sample_card("stale", 1_000, Some(2_000)),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    assert_eq!(detail.state(), &DetailState::Loading);

    detail.on_ack(9, false);
    assert_eq!(detail.state(), &DetailState::Loading);

    detail.on_detail(
        10,
        sample_card("c1", 1_000, Some(2_000)),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    assert!(matches!(detail.state(), DetailState::Ready(_)));

    // Unsolicited reply after pending id cleared is also ignored.
    detail.on_ack(10, false);
    assert!(matches!(detail.state(), DetailState::Ready(_)));
    let mut replacement = sample_card("c1", 1_000, Some(2_000));
    replacement.prompt = "Should not overwrite".to_string();
    detail.on_detail(
        10,
        replacement,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    let DetailState::Ready(view) = detail.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(view.prompt, "Fix discount calculation");

    // DiffModel ignores stale diff and Ack replies, including superseded page requests.
    let (mut diff, _) = DiffModel::open("c1".to_string(), 1, 20);
    diff.on_diff(19, Vec::new(), 0, 3, true);
    assert_eq!(diff.state(), &DiffState::Loading);
    diff.on_ack(19, false);
    assert_eq!(diff.state(), &DiffState::Loading);

    diff.on_diff(
        20,
        vec![DiffLine {
            syntax_notes: Vec::new(),
            kind: DiffLineKind::Context,
            text: "fn a() {}".to_string(),
        }],
        0,
        3,
        false,
    );
    assert!(matches!(
        diff.state(),
        DiffState::Page {
            page: 0,
            pages: 3,
            ..
        }
    ));

    assert!(diff.go(1, 21).is_some());
    assert!(diff.go(2, 22).is_some());
    diff.on_diff(
        21,
        vec![DiffLine {
            syntax_notes: Vec::new(),
            kind: DiffLineKind::Added,
            text: "page 1 stale".to_string(),
        }],
        1,
        3,
        false,
    );
    assert_eq!(diff.state(), &DiffState::Loading);
    diff.on_ack(21, false);
    assert_eq!(diff.state(), &DiffState::Loading);

    diff.on_diff(
        22,
        vec![DiffLine {
            syntax_notes: Vec::new(),
            kind: DiffLineKind::Added,
            text: "page 2 fresh".to_string(),
        }],
        2,
        3,
        false,
    );
    assert_eq!(
        diff.state(),
        &DiffState::Page {
            lines: vec![DiffLine {
                syntax_notes: Vec::new(),
                kind: DiffLineKind::Added,
                text: "page 2 fresh".to_string(),
            }],
            page: 2,
            pages: 3,
        }
    );
}

#[test]
fn not_found_ack_ends_loading() {
    // ok == true leaves Loading state unchanged for both DetailModel and DiffModel.
    let (mut detail, _) = DetailModel::open("c1".to_string(), 1, None);
    detail.on_ack(1, true);
    assert_eq!(detail.state(), &DetailState::Loading);
    detail.on_ack(1, false);
    assert_eq!(detail.state(), &DetailState::NotFound);

    let (mut diff, _) = DiffModel::open("c1".to_string(), 4, 3);
    diff.on_ack(3, true);
    assert_eq!(diff.state(), &DiffState::Loading);
    diff.on_ack(3, false);
    assert_eq!(diff.state(), &DiffState::NotFound);
}

#[test]
fn quote_groups_share_consecutive_quotes() {
    let (mut model, _) = DetailModel::open("c1".to_string(), 1, None);
    let mut card = sample_card("c1", 1_000, Some(5_000));

    let long_quote = format!("{}\nsecond paragraph", "q".repeat(260));
    let mut b1 = sample_block(
        1,
        "src/auth.rs",
        vec![Label::GuardAdded {}, Label::ReturnChanged {}],
    );
    b1.importance = Importance::High;
    b1.symbol = Some(BlockSymbol {
        kind: SymbolKind::Function,
        name: "verify".to_string(),
        container: None,
        exported: true,
        nth: 0,
    });
    b1.quote = Some(Quote {
        text: long_quote.clone(),
        shared: true,
    });

    let mut b2 = sample_block(2, "src/session.rs", vec![Label::BodyChanged {}]);
    b2.symbol = Some(BlockSymbol {
        kind: SymbolKind::Struct,
        name: "Session".to_string(),
        container: None,
        exported: false,
        nth: 0,
    });
    b2.quote = Some(Quote {
        text: long_quote.clone(),
        shared: true,
    });

    let mut b3 = sample_block(3, "src/token.rs", vec![Label::SymbolAdded {}]);
    b3.symbol = Some(BlockSymbol {
        kind: SymbolKind::Method,
        name: "issue".to_string(),
        container: Some("Signer".to_string()),
        exported: false,
        nth: 0,
    });
    b3.quote = Some(Quote {
        text: "Issue fresh tokens".to_string(),
        shared: false,
    });

    let mut b4 = sample_block(4, "src/extra.rs", vec![Label::BodyChanged {}]);
    b4.quote = Some(Quote {
        text: long_quote.clone(),
        shared: false,
    });

    card.blocks = vec![b1, b2, b3, b4];
    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::Id);

    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(view.groups.len(), 3);

    assert_eq!(view.groups[0].quote.as_deref(), Some(long_quote.as_str()));
    let disp0 = model.quote_display(&view.groups[0], UiLang::Id);
    assert_eq!((disp0.text, disp0.is_dim), (long_quote.clone(), false));
    assert_eq!(view.groups[0].blocks.len(), 2);
    assert_eq!(view.groups[0].blocks[0].seq, 1);
    assert_eq!(view.groups[0].blocks[0].path, "src/auth.rs");
    assert_eq!(view.groups[0].blocks[0].symbol.as_deref(), Some("verify()"));
    assert_eq!(
        view.groups[0].blocks[0].head,
        "src/auth.rs \u{203a} verify()"
    );
    assert_eq!(
        view.groups[0].blocks[0].chips,
        vec![
            ("guard baru".to_string(), true),
            ("return diubah".to_string(), true),
        ]
    );
    assert_eq!(view.groups[0].blocks[1].path, "src/session.rs");
    assert_eq!(view.groups[0].blocks[1].symbol.as_deref(), Some("Session"));
    assert_eq!(
        view.groups[0].blocks[1].head,
        "src/session.rs \u{203a} Session"
    );
    assert_eq!(
        view.groups[0].blocks[1].chips,
        vec![("isi diubah".to_string(), false)]
    );

    assert_eq!(view.groups[1].quote.as_deref(), Some("Issue fresh tokens"));
    assert_eq!(view.groups[1].blocks.len(), 1);
    assert_eq!(view.groups[1].blocks[0].path, "src/token.rs");
    assert_eq!(view.groups[1].blocks[0].symbol.as_deref(), Some("issue()"));
    assert_eq!(
        view.groups[1].blocks[0].head,
        "src/token.rs \u{203a} issue()"
    );
    assert_eq!(
        view.groups[1].blocks[0].chips,
        vec![("method baru".to_string(), false)]
    );

    // Non-consecutive block with the same quote stays a separate group.
    assert_eq!(view.groups[2].quote.as_deref(), Some(long_quote.as_str()));
    assert_eq!(view.groups[2].blocks.len(), 1);
    assert_eq!(view.groups[2].blocks[0].path, "src/extra.rs");
    assert_eq!(view.groups[2].blocks[0].symbol, None);
    assert_eq!(view.groups[2].blocks[0].head, "src/extra.rs");
}

#[test]
fn missing_quote_shows_dim_line() {
    let (mut model, _) = DetailModel::open("c1".to_string(), 1, None);
    let mut card = sample_card("c1", 1_000, Some(2_000));

    let b1 = sample_block(1, "src/a.rs", vec![Label::BodyChanged {}]);
    let mut b2 = sample_block(2, "src/b.rs", vec![Label::BodyChanged {}]);
    b2.quote = Some(Quote {
        text: "   \n\t ".to_string(),
        shared: false,
    });
    let mut b3 = sample_block(3, "src/c.rs", vec![Label::BodyChanged {}]);
    b3.quote = Some(Quote {
        text: "Explained".to_string(),
        shared: false,
    });

    card.blocks = vec![b1, b2, b3];
    model.on_detail(
        1,
        card.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    let DetailState::Ready(id_view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(id_view.groups.len(), 2);
    assert_eq!(id_view.groups[0].quote, None);
    assert_eq!(id_view.groups[0].blocks.len(), 2);
    let d0_id = model.quote_display(&id_view.groups[0], UiLang::Id);
    assert_eq!(
        (d0_id.text, d0_id.is_dim),
        ("Kata agen tidak tercatat di edit ini".to_string(), true)
    );
    let d0_en = model.quote_display(&id_view.groups[0], UiLang::En);
    assert_eq!(
        (d0_en.text, d0_en.is_dim),
        ("No agent words recorded for this edit".to_string(), true)
    );

    assert_eq!(id_view.groups[1].quote.as_deref(), Some("Explained"));
    let d1_en = model.quote_display(&id_view.groups[1], UiLang::En);
    assert_eq!((d1_en.text, d1_en.is_dim), ("Explained".to_string(), false));
}

#[test]
fn snippet_lines_map_and_fold_text() {
    let (mut model, _) = DetailModel::open("c1".to_string(), 1, None);
    let mut card = sample_card("c1", 1_000, Some(2_000));
    card.blocks = vec![
        sample_block(1, "src/a.rs", vec![Label::BodyChanged {}]),
        sample_block(2, "src/b.rs", vec![Label::BodyChanged {}]),
    ];
    let snippets = vec![BlockSnippet {
        seq: 1,
        lines: vec![
            SnippetLine::Context {
                text: "fn calc(x: i32) -> i32 {".to_string(),
            },
            SnippetLine::Fold { lines: 4 },
            SnippetLine::Removed {
                text: "    x".to_string(),
            },
            SnippetLine::Added {
                text: "    x * 2".to_string(),
            },
            SnippetLine::More { lines: 9 },
        ],
    }];

    model.on_detail(
        1,
        card.clone(),
        snippets.clone(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    let DetailState::Ready(id_view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        id_view.groups[0].blocks[0].code,
        vec![
            CodeLine::Context("fn calc(x: i32) -> i32 {".to_string()),
            CodeLine::Fold("\u{2026} 4 baris".to_string()),
            CodeLine::Removed("    x".to_string()),
            CodeLine::Added("    x * 2".to_string()),
            CodeLine::Fold("\u{2026} 9 baris lagi".to_string()),
        ]
    );
    assert!(id_view.groups[0].blocks[1].code.is_empty());

    let (mut en_model, _) = DetailModel::open("c1".to_string(), 2, None);
    en_model.on_detail(2, card, snippets, Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(en_view) = en_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        en_view.groups[0].blocks[0].code[1],
        CodeLine::Fold("\u{2026} 4 lines".to_string())
    );
    assert_eq!(
        en_view.groups[0].blocks[0].code[4],
        CodeLine::Fold("\u{2026} 9 more lines".to_string())
    );
}

#[test]
fn timeline_steps_with_subs_and_facts() {
    let (mut model, _) = DetailModel::open("c1".to_string(), 1, None);
    let mut card = sample_card("c1", 1_000, Some(90_000));

    let mut b1 = sample_block(1, "src/auth.rs", vec![Label::GuardAdded {}]);
    b1.symbol = Some(BlockSymbol {
        kind: SymbolKind::Function,
        name: "login".to_string(),
        container: None,
        exported: false,
        nth: 0,
    });
    b1.line = Some(42);

    let mut b2 = sample_block(2, "src/auth.rs", vec![Label::ReturnChanged {}]);
    b2.line = None;
    b2.added = Some(3);
    b2.removed = Some(1);

    let mut b3 = sample_block(3, "src/auth.rs", vec![Label::BodyChanged {}]);
    b3.line = None;
    b3.added = None;
    b3.removed = None;

    let mut b4 = sample_block(4, "src/auth.rs", vec![Label::LoopAdded {}]);
    b4.line = Some(99);

    card.blocks = vec![b1, b2, b3, b4];
    card.flow = vec![
        FlowStep {
            kind: FlowKind::Cmd,
            text: "cargo test\n-p rocky-desk".to_string(),
            ok: true,
            dur_ms: 8_000,
            seqs: Vec::new(),
            exit_code: None,
            error: None,
            start_ms: None,
            end_ms: None,
            cwd: None,
            tool_use_id: None,
            desc: None,
        },
        FlowStep {
            kind: FlowKind::Edit,
            text: "src/auth.rs \u{203a} login".to_string(),
            ok: false,
            dur_ms: 65_000,
            seqs: vec![1, 999, 2, 3, 4],
            exit_code: None,
            error: None,
            start_ms: None,
            end_ms: None,
            cwd: None,
            tool_use_id: None,
            desc: None,
        },
    ];

    model.on_detail(
        1,
        card.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    let DetailState::Ready(id_view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(id_view.timeline.len(), 2);
    assert_eq!(
        id_view.timeline[0],
        Step {
            ok: true,
            kind: FlowKind::Cmd,
            edited_files: 0,
            title: "cargo test -p rocky-desk".to_string(),
            dur: "8s".to_string(),
            exit: None,
            error: None,
            subs: Vec::new(),
        }
    );
    assert_eq!(
        id_view.timeline[1],
        Step {
            ok: false,
            kind: FlowKind::Edit,
            edited_files: 0,
            title: "src/auth.rs \u{203a} login".to_string(),
            dur: "1m 5s".to_string(),
            exit: None,
            error: None,
            subs: vec![
                (
                    "guard baru".to_string(),
                    "auth.rs:42 \u{00b7} +3 \u{2212}1".to_string(),
                ),
                ("return diubah".to_string(), "+3 \u{2212}1".to_string()),
                ("isi diubah".to_string(), String::new()),
            ],
        }
    );

    let (mut en_model, _) = DetailModel::open("c1".to_string(), 2, None);
    en_model.on_detail(2, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(en_view) = en_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        en_view.timeline[1].subs,
        vec![
            (
                "new guard".to_string(),
                "auth.rs:42 \u{00b7} +3 \u{2212}1".to_string(),
            ),
            ("return changed".to_string(), "+3 \u{2212}1".to_string()),
            ("body changed".to_string(), String::new()),
        ]
    );
}

fn timeline_facts_for(blocks: Vec<Block>) -> Vec<String> {
    let seqs: Vec<u32> = blocks.iter().map(|b| b.seq).collect();
    let mut card = sample_card("c-facts", 1_000, Some(2_000));
    card.blocks = blocks;
    card.flow = seqs
        .chunks(MAX_STEP_SUBS)
        .map(|chunk| FlowStep {
            kind: FlowKind::Edit,
            text: "edit".to_string(),
            ok: true,
            dur_ms: 1_000,
            seqs: chunk.to_vec(),
            exit_code: None,
            error: None,
            start_ms: None,
            end_ms: None,
            cwd: None,
            tool_use_id: None,
            desc: None,
        })
        .collect();

    let (mut model, _) = DetailModel::open("c-facts".to_string(), 1, None);
    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    view.timeline
        .iter()
        .flat_map(|step| step.subs.iter().map(|(_, fact)| fact.clone()))
        .collect()
}

fn block_with_fact(
    seq: u32,
    path: &str,
    line: Option<u32>,
    added: Option<u32>,
    removed: Option<u32>,
) -> Block {
    let mut blk = sample_block(seq, path, vec![Label::BodyChanged {}]);
    blk.line = line;
    blk.added = added;
    blk.removed = removed;
    blk
}

#[test]
fn timeline_fact_line_and_counts() {
    let facts = timeline_facts_for(vec![
        block_with_fact(1, "src/cart.ts", Some(12), Some(3), Some(1)),
        block_with_fact(2, "C:\\work\\app\\src\\cart.ts", Some(12), Some(3), Some(0)),
        block_with_fact(3, "src/my\ncart.ts", Some(12), Some(0), Some(1)),
        block_with_fact(4, "cart.ts", Some(12), Some(3), None),
        block_with_fact(5, "src\\cart.ts", Some(12), None, Some(1)),
    ]);
    assert_eq!(
        facts,
        vec![
            "cart.ts:12 \u{00b7} +3 \u{2212}1",
            "cart.ts:12 \u{00b7} +3",
            "my cart.ts:12 \u{00b7} \u{2212}1",
            "cart.ts:12 \u{00b7} +3",
            "cart.ts:12 \u{00b7} \u{2212}1",
        ]
    );
}

#[test]
fn timeline_fact_line_only() {
    let facts = timeline_facts_for(vec![
        block_with_fact(1, "src/cart.ts", Some(12), None, None),
        block_with_fact(2, "C:\\repo\\cart.ts", Some(12), Some(0), Some(0)),
        block_with_fact(3, "cart.ts", Some(7), Some(0), None),
        block_with_fact(4, "src/my\tcart.ts", Some(5), None, Some(0)),
    ]);
    assert_eq!(
        facts,
        vec!["cart.ts:12", "cart.ts:12", "cart.ts:7", "my cart.ts:5"]
    );
}

#[test]
fn timeline_fact_counts_only() {
    let facts = timeline_facts_for(vec![
        block_with_fact(1, "src/cart.ts", None, Some(3), Some(1)),
        block_with_fact(2, "src/cart.ts", None, Some(3), Some(0)),
        block_with_fact(3, "src/cart.ts", None, Some(3), None),
        block_with_fact(4, "src/cart.ts", None, Some(0), Some(1)),
        block_with_fact(5, "src/cart.ts", None, None, Some(1)),
    ]);
    assert_eq!(
        facts,
        vec!["+3 \u{2212}1", "+3", "+3", "\u{2212}1", "\u{2212}1"]
    );
}

#[test]
fn timeline_fact_neither_or_zero_counts_is_empty() {
    let facts = timeline_facts_for(vec![
        block_with_fact(1, "src/cart.ts", None, None, None),
        block_with_fact(2, "src/cart.ts", None, Some(0), Some(0)),
        block_with_fact(3, "src/cart.ts", None, Some(0), None),
        block_with_fact(4, "src/cart.ts", None, None, Some(0)),
    ]);
    assert_eq!(facts, vec!["", "", "", ""]);
}

#[test]
fn timeline_caps_12_and_counts_flow_more() {
    let make_step = |idx: usize| FlowStep {
        kind: FlowKind::Cmd,
        text: format!("cmd-{idx}"),
        ok: true,
        dur_ms: 60_000,
        seqs: Vec::new(),
        exit_code: None,
        error: None,
        start_ms: None,
        end_ms: None,
        cwd: None,
        tool_use_id: None,
        desc: None,
    };

    // Exactly 12 with flow_more == 0 -> no overflow line.
    let (mut exact_model, _) = DetailModel::open("c1".to_string(), 1, None);
    let mut exact = sample_card("c1", 1_000, Some(2_000));
    exact.flow = (1..=12).map(make_step).collect();
    exact_model.on_detail(1, exact, Vec::new(), Vec::new(), Vec::new(), UiLang::Id);
    let DetailState::Ready(exact_view) = exact_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(exact_view.timeline.len(), 12);
    assert_eq!(exact_view.timeline[0].dur, "1m");
    assert_eq!(exact_view.timeline_more, None);

    // 15 flow steps + flow_more 4 -> 12 displayed, +7 steps remaining.
    let (mut over_model, _) = DetailModel::open("c2".to_string(), 2, None);
    let mut over = sample_card("c2", 1_000, Some(2_000));
    over.flow = (1..=15).map(make_step).collect();
    over.flow_more = 4;
    over_model.on_detail(
        2,
        over.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    let DetailState::Ready(over_id) = over_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(over_id.timeline.len(), 12);
    assert_eq!(over_id.timeline[11].title, "cmd-12");
    assert_eq!(over_id.timeline_more.as_deref(), Some("+7 langkah"));

    let (mut en_model, _) = DetailModel::open("c2".to_string(), 3, None);
    en_model.on_detail(3, over, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(over_en) = en_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(over_en.timeline_more.as_deref(), Some("+7 more steps"));
}

#[test]
fn coverage_and_outside_lines() {
    let (mut full_model, _) = DetailModel::open("c1".to_string(), 1, None);
    let full = sample_card("c1", 1_000, Some(2_000));
    full_model.on_detail(
        1,
        full.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    let DetailState::Ready(full_id) = full_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(full_id.coverage, "Rekaman lengkap");
    assert_eq!(full_id.outside, None);

    let (mut en_full, _) = DetailModel::open("c1".to_string(), 2, None);
    en_full.on_detail(2, full, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(full_en) = en_full.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(full_en.coverage, "Full record");
    assert_eq!(full_en.outside, None);

    let (mut partial_model, _) = DetailModel::open("c2".to_string(), 3, None);
    let mut partial = sample_card("c2", 1_000, Some(2_000));
    partial.coverage = Coverage {
        state: CoverageState::Partial,
        reasons: vec![CoverageReason::DaemonGap, CoverageReason::CaptureLate],
    };
    partial.outside_count = 3;
    partial_model.on_detail(
        3,
        partial.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    let DetailState::Ready(partial_id) = partial_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        partial_id.coverage,
        "Sebagian \u{00b7} daemon sempat mati, rekaman tidak lengkap"
    );
    assert_eq!(
        partial_id.outside.as_deref(),
        Some("3 file berubah di luar agen")
    );

    let (mut en_partial, _) = DetailModel::open("c2".to_string(), 4, None);
    en_partial.on_detail(4, partial, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(partial_en) = en_partial.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        partial_en.coverage,
        "Partial \u{00b7} daemon was down, capture incomplete"
    );
    assert_eq!(
        partial_en.outside.as_deref(),
        Some("3 files changed outside the agent")
    );
}

#[test]
fn diff_pages_navigate_and_missing() {
    let (mut model, open_msg) = DiffModel::open("card-1".to_string(), 3, 1);
    assert_eq!(
        open_msg,
        ClientMsg::BlockDiff {
            id: 1,
            card_id: "card-1".to_string(),
            seq: 3,
            page: 0,
        }
    );
    assert_eq!(model.card_id(), "card-1");
    assert_eq!(model.seq(), 3);
    assert_eq!(model.page(), 0);
    assert_eq!(model.state(), &DiffState::Loading);

    // Cannot navigate before page count is known.
    assert!(model.go(1, 2).is_none());

    let page0 = vec![DiffLine {
        syntax_notes: Vec::new(),
        kind: DiffLineKind::Context,
        text: "line 0".to_string(),
    }];
    model.on_diff(1, page0.clone(), 0, 2, false);
    assert_eq!(
        model.state(),
        &DiffState::Page {
            lines: page0,
            page: 0,
            pages: 2,
        }
    );

    // Out-of-bounds page returns None.
    assert!(model.go(2, 2).is_none());

    let page1_req = model.go(1, 2);
    assert_eq!(
        page1_req,
        Some(ClientMsg::BlockDiff {
            id: 2,
            card_id: "card-1".to_string(),
            seq: 3,
            page: 1,
        })
    );
    assert_eq!(model.page(), 1);
    assert_eq!(model.state(), &DiffState::Loading);

    let page1 = vec![DiffLine {
        syntax_notes: Vec::new(),
        kind: DiffLineKind::Added,
        text: "line 1".to_string(),
    }];
    model.on_diff(2, page1.clone(), 1, 2, false);
    assert_eq!(
        model.state(),
        &DiffState::Page {
            lines: page1,
            page: 1,
            pages: 2,
        }
    );

    // Missing response ends loading and blocks further navigation.
    assert!(model.go(0, 3).is_some());
    model.on_diff(3, Vec::new(), 0, 0, true);
    assert_eq!(model.state(), &DiffState::Missing);
    assert!(model.go(0, 4).is_none());
}

#[test]
fn unrecorded_block_not_diffable() {
    let (mut model, _) = DetailModel::open("c1".to_string(), 1, None);
    let mut card = sample_card("c1", 1_000, Some(2_000));
    card.root = "/work/rocky".to_string();

    let mut unrecorded = sample_block(1, "src/lib.rs", Vec::new());
    unrecorded.recorded = false;

    let mut outside = sample_block(2, "~/secret.txt", Vec::new());
    outside.recorded = false;
    outside.before = None;
    outside.after = None;

    let mut path_only = sample_block(3, "src/big.bin", vec![Label::TooLarge {}]);
    path_only.recorded = true;
    path_only.before = None;
    path_only.after = None;

    let mut new_file = sample_block(4, "src/new.rs", vec![Label::FileNew {}]);
    new_file.recorded = true;
    new_file.before = None;
    new_file.after = Some("sha-new".to_string());

    let mut deleted_file = sample_block(5, "src/old.rs", vec![Label::FileDeleted {}]);
    deleted_file.recorded = true;
    deleted_file.before = Some("sha-old".to_string());
    deleted_file.after = None;

    card.blocks = vec![unrecorded, outside, path_only, new_file, deleted_file];
    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::Id);

    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(view.groups.len(), 1);
    let blocks = &view.groups[0].blocks;
    assert_eq!(blocks.len(), 5);

    assert!(!blocks[0].diffable);
    assert_eq!(blocks[0].chips, vec![("tidak direkam".to_string(), false)]);

    assert!(!blocks[1].diffable);
    assert_eq!(blocks[1].chips, vec![("File lain".to_string(), false)]);

    assert!(!blocks[2].diffable);
    assert_eq!(blocks[2].chips, vec![("terlalu besar".to_string(), false)]);

    assert!(blocks[3].diffable);
    assert!(blocks[4].diffable);
}

#[test]
fn block_head_splits_path_and_symbol() {
    let (mut model, _) = DetailModel::open("c1".to_string(), 1, None);
    let mut card = sample_card("c1", 1_000, Some(2_000));

    let mut fn_block = sample_block(1, "src/cart.ts", vec![Label::SymbolAdded {}]);
    fn_block.symbol = Some(BlockSymbol {
        kind: SymbolKind::Function,
        name: "applyDiscount".to_string(),
        container: None,
        exported: true,
        nth: 0,
    });

    let mut sep_in_path = sample_block(2, "src/a \u{203a} b.rs", vec![Label::BodyChanged {}]);
    sep_in_path.symbol = Some(BlockSymbol {
        kind: SymbolKind::Key,
        name: "dependencies".to_string(),
        container: None,
        exported: false,
        nth: 0,
    });

    let mut empty_sym = sample_block(3, "src/types.rs", vec![Label::BodyChanged {}]);
    empty_sym.symbol = Some(BlockSymbol {
        kind: SymbolKind::Struct,
        name: String::new(),
        container: None,
        exported: false,
        nth: 0,
    });

    let no_sym = sample_block(
        4,
        "golden_replay.rs",
        vec![Label::TestAdded {
            name: "runs".to_string(),
        }],
    );

    card.blocks = vec![fn_block, sep_in_path, empty_sym, no_sym];
    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);

    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    let blocks = &view.groups[0].blocks;
    assert_eq!(blocks.len(), 4);

    assert_eq!(blocks[0].path, "src/cart.ts");
    assert_eq!(blocks[0].symbol.as_deref(), Some("applyDiscount()"));
    assert_eq!(blocks[0].head, "src/cart.ts \u{203a} applyDiscount()");

    assert_eq!(blocks[1].path, "src/a \u{203a} b.rs");
    assert_eq!(blocks[1].symbol.as_deref(), Some("dependencies"));
    assert_eq!(blocks[1].head, "src/a \u{203a} b.rs \u{203a} dependencies");

    assert_eq!(blocks[2].path, "src/types.rs");
    assert_eq!(blocks[2].symbol, None);
    assert_eq!(blocks[2].head, "src/types.rs");

    assert_eq!(blocks[3].path, "golden_replay.rs");
    assert_eq!(blocks[3].symbol, None);
    assert_eq!(blocks[3].head, "golden_replay.rs");
}

#[test]
fn detail_prompt_formats_harness_envelopes_and_plain_prompts() {
    let open_prompt = |id: &str, prompt: &str, lang: UiLang| -> DetailView {
        let (mut model, _) = DetailModel::open(id.to_string(), 1, None);
        let mut card = sample_card(id, 1_000, Some(2_000));
        card.prompt = prompt.to_string();
        model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), lang);
        match model.state() {
            DetailState::Ready(view) => view.as_ref().clone(),
            other => panic!("expected Ready state, got {other:?}"),
        }
    };

    let notice_prompt = "<task-notification>\n<task-id>x</task-id>\n</task-notification>";
    let en_notice = open_prompt("c-en-notice", notice_prompt, UiLang::En);
    assert_eq!(en_notice.prompt, "Background task notice");
    assert!(en_notice.prompt_is_notice);

    let id_notice = open_prompt("c-id-notice", notice_prompt, UiLang::Id);
    assert_eq!(id_notice.prompt, "Notifikasi task latar");
    assert!(id_notice.prompt_is_notice);

    let bare_cmd = open_prompt(
        "c-bare",
        "<command-name>/compact</command-name>\n<command-message>compact</command-message>\n<command-args></command-args>",
        UiLang::En,
    );
    assert_eq!(bare_cmd.prompt, "/compact");
    assert!(!bare_cmd.prompt_is_notice);

    let args_cmd = open_prompt(
        "c-args",
        "<command-message>review</command-message>\n<command-name>/review</command-name>\n<command-args>64\n--fast</command-args>",
        UiLang::Id,
    );
    assert_eq!(args_cmd.prompt, "/review 64 --fast");
    assert!(!args_cmd.prompt_is_notice);

    let plain = open_prompt("c-plain", "Fix the bug in cart.ts\nSecond line", UiLang::En);
    assert_eq!(plain.prompt, "Fix the bug in cart.ts\nSecond line");
    assert!(!plain.prompt_is_notice);

    let mid = open_prompt(
        "c-mid",
        "see <command-name>/x</command-name> in docs",
        UiLang::En,
    );
    assert_eq!(mid.prompt, "see <command-name>/x</command-name> in docs");
    assert!(!mid.prompt_is_notice);
}

#[test]
fn failed_step_shows_exit_and_error() {
    let (mut model, _) = DetailModel::open("c-fail".to_string(), 1, None);
    let mut card = sample_card("c-fail", 1_000, Some(5_000));
    card.flow = vec![FlowStep {
        kind: FlowKind::Cmd,
        text: "npm test".to_string(),
        ok: false,
        dur_ms: 4_000,
        seqs: Vec::new(),
        exit_code: Some(1),
        error: Some("Error: x\u{7}".into()),
        start_ms: None,
        end_ms: None,
        cwd: None,
        tool_use_id: None,
        desc: None,
    }];

    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    let step = &view.timeline[0];
    assert_eq!(step.exit.as_deref(), Some("exit 1"));
    assert_eq!(step.error.as_deref(), Some("Error: x"));
}

#[test]
fn ok_step_has_neither() {
    let (mut model, _) = DetailModel::open("c-ok".to_string(), 1, None);
    let mut card = sample_card("c-ok", 1_000, Some(3_000));
    card.flow = vec![FlowStep {
        kind: FlowKind::Cmd,
        text: "cargo check".to_string(),
        ok: true,
        dur_ms: 2_000,
        seqs: Vec::new(),
        exit_code: None,
        error: None,
        start_ms: None,
        end_ms: None,
        cwd: None,
        tool_use_id: None,
        desc: None,
    }];

    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    let step = &view.timeline[0];
    assert_eq!(step.exit, None);
    assert_eq!(step.error, None);
}

#[test]
fn old_flow_step_renders_unchanged() {
    let (mut model, _) = DetailModel::open("c-old-fail".to_string(), 1, None);
    let mut card = sample_card("c-old-fail", 1_000, Some(4_000));
    card.flow = vec![FlowStep {
        kind: FlowKind::Cmd,
        text: "cargo test".to_string(),
        ok: false,
        dur_ms: 3_000,
        seqs: Vec::new(),
        exit_code: None,
        error: None,
        start_ms: None,
        end_ms: None,
        cwd: None,
        tool_use_id: None,
        desc: None,
    }];

    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    let step = &view.timeline[0];
    assert_eq!(step.exit, None);
    assert_eq!(step.error, None);
    assert_eq!(step.title, "cargo test");
    assert_eq!(step.dur, "3s");
}

#[test]
fn sequence_runs_strip_the_backticks_around_the_command() {
    let (text, ranges) = sequence_runs(
        "`npm test` failed (exit 1). Edited src/auth.ts. `npm test` passed.",
        "npm test",
    );
    assert_eq!(
        text,
        "npm test failed (exit 1). Edited src/auth.ts. npm test passed."
    );
    assert_eq!(ranges, vec![0..8, 46..54]);
}

#[test]
fn sequence_runs_keep_backticks_inside_the_command() {
    let (text, ranges) = sequence_runs("`echo `date`` failed (exit 1).", "echo `date`");
    assert_eq!(text, "echo `date` failed (exit 1).");
    assert_eq!(ranges, vec![0..11]);
}

#[test]
fn sequence_runs_match_exact_tokens_and_return_utf8_byte_ranges() {
    let command = "cek café";
    let line = "Édit cek café. `cek café lain`. `cek café` gagal. `cek café` lulus.";
    let (text, ranges) = sequence_runs(line, command);
    let prefix = "Édit cek café. `cek café lain`. ";
    assert_eq!(text, format!("{prefix}{command} gagal. {command} lulus."));
    let first = prefix.len();
    let second = first + "cek café gagal. ".len();
    assert_eq!(ranges, vec![first..first + 9, second..second + 9]);
    for range in ranges {
        assert_eq!(&text[range], command);
    }
}

#[test]
fn sequence_runs_accept_empty_input() {
    assert_eq!(
        sequence_runs("keep `` intact", ""),
        ("keep `` intact".into(), vec![])
    );
    assert_eq!(sequence_runs("", "npm test"), (String::new(), vec![]));
}

#[test]
fn sequence_sentence_en_and_id_for_fail_edit_pass() {
    let mut card = sample_card("c-seq", 1_000, Some(5_000));
    card.blocks = vec![sample_block(1, "src/auth.ts", Vec::new())];
    card.sequence = Some(Sequence::FixAfterFail {
        command: "npm test".to_string(),
        exit_code: 1,
        edit_seqs: vec![1],
        error_names: None,
    });

    let (mut en_model, _) = DetailModel::open("c-seq".to_string(), 1, None);
    en_model.on_detail(
        1,
        card.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::En,
    );
    let DetailState::Ready(en_view) = en_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        en_view.sequence_line.as_deref(),
        Some("`npm test` failed (exit 1). Edited src/auth.ts. `npm test` passed.")
    );
    assert_eq!(en_view.sequence_command.as_deref(), Some("npm test"));

    let (mut id_model, _) = DetailModel::open("c-seq".to_string(), 1, None);
    id_model.on_detail(
        1,
        card.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::Id,
    );
    let DetailState::Ready(id_view) = id_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        id_view.sequence_line.as_deref(),
        Some("`npm test` gagal (exit 1). src/auth.ts diedit. `npm test` lulus.")
    );
    assert_eq!(id_view.sequence_command.as_deref(), Some("npm test"));

    card.sequence = Some(Sequence::FixAfterFail {
        command: "npm test".to_string(),
        exit_code: 1,
        edit_seqs: vec![1],
        error_names: Some("auth.ts".to_string()),
    });

    let (mut en_err_model, _) = DetailModel::open("c-seq".to_string(), 1, None);
    en_err_model.on_detail(
        1,
        card.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::En,
    );
    let DetailState::Ready(en_err_view) = en_err_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        en_err_view.sequence_line.as_deref(),
        Some(
            "`npm test` failed (exit 1). The error names auth.ts. Edited src/auth.ts. `npm test` passed."
        )
    );

    let (mut id_err_model, _) = DetailModel::open("c-seq".to_string(), 1, None);
    id_err_model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::Id);
    let DetailState::Ready(id_err_view) = id_err_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        id_err_view.sequence_line.as_deref(),
        Some(
            "`npm test` gagal (exit 1). Error menyebut auth.ts. src/auth.ts diedit. `npm test` lulus."
        )
    );
}

#[test]
fn sequence_sentence_summarizes_three_edits() {
    let mut card = sample_card("c-seq-3", 1_000, Some(5_000));
    card.blocks = vec![
        sample_block(1, "src/a.ts", Vec::new()),
        sample_block(2, "src/b.ts", Vec::new()),
        sample_block(3, "src/c.ts", Vec::new()),
    ];
    card.sequence = Some(Sequence::FixAfterFail {
        command: "npm test".to_string(),
        exit_code: 2,
        edit_seqs: vec![1, 2, 3],
        error_names: None,
    });

    let (mut en_model, _) = DetailModel::open("c-seq-3".to_string(), 1, None);
    en_model.on_detail(
        1,
        card.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::En,
    );
    let DetailState::Ready(en_view) = en_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        en_view.sequence_line.as_deref(),
        Some("`npm test` failed (exit 2). Edited src/a.ts and 2 more. `npm test` passed.")
    );

    let (mut id_model, _) = DetailModel::open("c-seq-3".to_string(), 1, None);
    id_model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::Id);
    let DetailState::Ready(id_view) = id_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        id_view.sequence_line.as_deref(),
        Some("`npm test` gagal (exit 2). src/a.ts dan 2 lainnya diedit. `npm test` lulus.")
    );
}

#[test]
fn sequence_sentence_cuts_long_command_and_sanitizes_control_chars() {
    let mut long_card = sample_card("c-seq-long", 1_000, Some(5_000));
    long_card.blocks = vec![sample_block(1, "src/auth.ts", Vec::new())];
    long_card.sequence = Some(Sequence::FixAfterFail {
        command: "x".repeat(120),
        exit_code: 1,
        edit_seqs: vec![1],
        error_names: None,
    });

    let (mut long_model, _) = DetailModel::open("c-seq-long".to_string(), 1, None);
    long_model.on_detail(1, long_card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(long_view) = long_model.state() else {
        panic!("expected Ready state");
    };
    let expected_cmd = format!("{}\u{2026}", "x".repeat(79));
    assert_eq!(expected_cmd.chars().count(), 80);
    assert_eq!(
        long_view.sequence_command.as_deref(),
        Some(expected_cmd.as_str())
    );
    assert_eq!(
        long_view.sequence_line.as_deref(),
        Some(
            format!(
                "`{expected_cmd}` failed (exit 1). Edited src/auth.ts. `{expected_cmd}` passed."
            )
            .as_str()
        )
    );

    let mut ctrl_card = sample_card("c-seq-ctrl", 1_000, Some(5_000));
    ctrl_card.blocks = vec![sample_block(1, "src/auth.ts", Vec::new())];
    ctrl_card.sequence = Some(Sequence::FixAfterFail {
        command: "  npm\u{7}test   --watch\n".to_string(),
        exit_code: 1,
        edit_seqs: vec![1],
        error_names: None,
    });

    let (mut ctrl_model, _) = DetailModel::open("c-seq-ctrl".to_string(), 1, None);
    ctrl_model.on_detail(1, ctrl_card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(ctrl_view) = ctrl_model.state() else {
        panic!("expected Ready state");
    };
    let line = ctrl_view
        .sequence_line
        .as_deref()
        .expect("sequence_line should be Some");
    assert!(!line.chars().any(|c| c.is_control()), "got {line:?}");
    assert_eq!(
        ctrl_view.sequence_command.as_deref(),
        Some("npm test --watch")
    );
    assert_eq!(
        line,
        "`npm test --watch` failed (exit 1). Edited src/auth.ts. `npm test --watch` passed."
    );
}

#[test]
fn card_without_sequence_has_no_sequence_line() {
    let card = sample_card("c-no-seq", 1_000, Some(5_000));
    let (mut model, _) = DetailModel::open("c-no-seq".to_string(), 1, None);
    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(view.sequence_line, None);
    assert_eq!(view.sequence_command, None);
}

#[test]
fn sequence_sentence_names_first_edit_in_chronological_order_and_deduplicates() {
    let mut card = sample_card("c-seq-order", 1_000, Some(5_000));
    // Stored in capture order [1, 2], while edit_seqs carries chronological order [2, 1].
    card.blocks = vec![
        sample_block(1, "src/later_started.ts", Vec::new()),
        sample_block(2, "src/earlier_started.ts", Vec::new()),
    ];
    card.sequence = Some(Sequence::FixAfterFail {
        command: "npm test".to_string(),
        exit_code: 1,
        edit_seqs: vec![2, 1],
        error_names: None,
    });

    let (mut model, _) = DetailModel::open("c-seq-order".to_string(), 1, None);
    model.on_detail(
        1,
        card.clone(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::En,
    );
    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        view.sequence_line.as_deref(),
        Some(
            "`npm test` failed (exit 1). Edited src/earlier_started.ts and 1 more. `npm test` passed."
        )
    );

    // Duplicate seqs and a missing seq before/between resolvable ones are ignored/deduplicated.
    card.sequence = Some(Sequence::FixAfterFail {
        command: "npm test".to_string(),
        exit_code: 1,
        edit_seqs: vec![99, 2, 2, 1, 1],
        error_names: None,
    });
    let (mut dedup_model, _) = DetailModel::open("c-seq-order".to_string(), 2, None);
    dedup_model.on_detail(2, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(dedup_view) = dedup_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        dedup_view.sequence_line.as_deref(),
        Some(
            "`npm test` failed (exit 1). Edited src/earlier_started.ts and 1 more. `npm test` passed."
        )
    );
}

#[test]
fn sequence_sentence_is_none_when_no_edit_seq_resolves_to_block() {
    let mut card = sample_card("c-seq-missing-blocks", 1_000, Some(5_000));
    card.blocks = vec![sample_block(1, "src/other.ts", Vec::new())];
    card.sequence = Some(Sequence::FixAfterFail {
        command: "npm test".to_string(),
        exit_code: 1,
        edit_seqs: vec![2, 3],
        error_names: None,
    });

    let (mut model, _) = DetailModel::open("c-seq-missing-blocks".to_string(), 1, None);
    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(view.sequence_line, None);
    assert_eq!(view.sequence_command, None);
}

#[test]
fn sequence_sentence_deduplicates_by_rendered_label_en_and_id() {
    let render = |id: &str, card: Card, lang: UiLang| -> Option<String> {
        let (mut model, _) = DetailModel::open(id.to_string(), 1, None);
        model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), lang);
        let DetailState::Ready(view) = model.state() else {
            panic!("expected Ready state");
        };
        view.sequence_line.clone()
    };

    // Two blocks with the same path and no symbol -> no "and N more" / "dan N lainnya".
    let mut same_file = sample_card("c-dup-file", 1_000, Some(5_000));
    same_file.blocks = vec![
        sample_block(1, "src/cli.js", Vec::new()),
        sample_block(2, "src/cli.js", Vec::new()),
    ];
    same_file.sequence = Some(Sequence::FixAfterFail {
        command: "npm test".to_string(),
        exit_code: 1,
        edit_seqs: vec![1, 2],
        error_names: None,
    });
    assert_eq!(
        render("c-dup-file", same_file.clone(), UiLang::En).as_deref(),
        Some("`npm test` failed (exit 1). Edited src/cli.js. `npm test` passed.")
    );
    assert_eq!(
        render("c-dup-file", same_file, UiLang::Id).as_deref(),
        Some("`npm test` gagal (exit 1). src/cli.js diedit. `npm test` lulus.")
    );

    // Two blocks with the same path and same symbol -> no "and N more" / "dan N lainnya".
    let mut b1 = sample_block(1, "src/cli.js", Vec::new());
    b1.symbol = Some(BlockSymbol {
        kind: SymbolKind::Function,
        name: "run".to_string(),
        container: None,
        exported: false,
        nth: 0,
    });
    let mut b2 = sample_block(2, "src/cli.js", Vec::new());
    b2.symbol = Some(BlockSymbol {
        kind: SymbolKind::Function,
        name: "run".to_string(),
        container: None,
        exported: false,
        nth: 0,
    });
    let mut same_sym = sample_card("c-dup-sym", 1_000, Some(5_000));
    same_sym.blocks = vec![b1, b2];
    same_sym.sequence = Some(Sequence::FixAfterFail {
        command: "npm test".to_string(),
        exit_code: 1,
        edit_seqs: vec![1, 2],
        error_names: None,
    });
    assert_eq!(
        render("c-dup-sym", same_sym.clone(), UiLang::En).as_deref(),
        Some("`npm test` failed (exit 1). Edited src/cli.js \u{203a} run(). `npm test` passed.")
    );
    assert_eq!(
        render("c-dup-sym", same_sym, UiLang::Id).as_deref(),
        Some("`npm test` gagal (exit 1). src/cli.js \u{203a} run() diedit. `npm test` lulus.")
    );

    // Two different symbols in the same file -> "and 1 more" / "dan 1 lainnya".
    let mut f1 = sample_block(1, "src/cli.js", Vec::new());
    f1.symbol = Some(BlockSymbol {
        kind: SymbolKind::Function,
        name: "f".to_string(),
        container: None,
        exported: false,
        nth: 0,
    });
    let mut f2 = sample_block(2, "src/cli.js", Vec::new());
    f2.symbol = Some(BlockSymbol {
        kind: SymbolKind::Function,
        name: "g".to_string(),
        container: None,
        exported: false,
        nth: 0,
    });
    let mut diff_sym = sample_card("c-diff-sym", 1_000, Some(5_000));
    diff_sym.blocks = vec![f1, f2];
    diff_sym.sequence = Some(Sequence::FixAfterFail {
        command: "npm test".to_string(),
        exit_code: 1,
        edit_seqs: vec![1, 2],
        error_names: None,
    });
    assert_eq!(
        render("c-diff-sym", diff_sym.clone(), UiLang::En).as_deref(),
        Some(
            "`npm test` failed (exit 1). Edited src/cli.js \u{203a} f() and 1 more. `npm test` passed."
        )
    );
    assert_eq!(
        render("c-diff-sym", diff_sym, UiLang::Id).as_deref(),
        Some(
            "`npm test` gagal (exit 1). src/cli.js \u{203a} f() dan 1 lainnya diedit. `npm test` lulus."
        )
    );

    // Two different files -> "and 1 more" / "dan 1 lainnya".
    let mut diff_files = sample_card("c-diff-files", 1_000, Some(5_000));
    diff_files.blocks = vec![
        sample_block(1, "src/a.js", Vec::new()),
        sample_block(2, "src/b.js", Vec::new()),
    ];
    diff_files.sequence = Some(Sequence::FixAfterFail {
        command: "npm test".to_string(),
        exit_code: 1,
        edit_seqs: vec![1, 2],
        error_names: None,
    });
    assert_eq!(
        render("c-diff-files", diff_files.clone(), UiLang::En).as_deref(),
        Some("`npm test` failed (exit 1). Edited src/a.js and 1 more. `npm test` passed.")
    );
    assert_eq!(
        render("c-diff-files", diff_files, UiLang::Id).as_deref(),
        Some("`npm test` gagal (exit 1). src/a.js dan 1 lainnya diedit. `npm test` lulus.")
    );
}

#[test]
fn sequence_sentence_folds_symbol_labels_into_file_level_en_and_id() {
    let render =
        |id: &str, blocks: Vec<Block>, edit_seqs: Vec<u32>, lang: UiLang| -> Option<String> {
            let mut card = sample_card(id, 1_000, Some(5_000));
            card.blocks = blocks;
            card.sequence = Some(Sequence::FixAfterFail {
                command: "npm test".to_string(),
                exit_code: 1,
                edit_seqs,
                error_names: None,
            });
            let (mut model, _) = DetailModel::open(id.to_string(), 1, None);
            model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), lang);
            let DetailState::Ready(view) = model.state() else {
                panic!("expected Ready state");
            };
            view.sequence_line.clone()
        };

    let sym_block = |seq: u32, path: &str, kind: SymbolKind, name: &str| {
        let mut b = sample_block(seq, path, Vec::new());
        b.symbol = Some(BlockSymbol {
            kind,
            name: name.to_string(),
            container: None,
            exported: false,
            nth: 0,
        });
        b
    };

    // dbe20e88 shape: [src/cli.js, src/cli.js > USAGE (const), src/cli.js]
    let dbe_blocks = vec![
        sample_block(1, "src/cli.js", Vec::new()),
        sym_block(2, "src/cli.js", SymbolKind::Const, "USAGE"),
        sample_block(3, "src/cli.js", Vec::new()),
    ];
    assert_eq!(
        render("c-dbe", dbe_blocks.clone(), vec![1, 2, 3], UiLang::En).as_deref(),
        Some("`npm test` failed (exit 1). Edited src/cli.js. `npm test` passed.")
    );
    assert_eq!(
        render("c-dbe", dbe_blocks, vec![1, 2, 3], UiLang::Id).as_deref(),
        Some("`npm test` gagal (exit 1). src/cli.js diedit. `npm test` lulus.")
    );

    // a.js + a.js > f() -> no "and N more" / "dan N lainnya".
    let file_then_sym = vec![
        sample_block(1, "a.js", Vec::new()),
        sym_block(2, "a.js", SymbolKind::Function, "f"),
    ];
    assert_eq!(
        render("c-fts", file_then_sym.clone(), vec![1, 2], UiLang::En).as_deref(),
        Some("`npm test` failed (exit 1). Edited a.js. `npm test` passed.")
    );
    assert_eq!(
        render("c-fts", file_then_sym, vec![1, 2], UiLang::Id).as_deref(),
        Some("`npm test` gagal (exit 1). a.js diedit. `npm test` lulus.")
    );

    // a.js > f() + a.js -> no "and N more" / "dan N lainnya".
    let sym_then_file = vec![
        sym_block(1, "a.js", SymbolKind::Function, "f"),
        sample_block(2, "a.js", Vec::new()),
    ];
    assert_eq!(
        render("c-stf", sym_then_file.clone(), vec![1, 2], UiLang::En).as_deref(),
        Some("`npm test` failed (exit 1). Edited a.js. `npm test` passed.")
    );
    assert_eq!(
        render("c-stf", sym_then_file, vec![1, 2], UiLang::Id).as_deref(),
        Some("`npm test` gagal (exit 1). a.js diedit. `npm test` lulus.")
    );

    // a.js > f() + a.js > g() -> "and 1 more" / "dan 1 lainnya".
    let two_syms = vec![
        sym_block(1, "a.js", SymbolKind::Function, "f"),
        sym_block(2, "a.js", SymbolKind::Function, "g"),
    ];
    assert_eq!(
        render("c-2sym", two_syms.clone(), vec![1, 2], UiLang::En).as_deref(),
        Some("`npm test` failed (exit 1). Edited a.js \u{203a} f() and 1 more. `npm test` passed.")
    );
    assert_eq!(
        render("c-2sym", two_syms, vec![1, 2], UiLang::Id).as_deref(),
        Some(
            "`npm test` gagal (exit 1). a.js \u{203a} f() dan 1 lainnya diedit. `npm test` lulus."
        )
    );

    // a.js + b.js > h() -> "and 1 more" / "dan 1 lainnya".
    let file_and_other = vec![
        sample_block(1, "a.js", Vec::new()),
        sym_block(2, "b.js", SymbolKind::Function, "h"),
    ];
    assert_eq!(
        render("c-fao", file_and_other.clone(), vec![1, 2], UiLang::En).as_deref(),
        Some("`npm test` failed (exit 1). Edited a.js and 1 more. `npm test` passed.")
    );
    assert_eq!(
        render("c-fao", file_and_other, vec![1, 2], UiLang::Id).as_deref(),
        Some("`npm test` gagal (exit 1). a.js dan 1 lainnya diedit. `npm test` lulus.")
    );

    // Ordering: b.js > h() + a.js > f() + a.js -> "b.js > h() and 1 more" / "dan 1 lainnya".
    let ordered_other_first = vec![
        sym_block(1, "b.js", SymbolKind::Function, "h"),
        sym_block(2, "a.js", SymbolKind::Function, "f"),
        sample_block(3, "a.js", Vec::new()),
    ];
    assert_eq!(
        render(
            "c-ord",
            ordered_other_first.clone(),
            vec![1, 2, 3],
            UiLang::En
        )
        .as_deref(),
        Some("`npm test` failed (exit 1). Edited b.js \u{203a} h() and 1 more. `npm test` passed.")
    );
    assert_eq!(
        render("c-ord", ordered_other_first, vec![1, 2, 3], UiLang::Id).as_deref(),
        Some(
            "`npm test` gagal (exit 1). b.js \u{203a} h() dan 1 lainnya diedit. `npm test` lulus."
        )
    );

    // Ordering: a.js > f() + b.js > h() + a.js -> folded a.js keeps first position of a.js.
    let folded_first_pos = vec![
        sym_block(1, "a.js", SymbolKind::Function, "f"),
        sym_block(2, "b.js", SymbolKind::Function, "h"),
        sample_block(3, "a.js", Vec::new()),
    ];
    assert_eq!(
        render("c-pos", folded_first_pos.clone(), vec![1, 2, 3], UiLang::En).as_deref(),
        Some("`npm test` failed (exit 1). Edited a.js and 1 more. `npm test` passed.")
    );
    assert_eq!(
        render("c-pos", folded_first_pos, vec![1, 2, 3], UiLang::Id).as_deref(),
        Some("`npm test` gagal (exit 1). a.js dan 1 lainnya diedit. `npm test` lulus.")
    );
}

#[test]
fn push_before_reply_is_kept() {
    let raw1 = "**Pertama**";
    let raw2 = "Kedua";
    let k1 = quote_key(raw1);
    let k2 = quote_key(raw2);

    let (mut model, req) = DetailModel::open("c1".to_string(), 1, Some(QuoteLang::En));
    assert_eq!(
        req,
        ClientMsg::CardDetail {
            id: 1,
            card_id: "c1".to_string(),
            translate_to: Some(QuoteLang::En),
        }
    );

    assert!(model.on_translated(
        "c1",
        &QuoteTranslation {
            quote_key: k1.clone(),
            from: QuoteLang::Id,
            text: "**First**".to_string(),
        },
    ));
    assert!(model.on_settled("c1", &k2, QuoteLang::En));

    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw1.to_string(),
        shared: false,
    });
    let mut b2 = sample_block(2, "src/b.rs", Vec::new());
    b2.quote = Some(Quote {
        text: raw2.to_string(),
        shared: false,
    });
    card.blocks = vec![b1, b2];

    model.on_detail(
        1,
        card,
        Vec::new(),
        Vec::new(),
        vec![k1.clone(), k2.clone()],
        UiLang::En,
    );
    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        model.quote_display(&view.groups[0], UiLang::En),
        QuoteDisplay {
            text: "First".to_string(),
            is_dim: false,
            key: Some(k1),
            translated_from: Some(QuoteLang::Id),
            showing_original: false,
            translating: false,
        }
    );
    assert_eq!(
        model.quote_display(&view.groups[1], UiLang::En),
        QuoteDisplay {
            text: "Kedua".to_string(),
            is_dim: false,
            key: Some(k2),
            translated_from: None,
            showing_original: false,
            translating: false,
        }
    );
}

#[test]
fn other_language_pushes_are_ignored() {
    let raw = "Merah.";
    let k = quote_key(raw);

    let (mut model, _) = DetailModel::open("c1".to_string(), 1, Some(QuoteLang::En));
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw.to_string(),
        shared: false,
    });
    card.blocks = vec![b1];

    model.on_detail(1, card, Vec::new(), Vec::new(), vec![k.clone()], UiLang::En);

    assert!(!model.on_settled("c1", &k, QuoteLang::Id));
    assert!(!model.on_translated(
        "c1",
        &QuoteTranslation {
            quote_key: k.clone(),
            from: QuoteLang::En,
            text: "Wrong target".to_string(),
        },
    ));
    assert!(!model.on_settled("other", &k, QuoteLang::En));
    assert!(!model.on_translated(
        "other",
        &QuoteTranslation {
            quote_key: k.clone(),
            from: QuoteLang::Id,
            text: "Wrong card".to_string(),
        },
    ));

    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        model.quote_display(&view.groups[0], UiLang::En),
        QuoteDisplay {
            text: "Merah.".to_string(),
            is_dim: false,
            key: Some(k),
            translated_from: None,
            showing_original: false,
            translating: true,
        }
    );
}

#[test]
fn retarget_drops_old_state() {
    let raw = "Asli";
    let k = quote_key(raw);

    let (mut model, _) = DetailModel::open("c1".to_string(), 1, Some(QuoteLang::En));
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw.to_string(),
        shared: false,
    });
    card.blocks = vec![b1];

    model.on_detail(
        1,
        card,
        Vec::new(),
        vec![QuoteTranslation {
            quote_key: k.clone(),
            from: QuoteLang::Id,
            text: "Original-en".to_string(),
        }],
        Vec::new(),
        UiLang::En,
    );
    model.toggle_original(&k);

    assert_eq!(model.retarget(2, Some(QuoteLang::En)), None);
    let req = model.retarget(2, Some(QuoteLang::Id));
    assert_eq!(
        req,
        Some(ClientMsg::CardDetail {
            id: 2,
            card_id: "c1".to_string(),
            translate_to: Some(QuoteLang::Id),
        })
    );
    assert_eq!(model.pending_id(), Some(2));

    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state to stay without flicker");
    };
    assert_eq!(
        model.quote_display(&view.groups[0], UiLang::Id),
        QuoteDisplay {
            text: "Asli".to_string(),
            is_dim: false,
            key: Some(k),
            translated_from: None,
            showing_original: false,
            translating: false,
        }
    );
}

#[test]
fn retarget_to_none_shows_original_without_request() {
    let raw1 = "Satu";
    let raw2 = "Dua";
    let k1 = quote_key(raw1);
    let k2 = quote_key(raw2);

    let (mut model, _) = DetailModel::open("c1".to_string(), 1, Some(QuoteLang::En));
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw1.to_string(),
        shared: false,
    });
    let mut b2 = sample_block(2, "src/b.rs", Vec::new());
    b2.quote = Some(Quote {
        text: raw2.to_string(),
        shared: false,
    });
    card.blocks = vec![b1, b2];

    model.on_detail(
        1,
        card,
        Vec::new(),
        vec![QuoteTranslation {
            quote_key: k1.clone(),
            from: QuoteLang::Id,
            text: "One".to_string(),
        }],
        vec![k2.clone()],
        UiLang::En,
    );

    assert_eq!(model.retarget(2, None), None);
    assert_eq!(model.retarget(3, None), None);

    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        model.quote_display(&view.groups[0], UiLang::En),
        QuoteDisplay {
            text: "Satu".to_string(),
            is_dim: false,
            key: Some(k1),
            translated_from: None,
            showing_original: false,
            translating: false,
        }
    );
    assert_eq!(
        model.quote_display(&view.groups[1], UiLang::En),
        QuoteDisplay {
            text: "Dua".to_string(),
            is_dim: false,
            key: Some(k2),
            translated_from: None,
            showing_original: false,
            translating: false,
        }
    );
}

#[test]
fn toggle_original_flips_display() {
    let raw = "Asli";
    let k = quote_key(raw);

    let (mut model, _) = DetailModel::open("c1".to_string(), 1, Some(QuoteLang::En));
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw.to_string(),
        shared: false,
    });
    card.blocks = vec![b1];

    model.on_detail(
        1,
        card,
        Vec::new(),
        vec![QuoteTranslation {
            quote_key: k.clone(),
            from: QuoteLang::Id,
            text: "Translated".to_string(),
        }],
        Vec::new(),
        UiLang::En,
    );

    let DetailState::Ready(view) = model.state().clone() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        model.quote_display(&view.groups[0], UiLang::En),
        QuoteDisplay {
            text: "Translated".to_string(),
            is_dim: false,
            key: Some(k.clone()),
            translated_from: Some(QuoteLang::Id),
            showing_original: false,
            translating: false,
        }
    );

    model.toggle_original(&k);
    assert_eq!(
        model.quote_display(&view.groups[0], UiLang::En),
        QuoteDisplay {
            text: "Asli".to_string(),
            is_dim: false,
            key: Some(k.clone()),
            translated_from: Some(QuoteLang::Id),
            showing_original: true,
            translating: false,
        }
    );

    model.toggle_original(&k);
    assert_eq!(
        model.quote_display(&view.groups[0], UiLang::En),
        QuoteDisplay {
            text: "Translated".to_string(),
            is_dim: false,
            key: Some(k),
            translated_from: Some(QuoteLang::Id),
            showing_original: false,
            translating: false,
        }
    );
}

#[test]
fn push_for_unlisted_key_applies() {
    let raw = "Overflow quote";
    let k = quote_key(raw);

    let (mut model, _) = DetailModel::open("c1".to_string(), 1, Some(QuoteLang::Id));
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw.to_string(),
        shared: false,
    });
    card.blocks = vec![b1];

    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::Id);
    assert!(model.on_translated(
        "c1",
        &QuoteTranslation {
            quote_key: k.clone(),
            from: QuoteLang::En,
            text: "Kutipan meluap".to_string(),
        },
    ));

    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(
        model.quote_display(&view.groups[0], UiLang::Id),
        QuoteDisplay {
            text: "Kutipan meluap".to_string(),
            is_dim: false,
            key: Some(k),
            translated_from: Some(QuoteLang::En),
            showing_original: false,
            translating: false,
        }
    );
}

#[test]
fn group_keeps_first_raw_quote() {
    let (mut model, _) = DetailModel::open("c1".to_string(), 1, None);
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: "**Same words**".to_string(),
        shared: false,
    });
    let mut b2 = sample_block(2, "src/b.rs", Vec::new());
    b2.quote = Some(Quote {
        text: "Same words".to_string(),
        shared: false,
    });
    card.blocks = vec![b1, b2];

    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(view.groups.len(), 1);
    assert_eq!(view.groups[0].blocks.len(), 2);
    assert_eq!(view.groups[0].quote.as_deref(), Some("Same words"));
    assert_eq!(view.groups[0].raw_quote.as_deref(), Some("**Same words**"));
    assert_eq!(
        view.groups[0].quote_key(),
        Some(quote_key("**Same words**"))
    );
}

#[test]
fn empty_cleaned_translation_and_missing_quote_display() {
    let raw = "Asli";
    let k = quote_key(raw);

    let (mut model, _) = DetailModel::open("c1".to_string(), 1, Some(QuoteLang::En));
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw.to_string(),
        shared: false,
    });
    let b2 = sample_block(2, "src/b.rs", Vec::new());
    let mut b3 = sample_block(3, "src/c.rs", Vec::new());
    b3.quote = Some(Quote {
        text: "  \n\t ".to_string(),
        shared: false,
    });
    card.blocks = vec![b1, b2, b3];

    model.on_detail(
        1,
        card,
        Vec::new(),
        vec![QuoteTranslation {
            quote_key: k.clone(),
            from: QuoteLang::Id,
            text: "- *".to_string(),
        }],
        Vec::new(),
        UiLang::En,
    );

    let DetailState::Ready(view) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(view.groups.len(), 2);
    assert_eq!(
        model.quote_display(&view.groups[0], UiLang::En),
        QuoteDisplay {
            text: "Asli".to_string(),
            is_dim: false,
            key: Some(k),
            translated_from: None,
            showing_original: false,
            translating: false,
        }
    );
    assert_eq!(view.groups[1].raw_quote, None);
    assert_eq!(view.groups[1].quote_key(), None);
    assert_eq!(
        model.quote_display(&view.groups[1], UiLang::En),
        QuoteDisplay {
            text: "No agent words recorded for this edit".to_string(),
            is_dim: true,
            key: None,
            translated_from: None,
            showing_original: false,
            translating: false,
        }
    );
}

#[test]
fn reopen_uses_resolved_target_and_drops_stale_translations() {
    let raw = "Saya periksa parser dulu.";
    let k = quote_key(raw);
    let (mut model, _) = DetailModel::open("c1".to_string(), 1, Some(QuoteLang::En));
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/lib.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw.to_string(),
        shared: false,
    });
    card.blocks = vec![b1];
    model.on_detail(
        1,
        card,
        Vec::new(),
        vec![QuoteTranslation {
            quote_key: k.clone(),
            from: QuoteLang::Id,
            text: "I checked the parser first.".to_string(),
        }],
        Vec::new(),
        UiLang::En,
    );
    model.toggle_original(&k);

    // Same target keeps the target for the reconnect request.
    let req = model.reopen(2, Some(QuoteLang::En));
    assert_eq!(
        req,
        ClientMsg::CardDetail {
            id: 2,
            card_id: "c1".to_string(),
            translate_to: Some(QuoteLang::En),
        }
    );

    // Changing target on reopen updates the model target and clears stale translations/toggles.
    let req2 = model.reopen(3, Some(QuoteLang::Id));
    assert_eq!(
        req2,
        ClientMsg::CardDetail {
            id: 3,
            card_id: "c1".to_string(),
            translate_to: Some(QuoteLang::Id),
        }
    );
    assert_eq!(model.retarget(4, Some(QuoteLang::Id)), None);

    let req3 = model.reopen(5, None);
    assert_eq!(
        req3,
        ClientMsg::CardDetail {
            id: 5,
            card_id: "c1".to_string(),
            translate_to: None,
        }
    );
    assert_eq!(model.retarget(6, None), None);
}

#[test]
fn formatting_only_first_quote_keeps_raw_key_and_dim_fallback() {
    let raw = "- *";
    let k = quote_key(raw);

    let (mut model, _) = DetailModel::open("c1".to_string(), 1, Some(QuoteLang::En));
    let mut card = sample_card("c1", 1_000, Some(2_000));
    let mut b1 = sample_block(1, "src/a.rs", Vec::new());
    b1.quote = Some(Quote {
        text: raw.to_string(),
        shared: false,
    });
    let b2 = sample_block(2, "src/b.rs", Vec::new());
    card.blocks = vec![b1, b2];

    model.on_detail(1, card, Vec::new(), Vec::new(), vec![k.clone()], UiLang::En);

    let group = {
        let DetailState::Ready(view) = model.state() else {
            panic!("expected Ready state");
        };
        assert_eq!(view.groups.len(), 1);
        assert_eq!(view.groups[0].blocks.len(), 2);
        assert_eq!(view.groups[0].quote, None);
        assert_eq!(view.groups[0].raw_quote.as_deref(), Some(raw));
        assert_eq!(view.groups[0].quote_key(), Some(k.clone()));
        assert_eq!(
            model.quote_display(&view.groups[0], UiLang::En),
            QuoteDisplay {
                text: "No agent words recorded for this edit".to_string(),
                is_dim: true,
                key: Some(k.clone()),
                translated_from: None,
                showing_original: false,
                translating: true,
            }
        );
        view.groups[0].clone()
    };

    assert!(model.on_settled("c1", &k, QuoteLang::En));
    assert_eq!(
        model.quote_display(&group, UiLang::En),
        QuoteDisplay {
            text: "No agent words recorded for this edit".to_string(),
            is_dim: true,
            key: Some(k.clone()),
            translated_from: None,
            showing_original: false,
            translating: false,
        }
    );

    assert!(model.on_translated(
        "c1",
        &QuoteTranslation {
            quote_key: k.clone(),
            from: QuoteLang::Id,
            text: "Translated".to_string(),
        },
    ));
    assert_eq!(
        model.quote_display(&group, UiLang::En),
        QuoteDisplay {
            text: "Translated".to_string(),
            is_dim: false,
            key: Some(k.clone()),
            translated_from: Some(QuoteLang::Id),
            showing_original: false,
            translating: false,
        }
    );

    model.toggle_original(&k);
    assert_eq!(
        model.quote_display(&group, UiLang::En),
        QuoteDisplay {
            text: "No agent words recorded for this edit".to_string(),
            is_dim: true,
            key: Some(k),
            translated_from: Some(QuoteLang::Id),
            showing_original: true,
            translating: false,
        }
    );
}

#[test]
fn event_count_includes_steps_past_the_timeline_cap() {
    let mut card = sample_card("c-events", 1_000, Some(5_000));
    card.flow = (0..15)
        .map(|i| FlowStep {
            kind: FlowKind::Cmd,
            text: format!("cargo test step-{i}"),
            ok: true,
            exit_code: Some(0),
            dur_ms: 100,
            error: None,
            seqs: Vec::new(),
            start_ms: None,
            end_ms: None,
            cwd: None,
            tool_use_id: None,
            desc: None,
        })
        .collect();
    card.flow_more = 4;

    let (mut model, _) = DetailModel::open("c-events".to_string(), 1, None);
    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(detail) = model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(detail.timeline.len(), MAX_TIMELINE_STEPS);
    assert_eq!(detail.event_count, 19);

    // Overflow alone (empty flow with flow_more > 0) and under-cap flow are also counted.
    let mut overflow_only = sample_card("c-overflow", 1_000, Some(2_000));
    overflow_only.flow_more = 3;
    let (mut overflow_model, _) = DetailModel::open("c-overflow".to_string(), 2, None);
    overflow_model.on_detail(
        2,
        overflow_only,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        UiLang::En,
    );
    let DetailState::Ready(overflow_detail) = overflow_model.state() else {
        panic!("expected Ready state");
    };
    assert_eq!(overflow_detail.event_count, 3);
}

#[test]
fn footer_tooltip_counts_files_and_events() {
    assert_eq!(
        footer_tooltip(2, 5, UiLang::En),
        "2 files \u{00b7} 5 recorded events"
    );
    assert_eq!(
        footer_tooltip(1, 1, UiLang::En),
        "1 file \u{00b7} 1 recorded event"
    );
    assert_eq!(
        footer_tooltip(2, 5, UiLang::Id),
        "2 file \u{00b7} 5 kejadian terekam"
    );
}

#[test]
fn footer_icon_counts_and_tooltip_copy_use_the_same_numbers() {
    use crate::ui::inspector::{FileDiffLink, FooterIconCount, file_rows, footer_icon_counts};

    let mut card = sample_card("c-footer", 1_000, Some(5_000));
    // Three blocks across two distinct file paths: icon count and copy must both report 2 files.
    card.blocks = vec![
        sample_block(1, "src/a.rs", Vec::new()),
        sample_block(2, "src/a.rs", Vec::new()),
        sample_block(3, "src/b.rs", Vec::new()),
    ];
    // 15 flow steps + 4 overflow: icon count and copy must both report 19 recorded events.
    card.flow = (0..15)
        .map(|i| FlowStep {
            kind: FlowKind::Cmd,
            text: format!("step-{i}"),
            ok: true,
            exit_code: Some(0),
            dur_ms: 50,
            error: None,
            seqs: Vec::new(),
            start_ms: None,
            end_ms: None,
            cwd: None,
            tool_use_id: None,
            desc: None,
        })
        .collect();
    card.flow_more = 4;

    let (mut model, _) = DetailModel::open("c-footer".to_string(), 1, None);
    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(detail) = model.state() else {
        panic!("expected Ready state");
    };

    // Files section groups the two blocks on src/a.rs into one row while keeping both diffs reachable.
    let rows = file_rows(detail, false, UiLang::En);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].path, "src/a.rs");
    assert_eq!(
        rows[0].diffs,
        vec![
            FileDiffLink {
                seq: 1,
                label: "Diff 1".to_string(),
                tooltip: "src/a.rs".to_string(),
            },
            FileDiffLink {
                seq: 2,
                label: "Diff 2".to_string(),
                tooltip: "src/a.rs".to_string(),
            },
        ]
    );
    assert_eq!(rows[1].path, "src/b.rs");
    assert_eq!(
        rows[1].diffs,
        vec![FileDiffLink {
            seq: 3,
            label: "Diff".to_string(),
            tooltip: "src/b.rs".to_string(),
        }]
    );
    // A file with a single diff shows the bare word in both languages; Indonesian keeps "Diff".
    for lang in [UiLang::En, UiLang::Id] {
        let rows = file_rows(detail, false, lang);
        assert_eq!(rows[1].diffs.len(), 1);
        assert_eq!(rows[1].diffs[0].label, "Diff", "{lang:?}");
    }
    let stale_rows = file_rows(detail, true, UiLang::En);
    assert_eq!(stale_rows.len(), 2);
    assert!(stale_rows.iter().all(|row| row.diffs.is_empty()));

    for lang in [UiLang::En, UiLang::Id] {
        let footer = detail.footer_summary(lang);
        assert_eq!(footer.files, 2);
        assert_eq!(footer.events, 19);
        assert!(!footer.partial_files);
        assert_eq!(
            footer_icon_counts(&footer),
            [
                FooterIconCount {
                    icon: "icons/file.svg",
                    count: 2,
                },
                FooterIconCount {
                    icon: "icons/event.svg",
                    count: 19,
                },
            ]
        );
        assert_eq!(
            footer.tooltip,
            footer_tooltip(footer.files, footer.events, lang)
        );
        assert!(detail.file_count_text(lang).starts_with("2 "));
    }

    // Singular counts match in both icon values and copy.
    let mut single = sample_card("c-single", 1_000, Some(2_000));
    single.blocks = vec![sample_block(1, "src/only.rs", Vec::new())];
    single.flow = vec![FlowStep {
        kind: FlowKind::Edit,
        text: "src/only.rs".to_string(),
        ok: true,
        exit_code: None,
        dur_ms: 10,
        error: None,
        seqs: vec![1],
        start_ms: None,
        end_ms: None,
        cwd: None,
        tool_use_id: None,
        desc: None,
    }];
    let (mut single_model, _) = DetailModel::open("c-single".to_string(), 2, None);
    single_model.on_detail(2, single, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(single_detail) = single_model.state() else {
        panic!("expected Ready state");
    };
    let single_en = single_detail.footer_summary(UiLang::En);
    assert_eq!(
        footer_icon_counts(&single_en),
        [
            FooterIconCount {
                icon: "icons/file.svg",
                count: 1,
            },
            FooterIconCount {
                icon: "icons/event.svg",
                count: 1,
            },
        ]
    );
    assert_eq!(single_en.tooltip, "1 file \u{00b7} 1 recorded event");
}

#[test]
fn footer_qualifies_file_count_as_shown_when_edits_were_omitted() {
    let mut card = sample_card("c-partial", 1_000, Some(2_000));
    card.blocks = vec![
        sample_block(1, "src/a.rs", Vec::new()),
        sample_block(2, "src/b.rs", Vec::new()),
    ];
    card.more_count = 3;
    card.flow = (0..5)
        .map(|i| FlowStep {
            kind: FlowKind::Cmd,
            text: format!("step-{i}"),
            ok: true,
            exit_code: Some(0),
            dur_ms: 20,
            error: None,
            seqs: Vec::new(),
            start_ms: None,
            end_ms: None,
            cwd: None,
            tool_use_id: None,
            desc: None,
        })
        .collect();

    let (mut model, _) = DetailModel::open("c-partial".to_string(), 1, None);
    model.on_detail(1, card, Vec::new(), Vec::new(), Vec::new(), UiLang::En);
    let DetailState::Ready(detail) = model.state() else {
        panic!("expected Ready state");
    };

    let en = detail.footer_summary(UiLang::En);
    assert!(en.partial_files);
    assert_eq!(en.files, 2);
    assert_eq!(en.events, 5);
    assert_eq!(en.tooltip, "2 files shown \u{00b7} 5 recorded events");
    assert_eq!(detail.file_count_text(UiLang::En), "2 files shown");

    let id = detail.footer_summary(UiLang::Id);
    assert!(id.partial_files);
    assert_eq!(id.tooltip, "2 file ditampilkan \u{00b7} 5 kejadian terekam");
    assert_eq!(detail.file_count_text(UiLang::Id), "2 file ditampilkan");
}
