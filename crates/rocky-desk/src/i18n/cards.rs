//! Copy for change cards, fact labels, and coverage reasons, in English and Indonesian.
//!
//! Each language has its own exhaustive match, so adding a variant fails the
//! build until both English and Indonesian copy exist.

use rocky_proto::cards::{CoverageReason, Label, SymbolKind};
use rocky_proto::pipe::AttemptOutcome;
use rocky_proto::syntax::{ItemKind, RelatedItem};
use rocky_proto::translate::QuoteLang;

use super::{UiLang, plural};

/// One user-visible change card UI string, rendered through [`card_text`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardMsg {
    SectionDone,
    SearchPlaceholder,
    LoadMore,
    Empty,
    EmptyForProject,
    Disconnected,
    Loading,
    MetaEdits {
        n: usize,
    },
    MetaImportant {
        n: usize,
    },
    MoreEdits {
        n: usize,
    },
    YouAsked,
    AgentSaid,
    NoAgentWords,
    MainAgent,
    Duration {
        secs: u64,
    },
    CoverageFull,
    CoveragePartial {
        reasons: Vec<CoverageReason>,
    },
    OutsideFiles {
        n: u64,
    },
    ViewFullDiff,
    DiffNotStored,
    /// Heading over an expanded diff syntax note.
    SyntaxNotePack {
        pack: String,
    },
    /// Heading of the live note panel on a running activity row.
    SyntaxNoteLive {
        pack: String,
    },
    /// Heading of a live note that asks its recall question before the explanation.
    SyntaxNoteRecall {
        pack: String,
    },
    /// Button that reveals the answer to a live note's recall question.
    SyntaxNoteShowAnswer,
    /// Label of the live note row that names what a written path points at.
    SyntaxRelationInRepo,
    /// Label of the row that names an associated item a path calls.
    SyntaxRelationItem,
    /// Kind and location of a resolved definition.
    SyntaxRelationTargetDetail {
        kind: ItemKind,
        file: String,
        line: u32,
    },
    /// Appended to a row a glob import resolved only possibly.
    SyntaxRelationPossible,
    /// Appended to a row the daemon read from the working tree.
    SyntaxRelationWorkingTree,
    /// Owner and location of an associated item.
    SyntaxRelationItemDetail {
        owner: String,
        file: String,
        line: u32,
    },
    /// A doc comment, quoted, and labeled as quoted.
    SyntaxRelationDoc {
        doc: String,
    },
    SyntaxRelationNoDoc,
    SyntaxRelationItemMissing {
        name: String,
    },
    SyntaxRelationCandidates {
        items: Vec<RelatedItem>,
    },
    SyntaxRelationExternal {
        crate_name: String,
    },
    SyntaxRelationNotFound {
        files: u32,
    },
    SyntaxRelationPartial {
        files: u32,
    },
    DiffPage {
        page: u32,
        total: u32,
    },
    CardNotFound,
    CodeFold {
        n: u32,
    },
    CodeFoldMore {
        n: u32,
    },
    UnrecordedChip,
    UnrecordedTooltip,
    OutsideRepo,
    OtherRepo,
    FormatCollapse {
        n: usize,
    },
    /// Prefix rendered before a Bash command span in tooltips.
    ViaBash,
    ViaCmd,
    CommandEditedFiles {
        n: usize,
    },
    /// Prefix rendered before a Bash command span in a Bash group row.
    BashGroupBefore {
        n: usize,
    },
    /// Suffix rendered after a Bash command span in a Bash group row.
    BashGroupAfter,
    /// Appended after [`CardMsg::BashGroupAfter`] when attribution is uncertain.
    BashUncertain,
    ExportedTooltip,
    TimelineHeading,
    SequenceEditsMore {
        first: String,
        more: usize,
    },
    SequenceFixAfterFail {
        command: String,
        exit_code: i32,
        edits: String,
        error_names: Option<String>,
    },
    TimelineMoreSteps {
        n: usize,
    },
    /// Heading of the earlier attempts section in card detail.
    RelatedHeading,
    RelatedEmpty,
    /// Footer under the earlier attempts rows.
    RelatedFooter,
    /// Outcome label for one earlier attempt row.
    AttemptOutcomeLabel {
        outcome: AttemptOutcome,
    },
    /// Observed files beyond the listed ones.
    RelatedMoreFiles {
        n: u32,
    },
    BackDone,
    SettingCards,
    NoticeConsent,
    TaskNoticePrompt,
    CrossSessionPrompt,
    AgentSession,
    FailuresChip {
        n: u32,
    },
    /// Flow view caption, naming the turns the graph was built from.
    FlowCaption {
        turns: usize,
    },
    FlowLegendRead,
    FlowLegendChanged,
    FlowLegendWorking,
    FlowEmpty,
    FlowMoreAgents {
        n: usize,
    },
    FlowMoreFiles {
        n: usize,
    },
    FlowReadBy {
        n: u32,
    },
    FlowChangedBy {
        n: u32,
    },
    FlowOpenLatest,
    CardModalTitle,
    CloseCard,
    TranslatedFrom {
        from: QuoteLang,
    },
    ShowOriginal,
    ShowTranslation,
    Translating,
    EvidenceFooter {
        files: usize,
        events: usize,
        partial_files: bool,
    },
    /// Label that expands the collapsed "What was asked" prompt summary.
    ShowFullPrompt {
        lines: usize,
    },
    /// Label that collapses the expanded "What was asked" prompt.
    HideFullPrompt,
    /// Button that copies the full prompt to the clipboard.
    CopyPrompt,
    /// Button that copies a raw failure signature to the clipboard.
    CopySignature,
    /// Secondary disclosure for stripped harness wrappers around a prompt.
    WrapperContext {
        n: usize,
    },
    /// Origin badge for a prompt sent by a sub-agent of `source`.
    OriginSubAgent {
        source: String,
    },
    /// Origin badge for a prompt delivered by a system harness `source`.
    OriginSystem {
        source: String,
    },
    /// Origin badge for a slash-command prompt (the command name as written).
    OriginSlash {
        name: String,
    },
    /// Inline footer count with its unit word for files.
    EvidenceFilesUnit {
        files: usize,
        partial_files: bool,
    },
    /// Inline footer count with its unit word for recorded events.
    EvidenceEventsUnit {
        events: usize,
    },
    /// Numbered diff button label when one file row has multiple diffable edits.
    DiffNumbered {
        n: usize,
    },
}

