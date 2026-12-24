//! Render trees for the Settings setup sections and the final removed screen.
//! Every decision comes from `setup_settings`; buttons only name an action.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, IntoElement, SharedString, Stateful, div, px,
    rgb, svg,
};
use rocky_proto::pipe::Health;

use crate::i18n::{Msg, SetupMsg, UiLang, tr, workspace_text};
use crate::requests::Requests;
use crate::setup_settings::{
    Control, RemoveFlow, RepoCategory, RepoRow, SetupSettings, Tone, UNINSTALL_COMMAND, format_mib,
    group_repo_rows, home_short, repo_category, repo_category_label, repo_rows,
};
use crate::ui::disclosure::disclosure_toggle;
use crate::ui::onboarding::propose_rule_note;
use crate::ui::settings_kit::{self as kit, Weight};
use crate::ui::theme::{HairlineExt, ThemePalette};
use crate::ui::tooltip::{TooltipPlacement, TooltipTone, mono_font, with_rocky_tooltip};
use crate::ui::url_label::{
    InlineTextStyle, format_repo_display, format_settings_repo_path, format_worktree_path,
    inline_url_or_path_text, repo_tooltip_spec, url_chip, worktree_basename_key,
};

const REMOVED_MAX_W: f32 = 640.0;

/// What a Settings control asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsAction {
    /// `on` is the switch's current state; the request is its opposite.
    Harness {
        harness: String,
        on: bool,
    },
    Shell {
        on: bool,
    },
    /// `enabled` is the desired next value of `propose_rule`.
    ProposeRule {
        enabled: bool,
    },
    OpenSetupGuide,
    OpenTour,
    Reconnect,
    Reinstall,
    RepoAllow(String),
    RepoRevoke(String),
    /// Expands or collapses one repo's worktree list (collapsed by default).
    ToggleWorktrees(String),
    /// Expands or collapses one repo status category strip.
    ToggleRepoCategory(RepoCategory),
    PurgeAsk(String),
    PurgeConfirm(String),
    PurgeCancel,
    /// Inline confirmation before disconnecting one harness (or the shell hook).
    HarnessDisconnectAsk(String),
    HarnessDisconnectConfirm(String),
    HarnessDisconnectCancel,
    RemoveAsk,
    RemoveCancel,
    RemoveConfirm,
}

/// The app's handler for an action. A plain function, so the render code
/// needs no knowledge of the view type that owns the state.
pub type OnAction<T> = fn(&mut T, SettingsAction, &mut Context<T>);

fn text(lang: UiLang, m: SetupMsg) -> String {
    tr(lang, &Msg::Setup(m))
}

pub(crate) fn error_line(theme: &ThemePalette, lang: UiLang, error: &str) -> Div {
    kit::error_text(
        theme,
        text(
            lang,
            SetupMsg::ConsentFailed {
                error: error.to_string(),
            },
        ),
    )
}

pub(crate) fn action_button<T: 'static>(
    theme: &ThemePalette,
    id: String,
    label: String,
    enabled: bool,
    action: SettingsAction,
    cx: &mut Context<T>,
    on_action: OnAction<T>,
) -> Stateful<Div> {
    weighted_button(
        theme,
        id,
        label,
        (Weight::Normal, enabled),
        action,
        cx,
        on_action,
    )
}

pub(crate) fn weighted_button<T: 'static>(
    theme: &ThemePalette,
    id: String,
    label: String,
    (weight, enabled): (Weight, bool),
    action: SettingsAction,
    cx: &mut Context<T>,
    on_action: OnAction<T>,
) -> Stateful<Div> {
    kit::button(
        theme,
        SharedString::from(id),
        label,
        weight,
        enabled,
        cx.listener(move |this, _: &ClickEvent, _, cx| on_action(this, action.clone(), cx)),
    )
}

fn heading(lang: UiLang, m: SetupMsg) -> Div {
    div().text_base().child(text(lang, m))
}

