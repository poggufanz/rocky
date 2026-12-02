//! Render tree for the first-use consent screen and the Settings install row.

use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Div, FontWeight, IntoElement, SharedString, Stateful, Window, div, px, rgb,
};

use crate::consent_view::{
    ConsentModel, PlanFailure, PlanRow, Stage, consent_notes, plan_failure_msg,
};
use crate::i18n::{Msg, SetupMsg, UiLang, tr};
use crate::ui::settings_kit::toggle_row;
use crate::ui::theme::ThemePalette;

const CONSENT_MAX_W: f32 = 640.0;

fn text(lang: UiLang, m: SetupMsg) -> String {
    tr(lang, &Msg::Setup(m))
}

fn button(
    theme: &ThemePalette,
    id: &'static str,
    label: String,
    primary: bool,
    enabled: bool,
    handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut b = div()
        .id(SharedString::from(id))
        .px_3()
        .py_1()
        .rounded(px(6.0))
        .border_1()
        .text_sm()
        .focus(|s| {
            s.border_color(rgb(theme.accent))
                .shadow(vec![theme.focus_ring()])
        })
        .child(label);
    b = if primary {
        b.bg(rgb(if enabled {
            theme.bg_selected
        } else {
            theme.bg_surface_hover
        }))
        .border_color(rgb(theme.border_control))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.text_primary))
    } else {
        b.bg(gpui::transparent_black())
            .border_color(gpui::transparent_black())
            .text_color(rgb(theme.text_secondary))
    };
    if enabled {
        b = b
            .tab_index(0)
            .cursor_pointer()
            .hover(|s| {
                s.bg(rgb(theme.bg_surface_hover))
                    .text_color(rgb(theme.text_primary))
            })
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
        .flex()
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
    let mut content = div()
        .w_full()
        .max_w(px(CONSENT_MAX_W))
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::SEMIBOLD)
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
                true,
                retry,
            ));
        }
        content = content.child(fail);
    }
    match &model.stage {
        Stage::Loading => {
            content = content.child(div().text_sm().child(text(lang, SetupMsg::ConsentLoading)));
        }
        Stage::Applying => {
            content = content.child(div().text_sm().child(text(lang, SetupMsg::ConsentApplying)));
        }
        Stage::Failed(error) => {
            content = content.child(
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
        content = content.child(plan_row(theme, lang, row));
    }
    for note in &model.setup_notes {
        content = content.child(div().text_sm().child(note.clone()));
    }
    let result = model.stage == Stage::Result;
    if result {
        content = content.child(div().flex().gap_2().child(button(
            theme,
            "consent-done",
            text(lang, SetupMsg::ConsentDone),
            true,
            true,
            done,
        )));
    } else {
        for note in consent_notes(lang) {
            content = content.child(div().text_xs().child(note));
        }
        content = content
            .child(toggle_row(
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
                        true,
                        model.can_agree(),
                        agree,
                    ))
                    .child(button(
                        theme,
                        "consent-later",
                        text(lang, SetupMsg::ConsentLater),
                        false,
                        model.can_later(),
                        later,
                    )),
            );
    }
    div()
        .id(SharedString::from("consent"))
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
        true,
        handler,
    )
}