/// One definition a sample relation points at.
fn sample_related(name: &str, kind: ItemKind, line: u32) -> RelatedItem {
    RelatedItem {
        name: name.to_string(),
        kind,
        owner: None,
        file_rel: "crates/rocky-desk/src/ui/theme.rs".to_string(),
        line,
        doc: None,
        working_tree: false,
        content_sha256: None,
    }
}

/// Every [`CardMsg`] variant with sample arguments for parity and text scans.
pub fn card_samples() -> Vec<CardMsg> {
    vec![
        CardMsg::SectionDone,
        CardMsg::SearchPlaceholder,
        CardMsg::LoadMore,
        CardMsg::Empty,
        CardMsg::EmptyForProject,
        CardMsg::Disconnected,
        CardMsg::Loading,
        CardMsg::MetaEdits { n: 1 },
        CardMsg::MetaEdits { n: 3 },
        CardMsg::MetaImportant { n: 2 },
        CardMsg::MoreEdits { n: 4 },
        CardMsg::YouAsked,
        CardMsg::AgentSaid,
        CardMsg::NoAgentWords,
        CardMsg::MainAgent,
        CardMsg::Duration { secs: 45 },
        CardMsg::Duration { secs: 125 },
        CardMsg::CoverageFull,
        CardMsg::CoveragePartial {
            reasons: vec![CoverageReason::DaemonGap, CoverageReason::CaptureLate],
        },
        CardMsg::OutsideFiles { n: 2 },
        CardMsg::ViewFullDiff,
        CardMsg::DiffNotStored,
        CardMsg::SyntaxNotePack {
            pack: "rust@1.0.0".into(),
        },
        CardMsg::SyntaxNoteLive {
            pack: "rust@1.0.0".into(),
        },
        CardMsg::SyntaxNoteRecall {
            pack: "rust@1.0.0".into(),
        },
        CardMsg::SyntaxNoteShowAnswer,
        CardMsg::SyntaxRelationInRepo,
        CardMsg::SyntaxRelationItem,
        CardMsg::SyntaxRelationTargetDetail {
            kind: ItemKind::Struct,
            file: "crates/rocky-desk/src/ui/theme.rs".into(),
            line: 12,
        },
        CardMsg::SyntaxRelationPossible,
        CardMsg::SyntaxRelationWorkingTree,
        CardMsg::SyntaxRelationItemDetail {
            owner: "impl ThemePalette".into(),
            file: "crates/rocky-desk/src/ui/theme.rs".into(),
            line: 48,
        },
        CardMsg::SyntaxRelationDoc {
            doc: "Builds the dark palette.".into(),
        },
        CardMsg::SyntaxRelationNoDoc,
        CardMsg::SyntaxRelationItemMissing {
            name: "missing".into(),
        },
        CardMsg::SyntaxRelationCandidates {
            items: vec![
                sample_related("Palette", ItemKind::Struct, 1),
                RelatedItem {
                    file_rel: "src/b.rs".into(),
                    ..sample_related("Palette", ItemKind::Struct, 2)
                },
            ],
        },
        CardMsg::SyntaxRelationExternal {
            crate_name: "serde".into(),
        },
        CardMsg::SyntaxRelationNotFound { files: 4 },
        CardMsg::SyntaxRelationPartial { files: 16 },
        CardMsg::DiffPage { page: 1, total: 3 },
        CardMsg::CardNotFound,
        CardMsg::CodeFold { n: 12 },
        CardMsg::CodeFoldMore { n: 8 },
        CardMsg::UnrecordedChip,
        CardMsg::UnrecordedTooltip,
        CardMsg::OutsideRepo,
        CardMsg::OtherRepo,
        CardMsg::FormatCollapse { n: 3 },
        CardMsg::ViaBash,
        CardMsg::ViaCmd,
        CardMsg::CommandEditedFiles { n: 2 },
        CardMsg::BashGroupBefore { n: 2 },
        CardMsg::BashGroupAfter,
        CardMsg::BashUncertain,
        CardMsg::ExportedTooltip,
        CardMsg::TimelineHeading,
        CardMsg::SequenceEditsMore {
            first: "src/a.ts".into(),
            more: 2,
        },
        CardMsg::SequenceFixAfterFail {
            command: "npm test".into(),
            exit_code: 1,
            edits: "src/auth.ts".into(),
            error_names: None,
        },
        CardMsg::SequenceFixAfterFail {
            command: "npm test".into(),
            exit_code: 1,
            edits: "src/a.ts and 2 more".into(),
            error_names: Some("auth.ts".into()),
        },
        CardMsg::TimelineMoreSteps { n: 5 },
        CardMsg::RelatedHeading,
        CardMsg::RelatedEmpty,
        CardMsg::RelatedFooter,
        CardMsg::AttemptOutcomeLabel {
            outcome: AttemptOutcome::Passed,
        },
        CardMsg::AttemptOutcomeLabel {
            outcome: AttemptOutcome::PossiblePass,
        },
        CardMsg::AttemptOutcomeLabel {
            outcome: AttemptOutcome::SameFailure,
        },
        CardMsg::AttemptOutcomeLabel {
            outcome: AttemptOutcome::DifferentFailure,
        },
        CardMsg::AttemptOutcomeLabel {
            outcome: AttemptOutcome::NoLaterRun,
        },
        CardMsg::AttemptOutcomeLabel {
            outcome: AttemptOutcome::Unknown,
        },
        CardMsg::RelatedMoreFiles { n: 2 },
        CardMsg::BackDone,
        CardMsg::SettingCards,
        CardMsg::NoticeConsent,
        CardMsg::TaskNoticePrompt,
        CardMsg::CrossSessionPrompt,
        CardMsg::AgentSession,
        CardMsg::FailuresChip { n: 2 },
        CardMsg::FlowCaption { turns: 1 },
        CardMsg::FlowCaption { turns: 20 },
        CardMsg::FlowLegendRead,
        CardMsg::FlowLegendChanged,
        CardMsg::FlowLegendWorking,
        CardMsg::FlowEmpty,
        CardMsg::FlowMoreAgents { n: 1 },
        CardMsg::FlowMoreAgents { n: 3 },
        CardMsg::FlowMoreFiles { n: 1 },
        CardMsg::FlowMoreFiles { n: 6 },
        CardMsg::FlowReadBy { n: 1 },
        CardMsg::FlowReadBy { n: 2 },
        CardMsg::FlowChangedBy { n: 1 },
        CardMsg::FlowChangedBy { n: 3 },
        CardMsg::FlowOpenLatest,
        CardMsg::CardModalTitle,
        CardMsg::CloseCard,
        CardMsg::TranslatedFrom {
            from: QuoteLang::Id,
        },
        CardMsg::TranslatedFrom {
            from: QuoteLang::En,
        },
        CardMsg::ShowOriginal,
        CardMsg::ShowTranslation,
        CardMsg::Translating,
        CardMsg::EvidenceFooter {
            files: 1,
            events: 1,
            partial_files: false,
        },
        CardMsg::EvidenceFooter {
            files: 2,
            events: 5,
            partial_files: false,
        },
        CardMsg::EvidenceFooter {
            files: 1,
            events: 1,
            partial_files: true,
        },
        CardMsg::EvidenceFooter {
            files: 2,
            events: 5,
            partial_files: true,
        },
        CardMsg::DiffNumbered { n: 2 },
        CardMsg::ShowFullPrompt { lines: 1 },
        CardMsg::ShowFullPrompt { lines: 30 },
        CardMsg::HideFullPrompt,
        CardMsg::CopyPrompt,
        CardMsg::CopySignature,
        CardMsg::WrapperContext { n: 2 },
        CardMsg::OriginSubAgent {
            source: "T3 Code".into(),
        },
        CardMsg::OriginSystem {
            source: "Orca".into(),
        },
        CardMsg::OriginSlash {
            name: "/review".into(),
        },
        CardMsg::EvidenceFilesUnit {
            files: 1,
            partial_files: false,
        },
        CardMsg::EvidenceFilesUnit {
            files: 2,
            partial_files: true,
        },
        CardMsg::EvidenceEventsUnit { events: 1 },
        CardMsg::EvidenceEventsUnit { events: 20 },
    ]
}