struct Ctx<'a, T: 'static> {
    theme: &'static ThemePalette,
    lang: UiLang,
    requests: &'a Requests,
    model: &'a SetupSettings,
    on_action: OnAction<T>,
    home: Option<&'a str>,
}

impl<T: 'static> Ctx<'_, T> {
    fn short(&self, path: &str) -> String {
        home_short(path, self.home)
    }
}

/// A row label: the name, then a status chip when there is one.
fn name_with_chip(theme: &ThemePalette, name: String, chip: Option<(String, Tone)>) -> Div {
    let mut head = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(div().min_w_0().child(name));
    if let Some((label, tone)) = chip {
        head = head.child(kit::chip(theme, label, tone));
    }
    head
}

/// Delete history for one root: the quiet button, or its inline question
/// and answers once asked, plus any error.
struct Purge {
    button: Option<AnyElement>,
    below: Option<Div>,
}

fn purge_parts<T: 'static>(c: &Ctx<'_, T>, root: &str, name: &str, cx: &mut Context<T>) -> Purge {
    let control = Control::Purge(root.to_string());
    let busy = control.busy(c.requests);
    let error = c
        .model
        .error(&control)
        .map(|e| error_line(c.theme, c.lang, e));
    if c.model.purge_asked() == Some(root) {
        let ask = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .pt(px(4.0))
            .child(kit::note_line(
                c.theme,
                text(
                    c.lang,
                    SetupMsg::DeleteHistoryAsk {
                        name: name.to_string(),
                    },
                ),
            ))
            .child(weighted_button(
                c.theme,
                format!("purge:{root}-no"),
                text(c.lang, SetupMsg::DeleteCancel),
                (Weight::Normal, true),
                SettingsAction::PurgeCancel,
                cx,
                c.on_action,
            ))
            .child(weighted_button(
                c.theme,
                format!("purge:{root}-yes"),
                text(c.lang, SetupMsg::DeleteConfirm),
                (Weight::DangerConfirm, true),
                SettingsAction::PurgeConfirm(root.to_string()),
                cx,
                c.on_action,
            ));
        let below = match error {
            Some(e) => ask.child(e),
            None => ask,
        };
        return Purge {
            button: None,
            below: Some(below),
        };
    }
    let label = if busy {
        SetupMsg::SwitchWorking
    } else {
        SetupMsg::DeleteHistory
    };
    Purge {
        button: Some(
            weighted_button(
                c.theme,
                format!("purge-ask:{root}"),
                text(c.lang, label),
                (Weight::QuietDanger, !busy),
                SettingsAction::PurgeAsk(root.to_string()),
                cx,
                c.on_action,
            )
            .into_any_element(),
        ),
        below: error,
    }
}

/// Category strip above one status group: a full-width subtle surface bar
/// (no border box) holding, left-aligned, a small tone-tinted status icon,
/// the localized sentence-case label (the text carries the meaning, never
/// color or icon alone), a plain muted count, and a trailing chevron.
/// Clicking anywhere on the bar toggles the category.
fn repo_category_bar<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    category: RepoCategory,
    count: usize,
    expanded: bool,
    cx: &mut Context<T>,
    on_action: OnAction<T>,
) -> Stateful<Div> {
    let (icon_path, icon_color) = match category {
        RepoCategory::Failed => ("icons/x.svg", theme.status_failed.fg),
        RepoCategory::Partial => ("icons/activity.svg", theme.status_attention.fg),
        RepoCategory::Capturing => ("icons/signal.svg", theme.status_running.fg),
        RepoCategory::Other => ("icons/shield.svg", theme.text_secondary),
    };
    let chevron = if expanded { "\u{25be}" } else { "\u{25b8}" };
    div()
        .id(SharedString::from(format!("repo-category:{category:?}")))
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(7.0))
        .min_h(px(30.0))
        .px(px(9.0))
        .py(px(4.0))
        .rounded(px(7.0))
        .bg(rgb(theme.bg_elevated))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
        .focus(|s| theme.focus_style(s))
        .child(
            svg()
                .path(icon_path)
                .size(px(14.0))
                .flex_shrink_0()
                .text_color(rgb(icon_color)),
        )
        .child(
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(theme.text_secondary))
                .child(repo_category_label(lang, category)),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(12.5))
                .text_color(rgb(theme.text_secondary))
                .child(count.to_string()),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(10.0))
                .text_color(rgb(theme.text_secondary))
                .child(chevron),
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            on_action(this, SettingsAction::ToggleRepoCategory(category), cx)
        }))
}

