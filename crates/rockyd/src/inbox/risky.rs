//! Deterministic Lane 1 (`risky_changes`) attention router.
//!
//! Evaluates recent change cards strictly from structured labels and block importance
//! with zero opaque scores.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use rocky_proto::cards::{Block, Card, Importance, Label, PromptKind, classify_prompt};
use rocky_proto::inbox::{
    INBOX_RISKY_CAP, InboxAction, InboxLane, RiskyChangeItem, RiskyChangeLane, RiskySeverity,
};
use rocky_proto::paths::canonical_path;

use super::state_store::FoldedInboxState;

/// Recent window scanned for Lane 1 risky cards (7 days).
pub const RISKY_WINDOW_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Maximum recent cards scanned per query.
pub const RISKY_SCAN_LIMIT: usize = 200;

/// Maximum affected file paths carried on one `RiskyChangeItem`.
pub const MAX_AFFECTED_PATHS: usize = 8;

/// Maximum character count for a card title surfaced in Lane 1.
const MAX_TITLE_CHARS: usize = 120;

/// Result of deterministic card classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RiskyMatch {
    pub reason_code: &'static str,
    pub reason_summary: String,
    pub severity: RiskySeverity,
    pub affected_paths: Vec<String>,
}

struct BlockTrigger {
    priority: u8,
    reason_code: &'static str,
    reason_summary: String,
    severity: RiskySeverity,
    path: String,
}

/// Evaluates one change card against deterministic Lane 1 priority rules.
pub fn classify_card(card: &Card) -> Option<RiskyMatch> {
    let mut best: Option<BlockTrigger> = None;
    let mut triggering_paths: Vec<String> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();

    for block in &card.blocks {
        let Some(trigger) = classify_block(block) else {
            continue;
        };
        if !trigger.path.is_empty() && seen_paths.insert(trigger.path.clone()) {
            triggering_paths.push(trigger.path.clone());
        }
        if best
            .as_ref()
            .is_none_or(|cur| trigger.priority < cur.priority)
        {
            best = Some(trigger);
        }
    }

    let winner = best?;
    let mut affected_paths = Vec::with_capacity(triggering_paths.len().min(MAX_AFFECTED_PATHS));
    if !winner.path.is_empty() {
        affected_paths.push(winner.path.clone());
    }
    for path in triggering_paths {
        if affected_paths.len() >= MAX_AFFECTED_PATHS {
            break;
        }
        if !affected_paths.contains(&path) {
            affected_paths.push(path);
        }
    }

    Some(RiskyMatch {
        reason_code: winner.reason_code,
        reason_summary: winner.reason_summary,
        severity: winner.severity,
        affected_paths,
    })
}