/// Render a [`CardMsg`] in the requested UI language.
pub fn card_text(lang: UiLang, msg: &CardMsg) -> String {
    match lang {
        UiLang::En => card_en(msg),
        UiLang::Id => card_id(msg),
    }
}

/// The Rust keyword that names a definition kind; both UI languages use it as written.
fn item_kind_word(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Struct => "struct",
        ItemKind::Enum => "enum",
        ItemKind::Union => "union",
        ItemKind::Trait => "trait",
        ItemKind::TypeAlias => "type",
        ItemKind::Function => "fn",
        ItemKind::Const => "const",
        ItemKind::Static => "static",
        ItemKind::Module => "mod",
        ItemKind::Macro => "macro_rules!",
        ItemKind::Variant => "variant",
    }
}

/// `name (file:line)` for every candidate, in the order the daemon listed them.
fn candidate_list(items: &[RelatedItem]) -> String {
    items
        .iter()
        .map(|item| format!("{} ({}:{})", item.name, item.file_rel, item.line))
        .collect::<Vec<_>>()
        .join(", ")
}

fn card_en(msg: &CardMsg) -> String {
    match msg {
        CardMsg::SectionDone => "Done".to_string(),
        CardMsg::SearchPlaceholder => "Search file or repo".to_string(),
        CardMsg::LoadMore => "Load more".to_string(),
        CardMsg::Empty => "No activity yet. Run a task with a connected agent.".to_string(),
        CardMsg::EmptyForProject => "No finished cards for this project yet.".to_string(),
        CardMsg::Disconnected => {
            "Activity can't be checked yet. The local service isn't connected.".to_string()
        }
        CardMsg::Loading => "Loading\u{2026}".to_string(),
        CardMsg::MetaEdits { n } => format!("{n} {}", plural(*n as u64, "edit", "edits")),
        CardMsg::MetaImportant { n } => format!("{n} important"),
        CardMsg::MoreEdits { n } => format!("+{n} more edits"),
        CardMsg::YouAsked => "You asked".to_string(),
        CardMsg::AgentSaid => "Agent said".to_string(),
        CardMsg::NoAgentWords => "No agent words recorded for this edit".to_string(),
        CardMsg::MainAgent => "main".to_string(),
        CardMsg::Duration { secs } => {
            if *secs < 60 {
                format!("{secs} s")
            } else {
                format!("{} min", secs / 60)
            }
        }
        CardMsg::CoverageFull => "Full record".to_string(),
        CardMsg::CoveragePartial { reasons } => {
            coverage_partial("Partial", reasons, UiLang::En)
        }
        CardMsg::OutsideFiles { n } => format!("{n} files changed outside the agent"),
        CardMsg::ViewFullDiff => "View changes".to_string(),
        CardMsg::DiffNotStored => "The code for this edit is no longer stored".to_string(),
        CardMsg::SyntaxNotePack { pack } => {
            format!("Syntax note · local · pack {pack}")
        }
        CardMsg::SyntaxNoteLive { pack } => {
            format!("Syntax note · local · pack {pack}")
        }
        CardMsg::SyntaxNoteRecall { pack } => {
            format!("Try to recall · local · pack {pack}")
        }
        CardMsg::SyntaxNoteShowAnswer => "Show answer".to_string(),
        CardMsg::SyntaxRelationInRepo => "In repo".to_string(),
        CardMsg::SyntaxRelationItem => "Item".to_string(),
        CardMsg::SyntaxRelationTargetDetail { kind, file, line } => {
            format!("{} \u{00b7} {file}:{line}", item_kind_word(*kind))
        }
        CardMsg::SyntaxRelationPossible => " \u{00b7} possible (glob import)".to_string(),
        CardMsg::SyntaxRelationWorkingTree => " \u{00b7} read from working tree".to_string(),
        CardMsg::SyntaxRelationItemDetail { owner, file, line } => {
            format!("in {owner} \u{00b7} {file}:{line}")
        }
        CardMsg::SyntaxRelationDoc { doc } => format!("\"{doc}\"  (doc comment, quoted)"),
        CardMsg::SyntaxRelationNoDoc => "No doc comment.".to_string(),
        CardMsg::SyntaxRelationItemMissing { name } => {
            format!("{name} not found in the files checked.")
        }
        CardMsg::SyntaxRelationCandidates { items } => {
            format!("{} candidates: {}", items.len(), candidate_list(items))
        }
        CardMsg::SyntaxRelationExternal { crate_name } => {
            format!("External crate {crate_name}; no pack entry.")
        }
        CardMsg::SyntaxRelationNotFound { files } => {
            format!("Not found in the files checked ({files} files).")
        }
        CardMsg::SyntaxRelationPartial { files } => {
            format!("Stopped at the check limit after {files} files.")
        }
        CardMsg::DiffPage { page, total } => format!("Page {page} of {total}"),
        CardMsg::CardNotFound => "This card no longer exists".to_string(),
        CardMsg::CodeFold { n } => format!("\u{2026} {n} lines"),
        CardMsg::CodeFoldMore { n } => format!("\u{2026} {n} more lines"),
        CardMsg::UnrecordedChip => "not recorded".to_string(),
        CardMsg::UnrecordedTooltip => {
            "Repo not allowed yet. Only the path is recorded.".to_string()
        }
        CardMsg::OutsideRepo => "Other files".to_string(),
        CardMsg::OtherRepo => "other repo".to_string(),
        CardMsg::FormatCollapse { n } => format!("{n} files changed formatting only"),
        CardMsg::ViaBash => "via Bash".to_string(),
        CardMsg::ViaCmd => "via cmd".into(),
        CardMsg::CommandEditedFiles { n } => {
            format!("cmd · {n} {} edited", plural(*n as u64, "file", "files"))
        }
        CardMsg::BashGroupBefore { n } => format!("{n} files changed while"),
        CardMsg::BashGroupAfter => "ran".to_string(),
        CardMsg::BashUncertain => "\u{00b7} agent uncertain".to_string(),
        CardMsg::ExportedTooltip => "public (per code)".to_string(),
        CardMsg::TimelineHeading => "Sequence".to_string(),
        CardMsg::SequenceEditsMore { first, more } => {
            if *more == 0 {
                first.clone()
            } else {
                format!("{first} and {more} more")
            }
        }
        CardMsg::SequenceFixAfterFail {
            command,
            exit_code,
            edits,
            error_names,
        } => {
            let err = error_names
                .as_deref()
                .map(|name| format!(" The error names {name}."))
                .unwrap_or_default();
            format!("`{command}` failed (exit {exit_code}).{err} Edited {edits}. `{command}` passed.")
        }
        CardMsg::TimelineMoreSteps { n } => format!("+{n} more steps"),
        CardMsg::RelatedHeading => "Earlier attempts".to_string(),
        CardMsg::RelatedEmpty => "No earlier attempts shown".to_string(),
        CardMsg::RelatedFooter => "Rocky records order, not cause.".to_string(),
        CardMsg::AttemptOutcomeLabel { outcome } => match outcome {
            AttemptOutcome::Passed => "passed",
            AttemptOutcome::PossiblePass => "possible pass",
            AttemptOutcome::SameFailure => "failed same way",
            AttemptOutcome::DifferentFailure => "other error",
            AttemptOutcome::NoLaterRun => "no later run",
            AttemptOutcome::Unknown => "unknown",
        }
        .to_string(),
        CardMsg::RelatedMoreFiles { n } => format!("+{n} more"),
        CardMsg::BackDone => "\u{2039} Back to card".to_string(),
        CardMsg::SettingCards => "Change cards".to_string(),
        CardMsg::NoticeConsent => {
            "Change cards keep your prompts and the agent's words on this machine. You can turn them off in Settings."
                .to_string()
        }
        CardMsg::TaskNoticePrompt => "Background task notice".to_string(),
        CardMsg::CrossSessionPrompt => "Message from another session".to_string(),
        CardMsg::AgentSession => "Agent session".to_string(),
        CardMsg::FailuresChip { n } => format!("{n} failed"),
        CardMsg::FlowCaption { turns } => format!(
            "What each agent read and changed in the last {turns} {}",
            plural(*turns as u64, "turn", "turns")
        ),
        CardMsg::FlowLegendRead => "read".to_string(),
        CardMsg::FlowLegendChanged => "changed".to_string(),
        CardMsg::FlowLegendWorking => "working now".to_string(),
        CardMsg::FlowEmpty => {
            "No files read or changed yet. Files appear here once an agent reads or edits them."
                .to_string()
        }
        CardMsg::FlowMoreAgents { n } => {
            format!("+{n} older {}", plural(*n as u64, "agent", "agents"))
        }
        CardMsg::FlowMoreFiles { n } => {
            format!("+{n} more {}", plural(*n as u64, "file", "files"))
        }
        CardMsg::FlowReadBy { n } => {
            format!("read by {n} {}", plural(u64::from(*n), "agent", "agents"))
        }
        CardMsg::FlowChangedBy { n } => {
            format!("changed by {n} {}", plural(u64::from(*n), "agent", "agents"))
        }
        CardMsg::FlowOpenLatest => "Opens the latest card".to_string(),
        CardMsg::CardModalTitle => "Change card".to_string(),
        CardMsg::CloseCard => "Close".to_string(),
        CardMsg::TranslatedFrom { from } => match from {
            QuoteLang::Id => "translated from Indonesian".to_string(),
            QuoteLang::En => "translated from English".to_string(),
        },
        CardMsg::ShowOriginal => "Show original".to_string(),
        CardMsg::ShowTranslation => "Show translation".to_string(),
        CardMsg::Translating => "Translating\u{2026}".to_string(),
        CardMsg::EvidenceFooter {
            files,
            events,
            partial_files,
        } => {
            let file_word = plural(*files as u64, "file", "files");
            let file_part = if *partial_files {
                format!("{files} {file_word} shown")
            } else {
                format!("{files} {file_word}")
            };
            format!(
                "{file_part} \u{00b7} {events} recorded {}",
                plural(*events as u64, "event", "events"),
            )
        }
        CardMsg::DiffNumbered { n } => format!("Diff {n}"),
        CardMsg::ShowFullPrompt { lines } => format!(
            "Show full prompt ({lines} {})",
            plural(*lines as u64, "line", "lines")
        ),
        CardMsg::HideFullPrompt => "Hide full prompt".to_string(),
        CardMsg::CopyPrompt => "Copy".to_string(),
        CardMsg::CopySignature => "Copy signature".to_string(),
        CardMsg::WrapperContext { n } => format!("System / wrapper context ({n})"),
        CardMsg::OriginSubAgent { source } => format!("Via {source} sub-agent"),
        CardMsg::OriginSystem { source } => format!("Via {source}"),
        CardMsg::OriginSlash { name } => name.clone(),
        CardMsg::EvidenceFilesUnit {
            files,
            partial_files,
        } => {
            let unit = plural(*files as u64, "file", "files");
            if *partial_files {
                format!("{files} {unit} shown")
            } else {
                format!("{files} {unit}")
            }
        }
        CardMsg::EvidenceEventsUnit { events } => {
            format!(
                "{events} {}",
                plural(*events as u64, "event", "events")
            )
        }
    }
}

