//! Project sidebar: one button per project, or a scrolling strip when narrow.

use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, SharedString, Stateful, div, px, rgb};

use super::{AtlasAction, OnAtlasAction};
use crate::atlas_model::ProjectId;
use crate::atlas_model::projects::{ProjectRow, ProjectState, SessionChip};
use crate::i18n::{AtlasMsg, CardMsg, Msg, UiLang, atlas_text, card_text, tr};
use crate::ui::harness::{HarnessKind, session_badge_with_tooltip};
use crate::ui::status::{failures_chip, status_pill};
use crate::ui::theme::ThemePalette;
use rocky_proto::pipe::Status;

pub(crate) const SIDEBAR_WIDTH: f32 = 224.0;
const STRIP_ROW_WIDTH: f32 = 220.0;
const BADGE_ICON: f32 = 14.0;

/// The project list: a 224 px column, or a full-width scrolling strip when
/// `horizontal` is set for narrow windows.
pub fn sidebar<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    rows: &[ProjectRow],
    selected: Option<&ProjectId>,
    horizontal: bool,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Div {
    let buttons: Vec<Stateful<Div>> = rows
        .iter()
        .enumerate()
        .map(|(idx, row)| {
            let button = project_button(theme, lang, row, idx, selected == Some(&row.id), cx, on);
            if horizontal {
                button.w(px(STRIP_ROW_WIDTH)).flex_shrink_0()
            } else {
                button
            }
        })
        .collect();
    if horizontal {
        return div()
            .w_full()
            .flex_shrink_0()
            .child(strip().children(buttons));
    }
    let heading = div()
        .px(px(10.0))
        .pb(px(4.0))
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.text_secondary))
        .child(atlas_text(lang, &AtlasMsg::Projects));
    div()
        .w(px(SIDEBAR_WIDTH))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(heading)
        .children(buttons)
}

/// Horizontal row of project buttons that scrolls on x.
fn strip() -> Stateful<Div> {
    div()
        .id("atlas-sidebar-strip")
        .w_full()
        .flex()
        .flex_row()
        .gap(px(6.0))
        .overflow_x_scroll()
}

fn project_button<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    row: &ProjectRow,
    idx: usize,
    selected: bool,
    cx: &mut Context<T>,
    on: OnAtlasAction<T>,
) -> Stateful<Div> {
    let id = row.id.clone();
    let mut button = row_body(theme, lang, row, selected)
        .id(SharedString::from(format!("atlas-project-{idx}")))
        .tab_index(0)
        .cursor_pointer()
        .focus(|s| {
            s.border_color(rgb(theme.accent))
                .shadow(vec![theme.focus_ring()])
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            on(this, AtlasAction::SelectProject(id.clone()), window, cx);
        }));
    if !selected {
        button = button.hover(|s| s.bg(rgb(theme.bg_surface_hover)));
    }
    button
}

/// The accent edge distinguishes the selected row from the surrounding sidebar.
fn row_body(theme: &ThemePalette, lang: UiLang, row: &ProjectRow, selected: bool) -> Div {
    let name = row
        .name
        .clone()
        .unwrap_or_else(|| tr(lang, &Msg::UnknownRepo));
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .py(px(8.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .border_1();
    body = if selected {
        body.bg(rgb(theme.bg_selected))
            .border_color(rgb(theme.accent))
    } else {
        body.border_color(gpui::transparent_black())
    };
    body.child(name_line(theme, lang, &name, row.state))
        .child(badge_line(theme, lang, row))
}

fn name_line(theme: &ThemePalette, lang: UiLang, name: &str, state: ProjectState) -> Div {
    let state_el = match state {
        ProjectState::NeedsYou => status_pill(theme, lang, Status::NeedsYou),
        ProjectState::Working => status_pill(theme, lang, Status::Working),
        ProjectState::Quiet { idle_secs } => div()
            .flex_shrink_0()
            .whitespace_nowrap()
            .text_size(px(11.5))
            .text_color(rgb(theme.text_secondary))
            .child(tr(lang, &Msg::Age { secs: idle_secs })),
    };
    div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .flex_grow()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme.text_primary))
                .child(name.to_string()),
        )
        .child(state_el)
}

fn session_badge_id(project: &ProjectId, idx: usize, chip: &SessionChip) -> String {
    format!(
        "atlas-project-session:{}:{idx}:{}:{}",
        project.0, chip.key.session_id, chip.key.agent_id
    )
}

