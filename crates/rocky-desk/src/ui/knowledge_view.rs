//! GPUI render trees for `Tab::Knowledge` (Rules & Memory Explorer):
//! 220 px sidebar (categories + repo scope), 48 px subbar controls (search + status pills),
//! `uniform_list` center canvas with `Load more` pagination, and 390 px Right Inspector.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, FocusHandle, FontWeight, KeyDownEvent, ScrollHandle, SharedString,
    Stateful, UniformListScrollHandle, Window, div, px, rgb, svg, uniform_list,
};
use rocky_proto::knowledge::{KnowledgeAction, KnowledgeDetail, KnowledgeItem};

use crate::clock::{local_hhmmss, relative_time};
use crate::flow_model::WorkspaceProject;
use crate::i18n::{KnowledgeMsg, UiLang, knowledge_text, workspace_text};
use crate::knowledge_model::{
    KNOWLEDGE_KINDS, KnowledgeDetailState, KnowledgeError, KnowledgeModel, KnowledgeUiAction,
    visible_status_filters,
};
use crate::ui::modal::modal_title;
use crate::ui::settings_kit as kit;
use crate::ui::sidebar::{SIDEBAR_WIDTH, STACKED_SIDEBAR_MAX_H, control, count_badge};
use crate::ui::subbar::ACTIVITY_CONTROLS_MIN_W;
use crate::ui::theme::{HairlineExt, StatusColors, ThemePalette};
use crate::ui::tooltip::{
    TOOLTIP_URL_MAX_W_PX, TooltipPlacement, TooltipSpec, mono_font, with_rocky_tooltip,
};
use crate::ui::url_label::{
    FormattedTarget, InlineTextStyle, TOOLTIP_URL_WRAP_COLS, compact_path_title,
    inline_url_or_path_text, shorten_inline_targets_text, wrap_url_for_tooltip,
};

pub type OnKnowledgeAction<T> = fn(&mut T, KnowledgeUiAction, &mut Window, &mut Context<T>);
pub type OnKnowledgeSearchKey<T> = fn(&mut T, &KeyDownEvent, &mut Context<T>);

/// Fixed height of each virtualized row in the Knowledge `uniform_list`.
const KNOWLEDGE_ROW_H: f32 = 96.0;

/// Returns `true` when the Knowledge status pills and search box fit on the 48 px subbar.
pub fn knowledge_controls_fit_subbar(canvas_width: f32) -> bool {
    canvas_width.is_finite() && canvas_width >= ACTIVITY_CONTROLS_MIN_W
}

/// Wraps `plain` in a copyable Rocky tooltip showing each full original target
/// whenever shortening actually changed the visible text.
fn targets_tooltip(
    id: String,
    theme: &'static ThemePalette,
    lang: UiLang,
    title: &str,
    targets: &[FormattedTarget],
    plain: Div,
) -> AnyElement {
    if targets.is_empty() {
        return plain.into_any_element();
    }
    let mut spec = TooltipSpec::text(title.to_string()).with_max_width(TOOLTIP_URL_MAX_W_PX);
    for target in targets.iter().take(3) {
        spec = spec.with_mono(wrap_url_for_tooltip(
            &target.tooltip_url,
            TOOLTIP_URL_WRAP_COLS,
        ));
    }
    let spec = spec.with_copy_targets(
        targets.iter().map(|t| t.tooltip_url.clone()).collect(),
        lang,
    );
    with_rocky_tooltip(id, TooltipPlacement::Top, theme, spec, plain)
}

/// Compact form of one filesystem path, when it differs from the raw input.
fn compact_differs(raw: &str) -> Option<FormattedTarget> {
    compact_path_title(raw).filter(|t| t.tooltip_url != t.short_title)
}

fn status_colors_for(theme: &ThemePalette, status: &str) -> StatusColors {
    match status {
        "active" | "passed" | "t0" => theme.status_done,
        "needs_review" | "stale" => theme.status_attention,
        "failed" => theme.status_failed,
        "retired" => StatusColors {
            bg: theme.bg_surface_hover,
            fg: theme.text_secondary,
            dot: theme.text_muted,
        },
        _ => StatusColors {
            bg: theme.bg_surface_hover,
            fg: theme.text_secondary,
            dot: theme.text_muted,
        },
    }
}