fn card_id(msg: &CardMsg) -> String {
    match msg {
        CardMsg::SectionDone => "Selesai".to_string(),
        CardMsg::SearchPlaceholder => "Cari file atau repo".to_string(),
        CardMsg::LoadMore => "Muat lagi".to_string(),
        CardMsg::Empty => {
            "Belum ada aktivitas. Jalankan tugas dengan agen yang sudah terhubung.".to_string()
        }
        CardMsg::EmptyForProject => "Belum ada kartu selesai di proyek ini.".to_string(),
        CardMsg::Disconnected => {
            "Aktivitas belum bisa diperiksa. Layanan lokal belum terhubung.".to_string()
        }
        CardMsg::Loading => "Memuat\u{2026}".to_string(),
        CardMsg::MetaEdits { n } => format!("{n} edit"),
        CardMsg::MetaImportant { n } => format!("{n} penting"),
        CardMsg::MoreEdits { n } => format!("+{n} edit lagi"),
        CardMsg::YouAsked => "Kamu minta".to_string(),
        CardMsg::AgentSaid => "Kata agen".to_string(),
        CardMsg::NoAgentWords => "Kata agen tidak tercatat di edit ini".to_string(),
        CardMsg::MainAgent => "utama".to_string(),
        CardMsg::Duration { secs } => {
            if *secs < 60 {
                format!("{secs} dtk")
            } else {
                format!("{} mnt", secs / 60)
            }
        }
        CardMsg::CoverageFull => "Rekaman lengkap".to_string(),
        CardMsg::CoveragePartial { reasons } => {
            coverage_partial("Sebagian", reasons, UiLang::Id)
        }
        CardMsg::OutsideFiles { n } => format!("{n} file berubah di luar agen"),
        CardMsg::ViewFullDiff => "Lihat perubahan".to_string(),
        CardMsg::DiffNotStored => "Kode edit ini sudah tidak tersimpan".to_string(),
        CardMsg::SyntaxNotePack { pack } => {
            format!("Catatan sintaks · lokal · paket {pack}")
        }
        CardMsg::SyntaxNoteLive { pack } => {
            format!("Catatan sintaks · lokal · paket {pack}")
        }
        CardMsg::SyntaxNoteRecall { pack } => {
            format!("Coba ingat · lokal · paket {pack}")
        }
        CardMsg::SyntaxNoteShowAnswer => "Tampilkan jawaban".to_string(),
        CardMsg::SyntaxRelationInRepo => "Di repo".to_string(),
        CardMsg::SyntaxRelationItem => "Item".to_string(),
        CardMsg::SyntaxRelationTargetDetail { kind, file, line } => {
            format!("{} \u{00b7} {file}:{line}", item_kind_word(*kind))
        }
        CardMsg::SyntaxRelationPossible => " \u{00b7} mungkin (impor glob)".to_string(),
        CardMsg::SyntaxRelationWorkingTree => " \u{00b7} dibaca dari working tree".to_string(),
        CardMsg::SyntaxRelationItemDetail { owner, file, line } => {
            format!("di {owner} \u{00b7} {file}:{line}")
        }
        CardMsg::SyntaxRelationDoc { doc } => format!("\"{doc}\"  (komentar doc, dikutip)"),
        CardMsg::SyntaxRelationNoDoc => "Tidak ada komentar doc.".to_string(),
        CardMsg::SyntaxRelationItemMissing { name } => {
            format!("{name} tidak ditemukan di file yang diperiksa.")
        }
        CardMsg::SyntaxRelationCandidates { items } => {
            format!("{} kandidat: {}", items.len(), candidate_list(items))
        }
        CardMsg::SyntaxRelationExternal { crate_name } => {
            format!("Crate eksternal {crate_name}; tidak ada entri paket.")
        }
        CardMsg::SyntaxRelationNotFound { files } => {
            format!("Tidak ditemukan di file yang diperiksa ({files} file).")
        }
        CardMsg::SyntaxRelationPartial { files } => {
            format!("Berhenti di batas pemeriksaan setelah {files} file.")
        }
        CardMsg::DiffPage { page, total } => format!("Halaman {page}/{total}"),
        CardMsg::CardNotFound => "Kartu ini sudah tidak ada".to_string(),
        CardMsg::CodeFold { n } => format!("\u{2026} {n} baris"),
        CardMsg::CodeFoldMore { n } => format!("\u{2026} {n} baris lagi"),
        CardMsg::UnrecordedChip => "tidak direkam".to_string(),
        CardMsg::UnrecordedTooltip => {
            "Repo belum diizinkan. Hanya path yang tercatat.".to_string()
        }
        CardMsg::OutsideRepo => "File lain".to_string(),
        CardMsg::OtherRepo => "repo lain".to_string(),
        CardMsg::FormatCollapse { n } => format!("{n} file hanya berubah format"),
        CardMsg::ViaBash => "lewat Bash".to_string(),
        CardMsg::ViaCmd => "lewat cmd".into(),
        CardMsg::CommandEditedFiles { n } => format!("cmd · {n} file diedit"),
        CardMsg::BashGroupBefore { n } => format!("{n} file berubah saat"),
        CardMsg::BashGroupAfter => "berjalan".to_string(),
        CardMsg::BashUncertain => "\u{00b7} agen tidak pasti".to_string(),
        CardMsg::ExportedTooltip => "publik (menurut kode)".to_string(),
        CardMsg::TimelineHeading => "Urutan".to_string(),
        CardMsg::SequenceEditsMore { first, more } => {
            if *more == 0 {
                first.clone()
            } else {
                format!("{first} dan {more} lainnya")
            }
        }
        CardMsg::SequenceFixAfterFail {
            command,
            exit_code,
            edits,
            error_names,
        } => {
            let err = error_names
                .as_deref()
                .map(|name| format!(" Error menyebut {name}."))
                .unwrap_or_default();
            format!("`{command}` gagal (exit {exit_code}).{err} {edits} diedit. `{command}` lulus.")
        }
        CardMsg::TimelineMoreSteps { n } => format!("+{n} langkah"),
        CardMsg::RelatedHeading => "Percobaan sebelumnya".to_string(),
        CardMsg::RelatedEmpty => "Tidak ada upaya sebelumnya yang ditampilkan".to_string(),
        CardMsg::RelatedFooter => "Rocky mencatat urutan, bukan sebab.".to_string(),
        CardMsg::AttemptOutcomeLabel { outcome } => match outcome {
            AttemptOutcome::Passed => "lolos",
            AttemptOutcome::PossiblePass => "mungkin lolos",
            AttemptOutcome::SameFailure => "gagal sama",
            AttemptOutcome::DifferentFailure => "gagal lain",
            AttemptOutcome::NoLaterRun => "belum dijalankan lagi",
            AttemptOutcome::Unknown => "tidak diketahui",
        }
        .to_string(),
        CardMsg::RelatedMoreFiles { n } => format!("+{n} lagi"),
        CardMsg::BackDone => "\u{2039} Kembali ke kartu".to_string(),
        CardMsg::SettingCards => "Kartu perubahan".to_string(),
        CardMsg::NoticeConsent => {
            "Kartu perubahan menyimpan prompt dan kata agen di mesin ini. Bisa dimatikan di Pengaturan."
                .to_string()
        }
        CardMsg::TaskNoticePrompt => "Notifikasi task latar".to_string(),
        CardMsg::CrossSessionPrompt => "Pesan dari sesi lain".to_string(),
        CardMsg::AgentSession => "Sesi agen".to_string(),
        CardMsg::FailuresChip { n } => format!("{n} gagal"),
        CardMsg::FlowCaption { turns } => {
            format!("Yang dibaca dan diubah tiap agen di {turns} turn terakhir")
        }
        CardMsg::FlowLegendRead => "dibaca".to_string(),
        CardMsg::FlowLegendChanged => "diubah".to_string(),
        CardMsg::FlowLegendWorking => "sedang bekerja".to_string(),
        CardMsg::FlowEmpty => {
            "Belum ada file yang dibaca atau diubah. File muncul di sini setelah agen membaca atau mengubahnya."
                .to_string()
        }
        CardMsg::FlowMoreAgents { n } => format!("+{n} agen lama"),
        CardMsg::FlowMoreFiles { n } => format!("+{n} file lagi"),
        CardMsg::FlowReadBy { n } => format!("dibaca {n} agen"),
        CardMsg::FlowChangedBy { n } => format!("diubah {n} agen"),
        CardMsg::FlowOpenLatest => "Buka kartu terakhir".to_string(),
        CardMsg::CardModalTitle => "Kartu perubahan".to_string(),
        CardMsg::CloseCard => "Tutup".to_string(),
        CardMsg::TranslatedFrom { from } => match from {
            QuoteLang::Id => "diterjemahkan dari bahasa Indonesia".to_string(),
            QuoteLang::En => "diterjemahkan dari bahasa Inggris".to_string(),
        },
        CardMsg::ShowOriginal => "Lihat asli".to_string(),
        CardMsg::ShowTranslation => "Lihat terjemahan".to_string(),
        CardMsg::Translating => "Menerjemahkan\u{2026}".to_string(),
        CardMsg::EvidenceFooter {
            files,
            events,
            partial_files,
        } => {
            let file_part = if *partial_files {
                format!("{files} file ditampilkan")
            } else {
                format!("{files} file")
            };
            format!("{file_part} \u{00b7} {events} kejadian terekam")
        }
        CardMsg::DiffNumbered { n } => format!("Diff {n}"),
        CardMsg::ShowFullPrompt { lines } => {
            format!("Tampilkan prompt penuh ({lines} baris)")
        }
        CardMsg::HideFullPrompt => "Sembunyikan prompt penuh".to_string(),
        CardMsg::CopyPrompt => "Salin".to_string(),
        CardMsg::CopySignature => "Salin tanda tangan".to_string(),
        CardMsg::WrapperContext { n } => format!("Konteks sistem / wrapper ({n})"),
        CardMsg::OriginSubAgent { source } => format!("Via sub-agen {source}"),
        CardMsg::OriginSystem { source } => format!("Lewat {source}"),
        CardMsg::OriginSlash { name } => name.clone(),
        CardMsg::EvidenceFilesUnit {
            files,
            partial_files,
        } => {
            if *partial_files {
                format!("{files} berkas ditampilkan")
            } else {
                format!("{files} berkas")
            }
        }
        CardMsg::EvidenceEventsUnit { events } => format!("{events} kejadian"),
    }
}