fn classify_block(block: &Block) -> Option<BlockTrigger> {
    let path = block.path.trim().to_string();
    let path_display = if path.is_empty() {
        "a changed file"
    } else {
        path.as_str()
    };
    let symbol_label = format_symbol(block);
    let mut best: Option<BlockTrigger> = None;

    for label in &block.labels {
        let candidate = match label {
            Label::ErrorHandlingRemoved {} => {
                let summary = match &symbol_label {
                    Some(sym) => format!("Removed error handling in {sym} ({path_display})."),
                    None => format!("Removed error handling in {path_display}."),
                };
                Some((1u8, "error_handling_removed", RiskySeverity::High, summary))
            }
            Label::TestSkipped { name } => {
                let summary = if name.trim().is_empty() {
                    format!("Skipped a test in {path_display}.")
                } else {
                    format!("Skipped test {} in {path_display}.", name.trim())
                };
                Some((2u8, "test_weakened", RiskySeverity::High, summary))
            }
            Label::TestRemoved { name } => {
                let summary = if name.trim().is_empty() {
                    format!("Removed a test in {path_display}.")
                } else {
                    format!("Removed test {} in {path_display}.", name.trim())
                };
                Some((2u8, "test_weakened", RiskySeverity::High, summary))
            }
            Label::TestOnly { name } => {
                let summary = if name.trim().is_empty() {
                    format!("Restricted test execution with only in {path_display}.")
                } else {
                    format!(
                        "Restricted test execution with only on {} in {path_display}.",
                        name.trim()
                    )
                };
                Some((2u8, "test_weakened", RiskySeverity::High, summary))
            }
            Label::SymbolRemoved {} if block.symbol.as_ref().is_some_and(|sym| sym.exported) => {
                let summary = match &symbol_label {
                    Some(sym) => format!("Removed exported symbol {sym} from {path_display}."),
                    None => format!("Removed exported symbol from {path_display}."),
                };
                Some((3u8, "exported_symbol_removed", RiskySeverity::High, summary))
            }
            Label::DepAdded { name, version } => {
                let dep = name.trim();
                let ver = version.trim();
                let summary = if dep.is_empty() {
                    format!("Added a dependency in {path_display}.")
                } else if ver.is_empty() {
                    format!("Added dependency {dep} in {path_display}.")
                } else {
                    format!("Added dependency {dep} ({ver}) in {path_display}.")
                };
                Some((4u8, "dependency_changed", RiskySeverity::Medium, summary))
            }
            Label::DepRemoved { name } => {
                let dep = name.trim();
                let summary = if dep.is_empty() {
                    format!("Removed a dependency in {path_display}.")
                } else {
                    format!("Removed dependency {dep} in {path_display}.")
                };
                Some((4u8, "dependency_changed", RiskySeverity::Medium, summary))
            }
            Label::FileDeleted {} => Some((
                5u8,
                "file_deleted",
                RiskySeverity::Medium,
                format!("Deleted file {path_display}."),
            )),
            _ => None,
        };

        if let Some((priority, reason_code, severity, reason_summary)) = candidate
            && best.as_ref().is_none_or(|cur| priority < cur.priority)
        {
            best = Some(BlockTrigger {
                priority,
                reason_code,
                reason_summary,
                severity,
                path: path.clone(),
            });
        }
    }

    if best.is_none() && block.importance == Importance::High {
        let summary = match &symbol_label {
            Some(sym) => format!("High-impact change to {sym} in {path_display}."),
            None => format!("High-impact change in {path_display}."),
        };
        best = Some(BlockTrigger {
            priority: 6,
            reason_code: "high_importance_change",
            reason_summary: summary,
            severity: RiskySeverity::Medium,
            path,
        });
    }

    best
}

fn format_symbol(block: &Block) -> Option<String> {
    let sym = block.symbol.as_ref()?;
    let name = sym.name.trim();
    if name.is_empty() {
        return None;
    }
    match sym
        .container
        .as_deref()
        .map(str::trim)
        .filter(|c| !c.is_empty())
    {
        Some(container) => Some(format!("{container}.{name}")),
        None => Some(name.to_string()),
    }
}

/// Stable Lane 1 item identifier derived from a card id.
pub fn risky_item_id(card_id: &str) -> String {
    format!("risky:{card_id}")
}

/// Canonical repository key for a card.
pub fn card_repo_key(card: &Card) -> String {
    let root = card.main_root.as_deref().unwrap_or(card.root.as_str());
    let key = canonical_path(root, cfg!(windows));
    if key.is_empty() {
        card.repo_id.clone()
    } else {
        key
    }
}

/// Human-readable repository basename for display in inbox items.
pub fn repo_display_name(root: &str) -> String {
    let trimmed = root.trim_end_matches(['/', '\\']);
    Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace")
        .to_string()
}

fn card_matches_repo_filter(card: &Card, filter: &str) -> bool {
    let canonical_filter = canonical_path(filter, cfg!(windows));
    if canonical_filter.is_empty() {
        return true;
    }
    if card.repo_id == filter {
        return true;
    }
    if canonical_path(&card.root, cfg!(windows)) == canonical_filter {
        return true;
    }
    card.main_root
        .as_deref()
        .is_some_and(|main| canonical_path(main, cfg!(windows)) == canonical_filter)
}