fn status_badge(theme: &ThemePalette, lang: UiLang, status: &str) -> Div {
    let colors = status_colors_for(theme, status);
    div()
        .flex_none()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(rgb(colors.bg))
        .border_hairline()
        .border_color(theme.border_subtle)
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(colors.fg))
        .child(knowledge_text(
            lang,
            &KnowledgeMsg::StatusBadge(status.to_string()),
        ))
}

fn tier_badge(theme: &ThemePalette, tier: &str) -> Div {
    div()
        .flex_none()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(4.0))
        .bg(rgb(theme.bg_surface_hover))
        .border_hairline()
        .border_color(theme.border_subtle)
        .font_family(mono_font())
        .text_size(px(10.5))
        .text_color(rgb(theme.text_secondary))
        .child(tier.to_string())
}

fn error_message(lang: UiLang, err: &KnowledgeError) -> String {
    match err {
        KnowledgeError::Failed(reason) => knowledge_text(
            lang,
            &KnowledgeMsg::Failed {
                reason: reason.clone(),
            },
        ),
        KnowledgeError::TimedOut => knowledge_text(lang, &KnowledgeMsg::TimedOut),
        KnowledgeError::NotConnected => knowledge_text(lang, &KnowledgeMsg::NotConnected),
    }
}

/// Renders the Knowledge Explorer left sidebar (220 px docked or stacked on narrow viewports).
#[allow(clippy::too_many_arguments)]
pub(crate) fn knowledge_sidebar<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    projects: &[WorkspaceProject],
    compact: bool,
    stacked_max_h: f32,
    scroll: &ScrollHandle,
    cx: &mut Context<T>,
    on: OnKnowledgeAction<T>,
) -> Div {
    let mut inner = div().flex().flex_col().gap(px(12.0)).p(px(10.0));

    // Categories section
    let mut cats = div().flex().flex_col().gap(px(2.0)).child(
        div()
            .px(px(8.0))
            .pb(px(4.0))
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(rgb(theme.text_secondary))
            .child(knowledge_text(lang, &KnowledgeMsg::CategoryHeading)),
    );
    for kind in KNOWLEDGE_KINDS {
        let selected = model.kind() == kind;
        let label = knowledge_text(lang, &KnowledgeMsg::Kind(kind));
        let mut row = div()
            .id(SharedString::from(format!("knowledge-cat:{kind:?}")))
            .tab_index(0)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .border_hairline()
            .border_color(if selected {
                gpui::Hsla::from(theme.border_control_rest)
            } else {
                gpui::transparent_black()
            })
            .when(selected, |el| el.bg(rgb(theme.bg_selected)))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
            .focus(|s| theme.focus_style(s))
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, KnowledgeUiAction::SelectKind(kind), window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.0))
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(rgb(if selected {
                        theme.text_primary
                    } else {
                        theme.text_secondary
                    }))
                    .child(kit::one_line(label, div())),
            );
        if selected && model.total_estimate() > 0 {
            row = row.child(count_badge(
                theme,
                theme.text_primary,
                model.total_estimate() as usize,
            ));
        }
        cats = cats.child(row);
    }
    inner = inner.child(cats);

    // Repository scope section
    let mut repos = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .pt(px(8.0))
        .border_t_hairline()
        .border_color(theme.border_subtle)
        .child(
            div()
                .px(px(8.0))
                .pb(px(4.0))
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_secondary))
                .child(workspace_text(lang, "Repositories", "Repositori")),
        );

    let all_selected = model.repo_key().is_none();
    repos = repos.child(repo_scope_row(
        theme,
        "knowledge-repo:all",
        workspace_text(lang, "All repositories", "Semua repositori").to_string(),
        all_selected,
        None,
        cx,
        on,
    ));

    for project in projects {
        let key = project.id.0.clone();
        if key.is_empty() {
            continue;
        }
        let label = project
            .name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| crate::cards_model::last_path_segment(&key));
        let selected = model.repo_key() == Some(key.as_str());
        repos = repos.child(repo_scope_row(
            theme,
            format!("knowledge-repo:{key}"),
            label,
            selected,
            Some(key),
            cx,
            on,
        ));
    }
    inner = inner.child(repos);

    let scroller = div()
        .id("knowledge-sidebar-scroll")
        .track_scroll(scroll)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(inner);

    if compact {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .max_h(px(stacked_max_h.min(STACKED_SIDEBAR_MAX_H)))
            .bg(rgb(theme.bg_sidebar))
            .border_b_hairline()
            .border_color(theme.border_subtle)
            .child(scroller)
    } else {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .min_h_0()
            .bg(rgb(theme.bg_sidebar))
            .border_r_hairline()
            .border_color(theme.border_subtle)
            .child(scroller)
    }
}