fn coverage_partial(head: &str, reasons: &[CoverageReason], lang: UiLang) -> String {
    if reasons.is_empty() {
        return head.to_string();
    }
    let joined: Vec<String> = reasons.iter().map(|r| reason_text(lang, *r)).collect();
    format!("{head} \u{00b7} {}", joined.join(", "))
}

/// Short chip text for a fact [`Label`], using `kind` (`file` when `None`) for symbol labels.
pub fn label_chip(lang: UiLang, label: &Label, kind: Option<SymbolKind>) -> String {
    match lang {
        UiLang::En => label_chip_en(label, kind),
        UiLang::Id => label_chip_id(label, kind),
    }
}

/// Full tooltip/detail text for a fact [`Label`], omitting zero count parts and rendering null as `—`.
pub fn label_full(lang: UiLang, label: &Label, kind: Option<SymbolKind>) -> String {
    match lang {
        UiLang::En => label_full_en(label, kind),
        UiLang::Id => label_full_id(label, kind),
    }
}

/// Render a [`CoverageReason`] in the requested UI language.
pub fn reason_text(lang: UiLang, r: CoverageReason) -> String {
    match lang {
        UiLang::En => reason_en(r).to_string(),
        UiLang::Id => reason_id(r).to_string(),
    }
}

fn reason_en(r: CoverageReason) -> &'static str {
    match r {
        CoverageReason::DaemonGap => "daemon was down",
        CoverageReason::CaptureLate => "capture incomplete",
        CoverageReason::CaptureOff => "capture off",
        CoverageReason::TooLarge => "file too large",
        CoverageReason::TranscriptUnreadable => "transcript unreadable",
        CoverageReason::TurnUnclosed => "turn not closed",
    }
}

