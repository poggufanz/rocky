//! Far-left icon rail for switching workspace pages, opening Connections,
//! and accessing the anchored Help / Panduan popover.

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, MouseButton, SharedString, Window, deferred,
    div, px, rgb, svg,
};
use rocky_proto::pipe::Status;

use crate::cards_model::TooltipLine;
use crate::i18n::{InboxMsg, Msg, SetupMsg, UiLang, inbox_text, tr};
use crate::ui::motion;
use crate::ui::sidebar::{OnWorkspaceAction, WorkspaceAction};
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::title_bar::Tab;
use crate::ui::tooltip::{
    TooltipPlacement, TooltipSpec, TooltipTone, mono_font, with_rocky_tooltip,
};

/// Width of the far-left icon rail.
pub const RAIL_W: f32 = 54.0;

const ITEM_SIZE: f32 = 36.0;
const ICON_SIZE: f32 = 16.0;
const ACTIVE_BAR_W: f32 = 2.5;
const ACTIVE_BAR_H: f32 = 18.0;
const BADGE_SIZE: f32 = 6.0;
const HELP_POPOVER_W: f32 = 264.0;

/// Destinations on the far-left workspace rail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailItem {
    Activity,
    Timeline,
    Knowledge,
    Connections,
    Help,
    Settings,
}

/// Actions emitted by the anchored Help popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HelpPopoverAction {
    OpenSetupCheck,
    OpenWhatsNew,
    ToggleShortcuts,
    Close,
}

pub type OnHelpAction<T> = fn(&mut T, HelpPopoverAction, &mut Window, &mut Context<T>);

/// Ordered rail items: top 3 navigation group (Activity, Timeline, Knowledge),
/// then bottom 3 utility group (Connections, Help, Settings).
pub fn rail_items() -> [RailItem; 6] {
    [
        RailItem::Activity,
        RailItem::Timeline,
        RailItem::Knowledge,
        RailItem::Connections,
        RailItem::Help,
        RailItem::Settings,
    ]
}

/// Maps the current workspace tab to the highlighted rail icon.
pub fn rail_active(tab: Tab) -> RailItem {
    match tab {
        Tab::Agents => RailItem::Activity,
        Tab::Flow => RailItem::Timeline,
        Tab::Knowledge => RailItem::Knowledge,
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

/// Lightweight attention indicator shown on the Activity rail icon when
/// `risky_count + triage_count > 0`.
pub fn activity_badge(risky_count: u32, triage_count: u32) -> Option<Status> {
    (risky_count.saturating_add(triage_count) > 0).then_some(Status::NeedsYou)
}

fn rail_id(item: RailItem) -> &'static str {
    match item {
        RailItem::Activity => "rail-activity",
        RailItem::Timeline => "rail-timeline",
        RailItem::Knowledge => "rail-knowledge",
        RailItem::Connections => "rail-connections",
        RailItem::Help => "rail-help",
        RailItem::Settings => "rail-settings",
    }
}

fn rail_icon(item: RailItem) -> &'static str {
    match item {
        RailItem::Activity => "icons/activity.svg",
        RailItem::Timeline => "icons/timeline.svg",
        RailItem::Knowledge => "icons/book.svg",
        RailItem::Connections => "icons/shield.svg",
        RailItem::Help => "icons/help.svg",
        RailItem::Settings => "icons/gear.svg",
    }
}

fn rail_tooltip(item: RailItem, lang: UiLang, summary: &str) -> String {
    match item {
        RailItem::Activity => tr(lang, &Msg::ViewAgents),
        RailItem::Timeline => tr(lang, &Msg::ViewFlow),
        RailItem::Knowledge => tr(lang, &Msg::ViewKnowledge),
        RailItem::Connections => {
            let base = tr(lang, &Msg::Setup(SetupMsg::Connections));
            if summary.is_empty() {
                base
            } else {
                format!("{base} \u{00b7} {summary}")
            }
        }
        RailItem::Help => tr(lang, &Msg::Setup(SetupMsg::HelpButton)),
        RailItem::Settings => tr(lang, &Msg::ViewSettings),
    }
}

fn rail_tooltip_lines(
    item: RailItem,
    lang: UiLang,
    badge: Option<Status>,
    summary: &str,
    inbox_count: u32,
) -> Vec<TooltipLine> {
    let mut lines = vec![TooltipLine::text(rail_tooltip(item, lang, summary))];
    if item == RailItem::Activity && inbox_count > 0 {
        lines.push(TooltipLine::text(inbox_text(
            lang,
            &InboxMsg::RailAttentionTooltip { n: inbox_count },
        )));
    } else if item == RailItem::Connections
        && let Some(status) = badge
    {
        lines.push(TooltipLine::text(tr(lang, &Msg::Status(status))));
    }
    lines
}

