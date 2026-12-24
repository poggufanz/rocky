//! Copy for the Knowledge Explorer (`Tab::Knowledge`) and v11 Desk Settings
//! (Interactive Syntax Packs, AI & Decision Engine, Watch & Check), in English and Indonesian.
//!
//! Each language has its own exhaustive match, so adding a variant fails the
//! build until both English and Indonesian copy exist.

use rocky_proto::knowledge::{KnowledgeAction, KnowledgeKind, KnowledgeStatusFilter};

use super::{UiLang, plural};

/// One user-visible Knowledge Explorer or v11 Settings string, rendered through [`knowledge_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnowledgeMsg {
    // Categories
    CategoryHeading,
    Kind(KnowledgeKind),
    StatusFilter(KnowledgeStatusFilter),
    StatusBadge(String),

    // Subbar & search
    SearchPlaceholder,
    ClearSearch,
    Refresh,

    // List states
    Loading,
    LoadingMore,
    LoadMore,
    EmptyTitle,
    EmptyBody,
    EmptySearchBody,
    NotConnected,
    TimedOut,
    Failed {
        reason: String,
    },
    Retry,
    Dismiss,

    // Inspector
    InspectorTitle,
    InspectorEmptyTitle,
    InspectorEmptyBody,
    InspectorLoading,
    InspectorFieldKind,
    InspectorFieldStatus,
    InspectorFieldTier,
    InspectorFieldAnchor,
    InspectorFieldRepo,
    InspectorFieldCreated,
    InspectorFieldUpdated,
    InspectorSectionBody,
    InspectorSectionFiles,
    InspectorSectionSymbols,
    InspectorSectionCitations,
    InspectorSectionActions,
    InspectorNoFiles,
    ActionLabel(KnowledgeAction),
    ActionWorking,

    // Attempt History (structured attempt group)
    AttemptExcerpt {
        count: u32,
        outcome: String,
        cmd: String,
    },
    AttemptRange {
        count: u32,
        span: String,
        last: String,
    },
    AttemptEarlier {
        n: u32,
    },
    ShowAttempts {
        n: u32,
    },
    HideAttempts,
    CopyCommand,
    RawSignature,
    ChangeObserved,
    ChangeTestimony,
    ChangesUnknown,

    // Settings: Interactive Syntax Packs
    PacksSectionTitle,
    PacksSectionNote,
    PacksLoading,
    PacksEmpty,
    PacksInstall,
    PacksRemove,
    PacksInstalledBadge,
    PacksConceptsCount {
        n: u32,
    },
    PacksWorking,
    /// `name` is a pack name and never translated.
    PacksRemoveAsk {
        name: String,
    },
    PacksRemoveConfirm,

    // Settings: AI & Decision Engine
    AiSectionTitle,
    AiSectionNote,
    AiOllamaEnabled,
    AiOllamaEnabledNote,
    AiOllamaModel,
    AiOllamaModelPlaceholder,
    AiOllamaExposure,
    AiExposureSanitized,
    AiExposureRaw,
    AiExposureNote,
    ByokHeading,
    ByokProvider,
    ByokProviderNone,
    ByokProviderOpenAi,
    ByokProviderAnthropic,
    ByokProviderOpenRouter,
    ByokNote,
    ByokEndpoint,
    ByokEndpointPlaceholder,
    ByokModel,
    ByokModelPlaceholder,
    ByokApiKey,
    ByokApiKeyPlaceholder,
    DecisionHeading,
    DecisionEngine,
    DecisionHeuristic,
    DecisionLocal,
    DecisionJev,
    DecisionNote,
    JevProvider,
    JevProviderTypeSafe,
    JevProviderOpenRouter,
    JevApiKey,
    JevApiKeyPlaceholder,
    OpenRouterApiKey,
    OpenRouterApiKeyPlaceholder,
    SecretSaved,
    SecretNotSet,
    SecretEnvOverride,
    /// `who` is the localized key label and never translated here.
    SecretClearAsk {
        who: String,
    },
    SecretClearConfirm,
    Save,
    Clear,
    Cancel,
    Saving,
    ConfigLoading,

    // Settings: Watch & Check
    WatchCheckSectionTitle,
    WatchNotify,
    WatchNotifyNote,
    CheckRegistry,
    CheckRegistryNote,
}