fn badge_line(theme: &ThemePalette, lang: UiLang, row: &ProjectRow) -> Div {
    let mut line = div().flex().flex_wrap().items_center().gap(px(4.0));
    for (idx, chip) in row.sessions.iter().enumerate() {
        let kind = HarnessKind::from_id(chip.harness.as_deref());
        line = line.child(session_badge_with_tooltip(
            theme,
            lang,
            session_badge_id(&row.id, idx, chip),
            &kind,
            chip.status,
            px(BADGE_ICON),
        ));
    }
    if row.failures > 0 {
        line = line.child(failures_chip(
            theme,
            card_text(lang, &CardMsg::FailuresChip { n: row.failures }),
        ));
    }
    line
}

#[cfg(test)]
mod tests {
    use gpui::{Fill, Hsla, Overflow, Rgba, Styled, rgb};
    use rocky_proto::pipe::{AgentKey, Status};

    use super::{badge_line, row_body, session_badge_id, strip};
    use crate::atlas_model::ProjectId;
    use crate::atlas_model::projects::{ProjectRow, ProjectState, SessionChip};
    use crate::i18n::UiLang;
    use crate::ui::theme::{ThemeMode, assert_contrast};

    fn row() -> ProjectRow {
        ProjectRow {
            id: ProjectId("/r".into()),
            name: Some("rocky".into()),
            state: ProjectState::Working,
            sessions: vec![SessionChip {
                key: AgentKey {
                    session_id: "s".into(),
                    agent_id: String::new(),
                },
                harness: Some("claude-code".into()),
                status: Status::Working,
            }],
            failures: 2,
            last_event_ms: 0,
        }
    }

    #[test]
    fn selected_row_has_a_visible_edge_in_both_modes() {
        for theme in [ThemeMode::Dark.palette(), ThemeMode::Light.palette()] {
            let fill = Fill::from(Hsla::from(rgb(theme.bg_selected)));
            let mut selected = row_body(theme, UiLang::En, &row(), true);
            let style = selected.style();
            assert_eq!(style.background.as_ref(), Some(&fill));
            let edge = style.border_color.expect("selected row has a border color");
            assert!(
                style
                    .border_widths
                    .left
                    .is_some_and(|width| !width.is_zero())
            );
            let rgba = u32::from(Rgba::from(edge));
            assert_eq!(rgba & 0xFF, 0xFF, "selection edge is opaque");
            let edge_rgb = rgba >> 8;
            assert_contrast(edge_rgb, theme.bg_sidebar, 3.0);
            assert_contrast(edge_rgb, theme.bg_selected, 3.0);

            let mut other = row_body(theme, UiLang::En, &row(), false);
            assert_ne!(other.style().background.as_ref(), Some(&fill));
            assert_ne!(other.style().border_color, Some(edge));
        }
    }

    #[test]
    fn horizontal_sidebar_scrolls_on_x() {
        let mut strip = strip();
        assert_eq!(strip.style().overflow.x, Some(Overflow::Scroll));
    }

    #[test]
    fn session_badge_ids_are_distinct_across_sessions_and_projects() {
        use std::collections::HashSet;

        let chip_a = SessionChip {
            key: AgentKey {
                session_id: "s1".into(),
                agent_id: String::new(),
            },
            harness: Some("claude-code".into()),
            status: Status::Working,
        };
        let chip_sub = SessionChip {
            key: AgentKey {
                session_id: "s1".into(),
                agent_id: "sub-1".into(),
            },
            harness: Some("codex".into()),
            status: Status::NeedsYou,
        };
        let chip_b = SessionChip {
            key: AgentKey {
                session_id: "s2".into(),
                agent_id: String::new(),
            },
            harness: None,
            status: Status::Done,
        };
        let p1 = ProjectId("/repo-a".into());
        let p2 = ProjectId("/repo-b".into());
        let ids = [
            session_badge_id(&p1, 0, &chip_a),
            session_badge_id(&p1, 1, &chip_sub),
            session_badge_id(&p1, 2, &chip_b),
            session_badge_id(&p2, 0, &chip_a),
        ];
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());

        let multi = ProjectRow {
            sessions: vec![chip_a.clone(), chip_sub, chip_b],
            ..row()
        };
        for theme in [ThemeMode::Dark.palette(), ThemeMode::Light.palette()] {
            for lang in [UiLang::En, UiLang::Id] {
                let _ = badge_line(theme, lang, &multi);
            }
        }

        // Changing status for the same session resets its tooltip ID.
        let kind = crate::ui::harness::HarnessKind::from_id(chip_a.harness.as_deref());
        let base = session_badge_id(&p1, 0, &chip_a);
        let tip_working = crate::ui::harness::session_badge_tooltip_id(
            &base,
            ThemeMode::Dark,
            UiLang::En,
            &kind,
            Status::Working,
        );
        let tip_needs_you = crate::ui::harness::session_badge_tooltip_id(
            &base,
            ThemeMode::Dark,
            UiLang::En,
            &kind,
            Status::NeedsYou,
        );
        assert_ne!(tip_working, tip_needs_you);
    }
}
