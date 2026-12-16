//! Copy for the two-lane desktop Inbox attention router, in English and Indonesian.
//!
//! Each language has its own exhaustive match, so adding a variant fails the
//! build until both English and Indonesian copy exist.

use rocky_proto::inbox::{InboxAction, RiskySeverity, RuleTriageKind};

use super::{UiLang, plural};

/// One user-visible Inbox UI string, rendered through [`inbox_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxMsg {
    NeedsAttention,
    NeedsAttentionCount { n: u32 },
    SummaryOneLine { risky: u32, triage: u32 },
    RiskyLaneTitle,
    TriageLaneTitle,
    OverflowCount { n: u32 },
    SnoozedCount { n: u32 },
    ShowSnoozed,
    HideSnoozed,
    Collapse,
    Expand,
    Refresh,
    BackToActivity,
    Loading,
    FocusEmptyTitle,
    FocusEmptyBody,
    FocusEmptySnoozedHint { n: u32 },
    LaneRiskyEmpty,
    LaneTriageEmpty,
    Severity(RiskySeverity),
    TriageKind(RuleTriageKind),
    ActionLabel(InboxAction),
    Snooze4h,
    Snooze24h,
    SnoozedBadge,
    SnoozedUntil { time: String },
    Working,
    BatchSelected { n: usize },
    BatchSelectAll,
    BatchClear,
    BatchAccept { n: usize },
    BatchRetire { n: usize },
    BatchNotUseful { n: usize },
    RetireRuleAsk { title: String },
    RetireBatchAsk { n: usize },
    RetireConfirm,
    RetireCancel,
    Retry,
    Dismiss,
    ActionFailed { reason: String },
    QueryTimedOut,
    ActionTimedOut,
    NotConnected,
    InspectorRiskyHeading,
    InspectorRuleTitle,
    InspectorFieldKind,
    InspectorFieldTier,
    InspectorFieldAnchor,
    InspectorFieldRepo,
    InspectorFieldTime,
    InspectorFieldRuleId,
    InspectorSectionStatement,
    InspectorSectionFiles,
    InspectorNoFiles,
    InspectorSectionActions,
    InspectorPromoteHint,
    RailAttentionTooltip { n: u32 },
    SidebarFocusTooltipClear,
}

#[cfg(test)]
pub(super) fn inbox_samples() -> Vec<InboxMsg> {
    vec![
        InboxMsg::NeedsAttention,
        InboxMsg::NeedsAttentionCount { n: 3 },
        InboxMsg::SummaryOneLine {
            risky: 2,
            triage: 1,
        },
        InboxMsg::SummaryOneLine {
            risky: 1,
            triage: 0,
        },
        InboxMsg::SummaryOneLine {
            risky: 0,
            triage: 2,
        },
        InboxMsg::SummaryOneLine {
            risky: 0,
            triage: 0,
        },
        InboxMsg::RiskyLaneTitle,
        InboxMsg::TriageLaneTitle,
        InboxMsg::OverflowCount { n: 4 },
        InboxMsg::SnoozedCount { n: 2 },
        InboxMsg::ShowSnoozed,
        InboxMsg::HideSnoozed,
        InboxMsg::Collapse,
        InboxMsg::Expand,
        InboxMsg::Refresh,
        InboxMsg::BackToActivity,
        InboxMsg::Loading,
        InboxMsg::FocusEmptyTitle,
        InboxMsg::FocusEmptyBody,
        InboxMsg::FocusEmptySnoozedHint { n: 2 },
        InboxMsg::LaneRiskyEmpty,
        InboxMsg::LaneTriageEmpty,
        InboxMsg::Severity(RiskySeverity::High),
        InboxMsg::Severity(RiskySeverity::Medium),
        InboxMsg::TriageKind(RuleTriageKind::Proposal),
        InboxMsg::TriageKind(RuleTriageKind::Stale),
        InboxMsg::ActionLabel(InboxAction::Acknowledge),
        InboxMsg::ActionLabel(InboxAction::Snooze),
        InboxMsg::ActionLabel(InboxAction::Accept),
        InboxMsg::ActionLabel(InboxAction::Promote),
        InboxMsg::ActionLabel(InboxAction::Retire),
        InboxMsg::ActionLabel(InboxAction::NotUseful),
        InboxMsg::Snooze4h,
        InboxMsg::Snooze24h,
        InboxMsg::SnoozedBadge,
        InboxMsg::SnoozedUntil {
            time: "16:30".into(),
        },
        InboxMsg::Working,
        InboxMsg::BatchSelected { n: 2 },
        InboxMsg::BatchSelectAll,
        InboxMsg::BatchClear,
        InboxMsg::BatchAccept { n: 2 },
        InboxMsg::BatchRetire { n: 2 },
        InboxMsg::BatchNotUseful { n: 2 },
        InboxMsg::RetireRuleAsk {
            title: "Avoid raw SQL interpolation".into(),
        },
        InboxMsg::RetireBatchAsk { n: 1 },
        InboxMsg::RetireBatchAsk { n: 3 },
        InboxMsg::RetireConfirm,
        InboxMsg::RetireCancel,
        InboxMsg::Retry,
        InboxMsg::Dismiss,
        InboxMsg::ActionFailed {
            reason: "CLI timed out".into(),
        },
        InboxMsg::QueryTimedOut,
        InboxMsg::ActionTimedOut,
        InboxMsg::NotConnected,
        InboxMsg::InspectorRiskyHeading,
        InboxMsg::InspectorRuleTitle,
        InboxMsg::InspectorFieldKind,
        InboxMsg::InspectorFieldTier,
        InboxMsg::InspectorFieldAnchor,
        InboxMsg::InspectorFieldRepo,
        InboxMsg::InspectorFieldTime,
        InboxMsg::InspectorFieldRuleId,
        InboxMsg::InspectorSectionStatement,
        InboxMsg::InspectorSectionFiles,
        InboxMsg::InspectorNoFiles,
        InboxMsg::InspectorSectionActions,
        InboxMsg::InspectorPromoteHint,
        InboxMsg::RailAttentionTooltip { n: 3 },
        InboxMsg::SidebarFocusTooltipClear,
    ]
}

