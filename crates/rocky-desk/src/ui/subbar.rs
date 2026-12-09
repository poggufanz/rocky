//! Transparent canvas subbar: sidebar toggle, page title, page controls, and inspector toggle.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, FocusHandle, FontWeight, SharedString, div, px, relative, rgb, svg,
};

use crate::cards_model::{ActivityGroups, StatusFilter, TooltipLine};
use crate::i18n::{UiLang, workspace_text};
use crate::search_input::SearchInput;
use crate::ui::cards_view::{OnCardAction, OnSearchKey, search_box};
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::{OnWorkspaceAction, WorkspaceAction, status_filters};
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::title_bar::Tab;
use crate::ui::tooltip::{TooltipPlacement, TooltipTone, rocky_tooltip, with_rocky_tooltip};
use crate::ui::url_label::{format_repo_display, repo_tooltip_spec};

/// Fixed height of the single-row workspace canvas subbar.
pub const SUBBAR_H: f32 = 48.0;

/// Minimum canvas width required to fit the Activity filter pills and search box
/// beside the subbar title and toggles on a single row.
pub const ACTIVITY_CONTROLS_MIN_W: f32 = 760.0;

const ICON_BTN_SIZE: f32 = 28.0;
const ICON_SIZE: f32 = 16.0;
const TITLE_SIZE: f32 = 15.0;

/// Returns true when the Activity filter pills and search box fit on the single-row subbar.
///
/// When false, callers render the controls inside the scrollable feed so the subbar
/// stays one fixed-height row and never wraps.
pub fn activity_controls_fit_subbar(available_width: f32) -> bool {
    available_width.is_finite() && available_width >= ACTIVITY_CONTROLS_MIN_W
}

/// Resolves the subbar title for the active tab and repository scope.
///
/// Activity shows the selected repository name or `All repositories`. Timeline
/// and Settings show their page names so the repository scope appears once in chrome.
pub fn subbar_title(tab: Tab, lang: UiLang, scope_name: Option<&str>) -> String {
    match tab {
        Tab::Agents => scope_name
            .and_then(|name| format_repo_display(Some(name), None, false))
            .map(|display| display.label)
            .unwrap_or_else(|| workspace_text(lang, "All repositories", "Semua repositori").into()),
        Tab::Flow | Tab::Knowledge | Tab::Settings => tab.label(lang),
    }
}

fn sidebar_toggle_tooltip(lang: UiLang, open: bool) -> &'static str {
    if open {
        workspace_text(lang, "Hide sidebar", "Sembunyikan panel samping")
    } else {
        workspace_text(lang, "Show sidebar", "Tampilkan panel samping")
    }
}

fn inspector_toggle_tooltip(lang: UiLang, open: bool) -> &'static str {
    if open {
        workspace_text(lang, "Hide inspector", "Tutup rincian")
    } else {
        workspace_text(lang, "Show inspector", "Buka rincian")
    }
}

fn title_style(theme: &ThemePalette) -> Div {
    div()
        .text_size(px(TITLE_SIZE))
        .font_weight(FontWeight::MEDIUM)
        .line_height(relative(1.35))
        .text_color(rgb(theme.text_primary))
}

struct ToggleSpec {
    id: &'static str,
    icon: &'static str,
    active: bool,
    tooltip: &'static str,
    action: WorkspaceAction,
}

fn subbar_icon_button<T: 'static>(
    theme: &'static ThemePalette,
    spec: ToggleSpec,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> impl IntoElement {
    let icon_color = if spec.active {
        theme.text_primary
    } else {
        theme.text_secondary
    };
    let action = spec.action;
    let btn = div()
        .id(SharedString::from(spec.id))
        .tab_index(0)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(ICON_BTN_SIZE))
        .rounded(px(6.0))
        .border_hairline()
        .border_color(gpui::transparent_black())
        .when(spec.active, |el| el.bg(rgb(theme.bg_surface_hover)))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| theme.focus_style(s))
        .child(
            svg()
                .path(spec.icon)
                .size(px(ICON_SIZE))
                .flex_shrink_0()
                .text_color(rgb(icon_color)),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            on(this, action.clone(), window, cx);
        }));
    rocky_tooltip(
        SharedString::from(format!("{}:tooltip", spec.id)),
        TooltipPlacement::Bottom,
        theme,
        vec![TooltipLine::text(spec.tooltip)],
        btn,
    )
}

fn subbar_shell() -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap_2()
        .w_full()
        .h(px(SUBBAR_H))
        .px(px(12.0))
        .py(px(6.0))
}

