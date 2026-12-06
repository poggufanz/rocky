//! Far-left icon rail for switching workspace pages and opening Connections.

use gpui::prelude::*;
use gpui::{Context, Div, SharedString, div, px, rgb, svg};
use rocky_proto::pipe::Status;

use crate::cards_model::TooltipLine;
use crate::i18n::{Msg, SetupMsg, UiLang, tr};
use crate::ui::motion;
use crate::ui::sidebar::{OnWorkspaceAction, WorkspaceAction};
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::title_bar::Tab;
use crate::ui::tooltip::{TooltipPlacement, TooltipSpec, TooltipTone, with_rocky_tooltip};

/// Width of the far-left icon rail.
pub const RAIL_W: f32 = 54.0;

const ITEM_SIZE: f32 = 36.0;
const ICON_SIZE: f32 = 16.0;
const ACTIVE_BAR_W: f32 = 2.5;
const ACTIVE_BAR_H: f32 = 18.0;
const BADGE_SIZE: f32 = 6.0;

/// Destinations on the far-left workspace rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailItem {
    Activity,
    Timeline,
    Connections,
    Settings,
}

/// Ordered rail items: top navigation group, then bottom utility group.
pub fn rail_items() -> [RailItem; 4] {
    [
        RailItem::Activity,
        RailItem::Timeline,
        RailItem::Connections,
        RailItem::Settings,
    ]
}

/// Maps the current workspace tab to the highlighted rail icon.
pub fn rail_active(tab: Tab) -> RailItem {
    match tab {
        Tab::Agents => RailItem::Activity,
        Tab::Flow => RailItem::Timeline,
        Tab::Settings => RailItem::Settings,
    }
}

/// Status dot shown on the Connections rail icon; failure beats attention.
pub fn connections_badge(notices: usize, conn_error: bool) -> Option<Status> {
    if conn_error {
        Some(Status::Failed)
    } else if notices > 0 {
        Some(Status::NeedsYou)
    } else {
        None
    }
}

fn rail_id(item: RailItem) -> &'static str {
    match item {
        RailItem::Activity => "rail-activity",
        RailItem::Timeline => "rail-timeline",
        RailItem::Connections => "rail-connections",
        RailItem::Settings => "rail-settings",
    }
}

fn rail_icon(item: RailItem) -> &'static str {
    match item {
        RailItem::Activity => "icons/activity.svg",
        RailItem::Timeline => "icons/timeline.svg",
        RailItem::Connections => "icons/shield.svg",
        RailItem::Settings => "icons/gear.svg",
    }
}

fn rail_action(item: RailItem) -> WorkspaceAction {
    match item {
        RailItem::Activity => WorkspaceAction::Navigate(Tab::Agents),
        RailItem::Timeline => WorkspaceAction::Navigate(Tab::Flow),
        RailItem::Connections => WorkspaceAction::Connections,
        RailItem::Settings => WorkspaceAction::Navigate(Tab::Settings),
    }
}

fn rail_tooltip(item: RailItem, lang: UiLang, summary: &str) -> String {
    match item {
        RailItem::Activity => tr(lang, &Msg::ViewAgents),
        RailItem::Timeline => tr(lang, &Msg::ViewFlow),
        RailItem::Connections => {
            let base = tr(lang, &Msg::Setup(SetupMsg::Connections));
            if summary.is_empty() {
                base
            } else {
                format!("{base} \u{00b7} {summary}")
            }
        }
        RailItem::Settings => tr(lang, &Msg::ViewSettings),
    }
}

fn rail_tooltip_lines(
    item: RailItem,
    lang: UiLang,
    badge: Option<Status>,
    summary: &str,
) -> Vec<TooltipLine> {
    let mut lines = vec![TooltipLine::text(rail_tooltip(item, lang, summary))];
    if item == RailItem::Connections
        && let Some(status) = badge
    {
        lines.push(TooltipLine::text(tr(lang, &Msg::Status(status))));
    }
    lines
}

struct RailButton {
    item: RailItem,
    active: bool,
    badge: Option<Status>,
    tooltip: Vec<TooltipLine>,
}