pub fn inbox_text(lang: UiLang, m: &InboxMsg) -> String {
    match lang {
        UiLang::En => inbox_en(m),
        UiLang::Id => inbox_id(m),
    }
}

pub fn inbox_en(m: &InboxMsg) -> String {
    match m {
        InboxMsg::NeedsAttention => "Needs attention".to_string(),
        InboxMsg::NeedsAttentionCount { n } => format!("Needs attention ({n})"),
        InboxMsg::SummaryOneLine { risky, triage } => match (*risky, *triage) {
            (0, 0) => "No items need attention".to_string(),
            (r, 0) => format!("{r} risky {}", plural(u64::from(r), "change", "changes")),
            (0, t) => format!("{t} rule {}", plural(u64::from(t), "proposal", "proposals")),
            (r, t) => format!(
                "{r} risky {} \u{00b7} {t} rule {}",
                plural(u64::from(r), "change", "changes"),
                plural(u64::from(t), "proposal", "proposals")
            ),
        },
        InboxMsg::RiskyLaneTitle => "Risky changes".to_string(),
        InboxMsg::TriageLaneTitle => "Rule triage".to_string(),
        InboxMsg::OverflowCount { n } => format!("+{n} queued"),
        InboxMsg::SnoozedCount { n } => format!("{n} snoozed"),
        InboxMsg::ShowSnoozed => "Show snoozed".to_string(),
        InboxMsg::HideSnoozed => "Hide snoozed".to_string(),
        InboxMsg::Collapse => "Collapse".to_string(),
        InboxMsg::Expand => "Expand".to_string(),
        InboxMsg::Refresh => "Refresh".to_string(),
        InboxMsg::BackToActivity => "All activity".to_string(),
        InboxMsg::Loading => "Refreshing attention items\u{2026}".to_string(),
        InboxMsg::FocusEmptyTitle => "All clear for now".to_string(),
        InboxMsg::FocusEmptyBody => {
            "No risky changes or rule proposals need your review right now.".to_string()
        }
        InboxMsg::FocusEmptySnoozedHint { n } => format!(
            "{n} snoozed {} hidden. Turn on Show snoozed to review them.",
            plural(u64::from(*n), "item is", "items are")
        ),
        InboxMsg::LaneRiskyEmpty => "No risky changes".to_string(),
        InboxMsg::LaneTriageEmpty => "No rule proposals or stale rules".to_string(),
        InboxMsg::Severity(RiskySeverity::High) => "High".to_string(),
        InboxMsg::Severity(RiskySeverity::Medium) => "Medium".to_string(),
        InboxMsg::TriageKind(RuleTriageKind::Proposal) => "Proposal".to_string(),
        InboxMsg::TriageKind(RuleTriageKind::Stale) => "Stale".to_string(),
        InboxMsg::ActionLabel(InboxAction::Acknowledge) => "Acknowledge".to_string(),
        InboxMsg::ActionLabel(InboxAction::Snooze) => "Snooze".to_string(),
        InboxMsg::ActionLabel(InboxAction::Accept) => "Accept".to_string(),
        InboxMsg::ActionLabel(InboxAction::Promote) => "Promote".to_string(),
        InboxMsg::ActionLabel(InboxAction::Retire) => "Retire".to_string(),
        InboxMsg::ActionLabel(InboxAction::NotUseful) => "Not useful".to_string(),
        InboxMsg::Snooze4h => "Snooze 4h".to_string(),
        InboxMsg::Snooze24h => "Snooze 24h".to_string(),
        InboxMsg::SnoozedBadge => "Snoozed".to_string(),
        InboxMsg::SnoozedUntil { time } => format!("Snoozed until {time}"),
        InboxMsg::Working => "Working\u{2026}".to_string(),
        InboxMsg::BatchSelected { n } => format!("{n} selected"),
        InboxMsg::BatchSelectAll => "Select all".to_string(),
        InboxMsg::BatchClear => "Clear".to_string(),
        InboxMsg::BatchAccept { n } => format!("Accept ({n})"),
        InboxMsg::BatchRetire { n } => format!("Retire ({n})"),
        InboxMsg::BatchNotUseful { n } => format!("Not useful ({n})"),
        InboxMsg::RetireRuleAsk { title } => {
            format!("Retire \"{title}\"? This rule will be marked retired.")
        }
        InboxMsg::RetireBatchAsk { n } => {
            format!("Retire {n} {}?", plural(*n as u64, "rule", "rules"))
        }
        InboxMsg::RetireConfirm => "Retire".to_string(),
        InboxMsg::RetireCancel => "Cancel".to_string(),
        InboxMsg::Retry => "Retry".to_string(),
        InboxMsg::Dismiss => "Dismiss".to_string(),
        InboxMsg::ActionFailed { reason } => format!("Action failed: {reason}"),
        InboxMsg::QueryTimedOut => "Attention refresh timed out. Try refreshing again.".to_string(),
        InboxMsg::ActionTimedOut => "Action timed out before the daemon confirmed it.".to_string(),
        InboxMsg::NotConnected => {
            "Rocky is not connected. Reconnect to update inbox items.".to_string()
        }
        InboxMsg::InspectorRiskyHeading => "Flagged for attention".to_string(),
        InboxMsg::InspectorRuleTitle => "Rule triage".to_string(),
        InboxMsg::InspectorFieldKind => "Kind".to_string(),
        InboxMsg::InspectorFieldTier => "Tier".to_string(),
        InboxMsg::InspectorFieldAnchor => "Anchor".to_string(),
        InboxMsg::InspectorFieldRepo => "Project".to_string(),
        InboxMsg::InspectorFieldTime => "Time".to_string(),
        InboxMsg::InspectorFieldRuleId => "Rule ID".to_string(),
        InboxMsg::InspectorSectionStatement => "Rule statement".to_string(),
        InboxMsg::InspectorSectionFiles => "Anchored files".to_string(),
        InboxMsg::InspectorNoFiles => "No files attached".to_string(),
        InboxMsg::InspectorSectionActions => "Actions".to_string(),
        InboxMsg::InspectorPromoteHint => {
            "Promotes this rule into .rocky/invariants.md as a confirmed invariant.".to_string()
        }
        InboxMsg::RailAttentionTooltip { n } => format!(
            "{n} {} attention",
            plural(u64::from(*n), "item needs", "items need")
        ),
        InboxMsg::SidebarFocusTooltipClear => {
            "All clear \u{00b7} open to view snoozed items".to_string()
        }
    }
}