fn repo_scope_row<T: 'static>(
    theme: &'static ThemePalette,
    id: impl Into<SharedString>,
    label: String,
    selected: bool,
    repo_key: Option<String>,
    cx: &mut Context<T>,
    on: OnKnowledgeAction<T>,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .border_hairline()
        .border_color(if selected {
            gpui::Hsla::from(theme.border_control_rest)
        } else {
            gpui::transparent_black()
        })
        .when(selected, |el| el.bg(rgb(theme.bg_selected)))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| theme.focus_style(s))
        .on_click(cx.listener(move |this, _, window, cx| {
            on(
                this,
                KnowledgeUiAction::SelectRepo(repo_key.clone()),
                window,
                cx,
            );
        }))
        .child(
            svg()
                .path("icons/folder.svg")
                .size(px(13.0))
                .flex_shrink_0()
                .text_color(rgb(if selected {
                    theme.text_primary
                } else {
                    theme.text_secondary
                })),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.5))
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(rgb(if selected {
                    theme.text_primary
                } else {
                    theme.text_secondary
                }))
                .child(kit::one_line(label, div())),
        )
}

/// Renders the Knowledge Explorer search box and status filter pills.
#[allow(clippy::too_many_arguments)]
pub(crate) fn knowledge_controls<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    search_focus: &FocusHandle,
    wrap: bool,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
    on_search_key: OnKnowledgeSearchKey<T>,
) -> Div {
    let mut pills = div().flex().items_center().gap(px(4.0));
    if wrap {
        pills = pills.flex_wrap();
    }
    for filter in visible_status_filters(model.kind()) {
        let filter = *filter;
        let active = model.status() == filter;
        pills = pills.child(
            control(
                theme,
                SharedString::from(format!("knowledge-status:{filter:?}")),
                active,
            )
            .text_size(px(12.0))
            .child(knowledge_text(lang, &KnowledgeMsg::StatusFilter(filter)))
            .on_click(cx.listener(move |this, _, window, cx| {
                on_action(this, KnowledgeUiAction::SelectStatus(filter), window, cx);
            })),
        );
    }

    let search = knowledge_search_box(
        theme,
        lang,
        model,
        search_focus,
        cx,
        on_action,
        on_search_key,
    );

    let mut row = div().flex().items_center().gap(px(8.0));
    if wrap {
        row = row.flex_wrap().w_full();
    }
    row.child(pills).child(search)
}

fn knowledge_search_box<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    search_focus: &FocusHandle,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
    on_search_key: OnKnowledgeSearchKey<T>,
) -> Stateful<Div> {
    let text = &model.search().text;
    let (display, color) = if text.is_empty() {
        (
            knowledge_text(lang, &KnowledgeMsg::SearchPlaceholder),
            theme.text_secondary,
        )
    } else {
        (text.clone(), theme.text_primary)
    };
    let mut box_el = div()
        .id("knowledge-search")
        .track_focus(search_focus)
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(6.0))
        .w(px(210.0))
        .max_w_full()
        .min_h(px(26.0))
        .py(px(3.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_control_rest)
        .hover(|s| s.border_color(theme.border_control_hover))
        .focus(|s| theme.input_focus_style(s))
        .cursor_text()
        .on_click(cx.listener(move |this, _, window, cx| {
            on_action(this, KnowledgeUiAction::FocusSearch, window, cx);
        }))
        .on_key_down(cx.listener(move |this, ev, _, cx| on_search_key(this, ev, cx)))
        .child(
            svg()
                .path("icons/search.svg")
                .size(px(14.0))
                .flex_shrink_0()
                .text_color(rgb(theme.text_secondary)),
        )
        .child(div().flex_1().min_w_0().child(kit::one_line(
            display,
            div().text_size(px(12.0)).text_color(rgb(color)),
        )));

    if text.is_empty() {
        box_el = box_el.child(
            div()
                .flex_none()
                .px_1()
                .rounded_sm()
                .bg(rgb(theme.bg_surface_hover))
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_secondary))
                .child("/"),
        );
    } else {
        box_el = box_el.child(
            div()
                .id("knowledge-search-clear")
                .flex_none()
                .px_1()
                .rounded_sm()
                .cursor_pointer()
                .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    on_action(this, KnowledgeUiAction::ClearSearch, window, cx);
                }))
                .child(
                    svg()
                        .path("icons/x.svg")
                        .size(px(12.0))
                        .text_color(rgb(theme.text_secondary)),
                ),
        );
    }
    box_el
}

