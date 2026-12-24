use super::*;
use crate::atlas_model::{AtlasLayout, SkyWindow};

fn s(v: &str) -> String {
    v.to_string()
}

fn check(msg: AtlasMsg, en: &str, id: &str) {
    assert_eq!(atlas_text(UiLang::En, &msg), en, "en {msg:?}");
    assert_eq!(atlas_text(UiLang::Id, &msg), id, "id {msg:?}");
}

#[test]
fn atlas_copy_renders_en_and_id() {
    check(AtlasMsg::Projects, "Projects", "Proyek");
    check(AtlasMsg::SkyChart, "Timeline", "Linimasa");
    check(
        AtlasMsg::Constellation,
        "Turn steps",
        "Langkah dalam giliran ini",
    );
    check(
        AtlasMsg::LayoutShortcut(AtlasLayout::Sky),
        "Timeline (1)",
        "Linimasa (1)",
    );
    check(
        AtlasMsg::LayoutShortcut(AtlasLayout::Constellation),
        "Turn steps (2)",
        "Langkah dalam giliran ini (2)",
    );
    check(
        AtlasMsg::SkySub { repo: s("rocky") },
        "every agent step in rocky, by time",
        "setiap langkah agen di rocky, menurut waktu",
    );
    check(AtlasMsg::Window(SkyWindow::Min10), "10 min", "10 mnt");
    check(AtlasMsg::Window(SkyWindow::Min30), "30 min", "30 mnt");
    check(AtlasMsg::Window(SkyWindow::Hours2), "2 hours", "2 jam");
    check(AtlasMsg::WindowShort(SkyWindow::Min10), "10m", "10 mnt");
    check(AtlasMsg::WindowShort(SkyWindow::Min30), "30m", "30 mnt");
    check(AtlasMsg::WindowShort(SkyWindow::Hours2), "2h", "2 jam");
    check(AtlasMsg::Legend, "Legend", "Keterangan");
    check(
        AtlasMsg::Quiet {
            window: s("10 min"),
            last: s("4m ago"),
            action: Some(s("cargo test")),
        },
        "No steps in the last 10 min. Last step 4m ago, cargo test",
        "Tidak ada langkah dalam 10 min terakhir. Langkah terakhir 4m ago, cargo test",
    );
    check(
        AtlasMsg::Quiet {
            window: s("10 min"),
            last: s("4m ago"),
            action: None,
        },
        "No steps in the last 10 min. Last step 4m ago",
        "Tidak ada langkah dalam 10 min terakhir. Langkah terakhir 4m ago",
    );
    check(
        AtlasMsg::Earlier {
            at: s("12:01"),
            edits: 1,
        },
        "earlier: turn 12:01, 1 edit",
        "sebelumnya: turn 12:01, 1 edit",
    );
    check(
        AtlasMsg::Earlier {
            at: s("12:01"),
            edits: 3,
        },
        "earlier: turn 12:01, 3 edits",
        "sebelumnya: turn 12:01, 3 edit",
    );
    check(
        AtlasMsg::LegendSize,
        "dot size: step duration, under 1s, 1 to 10s, over 10s",
        "ukuran titik: durasi langkah, di bawah 1 dtk, 1 sampai 10 dtk, di atas 10 dtk",
    );
    check(AtlasMsg::LegendFailed, "failed", "gagal");
    check(AtlasMsg::LegendRunning, "running now", "sedang berjalan");
    check(
        AtlasMsg::LegendLines,
        "Lines join one turn's steps in order. Amber: the turn running now.",
        "Garis menyambung langkah satu turn sesuai urutan. Kuning keemasan: turn yang sedang berjalan.",
    );
    check(
        AtlasMsg::LegendGaps,
        "Long idle gaps are shortened; a // mark shows how much time is hidden.",
        "Jeda panjang dipersingkat; tanda // menunjukkan berapa lama waktu yang disembunyikan.",
    );
    check(
        AtlasMsg::LegendRows,
        "Rows: what kind of step. Line: the order the agent took them.",
        "Baris: jenis langkah. Garis: urutan yang diambil agen.",
    );
    check(
        AtlasMsg::ClickStar,
        "Click a step to inspect it.",
        "Klik langkah untuk melihat detailnya.",
    );
    check(
        AtlasMsg::OpenProject { name: s("rocky") },
        "Open rocky",
        "Buka rocky",
    );
    check(AtlasMsg::More { n: 4 }, "+4 more", "+4 lagi");
    check(
        AtlasMsg::SelectedStep { n: 2, of: 9 },
        "Selected step 2 of 9",
        "Langkah terpilih 2 dari 9",
    );
    check(AtlasMsg::RanAt, "ran at", "jalan");
    check(AtlasMsg::Session, "session", "sesi");
    check(AtlasMsg::Turn, "turn", "turn");
    check(AtlasMsg::Copy, "Copy", "Salin");
    check(
        AtlasMsg::FailedAfter { dur: s("2s") },
        "failed after 2s",
        "gagal setelah 2s",
    );
    check(
        AtlasMsg::RunningFor { dur: s("2s") },
        "running 2s",
        "berjalan 2s",
    );
    check(
        AtlasMsg::NeedsYouFor { dur: s("2s") },
        "needs you 2s",
        "perlu Anda 2s",
    );
    check(AtlasMsg::Took { dur: s("2s") }, "took 2s", "makan 2s");
    check(
        AtlasMsg::TurnSteps {
            at: s("12:01"),
            n: 1,
        },
        "turn 12:01, 1 step in order",
        "turn 12:01, 1 langkah berurutan",
    );
    check(
        AtlasMsg::TurnSteps {
            at: s("12:01"),
            n: 5,
        },
        "turn 12:01, 5 steps in order",
        "turn 12:01, 5 langkah berurutan",
    );
    check(
        AtlasMsg::PrevTurn { at: s("12:01") },
        "Previous turn, 12:01",
        "Turn sebelumnya, 12:01",
    );
    check(AtlasMsg::NextTurn, "Next turn", "Turn berikutnya");
    check(
        AtlasMsg::LastEvent { at: s("4m ago") },
        "last event 4m ago",
        "event terakhir 4m ago",
    );
    check(AtlasMsg::KeyStep, "step", "langkah");
    check(AtlasMsg::KeyLayout, "layout", "tata letak");
    check(AtlasMsg::KeyFind, "find file", "cari file");
}