fn repo_row<T: 'static>(
    c: &Ctx<'_, T>,
    row: &RepoRow,
    idx: usize,
    cx: &mut Context<T>,
) -> AnyElement {
    let control = Control::Repo(row.main.clone());
    let busy = control.busy(c.requests);
    let buttons = row.buttons();
    let status = row.capture.as_ref().unwrap_or(&row.decision);
    let display = format_repo_display(Some(&row.name), Some(&row.main), false);
    let short_name = display
        .as_ref()
        .map(|d| d.label.clone())
        .unwrap_or_else(|| row.name.clone());
    // The category header already names Failed/Partial/Capturing, so those
    // rows drop their redundant status chip; the mixed Other category keeps
    // its per-repo chip (starting, polling, undecided, declined…).
    let chip = (repo_category(row) == RepoCategory::Other).then(|| (tr(c.lang, status), row.tone));
    let repo_head = name_with_chip(c.theme, short_name.clone(), chip);
    let repo_head_el =
        if let Some(target) = display.as_ref().and_then(|d| d.tooltip_target.as_deref()) {
            with_rocky_tooltip(
                format!("settings-repo:{}:tooltip", row.main),
                TooltipPlacement::Top,
                c.theme,
                repo_tooltip_spec(short_name, Some(target), TooltipTone::Neutral, c.lang),
                repo_head.id(SharedString::from(format!("settings-repo:{}", row.main))),
            )
        } else {
            repo_head.into_any_element()
        };
    let main_meta = match format_settings_repo_path(&row.main) {
        Some(target) => div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .min_w_0()
            .pt(px(2.0))
            .child(url_chip(
                format!("settings-repo-path:{}", row.main),
                c.theme,
                c.lang,
                &target,
                TooltipPlacement::Top,
                11.5,
            ))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(c.theme.text_secondary))
                    .whitespace_nowrap()
                    .child(format!("\u{00b7} {}", row.size)),
            ),
        None => kit::mono_line(
            c.theme,
            format!("{} \u{b7} {}", c.short(&row.main), row.size),
        ),
    };
    let mut label = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(repo_head_el)
        .child(main_meta);
    if let Some(error) = &row.capture_error {
        label = label.child(inline_url_or_path_text(
            &format!("settings-repo-err:{}", row.main),
            c.theme,
            c.lang,
            error,
            InlineTextStyle::body(12.0, c.theme.status_failed.fg),
        ));
    }
    if let Some(error) = c.model.error(&control) {
        label = label.child(error_line(c.theme, c.lang, error));
    }

    let mut actions = div().flex().items_center().gap(px(4.0));
    if busy {
        actions = actions.child(action_button(
            c.theme,
            format!("repo-busy:{}", row.main),
            text(c.lang, SetupMsg::SwitchWorking),
            false,
            SettingsAction::RepoAllow(row.main.clone()),
            cx,
            c.on_action,
        ));
    } else {
        if buttons.allow_enabled {
            actions = actions.child(action_button(
                c.theme,
                format!("repo-allow:{}", row.main),
                text(c.lang, SetupMsg::RepoAllow),
                true,
                SettingsAction::RepoAllow(row.main.clone()),
                cx,
                c.on_action,
            ));
        }
        if buttons.second_enabled {
            actions = actions.child(action_button(
                c.theme,
                format!("repo-revoke:{}", row.main),
                text(c.lang, buttons.second),
                true,
                SettingsAction::RepoRevoke(row.main.clone()),
                cx,
                c.on_action,
            ));
        }
    }
    if row.offers_delete() {
        let purge = purge_parts(c, &row.main, &row.name, cx);
        if let Some(button) = purge.button {
            actions = actions.child(button);
        }
        if let Some(below) = purge.below {
            label = label.child(below);
        }
    }
    // Worktrees sit behind a collapsed-by-default disclosure (shared helper);
    // the collapsed label carries the count and combined size. A repo with
    // no worktrees renders no disclosure row at all.
    let worktrees_open = c.model.worktrees_expanded(&row.main);
    if !row.worktrees.is_empty() {
        let total_bytes = row.worktree_bytes_total();
        let size = if total_bytes > 0 {
            format_mib(total_bytes)
        } else {
            String::new()
        };
        let main_root = row.main.clone();
        let on_action = c.on_action;
        label = label.child(disclosure_toggle(
            c.theme,
            SharedString::from(format!("repo-worktrees:{}", row.main)),
            worktrees_open,
            text(
                c.lang,
                SetupMsg::WorktreesSummary {
                    n: row.worktrees.len(),
                    size,
                },
            ),
            None,
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                on_action(this, SettingsAction::ToggleWorktrees(main_root.clone()), cx)
            }),
        ));
    }
    let mut wt_counts: HashMap<String, usize> = HashMap::new();
    for wt in &row.worktrees {
        if let Some(key) = worktree_basename_key(&wt.root) {
            *wt_counts.entry(key).or_default() += 1;
        }
    }
    for (wt_idx, wt) in row.worktrees.iter().enumerate().filter(|_| worktrees_open) {
        let duplicate = worktree_basename_key(&wt.root)
            .and_then(|k| wt_counts.get(&k).copied())
            .is_some_and(|n| n > 1);
        let wt_target = format_worktree_path(&wt.root, duplicate);
        let wt_short_name = wt_target
            .as_ref()
            .map(|t| t.short_title.clone())
            .unwrap_or_else(|| c.short(&wt.root));
        let wt_meta = match wt_target {
            Some(target) => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .child(url_chip(
                    format!("settings-wt:{}:{wt_idx}", row.main),
                    c.theme,
                    c.lang,
                    &target,
                    TooltipPlacement::Top,
                    11.5,
                ))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(c.theme.text_secondary))
                        .whitespace_nowrap()
                        .child(format!("\u{00b7} {}", wt.size)),
                ),
            None => kit::mono_line(c.theme, format!("{} \u{b7} {}", c.short(&wt.root), wt.size)),
        };
        let mut line = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .pl(px(12.0))
            .pt(px(2.0))
            .child(wt_meta);
        if wt.offers_delete() {
            let purge = purge_parts(c, &wt.root, &wt_short_name, cx);
            let mut gone = div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(kit::note_line(
                    c.theme,
                    text(c.lang, SetupMsg::WorktreeMissing),
                ));
            if let Some(button) = purge.button {
                gone = gone.child(button);
            }
            line = line.child(gone);
            if let Some(below) = purge.below {
                line = line.child(below);
            }
        }
        label = label.child(line);
    }
    // Same shell as `kit::row`, but top-aligned: the action buttons stay
    // pinned to the first line instead of floating mid-row on tall rows
    // (errors, purge questions, expanded worktrees). Rows sit in a clean
    // open list (no enclosing card box) with a soft rounded hover tint.
    div()
        .id(SharedString::from(format!(
            "settings-repo-row:{idx}:{}",
            row.main
        )))
        .flex()
        .flex_wrap()
        .items_start()
        .gap(px(12.0))
        .px(px(14.0))
        .py(px(10.0))
        .rounded(px(8.0))
        .hover(|s| s.bg(rgb(c.theme.bg_surface_hover)))
        .child(div().flex().flex_1().min_w_0().child(label))
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.0))
                .pt(px(2.0))
                .child(actions),
        )
        .into_any_element()
}

