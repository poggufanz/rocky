//! Render tree for the first-use consent screen and the Settings install row.

use gpui::prelude::*;
use gpui::{App, ClickEvent, Div, IntoElement, SharedString, Stateful, Window, div, rgb};

use crate::consent_view::{
    ConsentModel, PlanFailure, PlanRow, Stage, consent_notes, plan_failure_msg,
};
use crate::i18n::{Msg, SetupMsg, UiLang, tr};
use crate::ui::settings_kit::toggle_row;
use crate::ui::theme::ThemePalette;
fn text(lang: UiLang, m: SetupMsg) -> String {
    tr(lang, &Msg::Setup(m))
}

fn button(
    theme: &ThemePalette,
    id: &'static str,
    label: String,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut b = div()
        .id(SharedString::from(id))
        .px_3()
        .py_1()
        .rounded_sm()
        .border_1()
        .border_color(rgb(theme.border_control))
        .text_sm()
        .bg(rgb(if enabled {
            theme.bg_selected
        } else {
            theme.bg_surface_hover
        }))
        .focus(|s| {
            s.border_color(rgb(theme.accent))
                .shadow(vec![theme.focus_ring()])
        })
        .child(label);
    if enabled {
        b = b
            .tab_index(0)
            .cursor_pointer()
            .hover(|s| s.bg(rgb(theme.bg_surface_hover)))
            .on_click(handler);
    } else {
        b = b.opacity(0.5);
    }
    b
}

fn plan_row(theme: &ThemePalette, lang: UiLang, row: &PlanRow) -> Div {
    let mut head = div()
        .flex()
        .gap_2()
        .text_sm()
        .child(format!("{} \u{b7} {}", row.harness, row.kind));
    if row.installed {
        head = head.child(
            div()
                .text_color(rgb(theme.status_done.fg))
                .child(text(lang, SetupMsg::ConsentInstalled)),
        );
    }
    let mut out = div()
        .flex_col()
        .gap_1()
        .child(head)
        .child(div().text_xs().child(row.path.clone()));
    if let Some(failure) = &row.failure {
        out = out.child(
            div()
                .text_xs()
                .text_color(rgb(theme.status_failed.fg))
                .child(tr(lang, failure)),
        );
    }
    out
}

/// The whole consent screen. It scrolls when the plan outgrows the window.
#[allow(clippy::too_many_arguments)]
pub fn consent_screen(
    theme: &ThemePalette,
    model: &ConsentModel,
    lang: UiLang,
    toggle_autostart: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    agree: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    later: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    done: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let mut root = div()
        .id(SharedString::from("consent"))
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .size_full()
        .overflow_y_scroll()
        .bg(rgb(theme.bg_canvas))
        .text_color(rgb(theme.text_primary))
        .child(
            div()
                .text_base()
                .child(text(lang, SetupMsg::ConsentHeading)),
        );
    if let Some(why) = model.plan_failure {
        let mut fail = div().flex().flex_wrap().items_center().gap_2().child(
            div()
                .text_sm()
                .text_color(rgb(theme.status_failed.fg))
                .child(text(lang, plan_failure_msg(why))),
        );
        if why == PlanFailure::TimedOut {
            fail = fail.child(button(
                theme,
                "consent-retry",
                text(lang, SetupMsg::RemoveRetry),
                true,
                retry,
            ));
        }
        root = root.child(fail);
    }
    match &model.stage {
        Stage::Loading => {
            root = root.child(div().text_sm().child(text(lang, SetupMsg::ConsentLoading)));
        }
        Stage::Applying => {
            root = root.child(div().text_sm().child(text(lang, SetupMsg::ConsentApplying)));
        }
        Stage::Failed(error) => {
            root = root.child(
                div()
                    .text_sm()
                    .text_color(rgb(theme.status_failed.fg))
                    .child(text(
                        lang,
                        SetupMsg::ConsentFailed {
                            error: error.clone(),
                        },
                    )),
            );
        }
        Stage::Ready | Stage::Result => {}
    }
    for row in &model.rows {
        root = root.child(plan_row(theme, lang, row));
    }
    for note in &model.setup_notes {
        root = root.child(div().text_sm().child(note.clone()));
    }
    let result = model.stage == Stage::Result;
    if result {
        return root.child(div().flex().gap_2().child(button(
            theme,
            "consent-done",
            text(lang, SetupMsg::ConsentDone),
            true,
            done,
        )));
    }
    for note in consent_notes(lang) {
        root = root.child(div().text_xs().child(note));
    }
    root.child(toggle_row(
        theme,
        SharedString::from("consent-autostart"),
        text(lang, SetupMsg::ConsentAutostart),
        None,
        model.autostart,
        model.can_agree(),
        toggle_autostart,
    ))
    .child(
        div()
            .flex()
            .gap_2()
            .child(button(
                theme,
                "consent-agree",
                text(lang, SetupMsg::ConsentAgree),
                model.can_agree(),
                agree,
            ))
            .child(button(
                theme,
                "consent-later",
                text(lang, SetupMsg::ConsentLater),
                model.can_later(),
                later,
            )),
    )
}

/// The Settings row that opens the consent screen.
pub fn install_row(
    theme: &ThemePalette,
    lang: UiLang,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    button(
        theme,
        "settings-install",
        text(lang, SetupMsg::ConsentInstall),
        true,
        handler,
    )
}