fn card_title(card: &Card, affected_paths: &[String]) -> String {
    let raw = match classify_prompt(&card.prompt) {
        PromptKind::TaskNotification => "Background task update".to_string(),
        PromptKind::CrossSession => "Cross-session update".to_string(),
        PromptKind::SlashCommand { name, args } => {
            if args.is_empty() {
                name
            } else {
                format!("{name} {args}")
            }
        }
        PromptKind::Plain => card
            .prompt
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_string(),
    };
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let base = if !collapsed.is_empty() {
        collapsed
    } else if let Some(first_path) = affected_paths.first() {
        format!("Change in {first_path}")
    } else {
        "Agent change".to_string()
    };
    truncate_chars(&base, MAX_TITLE_CHARS)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('\u{2026}');
    out
}

/// Builds Lane 1 from recent cards and local inbox state.
///
/// Returns `(lane, active_unsnoozed_count, reason_codes_by_item_id)`.
pub fn build_risky_lane(
    cards: &[Card],
    state: &FoldedInboxState,
    repo_key_filter: Option<&str>,
    include_snoozed: bool,
    now_ms: u64,
) -> (RiskyChangeLane, u32, HashMap<String, String>) {
    let cutoff = now_ms.saturating_sub(RISKY_WINDOW_MS);

    // Deduplicate by card_id, keeping the highest rev.
    let mut latest_by_id: HashMap<&str, &Card> = HashMap::new();
    for card in cards {
        match latest_by_id.get_mut(card.card_id.as_str()) {
            Some(existing) if card.rev >= existing.rev => *existing = card,
            Some(_) => {}
            None => {
                latest_by_id.insert(card.card_id.as_str(), card);
            }
        }
    }

    let mut candidates: Vec<RiskyChangeItem> = Vec::new();
    let mut reason_codes: HashMap<String, String> = HashMap::new();
    let mut snoozed_count: u32 = 0;
    let mut active_unsnoozed_count: u32 = 0;

    for card in latest_by_id.into_values() {
        let created_ms = card.ended_ms.unwrap_or(card.started_ms);
        if created_ms < cutoff {
            continue;
        }
        if let Some(filter) = repo_key_filter
            && !card_matches_repo_filter(card, filter)
        {
            continue;
        }
        let Some(matched) = classify_card(card) else {
            continue;
        };

        let item_id = risky_item_id(&card.card_id);
        reason_codes.insert(item_id.clone(), matched.reason_code.to_string());

        if state.is_dismissed(InboxLane::RiskyChange, &item_id) {
            continue;
        }
        let active_snooze = state.active_snooze_until(InboxLane::RiskyChange, &item_id, now_ms);
        if active_snooze.is_some() {
            snoozed_count += 1;
            if !include_snoozed {
                continue;
            }
        } else {
            active_unsnoozed_count += 1;
        }

        let display_root = card.main_root.as_deref().unwrap_or(&card.root);
        let title = card_title(card, &matched.affected_paths);
        candidates.push(RiskyChangeItem {
            id: item_id,
            repo_key: card_repo_key(card),
            repo_name: repo_display_name(display_root),
            session_id: card.session_id.clone(),
            card_id: card.card_id.clone(),
            title,
            reason_code: matched.reason_code.to_string(),
            reason_summary: matched.reason_summary,
            severity: matched.severity,
            affected_paths: matched.affected_paths,
            created_ms,
            snoozed_until_ms: active_snooze,
            available_actions: vec![
                InboxAction::Acknowledge,
                InboxAction::Snooze,
                InboxAction::NotUseful,
            ],
        });
    }

    candidates.sort_by(|a, b| {
        (
            a.snoozed_until_ms.is_some(),
            a.severity,
            Reverse(a.created_ms),
            Reverse(a.card_id.as_str()),
        )
            .cmp(&(
                b.snoozed_until_ms.is_some(),
                b.severity,
                Reverse(b.created_ms),
                Reverse(b.card_id.as_str()),
            ))
    });

    let cap = INBOX_RISKY_CAP as usize;
    let overflow_count = candidates.len().saturating_sub(cap) as u32;
    candidates.truncate(cap);

    let lane = RiskyChangeLane {
        cap: INBOX_RISKY_CAP,
        items: candidates,
        overflow_count,
        snoozed_count,
    };
    (lane, active_unsnoozed_count, reason_codes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::state_store::{INBOX_STATE_VERSION, InboxStateRecord};
    use rocky_proto::cards::{
        BlockSymbol, BlockVia, CARD_VERSION, CardStatus, Coverage, CoverageState, SymbolKind,
    };

    fn make_block(
        seq: u32,
        path: &str,
        labels: Vec<Label>,
        importance: Importance,
        exported_symbol: Option<&str>,
    ) -> Block {
        Block {
            seq,
            path: path.into(),
            symbol: exported_symbol.map(|name| BlockSymbol {
                kind: SymbolKind::Function,
                name: name.into(),
                container: None,
                exported: true,
                nth: 0,
            }),
            labels,
            importance,
            via: BlockVia::Edit,
            tool_use_ids: Vec::new(),
            bash: None,
            before: None,
            after: None,
            recorded: true,
            line: Some(10),
            added: Some(1),
            removed: Some(1),
            quote: None,
        }
    }

    fn make_card(card_id: &str, root: &str, ended_ms: u64, blocks: Vec<Block>) -> Card {
        Card {
            v: CARD_VERSION,
            card_id: card_id.into(),
            rev: 1,
            repo_id: "r1".into(),
            root: root.into(),
            main_root: Some(root.into()),
            branch: Some("main".into()),
            session_id: "sess-1".into(),
            agent_id: String::new(),
            agent_type: "claude".into(),
            parent_card_id: None,
            started_ms: ended_ms.saturating_sub(1_000),
            ended_ms: Some(ended_ms),
            status: CardStatus::Done,
            prompt: format!("Prompt for {card_id}"),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks,
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
        }
    }

    #[test]
    fn deterministic_trigger_priority_and_ranking_cap() {
        let now = 1_800_000_000_000;
        let cards = vec![
            // Priority 6: high importance only -> Medium
            make_card(
                "c-imp",
                "/work/alpha",
                now - 1_000,
                vec![make_block(
                    1,
                    "src/core.rs",
                    vec![Label::BodyChanged {}],
                    Importance::High,
                    Some("process"),
                )],
            ),
            // Priority 5: file deleted -> Medium
            make_card(
                "c-del",
                "/work/alpha",
                now - 2_000,
                vec![make_block(
                    1,
                    "src/legacy.rs",
                    vec![Label::FileDeleted {}],
                    Importance::Medium,
                    None,
                )],
            ),
            // Priority 4: dep added -> Medium
            make_card(
                "c-dep",
                "/work/alpha",
                now - 3_000,
                vec![make_block(
                    1,
                    "Cargo.toml",
                    vec![Label::DepAdded {
                        name: "serde".into(),
                        version: "1.0".into(),
                    }],
                    Importance::Medium,
                    None,
                )],
            ),
            // Priority 3: exported symbol removed -> High
            make_card(
                "c-sym",
                "/work/alpha",
                now - 4_000,
                vec![make_block(
                    1,
                    "src/api.rs",
                    vec![Label::SymbolRemoved {}],
                    Importance::Medium,
                    Some("verifyToken"),
                )],
            ),
            // Priority 2: test skipped -> High (newer than c-sym)
            make_card(
                "c-test",
                "/work/alpha",
                now - 2_500,
                vec![make_block(
                    1,
                    "src/auth.test.ts",
                    vec![Label::TestSkipped {
                        name: "rejects expired token".into(),
                    }],
                    Importance::Medium,
                    None,
                )],
            ),
            // Priority 1 + 4 in same card -> Priority 1 wins ("error_handling_removed")
            make_card(
                "c-err",
                "/work/alpha",
                now - 5_000,
                vec![
                    make_block(
                        1,
                        "Cargo.toml",
                        vec![Label::DepRemoved { name: "old".into() }],
                        Importance::Medium,
                        None,
                    ),
                    make_block(
                        2,
                        "src/auth.rs",
                        vec![Label::ErrorHandlingRemoved {}],
                        Importance::Medium,
                        Some("login"),
                    ),
                ],
            ),
            // Non-risky card -> excluded
            make_card(
                "c-safe",
                "/work/alpha",
                now - 500,
                vec![make_block(
                    1,
                    "src/readme.rs",
                    vec![Label::FormatOnly {}],
                    Importance::Low,
                    None,
                )],
            ),
            // Non-exported SymbolRemoved -> not exported_symbol_removed, excluded
            make_card(
                "c-priv-sym",
                "/work/alpha",
                now - 600,
                vec![Block {
                    symbol: Some(BlockSymbol {
                        kind: SymbolKind::Function,
                        name: "helper".into(),
                        container: None,
                        exported: false,
                        nth: 0,
                    }),
                    ..make_block(
                        1,
                        "src/internal.rs",
                        vec![Label::SymbolRemoved {}],
                        Importance::Low,
                        None,
                    )
                }],
            ),
        ];

        let state = FoldedInboxState::default();
        let (lane, active_count, _) = build_risky_lane(&cards, &state, None, false, now);
        assert_eq!(lane.cap, INBOX_RISKY_CAP);
        assert_eq!(lane.items.len(), 3);
        assert_eq!(active_count, 6);
        assert_eq!(lane.overflow_count, 3);
        assert_eq!(lane.snoozed_count, 0);

        // High severity items first, newest created_ms first: c-test (-2500), c-sym (-4000), c-err (-5000).
        let ids: Vec<&str> = lane.items.iter().map(|i| i.card_id.as_str()).collect();
        assert_eq!(ids, vec!["c-test", "c-sym", "c-err"]);
        assert_eq!(lane.items[0].reason_code, "test_weakened");
        assert_eq!(lane.items[1].reason_code, "exported_symbol_removed");
        assert_eq!(lane.items[2].reason_code, "error_handling_removed");
        assert_eq!(
            lane.items[2].affected_paths,
            vec!["src/auth.rs", "Cargo.toml"]
        );
        assert_eq!(
            lane.items[2].reason_summary,
            "Removed error handling in login (src/auth.rs)."
        );
    }

    #[test]
    fn snoozed_and_dismissed_cards_are_filtered_and_resurface_on_expiry() {
        let now = 1_800_000_000_000;
        let card = make_card(
            "c1",
            "/work/alpha",
            now - 1_000,
            vec![make_block(
                1,
                "src/auth.rs",
                vec![Label::ErrorHandlingRemoved {}],
                Importance::High,
                None,
            )],
        );
        let mut state = FoldedInboxState::default();
        state.apply(&InboxStateRecord {
            v: INBOX_STATE_VERSION,
            ts_ms: now - 500,
            item_id: "risky:c1".into(),
            lane: InboxLane::RiskyChange,
            action: InboxAction::Snooze,
            reason_code: Some("error_handling_removed".into()),
            snoozed_until_ms: Some(now + 60_000),
            reason: None,
        });

        let (hidden, active, _) =
            build_risky_lane(std::slice::from_ref(&card), &state, None, false, now);
        assert!(hidden.items.is_empty());
        assert_eq!(active, 0);
        assert_eq!(hidden.snoozed_count, 1);

        let (shown_snoozed, active_s, _) =
            build_risky_lane(std::slice::from_ref(&card), &state, None, true, now);
        assert_eq!(shown_snoozed.items.len(), 1);
        assert_eq!(shown_snoozed.items[0].snoozed_until_ms, Some(now + 60_000));
        assert_eq!(active_s, 0);
        assert_eq!(shown_snoozed.snoozed_count, 1);

        // After expiry, resurfaces automatically without include_snoozed.
        let (resurfaced, active_after, _) =
            build_risky_lane(&[card], &state, None, false, now + 60_000);
        assert_eq!(resurfaced.items.len(), 1);
        assert_eq!(resurfaced.items[0].snoozed_until_ms, None);
        assert_eq!(active_after, 1);
        assert_eq!(resurfaced.snoozed_count, 0);
    }
}