/// Renders the Knowledge Explorer center canvas with `uniform_list`, pagination,
/// and loading/empty/error states.
#[allow(clippy::too_many_arguments)]
pub(crate) fn knowledge_canvas<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    controls_in_page: bool,
    search_focus: &FocusHandle,
    list_scroll: &UniformListScrollHandle,
    now_ms: u64,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
    on_search_key: OnKnowledgeSearchKey<T>,
) -> Div {
    let mut root = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .w_full()
        .px(px(12.0))
        .pb(px(12.0))
        .gap(px(10.0));

    if controls_in_page {
        root = root.child(div().flex_none().w_full().child(knowledge_controls(
            theme,
            lang,
            model,
            search_focus,
            true,
            cx,
            on_action,
            on_search_key,
        )));
    }

    if let Some(err) = model.list_error() {
        root = root.child(error_banner(
            theme,
            lang,
            error_message(lang, err),
            "knowledge-list-error",
            cx,
            on_action,
        ));
    }

    if model.is_loading() && model.items().is_empty() {
        return root.child(
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(rgb(theme.text_secondary))
                .child(knowledge_text(lang, &KnowledgeMsg::Loading)),
        );
    }

    if model.items().is_empty() {
        let body = if model.search().text.trim().is_empty() {
            knowledge_text(lang, &KnowledgeMsg::EmptyBody)
        } else {
            knowledge_text(lang, &KnowledgeMsg::EmptySearchBody)
        };
        return root.child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .px(px(24.0))
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme.text_primary))
                        .child(knowledge_text(lang, &KnowledgeMsg::EmptyTitle)),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(rgb(theme.text_secondary))
                        .child(body),
                ),
        );
    }

    let items: Vec<KnowledgeItem> = model.items().to_vec();
    let selected_id = model.selected_id().map(str::to_owned);
    let item_count = items.len();

    let list_el = uniform_list(
        "knowledge-uniform-list",
        item_count,
        cx.processor(move |_this, range: Range<usize>, _window, cx| {
            range
                .map(|ix| {
                    let item = &items[ix];
                    let selected = selected_id.as_deref() == Some(item.id.as_str());
                    knowledge_row(theme, lang, item, selected, now_ms, cx, on_action)
                })
                .collect()
        }),
    )
    .track_scroll(list_scroll.clone())
    .flex_1()
    .min_h_0()
    .w_full();

    root = root.child(list_el);

    if model.has_more() {
        let loading_more = model.is_loading_more();
        let label = if loading_more {
            knowledge_text(lang, &KnowledgeMsg::LoadingMore)
        } else {
            knowledge_text(lang, &KnowledgeMsg::LoadMore)
        };
        root = root.child(
            div().flex().flex_none().justify_center().pt(px(4.0)).child(
                kit::button(
                    theme,
                    SharedString::from("knowledge-load-more"),
                    label,
                    kit::Weight::Normal,
                    !loading_more,
                    cx.listener(move |this, _, window, cx| {
                        on_action(this, KnowledgeUiAction::LoadMore, window, cx);
                    }),
                )
                .tab_index(0),
            ),
        );
    }

    root
}

