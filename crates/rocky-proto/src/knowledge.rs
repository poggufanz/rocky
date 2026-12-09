//! Shared wire types for the Knowledge Explorer (`rules`, `invariants`, `attempts`, `memory`).

use serde::{Deserialize, Serialize};

pub use crate::pipe::AttemptOutcome;

pub const KNOWLEDGE_LIMIT_DEFAULT: u32 = 30;
pub const KNOWLEDGE_LIMIT_MAX: u32 = 50;
pub const KNOWLEDGE_EXCERPT_MAX_CHARS: usize = 240;
pub const KNOWLEDGE_BODY_MAX_BYTES: usize = 16 * 1024;
pub const KNOWLEDGE_WIRE_CAP: usize = 56 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeKind {
    Rules,
    Invariants,
    Attempts,
    Memory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeStatusFilter {
    #[default]
    All,
    Active,
    NeedsReview,
    Stale,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeAction {
    Accept,
    Promote,
    Retire,
    NotUseful,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptKeyStrength {
    Output,
    Command,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptChangeState {
    Observed,
    Testimony,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeAttemptMeta {
    pub attempt_count: u32,
    pub latest_outcome: AttemptOutcome,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
    pub primary_cmd: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeAttemptRow {
    pub failure_id: String,
    pub ts_ms: u64,
    pub cmd: String,
    #[serde(default)]
    pub same_as_primary_cmd: bool,
    pub outcome: AttemptOutcome,
    pub change_state: AttemptChangeState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub change_files: Vec<String>,
    #[serde(default)]
    pub change_more: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeAttemptGroup {
    pub problem_id: String,
    pub key_strength: AttemptKeyStrength,
    pub primary_cmd: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signature: Vec<String>,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
    pub total_attempts: u32,
    pub latest_outcome: AttemptOutcome,
    #[serde(default)]
    pub truncated_attempts: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<KnowledgeAttemptRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeItem {
    pub id: String,
    pub kind: KnowledgeKind,
    pub repo_key: String,
    pub repo_name: String,
    pub title: String,
    pub excerpt: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    pub created_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<u64>,
    #[serde(
        default,
        rename = "attemptMeta",
        skip_serializing_if = "Option::is_none"
    )]
    pub attempt_meta: Option<KnowledgeAttemptMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeCitation {
    pub file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeDetail {
    pub id: String,
    pub kind: KnowledgeKind,
    pub repo_key: String,
    pub repo_name: String,
    pub title: String,
    pub body: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor_status: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub citations: Vec<KnowledgeCitation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_actions: Vec<KnowledgeAction>,
    pub created_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ms: Option<u64>,
    #[serde(
        default,
        rename = "attemptGroup",
        skip_serializing_if = "Option::is_none"
    )]
    pub attempt_group: Option<KnowledgeAttemptGroup>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knowledge_attempt_node_cli_json_roundtrip() {
        // Exact JSON shape emitted by `src/commands/knowledge.ts` (`list` and `detail`).
        let item_json = serde_json::json!({
            "id": "prob-abc123",
            "kind": "attempts",
            "repo_key": "c:/work/rocky",
            "repo_name": "rocky",
            "title": "Error: cache overflow",
            "excerpt": "3 attempts · no_later_run · npm test",
            "status": "failed",
            "tier": null,
            "files": ["src/cache.ts"],
            "created_ms": 1_700_000_000_000u64,
            "updated_ms": 1_700_000_004_200u64,
            "attemptMeta": {
                "attemptCount": 3,
                "latestOutcome": "no_later_run",
                "firstSeenMs": 1_700_000_000_000u64,
                "lastSeenMs": 1_700_000_004_200u64,
                "primaryCmd": "npm test"
            }
        });

        let item: KnowledgeItem =
            serde_json::from_value(item_json.clone()).expect("deserialize KnowledgeItem");
        let meta = item.attempt_meta.as_ref().expect("attempt_meta present");
        assert_eq!(meta.attempt_count, 3);
        assert_eq!(meta.latest_outcome, AttemptOutcome::NoLaterRun);
        assert_eq!(meta.primary_cmd, "npm test");

        let reserialized_item = serde_json::to_value(&item).expect("serialize KnowledgeItem");
        assert_eq!(reserialized_item["attemptMeta"], item_json["attemptMeta"]);

        let detail_json = serde_json::json!({
            "id": "prob-abc123",
            "kind": "attempts",
            "repo_key": "c:/work/rocky",
            "repo_name": "rocky",
            "title": "Error: cache overflow",
            "body": "Signature:\n  Error: cache overflow\nAttempts (3):\n- row",
            "status": "failed",
            "tier": null,
            "anchor_status": null,
            "files": ["src/cache.ts"],
            "symbols": [],
            "citations": [],
            "allowed_actions": [],
            "created_ms": 1_700_000_000_000u64,
            "updated_ms": 1_700_000_004_200u64,
            "attemptGroup": {
                "problemId": "prob-abc123",
                "keyStrength": "output",
                "primaryCmd": "npm test",
                "signature": ["Error: cache overflow"],
                "firstSeenMs": 1_700_000_000_000u64,
                "lastSeenMs": 1_700_000_004_200u64,
                "totalAttempts": 3,
                "latestOutcome": "no_later_run",
                "truncatedAttempts": 0,
                "attempts": [
                    {
                        "failureId": "fail-1",
                        "tsMs": 1_700_000_000_000u64,
                        "cmd": "npm test",
                        "sameAsPrimaryCmd": true,
                        "outcome": "same_failure",
                        "changeState": "unknown",
                        "changeFiles": [],
                        "changeMore": 0
                    },
                    {
                        "failureId": "fail-2",
                        "tsMs": 1_700_000_004_200u64,
                        "cmd": "npm test -- --run",
                        "sameAsPrimaryCmd": false,
                        "outcome": "no_later_run",
                        "changeState": "observed",
                        "changeFiles": ["src/cache.ts"],
                        "changeMore": 1,
                        "cardId": "card-1"
                    }
                ]
            }
        });

        let detail: KnowledgeDetail =
            serde_json::from_value(detail_json).expect("deserialize KnowledgeDetail");
        let group = detail
            .attempt_group
            .as_ref()
            .expect("attempt_group present");
        assert_eq!(group.problem_id, "prob-abc123");
        assert_eq!(group.key_strength, AttemptKeyStrength::Output);
        assert_eq!(group.total_attempts, 3);
        assert_eq!(group.latest_outcome, AttemptOutcome::NoLaterRun);
        assert_eq!(group.attempts.len(), 2);
        assert_eq!(group.attempts[0].outcome, AttemptOutcome::SameFailure);
        assert_eq!(group.attempts[0].change_state, AttemptChangeState::Unknown);
        assert!(group.attempts[0].same_as_primary_cmd);
        assert_eq!(group.attempts[1].change_state, AttemptChangeState::Observed);
        assert_eq!(group.attempts[1].card_id.as_deref(), Some("card-1"));
        assert!(!group.attempts[1].same_as_primary_cmd);

        let reserialized_detail = serde_json::to_value(&detail).expect("serialize KnowledgeDetail");
        let back: KnowledgeDetail =
            serde_json::from_value(reserialized_detail).expect("round-trip KnowledgeDetail");
        assert_eq!(back, detail);
    }

    #[test]
    fn legacy_knowledge_json_without_attempt_fields_deserializes() {
        let legacy_item = serde_json::json!({
            "id": "rat-1",
            "kind": "rules",
            "repo_key": "c:/work/rocky",
            "repo_name": "rocky",
            "title": "Rule",
            "excerpt": "Excerpt",
            "status": "active",
            "created_ms": 1_000u64
        });
        let item: KnowledgeItem = serde_json::from_value(legacy_item).expect("legacy item");
        assert_eq!(item.attempt_meta, None);
        let v = serde_json::to_value(&item).expect("serialize legacy item");
        assert!(!v.as_object().unwrap().contains_key("attemptMeta"));

        let legacy_detail = serde_json::json!({
            "id": "rat-1",
            "kind": "rules",
            "repo_key": "c:/work/rocky",
            "repo_name": "rocky",
            "title": "Rule",
            "body": "Body",
            "status": "active",
            "created_ms": 1_000u64
        });
        let detail: KnowledgeDetail = serde_json::from_value(legacy_detail).expect("legacy detail");
        assert_eq!(detail.attempt_group, None);
        let dv = serde_json::to_value(&detail).expect("serialize legacy detail");
        assert!(!dv.as_object().unwrap().contains_key("attemptGroup"));
    }
}