fn reason_id(r: CoverageReason) -> &'static str {
    match r {
        CoverageReason::DaemonGap => "daemon sempat mati",
        CoverageReason::CaptureLate => "rekaman tidak lengkap",
        CoverageReason::CaptureOff => "rekaman mati",
        CoverageReason::TooLarge => "file terlalu besar",
        CoverageReason::TranscriptUnreadable => "transcript tak terbaca",
        CoverageReason::TurnUnclosed => "turn tidak selesai",
    }
}

fn kind_word(lang: UiLang, kind: Option<SymbolKind>) -> &'static str {
    match kind {
        None => "file",
        Some(k) => match lang {
            UiLang::En => kind_en(k),
            UiLang::Id => kind_id(k),
        },
    }
}

fn kind_en(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Function => "function",
        SymbolKind::Method => "method",
        SymbolKind::Class => "class",
        SymbolKind::Struct => "struct",
        SymbolKind::Enum => "enum",
        SymbolKind::Trait => "trait",
        SymbolKind::Interface => "interface",
        SymbolKind::Type => "type",
        SymbolKind::Const => "const",
        SymbolKind::Test => "test",
        SymbolKind::Key => "key",
    }
}

fn kind_id(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Function => "fungsi",
        SymbolKind::Method => "method",
        SymbolKind::Class => "kelas",
        SymbolKind::Struct => "struct",
        SymbolKind::Enum => "enum",
        SymbolKind::Trait => "trait",
        SymbolKind::Interface => "interface",
        SymbolKind::Type => "tipe",
        SymbolKind::Const => "konstanta",
        SymbolKind::Test => "test",
        SymbolKind::Key => "kunci",
    }
}