struct RailButton {
    item: RailItem,
    active: bool,
    highlight: bool,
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
    let icon_color = if spec.active || spec.highlight {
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
        .when(spec.active || spec.highlight, |el| {
            el.bg(rgb(theme.bg_surface_hover))
        })
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| theme.focus_style(s))
        .child(
            svg()
                .path(rail_icon(spec.item))
                .size(px(ICON_SIZE))
                .flex_shrink_0()
                .text_color(rgb(icon_color)),
        );
    btn = match spec.item {
        RailItem::Help => btn
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    on(this, WorkspaceAction::HelpMouseDown, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                on(
                    this,
                    WorkspaceAction::HelpClick {
                        is_mouse: matches!(ev, ClickEvent::Mouse(_)),
                    },
                    window,
                    cx,
                );
            })),
        other => {
            let action = match other {
                RailItem::Activity => WorkspaceAction::Navigate(Tab::Agents),
                RailItem::Timeline => WorkspaceAction::Navigate(Tab::Flow),
                RailItem::Knowledge => WorkspaceAction::Navigate(Tab::Knowledge),
                RailItem::Connections => WorkspaceAction::Connections,
                RailItem::Settings => WorkspaceAction::Navigate(Tab::Settings),
                RailItem::Help => unreachable!(),
            };
            btn.on_click(cx.listener(move |this, _, window, cx| {
                on(this, action.clone(), window, cx);
            }))
        }
    };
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
#[allow(clippy::too_many_arguments)]
pub fn rail<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    tab: Tab,
    badge: Option<Status>,
    activity_inbox_count: u32,
    summary: String,
    connections_open: bool,
    help_open: bool,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let active = rail_active(tab);
    let mut top = div().flex().flex_col().items_center().w_full().gap(px(4.0));
    let mut bottom = div().flex().flex_col().items_center().w_full().gap(px(4.0));
    for item in rail_items() {
        let item_badge = match item {
            RailItem::Activity => activity_badge(activity_inbox_count, 0),
            RailItem::Connections => badge,
            _ => None,
        };
        let row = rail_button(
            theme,
            RailButton {
                item,
                active: item == active,
                highlight: (item == RailItem::Connections && connections_open)
                    || (item == RailItem::Help && help_open),
                badge: item_badge,
                tooltip: rail_tooltip_lines(item, lang, item_badge, &summary, activity_inbox_count),
            },
            cx,
            on,
        );
        match item {
            RailItem::Activity | RailItem::Timeline | RailItem::Knowledge => top = top.child(row),
            RailItem::Connections | RailItem::Help | RailItem::Settings => {
                bottom = bottom.child(row)
            }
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

/// Compact inline keyboard shortcut reference rows shown inside the Help popover.
pub fn keyboard_shortcuts(lang: UiLang) -> Vec<(&'static str, String)> {
    [
        ("/", SetupMsg::HelpShortcutSearch),
        ("j / k", SetupMsg::HelpShortcutNavigate),
        ("Enter / d", SetupMsg::HelpShortcutDiff),
        ("t", SetupMsg::HelpShortcutTheme),
        ("Esc", SetupMsg::HelpShortcutEscape),
        ("Tab", SetupMsg::HelpShortcutFocus),
    ]
    .into_iter()
    .map(|(keys, msg)| (keys, tr(lang, &Msg::Setup(msg))))
    .collect()
}

fn popover_menu_row<T: 'static>(
    theme: &ThemePalette,
    id: &'static str,
    label: String,
    action: HelpPopoverAction,
    active: bool,
    cx: &mut Context<T>,
    on: OnHelpAction<T>,
) -> Div {
    div().w_full().child(
        div()
            .id(SharedString::from(id))
            .tab_index(0)
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(6.0))
            .border_hairline()
            .border_color(gpui::transparent_black())
            .when(active, |el| el.bg(rgb(theme.bg_surface_hover)))
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_primary))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
            .focus(|s| theme.focus_style(s))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| on(this, action, window, cx))),
    )
}

