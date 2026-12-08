//! Wire types for the two-lane desktop Inbox attention router.

use serde::{Deserialize, Serialize};

/// Hard display cap for Lane 1 (risky change items).
pub const INBOX_RISKY_CAP: u8 = 3;

/// Hard display cap for Lane 2 (rule triage items).
pub const INBOX_TRIAGE_CAP: u8 = 2;

/// Maximum number of item ids accepted by a single batch triage action.
pub const INBOX_BATCH_MAX: usize = 20;

/// Which isolated lane an inbox item belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxLane {
    RiskyChange,
    RuleTriage,
}

/// Deterministic severity tier for a risky change item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskySeverity {
    High,
    Medium,
}

/// Whether a rule triage item is a pending proposal or a stale rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleTriageKind {
    Proposal,
    Stale,
}

/// User actions supported by the inbox attention router.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxAction {
    Acknowledge,
    Snooze,
    Accept,
    Promote,
    Retire,
    NotUseful,
}

/// One deterministic risky change surfaced in Lane 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskyChangeItem {
    pub id: String,
    pub repo_key: String,
    pub repo_name: String,
    pub session_id: String,
    pub card_id: String,
    pub title: String,
    pub reason_code: String,
    pub reason_summary: String,
    pub severity: RiskySeverity,
    pub affected_paths: Vec<String>,
    pub created_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until_ms: Option<u64>,
    pub available_actions: Vec<InboxAction>,
}

/// One pending rule proposal or stale rule surfaced in Lane 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTriageItem {
    pub id: String,
    pub rule_id: String,
    pub repo_key: String,
    pub repo_name: String,
    pub kind: RuleTriageKind,
    pub tier: String,
    pub anchor_status: String,
    pub statement: String,
    pub files: Vec<String>,
    pub created_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snoozed_until_ms: Option<u64>,
    pub available_actions: Vec<InboxAction>,
}

/// Bounded Lane 1 payload returned in `ServerMsg::InboxSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskyChangeLane {
    pub cap: u8,
    pub items: Vec<RiskyChangeItem>,
    pub overflow_count: u32,
    pub snoozed_count: u32,
}

impl Default for RiskyChangeLane {
    fn default() -> Self {
        Self {
            cap: INBOX_RISKY_CAP,
            items: Vec::new(),
            overflow_count: 0,
            snoozed_count: 0,
        }
    }
}

/// Bounded Lane 2 payload returned in `ServerMsg::InboxSnapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTriageLane {
    pub cap: u8,
    pub items: Vec<RuleTriageItem>,
    pub overflow_count: u32,
    pub snoozed_count: u32,
    pub batchable: bool,
}

impl Default for RuleTriageLane {
    fn default() -> Self {
        Self {
            cap: INBOX_TRIAGE_CAP,
            items: Vec::new(),
            overflow_count: 0,
            snoozed_count: 0,
            batchable: true,
        }
    }
}

/// Lightweight badge summary broadcast in `ServerMsg::Snapshot` and `ServerMsg::InboxUpdated`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxSummary {
    pub revision: u64,
    pub risky_count: u32,
    pub triage_count: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enums_serialize_as_snake_case() {
        assert_eq!(
            serde_json::to_string(&InboxLane::RiskyChange).unwrap(),
            "\"risky_change\""
        );
        assert_eq!(
            serde_json::to_string(&InboxLane::RuleTriage).unwrap(),
            "\"rule_triage\""
        );
        assert_eq!(
            serde_json::to_string(&RiskySeverity::High).unwrap(),
            "\"high\""
        );
        assert_eq!(
            serde_json::to_string(&RiskySeverity::Medium).unwrap(),
            "\"medium\""
        );
        assert_eq!(
            serde_json::to_string(&RuleTriageKind::Proposal).unwrap(),
            "\"proposal\""
        );
        assert_eq!(
            serde_json::to_string(&RuleTriageKind::Stale).unwrap(),
            "\"stale\""
        );
        for (action, expected) in [
            (InboxAction::Acknowledge, "acknowledge"),
            (InboxAction::Snooze, "snooze"),
            (InboxAction::Accept, "accept"),
            (InboxAction::Promote, "promote"),
            (InboxAction::Retire, "retire"),
            (InboxAction::NotUseful, "not_useful"),
        ] {
            assert_eq!(
                serde_json::to_string(&action).unwrap(),
                format!("\"{expected}\"")
            );
        }
    }

    #[test]
    fn defaults_preserve_lane_caps_and_batchable_flag() {
        let risky = RiskyChangeLane::default();
        assert_eq!(risky.cap, INBOX_RISKY_CAP);
        assert_eq!(risky.cap, 3);
        assert!(risky.items.is_empty());

        let triage = RuleTriageLane::default();
        assert_eq!(triage.cap, INBOX_TRIAGE_CAP);
        assert_eq!(triage.cap, 2);
        assert!(triage.batchable);
        assert!(triage.items.is_empty());

        assert_eq!(
            InboxSummary::default(),
            InboxSummary {
                revision: 0,
                risky_count: 0,
                triage_count: 0,
            }
        );
    }

    #[test]
    fn snoozed_until_ms_is_omitted_when_none() {
        let item = RiskyChangeItem {
            id: "risky:c1".into(),
            repo_key: "/repo".into(),
            repo_name: "repo".into(),
            session_id: "s1".into(),
            card_id: "c1".into(),
            title: "Refactor auth".into(),
            reason_code: "error_handling_removed".into(),
            reason_summary: "Removed error handling in src/auth.ts.".into(),
            severity: RiskySeverity::High,
            affected_paths: vec!["src/auth.ts".into()],
            created_ms: 1_000,
            snoozed_until_ms: None,
            available_actions: vec![
                InboxAction::Acknowledge,
                InboxAction::Snooze,
                InboxAction::NotUseful,
            ],
        };
        let wire = serde_json::to_string(&item).unwrap();
        assert!(!wire.contains("snoozed_until_ms"), "{wire}");
        assert_eq!(
            serde_json::from_str::<RiskyChangeItem>(&wire).unwrap(),
            item
        );
    }
}