/// Renders the transparent 48 px single-row subbar above the workspace canvas.
///
/// `sidebar` is `None` on pages without a sidebar (Settings). `inspector` is
/// `None` when the active page has no inspector placement.
#[allow(clippy::too_many_arguments)]
pub fn subbar<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    title: String,
    title_tooltip: Option<String>,
    sidebar: Option<bool>,
    inspector: Option<bool>,
    align_max_w: Option<f32>,
    controls: AnyElement,
    cx: &mut Context<T>,
    on: OnWorkspaceAction<T>,
) -> Div {
    let mut left = div().flex().items_center().gap_2().flex_1().min_w_0();
    if let Some(open) = sidebar {
        left = left.child(subbar_icon_button(
            theme,
            ToggleSpec {
                id: "subbar-sidebar-toggle",
                icon: "icons/sidebar.svg",
                active: open,
                tooltip: sidebar_toggle_tooltip(lang, open),
                action: WorkspaceAction::ToggleSidebar,
            },
            cx,
            on,
        ));
    }
    let title_box = div()
        .id("subbar-title")
        .flex_1()
        .min_w_0()
        .child(kit::one_line(title.clone(), title_style(theme)));
    let title_el = if let Some(target) = title_tooltip.filter(|t| !t.trim().is_empty()) {
        with_rocky_tooltip(
            "subbar-title:tooltip",
            TooltipPlacement::Bottom,
            theme,
            repo_tooltip_spec(title, Some(&target), TooltipTone::Neutral, lang),
            title_box,
        )
    } else {
        title_box.into_any_element()
    };
    left = left.child(title_el);

    let mut row = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .w_full()
        .min_w_0()
        .child(left)
        .child(controls);

    if let Some(open) = inspector {
        row = row.child(subbar_icon_button(
            theme,
            ToggleSpec {
                id: "subbar-inspector-toggle",
                icon: "icons/panel-right.svg",
                active: open,
                tooltip: inspector_toggle_tooltip(lang, open),
                action: WorkspaceAction::ToggleInspector,
            },
            cx,
            on,
        ));
    }
    if let Some(max_w) = align_max_w {
        subbar_shell().justify_center().child(row.max_w(px(max_w)))
    } else {
        subbar_shell().child(row)
    }
}

fn build_activity_controls_row<C: ParentElement + Styled>(
    container: C,
    filters: impl IntoElement,
    search: impl IntoElement,
    in_feed: bool,
) -> C {
    if in_feed {
        container
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .w_full()
            .max_w_full()
            .child(search)
            .child(filters)
    } else {
        container
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .child(filters)
            .child(search)
    }
}