fn knowledge_row<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    item: &KnowledgeItem,
    selected: bool,
    now_ms: u64,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
) -> Div {
    let item_id = item.id.clone();
    let ts = item.updated_ms.unwrap_or(item.created_ms);
    let age = relative_time(lang, now_ms, ts);

    let (short_title, title_targets) = shorten_inline_targets_text(&item.title);
    let title_box = div()
        .flex_1()
        .min_w_0()
        .text_size(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.text_primary))
        .child(kit::one_line(short_title.clone(), div()));
    let mut header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .w_full()
        .min_w_0()
        .child(targets_tooltip(
            format!("knowledge-row:{}:title:tooltip", item.id),
            theme,
            lang,
            &short_title,
            &title_targets,
            title_box,
        ));

    let mut badges = div().flex().flex_none().items_center().gap(px(4.0));
    if let Some(tier) = item.tier.as_deref() {
        badges = badges.child(tier_badge(theme, tier));
    }
    badges = badges.child(status_badge(theme, lang, &item.status));
    header = header.child(badges);

    let repo_el: AnyElement = match compact_differs(&item.repo_name) {
        Some(target) => {
            let label = target.short_title.clone();
            let label_box = div().flex_none().child(label.clone());
            targets_tooltip(
                format!("knowledge-row:{}:repo:tooltip", item.id),
                theme,
                lang,
                &label,
                std::slice::from_ref(&target),
                label_box,
            )
        }
        None => div()
            .flex_none()
            .child(item.repo_name.clone())
            .into_any_element(),
    };

    let mut meta = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .w_full()
        .min_w_0()
        .text_size(px(11.5))
        .text_color(rgb(theme.text_secondary))
        .child(repo_el);

    for (file_idx, file) in item.files.iter().take(3).enumerate() {
        let target = compact_differs(file);
        let display = target
            .as_ref()
            .map_or_else(|| file.clone(), |t| t.short_title.clone());
        let chip = div()
            .max_w(px(180.0))
            .px(px(5.0))
            .py(px(1.0))
            .rounded(px(4.0))
            .bg(rgb(theme.bg_surface_hover))
            .font_family(mono_font())
            .text_size(px(10.5))
            .text_color(rgb(theme.text_secondary))
            .child(kit::one_line(display, div()));
        let chip_el = match target {
            Some(t) => {
                let label = t.short_title.clone();
                targets_tooltip(
                    format!("knowledge-row:{}:file-{file_idx}:tooltip", item.id),
                    theme,
                    lang,
                    &label,
                    std::slice::from_ref(&t),
                    chip,
                )
            }
            None => chip.into_any_element(),
        };
        meta = meta.child(chip_el);
    }

    meta = meta
        .child(div().flex_1())
        .child(div().flex_none().child(age));

    let (short_excerpt, excerpt_targets) = shorten_inline_targets_text(&item.excerpt);
    let excerpt_box = div()
        .w_full()
        .min_w_0()
        .text_size(px(12.0))
        .text_color(rgb(theme.text_secondary))
        .child(kit::one_line(short_excerpt.clone(), div()));

    div().h(px(KNOWLEDGE_ROW_H)).w_full().pb(px(6.0)).child(
        div()
            .id(SharedString::from(format!("knowledge-row:{}", item.id)))
            .tab_index(0)
            .flex()
            .flex_col()
            .justify_between()
            .h_full()
            .w_full()
            .px(px(12.0))
            .py(px(9.0))
            .rounded(px(8.0))
            .bg(rgb(if selected {
                theme.bg_selected
            } else {
                theme.bg_surface
            }))
            .border_hairline()
            .border_color(if selected {
                theme.border_control_hover
            } else {
                theme.border_subtle
            })
            .cursor_pointer()
            .hover(|s| {
                s.bg(rgb(theme.bg_surface_hover))
                    .border_color(theme.border_control_hover)
            })
            .focus(|s| theme.focus_style(s))
            .on_click(cx.listener(move |this, _, window, cx| {
                on_action(
                    this,
                    KnowledgeUiAction::SelectItem(item_id.clone()),
                    window,
                    cx,
                );
            }))
            .child(header)
            .child(targets_tooltip(
                format!("knowledge-row:{}:excerpt:tooltip", item.id),
                theme,
                lang,
                &short_excerpt,
                &excerpt_targets,
                excerpt_box,
            ))
            .child(meta),
    )
}