fn label_chip_en(label: &Label, kind: Option<SymbolKind>) -> String {
    let k = kind_word(UiLang::En, kind);
    match label {
        Label::ParamsChanged { .. } => "parameters changed".to_string(),
        Label::ReturnTypeChanged {} => "return type changed".to_string(),
        Label::SymbolRemoved {} => format!("{k} removed"),
        Label::SymbolAdded {} => format!("new {k}"),
        Label::SymbolRenamed { .. } => format!("{k} renamed"),
        Label::GuardAdded {} => "new guard".to_string(),
        Label::ConditionChanged {} => "condition changed".to_string(),
        Label::BranchAdded {} => "new branch".to_string(),
        Label::BranchRemoved {} => "branch removed".to_string(),
        Label::ErrorHandlingAdded {} => "error handling added".to_string(),
        Label::ErrorHandlingRemoved {} => "error handling removed".to_string(),
        Label::LoopAdded {} => "new loop".to_string(),
        Label::LoopRemoved {} => "loop removed".to_string(),
        Label::ReturnChanged {} => "return changed".to_string(),
        Label::CallAdded { name } => format!("calls {name}"),
        Label::CallRemoved { name } => format!("no longer calls {name}"),
        Label::AwaitChanged { .. } => "await changed".to_string(),
        Label::BodyChanged {} => "body changed".to_string(),
        Label::ValueChanged { .. } => "value changed".to_string(),
        Label::ConfigChanged { .. } => "config changed".to_string(),
        Label::DepAdded { .. } => "new dependency".to_string(),
        Label::DepRemoved { .. } => "dependency removed".to_string(),
        Label::DepVersion { .. } => "dependency version".to_string(),
        Label::ImportAdded { .. } => "new import".to_string(),
        Label::ImportRemoved { .. } => "import removed".to_string(),
        Label::TestAdded { .. } => "new test".to_string(),
        Label::TestRemoved { .. } => "test removed".to_string(),
        Label::TestSkipped { .. } => "test skipped".to_string(),
        Label::TestOnly { .. } => "test .only".to_string(),
        Label::FileNew {} => "new file".to_string(),
        Label::FileDeleted {} => "file deleted".to_string(),
        Label::FileRenamed { .. } => "file renamed".to_string(),
        Label::FormatOnly {} => "format only".to_string(),
        Label::Rewrite { .. } => "rewritten".to_string(),
        Label::LockfileChanged {} => "lockfile changed".to_string(),
        Label::LinesChanged { .. } => "lines changed".to_string(),
        Label::TooLarge {} => "too large".to_string(),
        Label::NotCaptured {} => "not captured".to_string(),
    }
}

fn label_chip_id(label: &Label, kind: Option<SymbolKind>) -> String {
    let k = kind_word(UiLang::Id, kind);
    match label {
        Label::ParamsChanged { .. } => "parameter berubah".to_string(),
        Label::ReturnTypeChanged {} => "tipe return diubah".to_string(),
        Label::SymbolRemoved {} => format!("{k} dihapus"),
        Label::SymbolAdded {} => format!("{k} baru"),
        Label::SymbolRenamed { .. } => format!("{k} diganti nama"),
        Label::GuardAdded {} => "guard baru".to_string(),
        Label::ConditionChanged {} => "kondisi diubah".to_string(),
        Label::BranchAdded {} => "cabang baru".to_string(),
        Label::BranchRemoved {} => "cabang dihapus".to_string(),
        Label::ErrorHandlingAdded {} => "penanganan error baru".to_string(),
        Label::ErrorHandlingRemoved {} => "penanganan error dihapus".to_string(),
        Label::LoopAdded {} => "loop baru".to_string(),
        Label::LoopRemoved {} => "loop dihapus".to_string(),
        Label::ReturnChanged {} => "return diubah".to_string(),
        Label::CallAdded { name } => format!("panggil {name}"),
        Label::CallRemoved { name } => format!("berhenti panggil {name}"),
        Label::AwaitChanged { .. } => "await berubah".to_string(),
        Label::BodyChanged {} => "isi diubah".to_string(),
        Label::ValueChanged { .. } => "nilai berubah".to_string(),
        Label::ConfigChanged { .. } => "config berubah".to_string(),
        Label::DepAdded { .. } => "dependensi baru".to_string(),
        Label::DepRemoved { .. } => "dependensi dihapus".to_string(),
        Label::DepVersion { .. } => "versi dependensi".to_string(),
        Label::ImportAdded { .. } => "import baru".to_string(),
        Label::ImportRemoved { .. } => "import dihapus".to_string(),
        Label::TestAdded { .. } => "test baru".to_string(),
        Label::TestRemoved { .. } => "test dihapus".to_string(),
        Label::TestSkipped { .. } => "test di-skip".to_string(),
        Label::TestOnly { .. } => "test .only".to_string(),
        Label::FileNew {} => "file baru".to_string(),
        Label::FileDeleted {} => "file dihapus".to_string(),
        Label::FileRenamed { .. } => "file diganti nama".to_string(),
        Label::FormatOnly {} => "hanya format".to_string(),
        Label::Rewrite { .. } => "ditulis ulang".to_string(),
        Label::LockfileChanged {} => "lockfile berubah".to_string(),
        Label::LinesChanged { .. } => "baris berubah".to_string(),
        Label::TooLarge {} => "terlalu besar".to_string(),
        Label::NotCaptured {} => "tidak terekam".to_string(),
    }
}