/// Builds the Activity controls: the four status filter pills and the search box.
///
/// Pass `in_feed = false` when hosted on the single-row subbar and `in_feed = true`
/// when placed inside the scrollable feed at narrow widths.
#[allow(clippy::too_many_arguments)]
pub(crate) fn activity_controls<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    groups: &ActivityGroups,
    filter: StatusFilter,
    search: &SearchInput,
    search_focus: &FocusHandle,
    in_feed: bool,
    cx: &mut Context<T>,
    on_card: OnCardAction<T>,
    on_search: OnSearchKey<T>,
    on_workspace: OnWorkspaceAction<T>,
) -> AnyElement {
    let filters = div()
        .id("activity-filters")
        .when(in_feed, |el| el.w_full().min_w_0().max_w_full())
        .when(!in_feed, |el| el.flex_none())
        .child(status_filters(
            theme,
            lang,
            groups,
            Some(filter),
            false,
            cx,
            on_workspace,
        ));
    let search = search_box(theme, lang, search, search_focus, cx, on_card, on_search);
    build_activity_controls_row(div(), filters, search, in_feed).into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{FontWeight, Styled, px};

    use super::*;
    use crate::ui::theme::ThemeMode;

    #[test]
    fn subbar_title_matches_tab_and_scope_in_both_languages() {
        assert_eq!(
            subbar_title(Tab::Agents, UiLang::En, None),
            "All repositories"
        );
        assert_eq!(
            subbar_title(Tab::Agents, UiLang::Id, None),
            "Semua repositori"
        );
        assert_eq!(
            subbar_title(Tab::Agents, UiLang::En, Some("")),
            "All repositories"
        );
        assert_eq!(
            subbar_title(Tab::Agents, UiLang::En, Some("rocky-cli")),
            "rocky-cli"
        );
        assert_eq!(
            subbar_title(Tab::Flow, UiLang::En, Some("rocky-cli")),
            "Timeline"
        );
        assert_eq!(
            subbar_title(Tab::Flow, UiLang::Id, Some("rocky-cli")),
            "Linimasa"
        );
        assert_eq!(
            subbar_title(Tab::Knowledge, UiLang::En, Some("rocky-cli")),
            "Rules & Memory"
        );
        assert_eq!(
            subbar_title(Tab::Knowledge, UiLang::Id, Some("rocky-cli")),
            "Aturan & Memori"
        );
        assert_eq!(
            subbar_title(Tab::Settings, UiLang::En, Some("rocky-cli")),
            "Settings"
        );
        assert_eq!(
            subbar_title(Tab::Settings, UiLang::Id, Some("rocky-cli")),
            "Pengaturan"
        );
    }

    #[test]
    fn toggle_tooltips_switch_with_open_state_in_both_languages() {
        assert_eq!(sidebar_toggle_tooltip(UiLang::En, true), "Hide sidebar");
        assert_eq!(sidebar_toggle_tooltip(UiLang::En, false), "Show sidebar");
        assert_eq!(
            sidebar_toggle_tooltip(UiLang::Id, true),
            "Sembunyikan panel samping"
        );
        assert_eq!(
            sidebar_toggle_tooltip(UiLang::Id, false),
            "Tampilkan panel samping"
        );

        assert_eq!(inspector_toggle_tooltip(UiLang::En, true), "Hide inspector");
        assert_eq!(
            inspector_toggle_tooltip(UiLang::En, false),
            "Show inspector"
        );
        assert_eq!(inspector_toggle_tooltip(UiLang::Id, true), "Tutup rincian");
        assert_eq!(inspector_toggle_tooltip(UiLang::Id, false), "Buka rincian");
    }

    #[test]
    fn title_style_uses_heading_md_scale() {
        let mut style = title_style(ThemeMode::Dark.palette());
        let text = style.style().text.as_ref().expect("text style");
        assert_eq!(text.font_size, Some(px(15.0).into()));
        assert_eq!(text.font_weight, Some(FontWeight::MEDIUM));
    }

    #[test]
    fn activity_controls_fit_subbar_depends_on_available_width() {
        assert!(!activity_controls_fit_subbar(f32::NAN));
        assert!(!activity_controls_fit_subbar(0.0));
        assert!(!activity_controls_fit_subbar(414.0));
        assert!(!activity_controls_fit_subbar(574.0));
        assert!(!activity_controls_fit_subbar(ACTIVITY_CONTROLS_MIN_W - 1.0));
        assert!(activity_controls_fit_subbar(ACTIVITY_CONTROLS_MIN_W));
        assert!(activity_controls_fit_subbar(834.0));
    }

    #[test]
    fn subbar_shell_is_fixed_height_single_row() {
        let mut bar = subbar_shell();
        let style = bar.style();
        assert_eq!(style.size.height, Some(px(SUBBAR_H).into()));
        assert_ne!(style.flex_wrap, Some(gpui::FlexWrap::Wrap));
    }

    #[test]
    fn activity_controls_row_puts_search_first_in_feed_and_keeps_subbar_order() {
        use gpui::{Element, ElementId, FlexDirection, Stateful, StyleRefinement};

        #[derive(Default)]
        struct RecordedRow {
            style: StyleRefinement,
            child_ids: Vec<Option<ElementId>>,
        }

        impl Styled for RecordedRow {
            fn style(&mut self) -> &mut StyleRefinement {
                &mut self.style
            }
        }

        impl ParentElement for RecordedRow {
            fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
                for mut el in elements {
                    let id = el
                        .downcast_mut::<Stateful<Div>>()
                        .and_then(|d| Element::id(d));
                    self.child_ids.push(id);
                }
            }
        }

        let in_feed = build_activity_controls_row(
            RecordedRow::default(),
            div().id("activity-filters"),
            div().id("cards-search"),
            true,
        );
        assert_eq!(
            in_feed.child_ids,
            vec![
                Some(ElementId::Name("cards-search".into())),
                Some(ElementId::Name("activity-filters".into())),
            ]
        );
        assert_eq!(in_feed.style.flex_direction, Some(FlexDirection::Column));

        let in_subbar = build_activity_controls_row(
            RecordedRow::default(),
            div().id("activity-filters"),
            div().id("cards-search"),
            false,
        );
        assert_eq!(
            in_subbar.child_ids,
            vec![
                Some(ElementId::Name("activity-filters".into())),
                Some(ElementId::Name("cards-search".into())),
            ]
        );
        assert_ne!(in_subbar.style.flex_direction, Some(FlexDirection::Column));
    }
}