fn remove_section<T: 'static>(c: &Ctx<'_, T>, cx: &mut Context<T>) -> Div {
    let row = match &c.model.remove {
        RemoveFlow::Idle => kit::row(
            c.theme,
            text(c.lang, SetupMsg::RemoveRocky),
            Some(text(c.lang, SetupMsg::SettingsRemoveNote)),
            Some(
                weighted_button(
                    c.theme,
                    "remove-ask".to_string(),
                    text(c.lang, SetupMsg::SettingsRemoveButton),
                    (Weight::Danger, true),
                    SettingsAction::RemoveAsk,
                    cx,
                    c.on_action,
                )
                .into_any_element(),
            ),
        ),
        RemoveFlow::Confirm => kit::row(
            c.theme,
            text(c.lang, SetupMsg::RemoveAsk),
            None,
            Some(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(weighted_button(
                        c.theme,
                        "remove-no".to_string(),
                        text(c.lang, SetupMsg::RemoveCancel),
                        (Weight::Normal, true),
                        SettingsAction::RemoveCancel,
                        cx,
                        c.on_action,
                    ))
                    .child(weighted_button(
                        c.theme,
                        "remove-yes".to_string(),
                        text(c.lang, SetupMsg::RemoveConfirm),
                        (Weight::DangerConfirm, true),
                        SettingsAction::RemoveConfirm,
                        cx,
                        c.on_action,
                    ))
                    .into_any_element(),
            ),
        ),
        RemoveFlow::Removing => {
            kit::row(c.theme, text(c.lang, SetupMsg::RemoveWorking), None, None)
        }
        RemoveFlow::Failed(error) => kit::row(
            c.theme,
            kit::error_text(
                c.theme,
                text(
                    c.lang,
                    SetupMsg::RemoveFailed {
                        error: error.clone(),
                    },
                ),
            ),
            None,
            Some(
                weighted_button(
                    c.theme,
                    "remove-retry".to_string(),
                    text(c.lang, SetupMsg::RemoveRetry),
                    (Weight::Danger, true),
                    SettingsAction::RemoveConfirm,
                    cx,
                    c.on_action,
                )
                .into_any_element(),
            ),
        ),
    };
    div()
        .mt(px(14.0))
        .child(kit::danger_group(c.theme, vec![row.into_any_element()]))
}