fn error_banner<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    message: String,
    id: &'static str,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
) -> Stateful<Div> {
    div()
        .id(SharedString::from(id))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(8.0))
        .rounded(px(8.0))
        .bg(theme.banner_danger_bg)
        .border_hairline()
        .border_color(theme.banner_danger_border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.0))
                .text_color(rgb(theme.status_failed.fg))
                .child(message),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(kit::button(
                    theme,
                    SharedString::from(format!("{id}:retry")),
                    knowledge_text(lang, &KnowledgeMsg::Retry),
                    kit::Weight::Normal,
                    true,
                    cx.listener(move |this, _, window, cx| {
                        on_action(this, KnowledgeUiAction::Refresh, window, cx);
                    }),
                ))
                .child(kit::button(
                    theme,
                    SharedString::from(format!("{id}:dismiss")),
                    knowledge_text(lang, &KnowledgeMsg::Dismiss),
                    kit::Weight::Quiet,
                    true,
                    cx.listener(move |this, _, window, cx| {
                        on_action(this, KnowledgeUiAction::DismissError, window, cx);
                    }),
                )),
        )
}

/// Renders the Right Inspector body for `Tab::Knowledge`.
/// Returns `(fade_key, body_div)` suitable for `inspector_column` or `card_modal`.
pub(crate) fn knowledge_inspector_body<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
) -> Option<(String, Div)> {
    let header = |title: String, cx: &mut Context<T>| {
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .px(px(14.0))
            .py(px(10.0))
            .border_b_hairline()
            .border_color(theme.border_subtle)
            .child(modal_title(theme, title))
            .child(
                div()
                    .id("knowledge-inspector-close")
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(26.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
                    .focus(|s| theme.focus_style(s))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        on_action(this, KnowledgeUiAction::CloseInspector, window, cx);
                    }))
                    .child(
                        svg()
                            .path("icons/x.svg")
                            .size(px(14.0))
                            .text_color(rgb(theme.text_secondary)),
                    ),
            )
    };

    match model.detail() {
        KnowledgeDetailState::Empty => None,
        KnowledgeDetailState::Loading(item_id) => {
            let body = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(header(
                    knowledge_text(lang, &KnowledgeMsg::InspectorTitle),
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .p(px(16.0))
                        .text_sm()
                        .text_color(rgb(theme.text_secondary))
                        .child(knowledge_text(lang, &KnowledgeMsg::InspectorLoading)),
                );
            Some((format!("knowledge:loading:{item_id}"), body))
        }
        KnowledgeDetailState::Error { item_id, error } => {
            let retry_id = item_id.clone();
            let body = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(header(
                    knowledge_text(lang, &KnowledgeMsg::InspectorTitle),
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .p(px(14.0))
                        .child(kit::error_text(theme, error_message(lang, error)))
                        .child(div().flex().child(kit::button(
                            theme,
                            SharedString::from("knowledge-detail-retry"),
                            knowledge_text(lang, &KnowledgeMsg::Retry),
                            kit::Weight::Normal,
                            true,
                            cx.listener(move |this, _, window, cx| {
                                on_action(
                                    this,
                                    KnowledgeUiAction::SelectItem(retry_id.clone()),
                                    window,
                                    cx,
                                );
                            }),
                        ))),
                );
            Some((format!("knowledge:error:{item_id}"), body))
        }
        KnowledgeDetailState::Ready(detail) => {
            let body = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(header(
                    knowledge_text(lang, &KnowledgeMsg::Kind(detail.kind)),
                    cx,
                ))
                .child(detail_scroll_content(
                    theme, lang, model, detail, cx, on_action,
                ));
            Some((
                format!("knowledge:ready:{}:{}", detail.id, detail.status),
                body,
            ))
        }
    }
}

fn detail_scroll_content<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    model: &KnowledgeModel,
    detail: &KnowledgeDetail,
    cx: &mut Context<T>,
    on_action: OnKnowledgeAction<T>,
) -> Stateful<Div> {
    let mut content = div().flex().flex_col().gap(px(12.0)).p(px(14.0));

    // Title + badges
    let mut badges = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(status_badge(theme, lang, &detail.status));
    if let Some(tier) = detail.tier.as_deref() {
        badges = badges.child(tier_badge(theme, tier));
    }
    if let Some(anchor) = detail.anchor_status.as_deref() {
        badges = badges.child(tier_badge(theme, anchor));
    }
    let (short_detail_title, detail_title_targets) = shorten_inline_targets_text(&detail.title);
    let detail_title_box = div()
        .text_size(px(14.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.text_primary))
        .child(short_detail_title.clone());
    content = content
        .child(targets_tooltip(
            format!("knowledge-detail:{}:title:tooltip", detail.id),
            theme,
            lang,
            &short_detail_title,
            &detail_title_targets,
            detail_title_box,
        ))
        .child(badges);

    // Metadata
    let repo_target = compact_differs(&detail.repo_name);
    let repo_value = repo_target
        .as_ref()
        .map_or_else(|| detail.repo_name.clone(), |t| t.short_title.clone());
    let repo_row = meta_row(
        theme,
        knowledge_text(lang, &KnowledgeMsg::InspectorFieldRepo),
        repo_value,
    );
    let repo_row_el: AnyElement = match &repo_target {
        Some(target) => targets_tooltip(
            format!("knowledge-detail:{}:repo:tooltip", detail.id),
            theme,
            lang,
            &target.short_title,
            std::slice::from_ref(target),
            repo_row,
        ),
        None => repo_row.into_any_element(),
    };
    let mut meta = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .bg(rgb(theme.bg_surface))
        .border_hairline()
        .border_color(theme.border_subtle)
        .child(repo_row_el)
        .child(meta_row(
            theme,
            knowledge_text(lang, &KnowledgeMsg::InspectorFieldCreated),
            local_hhmmss(detail.created_ms),
        ));
    if let Some(updated) = detail.updated_ms {
        meta = meta.child(meta_row(
            theme,
            knowledge_text(lang, &KnowledgeMsg::InspectorFieldUpdated),
            local_hhmmss(updated),
        ));
    }
    content = content.child(meta);

    // Full statement / body
    content = content.child(
        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(section_label(
                theme,
                knowledge_text(lang, &KnowledgeMsg::InspectorSectionBody),
            ))
            .child(
                div()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(rgb(theme.bg_surface))
                    .border_hairline()
                    .border_color(theme.border_subtle)
                    .child(inline_url_or_path_text(
                        &format!("knowledge-body:{}", detail.id),
                        theme,
                        lang,
                        &detail.body,
                        InlineTextStyle::body(12.5, theme.text_primary),
                    )),
            ),
    );

    // Files
    let mut files_box = div().flex().flex_col().gap(px(4.0)).child(section_label(
        theme,
        knowledge_text(lang, &KnowledgeMsg::InspectorSectionFiles),
    ));
    if detail.files.is_empty() {
        files_box = files_box.child(kit::note_line(
            theme,
            knowledge_text(lang, &KnowledgeMsg::InspectorNoFiles),
        ));
    } else {
        for (file_idx, file) in detail.files.iter().enumerate() {
            let target = compact_differs(file);
            let display = target
                .as_ref()
                .map_or_else(|| file.clone(), |t| t.short_title.clone());
            let cell = div()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(rgb(theme.bg_surface))
                .border_hairline()
                .border_color(theme.border_subtle)
                .child(kit::mono_line(theme, display));
            let cell_el = match target {
                Some(t) => {
                    let label = t.short_title.clone();
                    targets_tooltip(
                        format!("knowledge-detail:{}:file-{file_idx}:tooltip", detail.id),
                        theme,
                        lang,
                        &label,
                        std::slice::from_ref(&t),
                        cell,
                    )
                }
                None => cell.into_any_element(),
            };
            files_box = files_box.child(cell_el);
        }
    }
    content = content.child(files_box);

    // Symbols
    if !detail.symbols.is_empty() {
        let mut sym_row = div().flex().flex_wrap().gap(px(4.0));
        for sym in &detail.symbols {
            sym_row = sym_row.child(tier_badge(theme, sym));
        }
        content = content.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(section_label(
                    theme,
                    knowledge_text(lang, &KnowledgeMsg::InspectorSectionSymbols),
                ))
                .child(sym_row),
        );
    }

    // Witness citations
    if !detail.citations.is_empty() {
        let mut cites = div().flex().flex_col().gap(px(6.0)).child(section_label(
            theme,
            knowledge_text(lang, &KnowledgeMsg::InspectorSectionCitations),
        ));
        for (cite_idx, cite) in detail.citations.iter().enumerate() {
            let full_loc = match cite.line {
                Some(line) => format!("{}:{line}", cite.file),
                None => cite.file.clone(),
            };
            let short_file =
                compact_path_title(&cite.file).map_or_else(|| cite.file.clone(), |t| t.short_title);
            let short_loc = match cite.line {
                Some(line) => format!("{short_file}:{line}"),
                None => short_file,
            };
            let loc_cell = div().child(kit::mono_line(theme, short_loc.clone()));
            let loc_el: AnyElement = if short_loc != full_loc {
                let spec = TooltipSpec::text(short_loc.clone())
                    .with_mono(wrap_url_for_tooltip(&full_loc, TOOLTIP_URL_WRAP_COLS))
                    .with_copy_target(full_loc.clone(), lang)
                    .with_max_width(TOOLTIP_URL_MAX_W_PX);
                with_rocky_tooltip(
                    format!("knowledge-detail:{}:cite-{cite_idx}:loc:tooltip", detail.id),
                    TooltipPlacement::Top,
                    theme,
                    spec,
                    loc_cell,
                )
            } else {
                loc_cell.into_any_element()
            };
            let (short_quote, quote_targets) = shorten_inline_targets_text(&cite.quote);
            let quote_box = div()
                .font_family(mono_font())
                .text_size(px(11.5))
                .text_color(rgb(theme.text_primary))
                .child(short_quote.clone());
            let quote_el = targets_tooltip(
                format!(
                    "knowledge-detail:{}:cite-{cite_idx}:quote:tooltip",
                    detail.id
                ),
                theme,
                lang,
                &short_quote,
                &quote_targets,
                quote_box,
            );
            cites = cites.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(rgb(theme.bg_surface))
                    .border_hairline()
                    .border_color(theme.border_subtle)
                    .child(loc_el)
                    .child(quote_el),
            );
        }
        content = content.child(cites);
    }

    // Governance actions strictly matching `detail.allowed_actions`
    if !detail.allowed_actions.is_empty() {
        let acting = model.is_acting(&detail.id);
        let mut btn_row = div().flex().flex_wrap().gap(px(6.0));
        for &action in &detail.allowed_actions {
            let weight = match action {
                KnowledgeAction::Accept => kit::Weight::Normal,
                KnowledgeAction::Promote => kit::Weight::Normal,
                KnowledgeAction::Retire => kit::Weight::Danger,
                KnowledgeAction::NotUseful => kit::Weight::Quiet,
            };
            let label = if acting && model.acting_action(&detail.id) == Some(action) {
                knowledge_text(lang, &KnowledgeMsg::ActionWorking)
            } else {
                knowledge_text(lang, &KnowledgeMsg::ActionLabel(action))
            };
            let item_id = detail.id.clone();
            let repo_key = (!detail.repo_key.is_empty()).then(|| detail.repo_key.clone());
            btn_row = btn_row.child(
                kit::button(
                    theme,
                    SharedString::from(format!("knowledge-act:{}:{action:?}", detail.id)),
                    label,
                    weight,
                    !acting,
                    cx.listener(move |this, _, window, cx| {
                        on_action(
                            this,
                            KnowledgeUiAction::Act {
                                item_id: item_id.clone(),
                                action,
                                repo_key: repo_key.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .tab_index(0),
            );
        }

        let mut actions_sec = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pt(px(4.0))
            .child(section_label(
                theme,
                knowledge_text(lang, &KnowledgeMsg::InspectorSectionActions),
            ))
            .child(btn_row);

        if let Some(err) = model.action_error() {
            actions_sec = actions_sec.child(kit::error_text(theme, error_message(lang, err)));
        }
        content = content.child(actions_sec);
    }

    div()
        .id("knowledge-inspector-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(content)
}

fn section_label(theme: &ThemePalette, text: String) -> Div {
    div()
        .text_size(px(11.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(theme.text_secondary))
        .child(text)
}

fn meta_row(theme: &ThemePalette, key: String, value: String) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .text_size(px(12.0))
        .child(div().text_color(rgb(theme.text_secondary)).child(key))
        .child(div().text_color(rgb(theme.text_primary)).child(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_fit_subbar_at_or_above_760px() {
        assert!(!knowledge_controls_fit_subbar(759.0));
        assert!(knowledge_controls_fit_subbar(760.0));
        assert!(knowledge_controls_fit_subbar(1120.0));
        assert!(!knowledge_controls_fit_subbar(f32::NAN));
    }
}