pub fn inbox_id(m: &InboxMsg) -> String {
    match m {
        InboxMsg::NeedsAttention => "Perlu perhatianmu".to_string(),
        InboxMsg::NeedsAttentionCount { n } => format!("Perlu perhatianmu ({n})"),
        InboxMsg::SummaryOneLine { risky, triage } => match (*risky, *triage) {
            (0, 0) => "Tidak ada item yang perlu perhatian".to_string(),
            (r, 0) => format!("{r} perubahan berisiko"),
            (0, t) => format!("{t} usulan aturan"),
            (r, t) => format!("{r} perubahan berisiko \u{00b7} {t} usulan aturan"),
        },
        InboxMsg::RiskyLaneTitle => "Perubahan Berisiko".to_string(),
        InboxMsg::TriageLaneTitle => "Triage Aturan".to_string(),
        InboxMsg::OverflowCount { n } => format!("+{n} antrean"),
        InboxMsg::SnoozedCount { n } => format!("{n} ditunda"),
        InboxMsg::ShowSnoozed => "Tampilkan yang ditunda".to_string(),
        InboxMsg::HideSnoozed => "Sembunyikan yang ditunda".to_string(),
        InboxMsg::Collapse => "Ringkas".to_string(),
        InboxMsg::Expand => "Buka".to_string(),
        InboxMsg::Refresh => "Segarkan".to_string(),
        InboxMsg::BackToActivity => "Semua aktivitas".to_string(),
        InboxMsg::Loading => "Menyegarkan item perhatian\u{2026}".to_string(),
        InboxMsg::FocusEmptyTitle => "Semua beres saat ini".to_string(),
        InboxMsg::FocusEmptyBody => {
            "Tidak ada perubahan berisiko atau usulan aturan yang perlu ditinjau.".to_string()
        }
        InboxMsg::FocusEmptySnoozedHint { n } => format!(
            "{n} item yang ditunda disembunyikan. Aktifkan Tampilkan yang ditunda untuk meninjaunya."
        ),
        InboxMsg::LaneRiskyEmpty => "Tidak ada perubahan berisiko".to_string(),
        InboxMsg::LaneTriageEmpty => "Tidak ada usulan atau aturan usang".to_string(),
        InboxMsg::Severity(RiskySeverity::High) => "Tinggi".to_string(),
        InboxMsg::Severity(RiskySeverity::Medium) => "Sedang".to_string(),
        InboxMsg::TriageKind(RuleTriageKind::Proposal) => "Usulan".to_string(),
        InboxMsg::TriageKind(RuleTriageKind::Stale) => "Usang".to_string(),
        InboxMsg::ActionLabel(InboxAction::Acknowledge) => "Tandai dibaca".to_string(),
        InboxMsg::ActionLabel(InboxAction::Snooze) => "Tunda".to_string(),
        InboxMsg::ActionLabel(InboxAction::Accept) => "Terima".to_string(),
        InboxMsg::ActionLabel(InboxAction::Promote) => "Promosikan".to_string(),
        InboxMsg::ActionLabel(InboxAction::Retire) => "Pensiunkan".to_string(),
        InboxMsg::ActionLabel(InboxAction::NotUseful) => "Kurang relevan".to_string(),
        InboxMsg::Snooze4h => "Tunda 4 jam".to_string(),
        InboxMsg::Snooze24h => "Tunda 24 jam".to_string(),
        InboxMsg::SnoozedBadge => "Ditunda".to_string(),
        InboxMsg::SnoozedUntil { time } => format!("Ditunda hingga {time}"),
        InboxMsg::Working => "Memproses\u{2026}".to_string(),
        InboxMsg::BatchSelected { n } => format!("{n} dipilih"),
        InboxMsg::BatchSelectAll => "Pilih semua".to_string(),
        InboxMsg::BatchClear => "Batal pilih".to_string(),
        InboxMsg::BatchAccept { n } => format!("Terima ({n})"),
        InboxMsg::BatchRetire { n } => format!("Pensiunkan ({n})"),
        InboxMsg::BatchNotUseful { n } => format!("Kurang relevan ({n})"),
        InboxMsg::RetireRuleAsk { title } => {
            format!("Pensiunkan \"{title}\"? Aturan ini akan ditandai pensiun.")
        }
        InboxMsg::RetireBatchAsk { n } => format!("Pensiunkan {n} aturan?"),
        InboxMsg::RetireConfirm => "Pensiunkan".to_string(),
        InboxMsg::RetireCancel => "Batal".to_string(),
        InboxMsg::Retry => "Coba lagi".to_string(),
        InboxMsg::Dismiss => "Tutup".to_string(),
        InboxMsg::ActionFailed { reason } => format!("Aksi gagal: {reason}"),
        InboxMsg::QueryTimedOut => {
            "Pembaruan item perhatian kehabisan waktu. Coba segarkan lagi.".to_string()
        }
        InboxMsg::ActionTimedOut => {
            "Aksi kehabisan waktu sebelum daemon mengonfirmasi.".to_string()
        }
        InboxMsg::NotConnected => {
            "Rocky belum terhubung. Hubungkan ulang untuk memperbarui kotak masuk.".to_string()
        }
        InboxMsg::InspectorRiskyHeading => "Ditandai perlu perhatian".to_string(),
        InboxMsg::InspectorRuleTitle => "Triage aturan".to_string(),
        InboxMsg::InspectorFieldKind => "Jenis".to_string(),
        InboxMsg::InspectorFieldTier => "Tingkat".to_string(),
        InboxMsg::InspectorFieldAnchor => "Jangkar".to_string(),
        InboxMsg::InspectorFieldRepo => "Proyek".to_string(),
        InboxMsg::InspectorFieldTime => "Waktu".to_string(),
        InboxMsg::InspectorFieldRuleId => "ID Aturan".to_string(),
        InboxMsg::InspectorSectionStatement => "Pernyataan aturan".to_string(),
        InboxMsg::InspectorSectionFiles => "File terkait".to_string(),
        InboxMsg::InspectorNoFiles => "Tidak ada file terkait".to_string(),
        InboxMsg::InspectorSectionActions => "Aksi".to_string(),
        InboxMsg::InspectorPromoteHint => {
            "Mempromosikan aturan ini ke .rocky/invariants.md sebagai invarian terkonfirmasi."
                .to_string()
        }
        InboxMsg::RailAttentionTooltip { n } => format!("{n} item perlu perhatianmu"),
        InboxMsg::SidebarFocusTooltipClear => {
            "Semua beres \u{00b7} buka untuk melihat item yang ditunda".to_string()
        }
    }
}