/// Everything the setup part of Settings shows, from agent tools down to
/// Remove Rocky. Switches and repos wait for the first answers; Remove does
/// not, because removal must work in every state.
#[allow(clippy::too_many_arguments)]
pub fn setup_sections<T: 'static>(
    theme: &'static ThemePalette,
    model: &SetupSettings,
    requests: &Requests,
    health: &Health,
    connected: bool,
    home: Option<&str>,
    lang: UiLang,
    on_action: OnAction<T>,
    cx: &mut Context<T>,
) -> Div {
    let c = Ctx {
        theme,
        lang,
        requests,
        model,
        on_action,
        home,
    };
    let mut out = div().flex().flex_col().gap_2();

    // Setup Check & Guide + propose_rule switch (driven live from SetupHealth).
    let propose_busy = Control::ProposeRule.busy(requests);
    let propose_on = health.setup.propose_rule_enabled;
    let propose_override = health.setup.propose_rule_env_override;
    let propose_enabled = connected && propose_override.is_none() && !propose_busy;
    let propose_next = !propose_on;
    let mut propose_block = if connected {
        div().flex().flex_col().child(kit::toggle_row(
            theme,
            SharedString::from("setting:propose_rule"),
            text(lang, SetupMsg::OnboardingProposeRuleLabel),
            Some(propose_rule_note(lang, propose_override)),
            propose_on,
            propose_enabled,
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                on_action(
                    this,
                    SettingsAction::ProposeRule {
                        enabled: propose_next,
                    },
                    cx,
                );
            }),
        ))
    } else {
        // Never draw an unknown service-backed switch as OFF while disconnected.
        div().flex().flex_col().child(kit::row(
            theme,
            text(lang, SetupMsg::OnboardingProposeRuleLabel),
            Some(
                workspace_text(
                    lang,
                    "Unavailable while the local service isn't connected.",
                    "Belum diketahui saat layanan lokal belum terhubung.",
                )
                .to_string(),
            ),
            Some(
                kit::chip(
                    theme,
                    workspace_text(lang, "Unknown", "Belum diketahui").to_string(),
                    Tone::Neutral,
                )
                .into_any_element(),
            ),
        ))
    };
    if let Some(error) = model.error(&Control::ProposeRule) {
        propose_block = propose_block.child(
            div()
                .px(px(14.0))
                .pb(px(8.0))
                .child(error_line(theme, lang, error)),
        );
    }
    let guide_row = kit::row(
        theme,
        text(lang, SetupMsg::SettingsSetupGuide),
        Some(text(lang, SetupMsg::SettingsSetupGuideNote)),
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(action_button(
                    theme,
                    "settings-replay-tour".to_string(),
                    workspace_text(lang, "Replay tour", "Ulangi tur").to_string(),
                    true,
                    SettingsAction::OpenTour,
                    cx,
                    on_action,
                ))
                .child(action_button(
                    theme,
                    "settings-setup-guide".to_string(),
                    text(lang, SetupMsg::SettingsSetupGuideOpen),
                    true,
                    SettingsAction::OpenSetupGuide,
                    cx,
                    on_action,
                ))
                .into_any_element(),
        ),
    );
    out = out.child(kit::group(
        theme,
        vec![
            guide_row.into_any_element(),
            propose_block.into_any_element(),
        ],
    ));

    let repos = repo_rows(model.repos(), model.pending(), &health.capture);
    let repo_groups = group_repo_rows(repos);
    if !repo_groups.is_empty() {
        out = out.child(kit::section(
            theme,
            text(lang, SetupMsg::SettingsRepos),
            Some(text(lang, SetupMsg::SettingsReposNote)),
        ));
        for (category, rows) in &repo_groups {
            let expanded = model.repo_category_expanded(*category);
            let mut block = div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(repo_category_bar(
                    theme,
                    lang,
                    *category,
                    rows.len(),
                    expanded,
                    cx,
                    on_action,
                ));
            if expanded {
                let mut list = div().flex().flex_col().gap(px(2.0));
                for (idx, r) in rows.iter().enumerate() {
                    list = list.child(repo_row(&c, r, idx, cx));
                }
                block = block.child(list);
            }
            out = out.child(block);
        }
    }
    for (idx, note) in model.notes().iter().enumerate() {
        out = out.child(inline_url_or_path_text(
            &format!("settings-setup-note:{idx}"),
            theme,
            lang,
            note,
            InlineTextStyle::body(13.0, theme.text_primary),
        ));
    }
    out.child(remove_section(&c, cx))
}