fn label_full_en(label: &Label, kind: Option<SymbolKind>) -> String {
    let k = kind_word(UiLang::En, kind);
    match label {
        Label::ParamsChanged {
            added,
            removed,
            changed,
        } => params_full(
            "parameters",
            ["added", "removed", "changed"],
            [*added, *removed, *changed],
            label_chip_en(label, kind),
        ),
        Label::SymbolRenamed { from } => format!("{k} renamed from {from}"),
        Label::AwaitChanged { added, removed } => signed_pair(*added, *removed)
            .map(|p| format!("await {p}"))
            .unwrap_or_else(|| label_chip_en(label, kind)),
        Label::ValueChanged {
            name,
            before,
            after,
        } => arrow_pair(name, Some(before), Some(after)),
        Label::ConfigChanged { key, before, after } => {
            arrow_pair(key, before.as_deref(), after.as_deref())
        }
        Label::DepAdded { name, version } => dep_added_full(name, version),
        Label::DepRemoved { name } => name.clone(),
        Label::DepVersion {
            name,
            before,
            after,
        } => arrow_pair(name, Some(before), Some(after)),
        Label::ImportAdded { module } | Label::ImportRemoved { module } => module.clone(),
        Label::TestAdded { name }
        | Label::TestRemoved { name }
        | Label::TestSkipped { name }
        | Label::TestOnly { name } => name.clone(),
        Label::FileRenamed { from } => format!("from {from}"),
        Label::Rewrite { pct } => format!("{pct}% changed"),
        Label::LinesChanged { added, removed } => {
            signed_pair(*added, *removed).unwrap_or_else(|| label_chip_en(label, kind))
        }
        Label::ReturnTypeChanged {}
        | Label::SymbolRemoved {}
        | Label::SymbolAdded {}
        | Label::GuardAdded {}
        | Label::ConditionChanged {}
        | Label::BranchAdded {}
        | Label::BranchRemoved {}
        | Label::ErrorHandlingAdded {}
        | Label::ErrorHandlingRemoved {}
        | Label::LoopAdded {}
        | Label::LoopRemoved {}
        | Label::ReturnChanged {}
        | Label::CallAdded { .. }
        | Label::CallRemoved { .. }
        | Label::BodyChanged {}
        | Label::FileNew {}
        | Label::FileDeleted {}
        | Label::FormatOnly {}
        | Label::LockfileChanged {}
        | Label::TooLarge {}
        | Label::NotCaptured {} => label_chip_en(label, kind),
    }
}

fn label_full_id(label: &Label, kind: Option<SymbolKind>) -> String {
    let k = kind_word(UiLang::Id, kind);
    match label {
        Label::ParamsChanged {
            added,
            removed,
            changed,
        } => params_full(
            "parameter",
            ["baru", "hilang", "diubah"],
            [*added, *removed, *changed],
            label_chip_id(label, kind),
        ),
        Label::SymbolRenamed { from } => format!("{k} diganti nama dari {from}"),
        Label::AwaitChanged { added, removed } => signed_pair(*added, *removed)
            .map(|p| format!("await {p}"))
            .unwrap_or_else(|| label_chip_id(label, kind)),
        Label::ValueChanged {
            name,
            before,
            after,
        } => arrow_pair(name, Some(before), Some(after)),
        Label::ConfigChanged { key, before, after } => {
            arrow_pair(key, before.as_deref(), after.as_deref())
        }
        Label::DepAdded { name, version } => dep_added_full(name, version),
        Label::DepRemoved { name } => name.clone(),
        Label::DepVersion {
            name,
            before,
            after,
        } => arrow_pair(name, Some(before), Some(after)),
        Label::ImportAdded { module } | Label::ImportRemoved { module } => module.clone(),
        Label::TestAdded { name }
        | Label::TestRemoved { name }
        | Label::TestSkipped { name }
        | Label::TestOnly { name } => name.clone(),
        Label::FileRenamed { from } => format!("dari {from}"),
        Label::Rewrite { pct } => format!("{pct}% berubah"),
        Label::LinesChanged { added, removed } => {
            signed_pair(*added, *removed).unwrap_or_else(|| label_chip_id(label, kind))
        }
        Label::ReturnTypeChanged {}
        | Label::SymbolRemoved {}
        | Label::SymbolAdded {}
        | Label::GuardAdded {}
        | Label::ConditionChanged {}
        | Label::BranchAdded {}
        | Label::BranchRemoved {}
        | Label::ErrorHandlingAdded {}
        | Label::ErrorHandlingRemoved {}
        | Label::LoopAdded {}
        | Label::LoopRemoved {}
        | Label::ReturnChanged {}
        | Label::CallAdded { .. }
        | Label::CallRemoved { .. }
        | Label::BodyChanged {}
        | Label::FileNew {}
        | Label::FileDeleted {}
        | Label::FormatOnly {}
        | Label::LockfileChanged {}
        | Label::TooLarge {}
        | Label::NotCaptured {} => label_chip_id(label, kind),
    }
}

fn params_full(prefix: &str, words: [&str; 3], counts: [u32; 3], fallback: String) -> String {
    let parts: Vec<String> = counts
        .into_iter()
        .zip(words)
        .filter(|(c, _)| *c > 0)
        .map(|(c, w)| format!("{c} {w}"))
        .collect();
    if parts.is_empty() {
        fallback
    } else {
        format!("{prefix}: {}", parts.join(", "))
    }
}

fn signed_pair(added: u32, removed: u32) -> Option<String> {
    match (added, removed) {
        (0, 0) => None,
        (a, 0) => Some(format!("+{a}")),
        (0, r) => Some(format!("\u{2212}{r}")),
        (a, r) => Some(format!("+{a} \u{2212}{r}")),
    }
}

fn arrow_pair(label: &str, before: Option<&str>, after: Option<&str>) -> String {
    format!(
        "{label}: {} \u{2192} {}",
        before.unwrap_or("\u{2014}"),
        after.unwrap_or("\u{2014}"),
    )
}

fn dep_added_full(name: &str, version: &str) -> String {
    if version.is_empty() {
        name.to_string()
    } else {
        format!("{name} {version}")
    }
}
