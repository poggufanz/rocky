//! Settings view: wire helpers and controls for the desk settings panel.
//!
//! Changes travel to the daemon as `set` messages named exactly like the
//! settings file keys. The panel itself only reflects what the daemon
//! broadcasts back, so a rejected value never looks applied.

use rocky_proto::pipe::ClientMsg;
use rocky_proto::settings::{Lang, Settings};

use crate::i18n::{CardMsg, Msg, SetupMsg, UiLang, tr};
use crate::syntax_glossary_model::SyntaxGlossaryModel;

/// One boolean setting the panel can toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingId {
    SubagentTree,
    History,
    ToolText,
    Cards,
    SyntaxNotesInDiff,
    SyntaxNotesLive,
    NotifyNeedsYou,
    NotifyFailed,
    NotifyDone,
}

impl SettingId {
    pub const ALL: [SettingId; 9] = [
        SettingId::SubagentTree,
        SettingId::History,
        SettingId::ToolText,
        SettingId::Cards,
        SettingId::SyntaxNotesInDiff,
        SettingId::SyntaxNotesLive,
        SettingId::NotifyNeedsYou,
        SettingId::NotifyFailed,
        SettingId::NotifyDone,
    ];

    /// Key in the settings file and the `set` message name.
    pub fn wire_name(self) -> &'static str {
        match self {
            SettingId::SubagentTree => "subagent_tree",
            SettingId::History => "history",
            SettingId::ToolText => "tool_text",
            SettingId::Cards => "cards",
            SettingId::SyntaxNotesInDiff => "syntax_notes_in_diff",
            SettingId::SyntaxNotesLive => "syntax_notes_live",
            SettingId::NotifyNeedsYou => "notify_needs_you",
            SettingId::NotifyFailed => "notify_failed",
            SettingId::NotifyDone => "notify_done",
        }
    }

    /// Current value in a settings snapshot.
    pub fn get(self, s: &Settings) -> bool {
        match self {
            SettingId::SubagentTree => s.subagent_tree,
            SettingId::History => s.history,
            SettingId::ToolText => s.tool_text,
            SettingId::Cards => s.cards,
            SettingId::SyntaxNotesInDiff => s.syntax_notes_in_diff,
            SettingId::SyntaxNotesLive => s.syntax_notes_live,
            SettingId::NotifyNeedsYou => s.notify_needs_you,
            SettingId::NotifyFailed => s.notify_failed,
            SettingId::NotifyDone => s.notify_done,
        }
    }

    /// Row label in the settings catalog.
    pub fn label(self) -> Msg {
        match self {
            SettingId::SubagentTree => Msg::SettingSubagentTree,
            SettingId::History => Msg::SettingHistory,
            SettingId::ToolText => Msg::SettingToolText,
            SettingId::Cards => Msg::Cards(CardMsg::SettingCards),
            SettingId::SyntaxNotesInDiff => Msg::Setup(SetupMsg::SettingsSyntaxNotesInDiff),
            SettingId::SyntaxNotesLive => Msg::Setup(SetupMsg::SettingsSyntaxNotesLive),
            SettingId::NotifyNeedsYou => Msg::SettingNotifyNeedsYou,
            SettingId::NotifyFailed => Msg::SettingNotifyFailed,
            SettingId::NotifyDone => Msg::SettingNotifyDone,
        }
    }
}

/// `set` message for one boolean setting.
pub fn set_bool(id: u64, setting: SettingId, value: bool) -> ClientMsg {
    ClientMsg::Set {
        id,
        name: setting.wire_name().to_string(),
        value: serde_json::json!(value),
    }
}