/// Body lines rendered on the removal-complete screen between the heading and Close button.
pub fn removed_lines(lang: UiLang, home: &str, cleanup_errors: u32) -> Vec<String> {
    let mut lines = vec![text(
        lang,
        SetupMsg::RemovedKeptData {
            path: home.to_string(),
        },
    )];
    if cleanup_errors > 0 {
        lines.push(text(lang, SetupMsg::RemovedCardCleanupFailed));
    }
    lines.push(text(lang, SetupMsg::RemovedUninstall));
    lines.push(UNINSTALL_COMMAND.to_string());
    lines
}

/// The final screen after Remove Rocky: where the data stays and how to
/// remove the command line. Its button quits the desk.
#[allow(clippy::too_many_arguments)]
pub fn removed_screen<T: 'static>(
    theme: &ThemePalette,
    lang: UiLang,
    home: &str,
    cleanup_errors: u32,
    notes: &[String],
    copied: bool,
    on_copy: fn(&mut T, &mut Context<T>),
    on_close: fn(&mut T, &mut Context<T>),
    cx: &mut Context<T>,
) -> impl IntoElement {
    let mut content = div()
        .w_full()
        .max_w(px(REMOVED_MAX_W))
        .flex()
        .flex_col()
        .gap_2()
        .child(heading(lang, SetupMsg::RemovedHeading));
    for line in removed_lines(lang, home, cleanup_errors) {
        if line == UNINSTALL_COMMAND {
            let copy_label = if copied {
                workspace_text(lang, "Copied", "Tersalin")
            } else {
                workspace_text(lang, "Copy", "Salin")
            };
            content = content.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(6.0))
                    .bg(rgb(theme.bg_surface))
                    .border_hairline()
                    .border_color(theme.border_subtle)
                    .child(
                        div().flex_1().min_w_0().child(kit::one_line(
                            UNINSTALL_COMMAND,
                            div()
                                .font_family(mono_font())
                                .text_sm()
                                .text_color(rgb(theme.text_primary)),
                        )),
                    )
                    .child(kit::button(
                        theme,
                        SharedString::from("removed-copy-uninstall"),
                        copy_label.to_string(),
                        Weight::Normal,
                        true,
                        cx.listener(move |this, _: &ClickEvent, _, cx| on_copy(this, cx)),
                    )),
            );
        } else {
            content = content.child(div().text_sm().child(line));
        }
    }
    for note in notes {
        content = content.child(div().text_sm().child(note.clone()));
    }
    content = content.child(
        div().flex().pt_2().child(
            div()
                .id(SharedString::from("removed-close"))
                .tab_index(0)
                .px_3()
                .py_1()
                .rounded(px(6.0))
                .border_hairline()
                .border_color(theme.border_control_rest)
                .text_sm()
                .bg(rgb(theme.bg_selected))
                .cursor_pointer()
                .hover(|s| {
                    s.bg(rgb(theme.bg_surface_hover))
                        .border_color(theme.border_control_hover)
                })
                .focus(|s| theme.focus_style(s))
                .child(text(lang, SetupMsg::RemovedClose))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| on_close(this, cx))),
        ),
    );
    div()
        .id(SharedString::from("removed"))
        .flex()
        .flex_col()
        .items_center()
        .p_4()
        .size_full()
        .overflow_y_scroll()
        .bg(rgb(theme.bg_canvas))
        .text_color(rgb(theme.text_primary))
        .child(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTICE_EN: &str = "Some change card files could not be deleted.";
    const NOTICE_ID: &str = "Sebagian file change card tidak dapat dihapus.";

    #[test]
    fn removed_lines_show_card_cleanup_notice_only_when_nonzero() {
        let zero_en = removed_lines(UiLang::En, "C:/Users/me/.rocky", 0);
        assert!(
            !zero_en.iter().any(|line| line == NOTICE_EN),
            "unexpected cleanup notice for 0 errors: {zero_en:?}"
        );
        let one_en = removed_lines(UiLang::En, "C:/Users/me/.rocky", 1);
        assert!(
            one_en.iter().any(|line| line == NOTICE_EN),
            "missing cleanup notice for 1 error: {one_en:?}"
        );

        let zero_id = removed_lines(UiLang::Id, "C:/Users/me/.rocky", 0);
        assert!(!zero_id.iter().any(|line| line == NOTICE_ID), "{zero_id:?}");
        let two_id = removed_lines(UiLang::Id, "C:/Users/me/.rocky", 2);
        assert!(two_id.iter().any(|line| line == NOTICE_ID), "{two_id:?}");
    }
}
