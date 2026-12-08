use super::*;

#[test]
fn workspace_copy_explains_activity_timeline_and_other_files_in_both_languages() {
    for (lang, activity, timeline, settings, other_files) in [
        (
            UiLang::En,
            "Activity",
            "Timeline",
            "Settings",
            "Other files",
        ),
        (
            UiLang::Id,
            "Aktivitas",
            "Linimasa",
            "Pengaturan",
            "File lain",
        ),
    ] {
        assert_eq!(tr(lang, &Msg::ViewAgents), activity);
        assert_eq!(tr(lang, &Msg::ViewFlow), timeline);
        assert_eq!(tr(lang, &Msg::ViewSettings), settings);
        assert_eq!(card_text(lang, &CardMsg::OutsideRepo), other_files);
    }
}

#[test]
fn connections_copy_localizes_the_label_and_status_counts() {
    for (lang, label, notices, summary) in [
        (
            UiLang::En,
            "Connections",
            "3 notices",
            "1 agent connected · 3 notices",
        ),
        (
            UiLang::Id,
            "Koneksi",
            "3 catatan",
            "1 agen terhubung · 3 catatan",
        ),
    ] {
        assert_eq!(tr(lang, &Msg::Setup(SetupMsg::Connections)), label);
        assert_eq!(
            tr(lang, &Msg::Setup(SetupMsg::NoticeCount { n: 3 })),
            notices
        );
        assert_eq!(
            tr(
                lang,
                &Msg::Setup(SetupMsg::ConnectionSummary {
                    agents: 1,
                    notices: 3
                })
            ),
            summary
        );
    }
}

#[test]
fn empty_attempts_copy_describes_only_what_is_shown() {
    assert_eq!(
        card_text(UiLang::En, &CardMsg::RelatedEmpty),
        "No earlier attempts shown"
    );
    assert_eq!(
        card_text(UiLang::Id, &CardMsg::RelatedEmpty),
        "Tidak ada upaya sebelumnya yang ditampilkan"
    );
}

#[test]
fn now_card_copy_renders_en_and_id_with_plurals() {
    assert_eq!(
        card_text(UiLang::En, &CardMsg::FailuresChip { n: 1 }),
        "1 failed"
    );
    assert_eq!(
        card_text(UiLang::Id, &CardMsg::FailuresChip { n: 3 }),
        "3 gagal"
    );
    assert_eq!(
        card_text(UiLang::En, &CardMsg::CrossSessionPrompt),
        "Message from another session"
    );
    assert_eq!(
        card_text(UiLang::Id, &CardMsg::CrossSessionPrompt),
        "Pesan dari sesi lain"
    );
}

#[test]
fn sidebar_count_copy_renders_en_and_id_with_plurals() {
    assert_eq!(
        tr(UiLang::En, &Msg::DaemonConnected { active: 0 }),
        "Rocky connected \u{00b7} 0 active agents"
    );
    assert_eq!(
        tr(UiLang::En, &Msg::DaemonConnected { active: 1 }),
        "Rocky connected \u{00b7} 1 active agent"
    );
    assert_eq!(
        tr(UiLang::En, &Msg::DaemonConnected { active: 2 }),
        "Rocky connected \u{00b7} 2 active agents"
    );
    assert_eq!(
        tr(UiLang::Id, &Msg::DaemonConnected { active: 0 }),
        "Rocky terhubung \u{00b7} 0 agen aktif"
    );
    assert_eq!(
        tr(UiLang::Id, &Msg::DaemonConnected { active: 1 }),
        "Rocky terhubung \u{00b7} 1 agen aktif"
    );
    assert_eq!(
        tr(UiLang::Id, &Msg::DaemonConnected { active: 2 }),
        "Rocky terhubung \u{00b7} 2 agen aktif"
    );
    assert_eq!(
        tr(UiLang::En, &Msg::SidebarMoreAgents { n: 12 }),
        "+12 more"
    );
    assert_eq!(
        tr(UiLang::Id, &Msg::SidebarMoreAgents { n: 12 }),
        "+12 lainnya"
    );
}

#[test]
fn rocky_brand_capitalization_is_consistent_across_en_and_id_ui_copy() {
    assert_eq!(crate::ui::title_bar::BRAND_WORDMARK, "Rocky");
    for (msg, want_en, want_id) in [
        (
            Msg::DaemonConnected { active: 1 },
            "Rocky connected \u{00b7} 1 active agent",
            "Rocky terhubung \u{00b7} 1 agen aktif",
        ),
        (
            Msg::ConnUnresponsive,
            "Rocky is not responding.",
            "Rocky tidak merespons.",
        ),
        (
            Msg::SettingsReadOnly,
            "Settings are read-only while Rocky is not connected.",
            "Pengaturan hanya-baca selama Rocky tidak terhubung.",
        ),
        (
            Msg::Autostart,
            "Start Rocky when you sign in",
            "Jalankan Rocky saat Anda masuk",
        ),
        (
            Msg::AutostartQuestion,
            "Start Rocky when you sign in?",
            "Jalankan Rocky saat Anda masuk?",
        ),
        (Msg::MenuOpen, "Open Rocky", "Buka Rocky"),
        (
            Msg::Tooltip {
                working: 0,
                needs_you: 0,
                failed: 0,
                done: 0,
                idle: 0,
            },
            "Rocky: idle",
            "Rocky: tidak aktif",
        ),
        (
            Msg::Setup(SetupMsg::HarnessForeign),
            "other Rocky entry",
            "entri Rocky lain",
        ),
        (
            Msg::Setup(SetupMsg::TranslateEngineError),
            "Could not start the Rocky CLI that runs translation. Check that Rocky is installed.",
            "CLI Rocky untuk terjemahan tidak bisa dijalankan. Pastikan Rocky terpasang.",
        ),
    ] {
        assert_eq!(tr(UiLang::En, &msg), want_en);
        assert_eq!(tr(UiLang::Id, &msg), want_id);
        assert!(!tr(UiLang::En, &msg).contains("rocky"));
        assert!(!tr(UiLang::Id, &msg).contains("rocky"));
    }
}