/// Anchored popover rendered beside the bottom-left Help rail icon.
pub fn help_popover<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    shortcuts_open: bool,
    cx: &mut Context<T>,
    on: OnHelpAction<T>,
) -> AnyElement {
    let mut panel = div()
        .id("rail-help-popover")
        .occlude()
        .absolute()
        .left(px(RAIL_W + 6.0))
        .bottom(px(46.0))
        .w(px(HELP_POPOVER_W))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .p(px(8.0))
        .rounded(px(9.0))
        .bg(rgb(theme.bg_elevated))
        .border_hairline()
        .border_color(theme.border_subtle)
        .shadow(vec![theme.float_shadow()])
        .on_mouse_down_out(cx.listener(move |this, _, window, cx| {
            on(this, HelpPopoverAction::Close, window, cx);
        }))
        .child(popover_menu_row(
            theme,
            "help-item-setup-tour",
            tr(lang, &Msg::Setup(SetupMsg::HelpSetupCheckTour)),
            HelpPopoverAction::OpenSetupCheck,
            false,
            cx,
            on,
        ))
        .child(popover_menu_row(
            theme,
            "help-item-whats-new",
            tr(lang, &Msg::Setup(SetupMsg::HelpWhatsNew)),
            HelpPopoverAction::OpenWhatsNew,
            false,
            cx,
            on,
        ))
        .child(popover_menu_row(
            theme,
            "help-item-shortcuts",
            tr(lang, &Msg::Setup(SetupMsg::HelpKeyboardShortcuts)),
            HelpPopoverAction::ToggleShortcuts,
            shortcuts_open,
            cx,
            on,
        ));

    if shortcuts_open {
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .mt(px(4.0))
            .pt(px(8.0))
            .px(px(6.0))
            .pb(px(4.0))
            .border_t_hairline()
            .border_color(theme.border_subtle);
        for (keys, desc) in keyboard_shortcuts(lang) {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.text_secondary))
                            .child(desc),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(rgb(theme.bg_tooltip_kbd))
                            .border_hairline()
                            .border_color(theme.border_tooltip_kbd)
                            .font_family(mono_font())
                            .text_size(px(11.0))
                            .text_color(rgb(theme.text_tooltip_kbd))
                            .child(keys),
                    ),
            );
        }
        panel = panel.child(list);
    }

    let animated = motion::popover_enter(panel, SharedString::from("rail-help-popover-enter"));
    deferred(animated).with_priority(2).into_any_element()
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
        assert_eq!(rail_active(Tab::Knowledge), RailItem::Knowledge);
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
    fn activity_badge_and_tooltip_reflect_inbox_attention_counts() {
        assert_eq!(activity_badge(0, 0), None);
        assert_eq!(activity_badge(1, 0), Some(Status::NeedsYou));
        assert_eq!(activity_badge(0, 2), Some(Status::NeedsYou));
        assert_eq!(activity_badge(3, 2), Some(Status::NeedsYou));

        let en_clear = rail_tooltip_lines(RailItem::Activity, UiLang::En, None, "", 0);
        assert_eq!(en_clear, vec![TooltipLine::text("Activity")]);

        let en_busy = rail_tooltip_lines(
            RailItem::Activity,
            UiLang::En,
            Some(Status::NeedsYou),
            "",
            3,
        );
        assert_eq!(
            en_busy,
            vec![
                TooltipLine::text("Activity"),
                TooltipLine::text("3 items need attention"),
            ]
        );

        let id_busy = rail_tooltip_lines(
            RailItem::Activity,
            UiLang::Id,
            Some(Status::NeedsYou),
            "",
            2,
        );
        assert_eq!(
            id_busy,
            vec![
                TooltipLine::text("Aktivitas"),
                TooltipLine::text("2 item perlu perhatianmu"),
            ]
        );
    }

    #[test]
    fn rail_items_order_and_tooltips_match_user_facing_labels() {
        assert_eq!(
            rail_items(),
            [
                RailItem::Activity,
                RailItem::Timeline,
                RailItem::Knowledge,
                RailItem::Connections,
                RailItem::Help,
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
            rail_tooltip(RailItem::Knowledge, UiLang::En, ""),
            "Rules & Memory"
        );
        assert_eq!(
            rail_tooltip(RailItem::Knowledge, UiLang::Id, ""),
            "Aturan & Memori"
        );
        assert_eq!(rail_icon(RailItem::Knowledge), "icons/book.svg");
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
        assert_eq!(rail_tooltip(RailItem::Help, UiLang::En, ""), "Help");
        assert_eq!(rail_tooltip(RailItem::Help, UiLang::Id, ""), "Panduan");
        assert_eq!(rail_tooltip(RailItem::Settings, UiLang::En, ""), "Settings");
        assert_eq!(
            rail_tooltip(RailItem::Settings, UiLang::Id, ""),
            "Pengaturan"
        );
    }

    #[test]
    fn keyboard_shortcuts_render_in_both_languages() {
        for lang in [UiLang::En, UiLang::Id] {
            let rows = keyboard_shortcuts(lang);
            assert_eq!(rows.len(), 6);
            assert!(rows.iter().all(|(k, d)| !k.is_empty() && !d.is_empty()));
        }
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
            let clean = rail_tooltip_lines(RailItem::Connections, lang, None, summary, 0);
            let notice = rail_tooltip_lines(
                RailItem::Connections,
                lang,
                Some(Status::NeedsYou),
                summary,
                0,
            );
            let failed = rail_tooltip_lines(
                RailItem::Connections,
                lang,
                Some(Status::Failed),
                summary,
                0,
            );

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