#[cfg(test)]
pub(super) fn knowledge_samples() -> Vec<KnowledgeMsg> {
    vec![
        KnowledgeMsg::CategoryHeading,
        KnowledgeMsg::Kind(KnowledgeKind::Rules),
        KnowledgeMsg::Kind(KnowledgeKind::Invariants),
        KnowledgeMsg::Kind(KnowledgeKind::Attempts),
        KnowledgeMsg::Kind(KnowledgeKind::Memory),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::All),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::Active),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::NeedsReview),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::Stale),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::Retired),
        KnowledgeMsg::StatusBadge("active".into()),
        KnowledgeMsg::StatusBadge("needs_review".into()),
        KnowledgeMsg::StatusBadge("stale".into()),
        KnowledgeMsg::StatusBadge("retired".into()),
        KnowledgeMsg::StatusBadge("passed".into()),
        KnowledgeMsg::StatusBadge("failed".into()),
        KnowledgeMsg::StatusBadge("t0".into()),
        KnowledgeMsg::SearchPlaceholder,
        KnowledgeMsg::ClearSearch,
        KnowledgeMsg::Refresh,
        KnowledgeMsg::Loading,
        KnowledgeMsg::LoadingMore,
        KnowledgeMsg::LoadMore,
        KnowledgeMsg::EmptyTitle,
        KnowledgeMsg::EmptyBody,
        KnowledgeMsg::EmptySearchBody,
        KnowledgeMsg::NotConnected,
        KnowledgeMsg::TimedOut,
        KnowledgeMsg::Failed {
            reason: "CLI error".into(),
        },
        KnowledgeMsg::Retry,
        KnowledgeMsg::Dismiss,
        KnowledgeMsg::InspectorTitle,
        KnowledgeMsg::InspectorEmptyTitle,
        KnowledgeMsg::InspectorEmptyBody,
        KnowledgeMsg::InspectorLoading,
        KnowledgeMsg::InspectorFieldKind,
        KnowledgeMsg::InspectorFieldStatus,
        KnowledgeMsg::InspectorFieldTier,
        KnowledgeMsg::InspectorFieldAnchor,
        KnowledgeMsg::InspectorFieldRepo,
        KnowledgeMsg::InspectorFieldCreated,
        KnowledgeMsg::InspectorFieldUpdated,
        KnowledgeMsg::InspectorSectionBody,
        KnowledgeMsg::InspectorSectionFiles,
        KnowledgeMsg::InspectorSectionSymbols,
        KnowledgeMsg::InspectorSectionCitations,
        KnowledgeMsg::InspectorSectionActions,
        KnowledgeMsg::InspectorNoFiles,
        KnowledgeMsg::ActionLabel(KnowledgeAction::Accept),
        KnowledgeMsg::ActionLabel(KnowledgeAction::Promote),
        KnowledgeMsg::ActionLabel(KnowledgeAction::Retire),
        KnowledgeMsg::ActionLabel(KnowledgeAction::NotUseful),
        KnowledgeMsg::ActionWorking,
        KnowledgeMsg::AttemptExcerpt {
            count: 3,
            outcome: "no later run".into(),
            cmd: "npm test".into(),
        },
        KnowledgeMsg::AttemptExcerpt {
            count: 1,
            outcome: "failed same way".into(),
            cmd: "npm test".into(),
        },
        KnowledgeMsg::AttemptRange {
            count: 3,
            span: "4.2s".into(),
            last: "09:15".into(),
        },
        KnowledgeMsg::AttemptEarlier { n: 2 },
        KnowledgeMsg::ShowAttempts { n: 3 },
        KnowledgeMsg::HideAttempts,
        KnowledgeMsg::CopyCommand,
        KnowledgeMsg::RawSignature,
        KnowledgeMsg::ChangeObserved,
        KnowledgeMsg::ChangeTestimony,
        KnowledgeMsg::ChangesUnknown,
        KnowledgeMsg::PacksSectionTitle,
        KnowledgeMsg::PacksSectionNote,
        KnowledgeMsg::PacksLoading,
        KnowledgeMsg::PacksEmpty,
        KnowledgeMsg::PacksInstall,
        KnowledgeMsg::PacksRemove,
        KnowledgeMsg::PacksInstalledBadge,
        KnowledgeMsg::PacksConceptsCount { n: 12 },
        KnowledgeMsg::PacksWorking,
        KnowledgeMsg::PacksRemoveAsk {
            name: "Rust Core".into(),
        },
        KnowledgeMsg::PacksRemoveConfirm,
        KnowledgeMsg::AiSectionTitle,
        KnowledgeMsg::AiSectionNote,
        KnowledgeMsg::AiOllamaEnabled,
        KnowledgeMsg::AiOllamaEnabledNote,
        KnowledgeMsg::AiOllamaModel,
        KnowledgeMsg::AiOllamaModelPlaceholder,
        KnowledgeMsg::AiOllamaExposure,
        KnowledgeMsg::AiExposureSanitized,
        KnowledgeMsg::AiExposureRaw,
        KnowledgeMsg::AiExposureNote,
        KnowledgeMsg::ByokHeading,
        KnowledgeMsg::ByokProvider,
        KnowledgeMsg::ByokProviderNone,
        KnowledgeMsg::ByokProviderOpenAi,
        KnowledgeMsg::ByokProviderAnthropic,
        KnowledgeMsg::ByokProviderOpenRouter,
        KnowledgeMsg::ByokNote,
        KnowledgeMsg::ByokEndpoint,
        KnowledgeMsg::ByokEndpointPlaceholder,
        KnowledgeMsg::ByokModel,
        KnowledgeMsg::ByokModelPlaceholder,
        KnowledgeMsg::ByokApiKey,
        KnowledgeMsg::ByokApiKeyPlaceholder,
        KnowledgeMsg::DecisionHeading,
        KnowledgeMsg::DecisionEngine,
        KnowledgeMsg::DecisionHeuristic,
        KnowledgeMsg::DecisionLocal,
        KnowledgeMsg::DecisionJev,
        KnowledgeMsg::DecisionNote,
        KnowledgeMsg::JevProvider,
        KnowledgeMsg::JevProviderTypeSafe,
        KnowledgeMsg::JevProviderOpenRouter,
        KnowledgeMsg::JevApiKey,
        KnowledgeMsg::JevApiKeyPlaceholder,
        KnowledgeMsg::OpenRouterApiKey,
        KnowledgeMsg::OpenRouterApiKeyPlaceholder,
        KnowledgeMsg::SecretSaved,
        KnowledgeMsg::SecretNotSet,
        KnowledgeMsg::SecretEnvOverride,
        KnowledgeMsg::SecretClearAsk {
            who: "BYOK API key".into(),
        },
        KnowledgeMsg::SecretClearConfirm,
        KnowledgeMsg::Save,
        KnowledgeMsg::Clear,
        KnowledgeMsg::Cancel,
        KnowledgeMsg::Saving,
        KnowledgeMsg::ConfigLoading,
        KnowledgeMsg::WatchCheckSectionTitle,
        KnowledgeMsg::WatchNotify,
        KnowledgeMsg::WatchNotifyNote,
        KnowledgeMsg::CheckRegistry,
        KnowledgeMsg::CheckRegistryNote,
    ]
}