/// Installed dictionaries with their versions, or the install hint when none are.
pub fn syntax_packs_note(model: &SyntaxGlossaryModel, lang: UiLang) -> String {
    if model.packs().is_empty() {
        return tr(lang, &Msg::Setup(SetupMsg::SettingsSyntaxPackNone));
    }
    model
        .packs()
        .iter()
        .map(|pack| format!("{} {}", pack.id, pack.version))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `set` message for the UI language.
pub fn set_lang(id: u64, lang: Lang) -> ClientMsg {
    let value = match lang {
        Lang::Auto => "auto",
        Lang::En => "en",
        Lang::Id => "id",
    };
    ClientMsg::Set {
        id,
        name: "lang".to_string(),
        value: serde_json::json!(value),
    }
}

/// `set` message marking the sign-in question answered.
pub fn set_autostart_asked(id: u64) -> ClientMsg {
    ClientMsg::Set {
        id,
        name: "autostart_asked".to_string(),
        value: serde_json::json!(true),
    }
}

/// `set` message toggling quote translation.
pub fn set_translate_quotes(id: u64, on: bool) -> ClientMsg {
    ClientMsg::Set {
        id,
        name: "translate_quotes".to_string(),
        value: serde_json::json!(on),
    }
}

/// `set` message recording the completed onboarding version.
pub fn set_onboarding_version(id: u64, version: u32) -> ClientMsg {
    ClientMsg::Set {
        id,
        name: "onboarding_version".to_string(),
        value: serde_json::json!(version),
    }
}

/// `set` message recording the dismissed upgrade onboarding version.
pub fn set_onboarding_dismissed_version(id: u64, version: u32) -> ClientMsg {
    ClientMsg::Set {
        id,
        name: "onboarding_dismissed_version".to_string(),
        value: serde_json::json!(version),
    }
}

/// The panels the window shows. The header button switches Agents and
/// Settings; the onboarding screen replaces the whole window while open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Agents,
    Settings,
    Onboarding,
    /// Shown after Remove Rocky finished; closing it quits the desk.
    Removed,
    CardDetail,
    BlockDiff,
}