/// Human-readable bilingual label for deterministic Lane 1 `reason_code` values.
pub fn inbox_reason_label(lang: UiLang, code: &str) -> String {
    match (lang, code) {
        (UiLang::En, "error_handling_removed") => "Error handling removed".to_string(),
        (UiLang::Id, "error_handling_removed") => "Penanganan galat dihapus".to_string(),
        (UiLang::En, "test_weakened") => "Test weakened".to_string(),
        (UiLang::Id, "test_weakened") => "Tes dilemahkan".to_string(),
        (UiLang::En, "exported_symbol_removed") => "Exported symbol removed".to_string(),
        (UiLang::Id, "exported_symbol_removed") => "Simbol ekspor dihapus".to_string(),
        (UiLang::En, "dependency_changed") => "Dependency changed".to_string(),
        (UiLang::Id, "dependency_changed") => "Dependensi berubah".to_string(),
        (UiLang::En, "file_deleted") => "File deleted".to_string(),
        (UiLang::Id, "file_deleted") => "File dihapus".to_string(),
        (UiLang::En, "high_importance_change") => "High-impact change".to_string(),
        (UiLang::Id, "high_importance_change") => "Perubahan berdampak tinggi".to_string(),
        (_, other) => other.replace('_', " "),
    }
}

/// Human-readable bilingual label for Lane 2 rule tiers.
pub fn inbox_tier_label(lang: UiLang, tier: &str) -> String {
    match (lang, tier) {
        (UiLang::En, "test-anchored") => "Test-anchored".to_string(),
        (UiLang::Id, "test-anchored") => "Terjangkar tes".to_string(),
        (UiLang::En, "candidate") => "Candidate".to_string(),
        (UiLang::Id, "candidate") => "Kandidat".to_string(),
        (UiLang::En, "confirmed" | "T1") => "Confirmed (T1)".to_string(),
        (UiLang::Id, "confirmed" | "T1") => "Terkonfirmasi (T1)".to_string(),
        (UiLang::En, "invariant" | "T0") => "Invariant (T0)".to_string(),
        (UiLang::Id, "invariant" | "T0") => "Invarian (T0)".to_string(),
        (_, other) => other.to_string(),
    }
}

/// Human-readable bilingual label for Lane 2 anchor status values.
pub fn inbox_anchor_status_label(lang: UiLang, status: &str) -> String {
    match (lang, status) {
        (UiLang::En, "fresh" | "valid" | "anchored") => "Fresh".to_string(),
        (UiLang::Id, "fresh" | "valid" | "anchored") => "Segar".to_string(),
        (UiLang::En, "drifted") => "Drifted".to_string(),
        (UiLang::Id, "drifted") => "Bergeser".to_string(),
        (UiLang::En, "stale") => "Stale".to_string(),
        (UiLang::Id, "stale") => "Usang".to_string(),
        (UiLang::En, "missing" | "unanchored") => "Missing".to_string(),
        (UiLang::Id, "missing" | "unanchored") => "Hilang".to_string(),
        (_, other) => other.to_string(),
    }
}