pub fn knowledge_text(lang: UiLang, m: &KnowledgeMsg) -> String {
    match lang {
        UiLang::En => knowledge_en(m),
        UiLang::Id => knowledge_id(m),
    }
}

pub fn knowledge_en(m: &KnowledgeMsg) -> String {
    match m {
        KnowledgeMsg::CategoryHeading => "Categories".to_string(),
        KnowledgeMsg::Kind(KnowledgeKind::Rules) => "Rules".to_string(),
        KnowledgeMsg::Kind(KnowledgeKind::Invariants) => "Invariants".to_string(),
        KnowledgeMsg::Kind(KnowledgeKind::Attempts) => "Attempts".to_string(),
        KnowledgeMsg::Kind(KnowledgeKind::Memory) => "Memory".to_string(),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::All) => "All".to_string(),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::Active) => "Active".to_string(),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::NeedsReview) => "Needs review".to_string(),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::Stale) => "Stale".to_string(),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::Retired) => "Retired".to_string(),
        KnowledgeMsg::StatusBadge(s) => match s.as_str() {
            "active" => "Active".to_string(),
            "needs_review" => "Needs review".to_string(),
            "stale" => "Stale".to_string(),
            "retired" => "Retired".to_string(),
            "passed" => "Passed".to_string(),
            "failed" => "Failed".to_string(),
            "t0" => "T0".to_string(),
            other => other.to_string(),
        },
        KnowledgeMsg::SearchPlaceholder => "Search rules & memory…".to_string(),
        KnowledgeMsg::ClearSearch => "Clear".to_string(),
        KnowledgeMsg::Refresh => "Refresh".to_string(),
        KnowledgeMsg::Loading => "Loading knowledge entries…".to_string(),
        KnowledgeMsg::LoadingMore => "Loading more…".to_string(),
        KnowledgeMsg::LoadMore => "Load more".to_string(),
        KnowledgeMsg::EmptyTitle => "No entries yet".to_string(),
        KnowledgeMsg::EmptyBody => {
            "Nothing recorded in this category for the selected repository scope.".to_string()
        }
        KnowledgeMsg::EmptySearchBody => {
            "No entries match your current search and filter.".to_string()
        }
        KnowledgeMsg::NotConnected => {
            "Rocky is not connected. Reconnect to browse rules and memory.".to_string()
        }
        KnowledgeMsg::TimedOut => "Request timed out. Try again.".to_string(),
        KnowledgeMsg::Failed { reason } => format!("Request failed: {reason}"),
        KnowledgeMsg::Retry => "Retry".to_string(),
        KnowledgeMsg::Dismiss => "Dismiss".to_string(),
        KnowledgeMsg::InspectorTitle => "Details".to_string(),
        KnowledgeMsg::InspectorEmptyTitle => "Select an entry".to_string(),
        KnowledgeMsg::InspectorEmptyBody => {
            "Choose a rule, invariant, attempt, or memory entry to inspect its full body, files, citations, and actions.".to_string()
        }
        KnowledgeMsg::InspectorLoading => "Loading details…".to_string(),
        KnowledgeMsg::InspectorFieldKind => "Category".to_string(),
        KnowledgeMsg::InspectorFieldStatus => "Status".to_string(),
        KnowledgeMsg::InspectorFieldTier => "Tier".to_string(),
        KnowledgeMsg::InspectorFieldAnchor => "Anchor".to_string(),
        KnowledgeMsg::InspectorFieldRepo => "Repository".to_string(),
        KnowledgeMsg::InspectorFieldCreated => "Created".to_string(),
        KnowledgeMsg::InspectorFieldUpdated => "Updated".to_string(),
        KnowledgeMsg::InspectorSectionBody => "Statement".to_string(),
        KnowledgeMsg::InspectorSectionFiles => "Files".to_string(),
        KnowledgeMsg::InspectorSectionSymbols => "Symbols".to_string(),
        KnowledgeMsg::InspectorSectionCitations => "Citations".to_string(),
        KnowledgeMsg::InspectorSectionActions => "Governance actions".to_string(),
        KnowledgeMsg::InspectorNoFiles => "No files linked".to_string(),
        KnowledgeMsg::ActionLabel(KnowledgeAction::Accept) => "Accept".to_string(),
        KnowledgeMsg::ActionLabel(KnowledgeAction::Promote) => "Promote to T0".to_string(),
        KnowledgeMsg::ActionLabel(KnowledgeAction::Retire) => "Retire".to_string(),
        KnowledgeMsg::ActionLabel(KnowledgeAction::NotUseful) => "Not useful".to_string(),
        KnowledgeMsg::ActionWorking => "Working…".to_string(),
        KnowledgeMsg::AttemptExcerpt {
            count,
            outcome,
            cmd,
        } => format!(
            "{count} {} \u{00b7} {outcome} \u{00b7} {cmd}",
            plural(u64::from(*count), "attempt", "attempts")
        ),
        KnowledgeMsg::AttemptRange { count, span, last } => format!(
            "{count} {} over {span} \u{00b7} last {last}",
            plural(u64::from(*count), "attempt", "attempts")
        ),
        KnowledgeMsg::AttemptEarlier { n } => format!("+{n} earlier"),
        KnowledgeMsg::ShowAttempts { n } => format!(
            "Show {n} {}",
            plural(u64::from(*n), "attempt", "attempts")
        ),
        KnowledgeMsg::HideAttempts => "Hide attempts".to_string(),
        KnowledgeMsg::CopyCommand => "Copy command".to_string(),
        KnowledgeMsg::RawSignature => "Raw / Signature".to_string(),
        KnowledgeMsg::ChangeObserved => "observed change".to_string(),
        KnowledgeMsg::ChangeTestimony => "agent-reported change".to_string(),
        KnowledgeMsg::ChangesUnknown => "changes unknown".to_string(),

        KnowledgeMsg::PacksSectionTitle => "Syntax packs".to_string(),
        KnowledgeMsg::PacksSectionNote => {
            "Install or remove bundled syntax explanation packs.".to_string()
        }
        KnowledgeMsg::PacksLoading => "Loading syntax packs…".to_string(),
        KnowledgeMsg::PacksEmpty => "No bundled syntax packs available.".to_string(),
        KnowledgeMsg::PacksInstall => "Install".to_string(),
        KnowledgeMsg::PacksRemove => "Remove".to_string(),
        KnowledgeMsg::PacksInstalledBadge => "Installed".to_string(),
        KnowledgeMsg::PacksConceptsCount { n } => format!("{n} concepts"),
        KnowledgeMsg::PacksWorking => "Working…".to_string(),
        KnowledgeMsg::PacksRemoveAsk { name } => {
            format!("Delete {name}? Its explanations will stop appearing until you install it again.")
        }
        KnowledgeMsg::PacksRemoveConfirm => "Delete pack".to_string(),

        KnowledgeMsg::AiSectionTitle => "AI & Decision Engine".to_string(),
        KnowledgeMsg::AiSectionNote => {
            "Configure local Ollama, cloud BYOK, and the decision engine. API keys are write-only and never displayed.".to_string()
        }
        KnowledgeMsg::AiOllamaEnabled => "Local Ollama".to_string(),
        KnowledgeMsg::AiOllamaEnabledNote => {
            "Use a local Ollama model for explanations and analysis.".to_string()
        }
        KnowledgeMsg::AiOllamaModel => "Ollama model".to_string(),
        KnowledgeMsg::AiOllamaModelPlaceholder => "e.g. qwen2.5:7b".to_string(),
        KnowledgeMsg::AiOllamaExposure => "Data exposure".to_string(),
        KnowledgeMsg::AiExposureSanitized => "Sanitized".to_string(),
        KnowledgeMsg::AiExposureRaw => "Raw".to_string(),
        KnowledgeMsg::AiExposureNote => {
            "Sanitized shares only distilled context with Ollama. Raw shares more of the prompt, which can help answers but sends more detail."
                .to_string()
        }
        KnowledgeMsg::ByokHeading => "BYOK cloud provider".to_string(),
        KnowledgeMsg::ByokProvider => "Provider".to_string(),
        KnowledgeMsg::ByokProviderNone => "None".to_string(),
        KnowledgeMsg::ByokProviderOpenAi => "OpenAI".to_string(),
        KnowledgeMsg::ByokProviderAnthropic => "Anthropic".to_string(),
        KnowledgeMsg::ByokProviderOpenRouter => "OpenRouter".to_string(),
        KnowledgeMsg::ByokNote => {
            "Bring your own key from a cloud provider. The key is write-only: Rocky saves it and never shows it again."
                .to_string()
        }
        KnowledgeMsg::ByokEndpoint => "Endpoint URL".to_string(),
        KnowledgeMsg::ByokEndpointPlaceholder => "https://api.openai.com/v1".to_string(),
        KnowledgeMsg::ByokModel => "Cloud model".to_string(),
        KnowledgeMsg::ByokModelPlaceholder => "e.g. gpt-4o-mini".to_string(),
        KnowledgeMsg::ByokApiKey => "BYOK API key".to_string(),
        KnowledgeMsg::ByokApiKeyPlaceholder => "Paste new API key…".to_string(),
        KnowledgeMsg::DecisionHeading => "Decision engine & Jev".to_string(),
        KnowledgeMsg::DecisionEngine => "Decision engine".to_string(),
        KnowledgeMsg::DecisionHeuristic => "Heuristic".to_string(),
        KnowledgeMsg::DecisionLocal => "Local".to_string(),
        KnowledgeMsg::DecisionJev => "Jev".to_string(),
        KnowledgeMsg::DecisionNote => {
            "Heuristic decides fully on this device. Local uses Ollama. Jev sends the decision to a service with your TypeSafe or OpenRouter key."
                .to_string()
        }
        KnowledgeMsg::JevProvider => "Jev provider".to_string(),
        KnowledgeMsg::JevProviderTypeSafe => "TypeSafe".to_string(),
        KnowledgeMsg::JevProviderOpenRouter => "OpenRouter".to_string(),
        KnowledgeMsg::JevApiKey => "TypeSafe API key".to_string(),
        KnowledgeMsg::JevApiKeyPlaceholder => "Paste TypeSafe key…".to_string(),
        KnowledgeMsg::OpenRouterApiKey => "OpenRouter API key".to_string(),
        KnowledgeMsg::OpenRouterApiKeyPlaceholder => "Paste OpenRouter key…".to_string(),
        KnowledgeMsg::SecretSaved => "Saved".to_string(),
        KnowledgeMsg::SecretNotSet => "Not set".to_string(),
        KnowledgeMsg::SecretEnvOverride => "Env override".to_string(),
        KnowledgeMsg::SecretClearAsk { who } => {
            format!("Delete the saved {who}? Rocky will stop using it until you save a new one.")
        }
        KnowledgeMsg::SecretClearConfirm => "Delete key".to_string(),
        KnowledgeMsg::Save => "Save".to_string(),
        KnowledgeMsg::Clear => "Clear".to_string(),
        KnowledgeMsg::Cancel => "Cancel".to_string(),
        KnowledgeMsg::Saving => "Saving…".to_string(),
        KnowledgeMsg::ConfigLoading => "Loading configuration…".to_string(),

        KnowledgeMsg::WatchCheckSectionTitle => "Watch & Check".to_string(),
        KnowledgeMsg::WatchNotify => "Watch notifications".to_string(),
        KnowledgeMsg::WatchNotifyNote => {
            "Send notifications when watched checks detect regressions.".to_string()
        }
        KnowledgeMsg::CheckRegistry => "Check registry".to_string(),
        KnowledgeMsg::CheckRegistryNote => {
            "Include package registry checks during rocky check runs.".to_string()
        }
    }
}