#[test]
fn chart_row_names_and_scale_unit_render_en_and_id() {
    check(AtlasMsg::Now, "now", "kini");
    check(AtlasMsg::RowEdit, "edit", "edit");
    check(AtlasMsg::RowRead, "read", "baca");
    check(AtlasMsg::RowCmd, "cmd", "cmd");
}

#[test]
fn atlas_labels_have_no_metaphor_words() {
    const BANNED: &[&str] = &[
        "star",
        "stars",
        "sky",
        "constellation",
        "constellations",
        "atlas",
        "strand",
        "strands",
        "observatory",
        "bintang",
        "langit",
        "konstelasi",
    ];
    let all = [
        AtlasMsg::Projects,
        AtlasMsg::SkyChart,
        AtlasMsg::Constellation,
        AtlasMsg::LayoutShortcut(AtlasLayout::Sky),
        AtlasMsg::LayoutShortcut(AtlasLayout::Constellation),
        AtlasMsg::SkySub { repo: s("rocky") },
        AtlasMsg::Window(SkyWindow::Min10),
        AtlasMsg::Window(SkyWindow::Min30),
        AtlasMsg::Window(SkyWindow::Hours2),
        AtlasMsg::WindowShort(SkyWindow::Min10),
        AtlasMsg::WindowShort(SkyWindow::Min30),
        AtlasMsg::WindowShort(SkyWindow::Hours2),
        AtlasMsg::Legend,
        AtlasMsg::Quiet {
            window: s("10 min"),
            last: s("4m ago"),
            action: Some(s("cargo test")),
        },
        AtlasMsg::Earlier {
            at: s("12:01"),
            edits: 2,
        },
        AtlasMsg::LegendSize,
        AtlasMsg::LegendFailed,
        AtlasMsg::LegendRunning,
        AtlasMsg::LegendLines,
        AtlasMsg::LegendGaps,
        AtlasMsg::LegendRows,
        AtlasMsg::ClickStar,
        AtlasMsg::OpenProject { name: s("rocky") },
        AtlasMsg::More { n: 4 },
        AtlasMsg::SelectedStep { n: 2, of: 9 },
        AtlasMsg::RanAt,
        AtlasMsg::Session,
        AtlasMsg::Turn,
        AtlasMsg::Copy,
        AtlasMsg::FailedAfter { dur: s("2s") },
        AtlasMsg::RunningFor { dur: s("2s") },
        AtlasMsg::NeedsYouFor { dur: s("2s") },
        AtlasMsg::Took { dur: s("2s") },
        AtlasMsg::TurnSteps {
            at: s("12:01"),
            n: 3,
        },
        AtlasMsg::PrevTurn { at: s("12:01") },
        AtlasMsg::NextTurn,
        AtlasMsg::LastEvent { at: s("4m ago") },
        AtlasMsg::KeyStep,
        AtlasMsg::KeyLayout,
        AtlasMsg::KeyFind,
        AtlasMsg::Now,
        AtlasMsg::RowEdit,
        AtlasMsg::RowRead,
        AtlasMsg::RowCmd,
    ];
    for msg in all {
        for lang in [UiLang::En, UiLang::Id] {
            let text = atlas_text(lang, &msg);
            let lower = text.to_lowercase();
            for word in lower.split(|c: char| !c.is_alphanumeric()) {
                assert!(
                    !BANNED.contains(&word),
                    "metaphor word `{word}` in `{text}` ({lang:?} {msg:?})"
                );
            }
        }
    }
}