/// The sign-in question shows on a window start until it has been answered.
/// A `--tray` start never shows it, and neither does a desk without settings.
pub fn show_autostart_banner(tray_start: bool, settings: Option<&Settings>) -> bool {
    !tray_start && settings.is_some_and(|s| !s.autostart_asked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::{Conn, Model};
    use rocky_proto::pipe::{ClientMsg, Health, ServerMsg, Status};
    use rocky_proto::settings::{Lang, Settings};

    fn snapshot(settings: Settings) -> ServerMsg {
        ServerMsg::Snapshot {
            agents: Vec::new(),
            aggregate: Status::Idle,
            health: Health::default(),
            settings,
            repo_pending: Vec::new(),
            translate: rocky_proto::translate::TranslateStatus::default(),
            syntax: Default::default(),
            inbox: Default::default(),
            knowledge_revision: 0,
        }
    }

    #[test]
    fn wire_names_match_settings_keys() {
        let v = serde_json::to_value(Settings::default()).unwrap();
        for s in SettingId::ALL {
            assert!(v.get(s.wire_name()).is_some(), "{}", s.wire_name());
        }
        assert!(v.get("lang").is_some() && v.get("autostart_asked").is_some());
    }

    #[test]
    fn set_messages_carry_wire_values() {
        assert_eq!(
            set_bool(3, SettingId::ToolText, false),
            ClientMsg::Set {
                id: 3,
                name: "tool_text".into(),
                value: serde_json::json!(false)
            }
        );
        assert_eq!(
            set_lang(4, Lang::Id),
            ClientMsg::Set {
                id: 4,
                name: "lang".into(),
                value: serde_json::json!("id")
            }
        );
    }

    #[test]
    fn failed_set_shows_error_until_next_settings() {
        let mut m = Model::new();
        m.set_sent(5);
        m.apply(ServerMsg::Ack {
            id: 5,
            ok: false,
            error: Some("invalid value".into()),
            cleanup_errors: 0,
            notes: Vec::new(),
        });
        assert_eq!(m.set_error(), Some("invalid value"));
        m.apply(ServerMsg::Settings {
            settings: Settings::default(),
        });
        assert_eq!(m.set_error(), None);
    }

    #[test]
    fn ack_for_unsent_id_is_ignored() {
        let mut m = Model::new();
        m.apply(ServerMsg::Ack {
            id: 9,
            ok: false,
            error: Some("boom".into()),
            cleanup_errors: 0,
            notes: Vec::new(),
        });
        assert_eq!(m.set_error(), None);
    }

    #[test]
    fn not_editable_until_connected_with_settings() {
        let mut m = Model::new();
        assert!(!m.editable());
        m.set_conn(Conn::Connected);
        assert!(!m.editable());
        m.apply(snapshot(Settings::default()));
        assert!(m.editable());
    }

    #[test]
    fn banner_only_on_window_start_until_answered() {
        let unanswered = Settings {
            autostart_asked: false,
            ..Settings::default()
        };
        let answered = Settings {
            autostart_asked: true,
            ..Settings::default()
        };
        assert!(show_autostart_banner(false, Some(&unanswered)));
        assert!(!show_autostart_banner(true, Some(&unanswered)));
        assert!(!show_autostart_banner(false, Some(&answered)));
        assert!(!show_autostart_banner(false, None));
    }

    #[test]
    fn cards_setting_round_trip() {
        assert!(SettingId::ALL.contains(&SettingId::Cards));
        assert_eq!(SettingId::Cards.wire_name(), "cards");
        let on = Settings::default();
        assert!(SettingId::Cards.get(&on));
        let off = Settings {
            cards: false,
            ..Settings::default()
        };
        assert!(!SettingId::Cards.get(&off));
        assert_eq!(
            set_bool(9, SettingId::Cards, false),
            ClientMsg::Set {
                id: 9,
                name: "cards".into(),
                value: serde_json::json!(false),
            }
        );
        assert_eq!(
            set_bool(10, SettingId::Cards, true),
            ClientMsg::Set {
                id: 10,
                name: "cards".into(),
                value: serde_json::json!(true),
            }
        );
        assert_eq!(
            crate::i18n::tr(crate::i18n::UiLang::En, &SettingId::Cards.label()),
            "Change cards"
        );
        assert_eq!(
            crate::i18n::tr(crate::i18n::UiLang::Id, &SettingId::Cards.label()),
            "Kartu perubahan"
        );
    }

    #[test]
    fn set_translate_quotes_names_the_key() {
        assert_eq!(
            set_translate_quotes(11, true),
            ClientMsg::Set {
                id: 11,
                name: "translate_quotes".into(),
                value: serde_json::json!(true),
            }
        );
        assert_eq!(
            set_translate_quotes(12, false),
            ClientMsg::Set {
                id: 12,
                name: "translate_quotes".into(),
                value: serde_json::json!(false),
            }
        );
    }
}

#[cfg(test)]
#[test]
fn live_syntax_notes_setting_uses_persisted_key_and_both_labels() {
    use crate::i18n::{UiLang, tr};

    let setting = SettingId::SyntaxNotesLive;
    assert!(setting.get(&Settings::default()));
    assert_eq!(
        tr(UiLang::En, &setting.label()),
        "Syntax notes while agents edit"
    );
    assert_eq!(
        tr(UiLang::Id, &setting.label()),
        "Catatan sintaks saat agen mengedit"
    );
    assert_eq!(
        set_bool(2, setting, false),
        ClientMsg::Set {
            id: 2,
            name: "syntax_notes_live".into(),
            value: serde_json::json!(false),
        }
    );
}

#[cfg(test)]
#[test]
fn syntax_notes_setting_uses_persisted_key_and_both_labels() {
    use crate::i18n::{UiLang, tr};

    let setting = SettingId::SyntaxNotesInDiff;
    assert!(setting.get(&Settings::default()));
    assert_eq!(
        tr(UiLang::En, &setting.label()),
        "Syntax explanations in diff"
    );
    assert_eq!(
        tr(UiLang::Id, &setting.label()),
        "Penjelasan sintaks pada diff"
    );
    assert_eq!(
        set_bool(1, setting, false),
        ClientMsg::Set {
            id: 1,
            name: "syntax_notes_in_diff".into(),
            value: serde_json::json!(false),
        }
    );
}

#[cfg(test)]
#[test]
fn syntax_packs_note_shows_versions_or_the_install_hint() {
    use rocky_proto::pipe::{PackInfo, SyntaxGlossary};

    let mut model = SyntaxGlossaryModel::new();
    assert_eq!(
        syntax_packs_note(&model, UiLang::En),
        "Install a syntax dictionary: rocky pack add rust"
    );
    assert_eq!(
        syntax_packs_note(&model, UiLang::Id),
        "Pasang kamus sintaks: rocky pack add rust"
    );

    model.replace(SyntaxGlossary {
        packs: vec![
            PackInfo {
                id: "rust".into(),
                version: "1.0.0".into(),
                pinned: true,
            },
            PackInfo {
                id: "typescript".into(),
                version: "1.0.0".into(),
                pinned: false,
            },
        ],
        entries: Vec::new(),
    });
    assert_eq!(
        syntax_packs_note(&model, UiLang::En),
        "rust 1.0.0, typescript 1.0.0"
    );
}