fn rail_button<T: 'static>(
    theme: &'static ThemePalette,
    spec: RailButton,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let id = rail_id(spec.item);
    let action = rail_action(spec.item);
    let icon_color = if spec.active {
        theme.text_primary
    } else {
        theme.text_secondary
    };
    let mut btn = div()
        .id(SharedString::from(id))
        .tab_index(0)
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .size(px(ITEM_SIZE))
        .rounded(px(8.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .when(spec.active, |el| el.bg(rgb(theme.bg_surface_hover)))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| theme.focus_style(s))
        .child(
            svg()
                .path(rail_icon(spec.item))
                .size(px(ICON_SIZE))
                .flex_shrink_0()
                .text_color(rgb(icon_color)),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            on(this, action.clone(), window, cx);
        }));
    if let Some(status) = spec.badge {
        btn = btn.child(
            div()
                .absolute()
                .top(px(6.0))
                .right(px(6.0))
                .size(px(BADGE_SIZE))
                .rounded_full()
                .bg(rgb(theme.status_colors(status).dot)),
        );
    }
    let tooltip_tone = spec
        .badge
        .map(TooltipTone::from_status)
        .unwrap_or(TooltipTone::Neutral);
    let btn = with_rocky_tooltip(
        format!("tooltip:{id}"),
        TooltipPlacement::Right,
        theme,
        TooltipSpec::from_lines(spec.tooltip).with_tone(tooltip_tone),
        btn,
    );
    let mut slot = div()
        .relative()
        .w_full()
        .h(px(ITEM_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .child(btn);
    if spec.active {
        let bar = div()
            .absolute()
            .left_0()
            .top(px((ITEM_SIZE - ACTIVE_BAR_H) / 2.0))
            .w(px(ACTIVE_BAR_W))
            .h(px(ACTIVE_BAR_H))
            .rounded_r(px(2.0))
            .bg(rgb(theme.brand));
        slot = slot.child(motion::rail_indicator(
            bar,
            SharedString::from(format!("rail-active-bar:{id}")),
        ));
    }
    slot
}

/// Renders the far-left shell rail with top navigation and bottom utility controls.
pub fn rail<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    tab: Tab,
    badge: Option<Status>,
    summary: String,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let active = rail_active(tab);
    let mut top = div().flex().flex_col().items_center().w_full().gap(px(4.0));
    let mut bottom = div().flex().flex_col().items_center().w_full().gap(px(4.0));
    for item in rail_items() {
        let item_badge = (item == RailItem::Connections).then_some(badge).flatten();
        let row = rail_button(
            theme,
            RailButton {
                item,
                active: item == active,
                badge: item_badge,
                tooltip: rail_tooltip_lines(item, lang, item_badge, &summary),
            },
            cx,
            on,
        );
        match item {
            RailItem::Activity | RailItem::Timeline => top = top.child(row),
            RailItem::Connections | RailItem::Settings => bottom = bottom.child(row),
        }
    }
    div()
        .flex()
        .flex_col()
        .flex_none()
        .items_center()
        .w(px(RAIL_W))
        .h_full()
        .py(px(8.0))
        .bg(rgb(theme.bg_shell))
        .child(top)
        .child(div().flex_1())
        .child(bottom)
}

#[cfg(test)]
mod tests {
    use rocky_proto::pipe::Status;

    use super::*;
    use crate::ui::title_bar::Tab;

    #[test]
    fn rail_marks_the_tab_page() {
        assert_eq!(rail_active(Tab::Agents), RailItem::Activity);
        assert_eq!(rail_active(Tab::Flow), RailItem::Timeline);
        assert_eq!(rail_active(Tab::Settings), RailItem::Settings);
    }

    #[test]
    fn connections_badge_prefers_failure() {
        assert_eq!(connections_badge(0, false), None);
        assert_eq!(connections_badge(2, false), Some(Status::NeedsYou));
        assert_eq!(connections_badge(2, true), Some(Status::Failed));
        assert_eq!(connections_badge(0, true), Some(Status::Failed));
    }

    #[test]
    fn rail_items_order_and_tooltips_match_user_facing_labels() {
        assert_eq!(
            rail_items(),
            [
                RailItem::Activity,
                RailItem::Timeline,
                RailItem::Connections,
                RailItem::Settings,
            ]
        );
        assert_eq!(rail_tooltip(RailItem::Activity, UiLang::En, ""), "Activity");
        assert_eq!(
            rail_tooltip(RailItem::Activity, UiLang::Id, ""),
            "Aktivitas"
        );
        assert_eq!(rail_tooltip(RailItem::Timeline, UiLang::En, ""), "Timeline");
        assert_eq!(rail_tooltip(RailItem::Timeline, UiLang::Id, ""), "Linimasa");
        assert_eq!(
            rail_tooltip(
                RailItem::Connections,
                UiLang::En,
                "2 agents connected \u{00b7} 0 notices"
            ),
            "Connections \u{00b7} 2 agents connected \u{00b7} 0 notices"
        );
        assert_eq!(
            rail_tooltip(
                RailItem::Connections,
                UiLang::Id,
                "2 agen terhubung \u{00b7} 0 catatan"
            ),
            "Koneksi \u{00b7} 2 agen terhubung \u{00b7} 0 catatan"
        );
        assert_eq!(rail_tooltip(RailItem::Settings, UiLang::En, ""), "Settings");
        assert_eq!(
            rail_tooltip(RailItem::Settings, UiLang::Id, ""),
            "Pengaturan"
        );
    }

    #[test]
    fn connections_tooltip_distinguishes_badge_status_with_identical_counts() {
        for (lang, summary, needs_you_status, failed_status) in [
            (
                UiLang::En,
                "0 agents connected \u{00b7} 1 notice",
                "needs you",
                "failed",
            ),
            (
                UiLang::Id,
                "0 agen terhubung \u{00b7} 1 catatan",
                "perlu Anda",
                "gagal",
            ),
        ] {
            let clean = rail_tooltip_lines(RailItem::Connections, lang, None, summary);
            let notice =
                rail_tooltip_lines(RailItem::Connections, lang, Some(Status::NeedsYou), summary);
            let failed =
                rail_tooltip_lines(RailItem::Connections, lang, Some(Status::Failed), summary);

            assert_eq!(clean.len(), 1);
            assert_eq!(notice.len(), 2);
            assert_eq!(failed.len(), 2);
            assert_eq!(notice[0], clean[0]);
            assert_eq!(failed[0], clean[0]);
            assert_eq!(notice[1], TooltipLine::text(needs_you_status));
            assert_eq!(failed[1], TooltipLine::text(failed_status));
            assert_ne!(notice, failed);
        }
    }
}