pub fn knowledge_id(m: &KnowledgeMsg) -> String {
    match m {
        KnowledgeMsg::CategoryHeading => "Kategori".to_string(),
        KnowledgeMsg::Kind(KnowledgeKind::Rules) => "Aturan".to_string(),
        KnowledgeMsg::Kind(KnowledgeKind::Invariants) => "Ketentuan tetap".to_string(),
        KnowledgeMsg::Kind(KnowledgeKind::Attempts) => "Riwayat Percobaan".to_string(),
        KnowledgeMsg::Kind(KnowledgeKind::Memory) => "Memori".to_string(),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::All) => "Semua".to_string(),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::Active) => "Aktif".to_string(),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::NeedsReview) => {
            "Perlu ditinjau".to_string()
        }
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::Stale) => "Perlu diperbarui".to_string(),
        KnowledgeMsg::StatusFilter(KnowledgeStatusFilter::Retired) => "Dinonaktifkan".to_string(),
        KnowledgeMsg::StatusBadge(s) => match s.as_str() {
            "active" => "Aktif".to_string(),
            "needs_review" => "Perlu ditinjau".to_string(),
            "stale" => "Perlu diperbarui".to_string(),
            "retired" => "Dinonaktifkan".to_string(),
            "passed" => "Lolos".to_string(),
            "failed" => "Gagal".to_string(),
            "t0" => "T0".to_string(),
            other => other.to_string(),
        },
        KnowledgeMsg::SearchPlaceholder => "Cari aturan & memori…".to_string(),
        KnowledgeMsg::ClearSearch => "Hapus".to_string(),
        KnowledgeMsg::Refresh => "Muat ulang".to_string(),
        KnowledgeMsg::Loading => "Memuat data pengetahuan…".to_string(),
        KnowledgeMsg::LoadingMore => "Memuat lainnya…".to_string(),
        KnowledgeMsg::LoadMore => "Muat lainnya".to_string(),
        KnowledgeMsg::EmptyTitle => "Belum ada data".to_string(),
        KnowledgeMsg::EmptyBody => {
            "Belum ada catatan pada kategori ini untuk ruang lingkup repositori yang dipilih."
                .to_string()
        }
        KnowledgeMsg::EmptySearchBody => {
            "Tidak ada entri yang cocok dengan pencarian dan filter saat ini.".to_string()
        }
        KnowledgeMsg::NotConnected => {
            "Rocky belum terhubung. Hubungkan ulang untuk melihat aturan dan memori.".to_string()
        }
        KnowledgeMsg::TimedOut => "Permintaan habis waktu. Coba lagi.".to_string(),
        KnowledgeMsg::Failed { reason } => format!("Permintaan gagal: {reason}"),
        KnowledgeMsg::Retry => "Coba lagi".to_string(),
        KnowledgeMsg::Dismiss => "Tutup".to_string(),
        KnowledgeMsg::InspectorTitle => "Rincian".to_string(),
        KnowledgeMsg::InspectorEmptyTitle => "Pilih satu entri".to_string(),
        KnowledgeMsg::InspectorEmptyBody => {
            "Pilih aturan, invariant, percobaan, atau memori untuk melihat isi lengkap, berkas, kutipan, dan aksinya.".to_string()
        }
        KnowledgeMsg::InspectorLoading => "Memuat rincian…".to_string(),
        KnowledgeMsg::InspectorFieldKind => "Kategori".to_string(),
        KnowledgeMsg::InspectorFieldStatus => "Status".to_string(),
        KnowledgeMsg::InspectorFieldTier => "Tier".to_string(),
        KnowledgeMsg::InspectorFieldAnchor => "Jangkar".to_string(),
        KnowledgeMsg::InspectorFieldRepo => "Repositori".to_string(),
        KnowledgeMsg::InspectorFieldCreated => "Dibuat".to_string(),
        KnowledgeMsg::InspectorFieldUpdated => "Diperbarui".to_string(),
        KnowledgeMsg::InspectorSectionBody => "Pernyataan".to_string(),
        KnowledgeMsg::InspectorSectionFiles => "Berkas".to_string(),
        KnowledgeMsg::InspectorSectionSymbols => "Simbol".to_string(),
        KnowledgeMsg::InspectorSectionCitations => "Kutipan".to_string(),
        KnowledgeMsg::InspectorSectionActions => "Aksi tata kelola".to_string(),
        KnowledgeMsg::InspectorNoFiles => "Tidak ada berkas terkait".to_string(),
        KnowledgeMsg::ActionLabel(KnowledgeAction::Accept) => "Terima".to_string(),
        KnowledgeMsg::ActionLabel(KnowledgeAction::Promote) => "Promosikan ke T0".to_string(),
        KnowledgeMsg::ActionLabel(KnowledgeAction::Retire) => "Pensiunkan".to_string(),
        KnowledgeMsg::ActionLabel(KnowledgeAction::NotUseful) => "Tidak berguna".to_string(),
        KnowledgeMsg::ActionWorking => "Memproses…".to_string(),
        KnowledgeMsg::AttemptExcerpt {
            count,
            outcome,
            cmd,
        } => format!("{count} percobaan \u{00b7} {outcome} \u{00b7} {cmd}"),
        KnowledgeMsg::AttemptRange { count, span, last } => {
            format!("{count} percobaan dalam {span} \u{00b7} terakhir {last}")
        }
        KnowledgeMsg::AttemptEarlier { n } => format!("+{n} lebih lama"),
        KnowledgeMsg::ShowAttempts { n } => format!("Lihat {n} percobaan"),
        KnowledgeMsg::HideAttempts => "Sembunyikan percobaan".to_string(),
        KnowledgeMsg::CopyCommand => "Salin perintah".to_string(),
        KnowledgeMsg::RawSignature => "Mentah / Signature".to_string(),
        KnowledgeMsg::ChangeObserved => "perubahan teramati".to_string(),
        KnowledgeMsg::ChangeTestimony => "perubahan menurut agen".to_string(),
        KnowledgeMsg::ChangesUnknown => "perubahan tidak diketahui".to_string(),

        KnowledgeMsg::PacksSectionTitle => "Paket sintaks".to_string(),
        KnowledgeMsg::PacksSectionNote => {
            "Pasang atau hapus paket penjelasan sintaks bawaan.".to_string()
        }
        KnowledgeMsg::PacksLoading => "Memuat paket sintaks…".to_string(),
        KnowledgeMsg::PacksEmpty => "Tidak ada paket sintaks bawaan yang tersedia.".to_string(),
        KnowledgeMsg::PacksInstall => "Pasang".to_string(),
        KnowledgeMsg::PacksRemove => "Hapus".to_string(),
        KnowledgeMsg::PacksInstalledBadge => "Terpasang".to_string(),
        KnowledgeMsg::PacksConceptsCount { n } => format!("{n} konsep"),
        KnowledgeMsg::PacksWorking => "Memproses…".to_string(),
        KnowledgeMsg::PacksRemoveAsk { name } => {
            format!("Hapus {name}? Penjelasannya berhenti muncul sampai Anda memasangnya lagi.")
        }
        KnowledgeMsg::PacksRemoveConfirm => "Hapus paket".to_string(),

        KnowledgeMsg::AiSectionTitle => "AI & Mesin Keputusan".to_string(),
        KnowledgeMsg::AiSectionNote => {
            "Atur Ollama lokal, BYOK cloud, dan mesin keputusan. Kunci API bersifat tulis-saja dan tidak pernah ditampilkan.".to_string()
        }
        KnowledgeMsg::AiOllamaEnabled => "Ollama lokal".to_string(),
        KnowledgeMsg::AiOllamaEnabledNote => {
            "Gunakan model Ollama lokal untuk penjelasan dan analisis.".to_string()
        }
        KnowledgeMsg::AiOllamaModel => "Model Ollama".to_string(),
        KnowledgeMsg::AiOllamaModelPlaceholder => "mis. qwen2.5:7b".to_string(),
        KnowledgeMsg::AiOllamaExposure => "Paparan data".to_string(),
        KnowledgeMsg::AiExposureSanitized => "Disanitasi".to_string(),
        KnowledgeMsg::AiExposureRaw => "Mentah".to_string(),
        KnowledgeMsg::AiExposureNote => {
            "Disanitasi hanya membagikan konteks yang sudah disaring ke Ollama. Mentah membagikan lebih banyak prompt, yang bisa membantu jawaban tetapi mengirim lebih banyak detail."
                .to_string()
        }
        KnowledgeMsg::ByokHeading => "Penyedia cloud BYOK".to_string(),
        KnowledgeMsg::ByokProvider => "Penyedia".to_string(),
        KnowledgeMsg::ByokProviderNone => "Tidak ada".to_string(),
        KnowledgeMsg::ByokProviderOpenAi => "OpenAI".to_string(),
        KnowledgeMsg::ByokProviderAnthropic => "Anthropic".to_string(),
        KnowledgeMsg::ByokProviderOpenRouter => "OpenRouter".to_string(),
        KnowledgeMsg::ByokNote => {
            "Bawa kunci Anda sendiri dari penyedia cloud. Kuncinya hanya tulis: Rocky menyimpannya dan tidak pernah menunjukkannya lagi."
                .to_string()
        }
        KnowledgeMsg::ByokEndpoint => "URL Endpoint".to_string(),
        KnowledgeMsg::ByokEndpointPlaceholder => "https://api.openai.com/v1".to_string(),
        KnowledgeMsg::ByokModel => "Model cloud".to_string(),
        KnowledgeMsg::ByokModelPlaceholder => "mis. gpt-4o-mini".to_string(),
        KnowledgeMsg::ByokApiKey => "Kunci API BYOK".to_string(),
        KnowledgeMsg::ByokApiKeyPlaceholder => "Tempel kunci API baru…".to_string(),
        KnowledgeMsg::DecisionHeading => "Mesin keputusan & Jev".to_string(),
        KnowledgeMsg::DecisionEngine => "Mesin keputusan".to_string(),
        KnowledgeMsg::DecisionHeuristic => "Heuristik".to_string(),
        KnowledgeMsg::DecisionLocal => "Lokal".to_string(),
        KnowledgeMsg::DecisionJev => "Jev".to_string(),
        KnowledgeMsg::DecisionNote => {
            "Heuristik memutuskan sepenuhnya di perangkat ini. Lokal memakai Ollama. Jev mengirim keputusan ke layanan dengan kunci TypeSafe atau OpenRouter Anda."
                .to_string()
        }
        KnowledgeMsg::JevProvider => "Penyedia Jev".to_string(),
        KnowledgeMsg::JevProviderTypeSafe => "TypeSafe".to_string(),
        KnowledgeMsg::JevProviderOpenRouter => "OpenRouter".to_string(),
        KnowledgeMsg::JevApiKey => "Kunci API TypeSafe".to_string(),
        KnowledgeMsg::JevApiKeyPlaceholder => "Tempel kunci TypeSafe…".to_string(),
        KnowledgeMsg::OpenRouterApiKey => "Kunci API OpenRouter".to_string(),
        KnowledgeMsg::OpenRouterApiKeyPlaceholder => "Tempel kunci OpenRouter…".to_string(),
        KnowledgeMsg::SecretSaved => "Tersimpan".to_string(),
        KnowledgeMsg::SecretNotSet => "Belum diatur".to_string(),
        KnowledgeMsg::SecretEnvOverride => "Override env".to_string(),
        KnowledgeMsg::SecretClearAsk { who } => {
            format!("Hapus {who} yang tersimpan? Rocky berhenti memakainya sampai Anda menyimpan yang baru.")
        }
        KnowledgeMsg::SecretClearConfirm => "Hapus kunci".to_string(),
        KnowledgeMsg::Save => "Simpan".to_string(),
        KnowledgeMsg::Clear => "Hapus".to_string(),
        KnowledgeMsg::Cancel => "Batal".to_string(),
        KnowledgeMsg::Saving => "Menyimpan…".to_string(),
        KnowledgeMsg::ConfigLoading => "Memuat konfigurasi…".to_string(),

        KnowledgeMsg::WatchCheckSectionTitle => "Watch & Check".to_string(),
        KnowledgeMsg::WatchNotify => "Notifikasi watch".to_string(),
        KnowledgeMsg::WatchNotifyNote => {
            "Kirim notifikasi saat pemantauan mendeteksi regresi.".to_string()
        }
        KnowledgeMsg::CheckRegistry => "Periksa registri".to_string(),
        KnowledgeMsg::CheckRegistryNote => {
            "Sertakan pemeriksaan registri paket saat menjalankan rocky check.".to_string()
        }
    }
}
