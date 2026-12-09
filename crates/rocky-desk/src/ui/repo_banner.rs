//! The in-window question for a repo waiting for an answer. Placement comes
//! from `repo_banner`; busy and error state from the Settings request model.

use gpui::prelude::*;
use gpui::{Context, Div, SharedString, div, rgb};
use rocky_proto::pipe::PendingRepo;

use crate::i18n::{Msg, SetupMsg, UiLang, tr};
use crate::requests::{RequestKind, Requests};
use crate::setup_settings::{Control, SetupSettings};
use crate::ui::setup_settings::{OnAction, SettingsAction, action_button, error_line};
use crate::ui::theme::ThemePalette;
use crate::ui::tooltip::{TooltipPlacement, TooltipTone, with_rocky_tooltip};
use crate::ui::url_label::{format_repo_display, repo_tooltip_spec};

/// Resolves the Allow/No button labels and disabled state while a decision is in flight.
/// Only the clicked action switches to `SwitchWorking`; the opposite keeps its original label.
pub(crate) fn banner_button_labels(requests: &Requests, root: &str) -> (SetupMsg, SetupMsg, bool) {
    let allow_busy = requests.pending(&RequestKind::RepoAllow(root.to_string()));
    let decline_busy = requests.pending(&RequestKind::RepoDecline(root.to_string()));
    let busy = allow_busy || decline_busy;
    let allow = if allow_busy {
        SetupMsg::SwitchWorking
    } else {
        SetupMsg::RepoAllow
    };
    let no = if decline_busy {
        SetupMsg::SwitchWorking
    } else {
        SetupMsg::RepoBannerNo
    };
    (allow, no, busy)
}

/// Question with Allow and No. Both buttons are disabled while a request for
/// this repo is in flight, and only the clicked button shows "working"; a
/// failed one shows its error and leaves the buttons ready for another try.
pub fn repo_banner<T: 'static>(
    theme: &'static ThemePalette,
    lang: UiLang,
    requests: &Requests,
    model: &SetupSettings,
    repo: &PendingRepo,
    cx: &mut Context<T>,
    on_action: OnAction<T>,
) -> Div {
    let control = Control::Repo(repo.main.clone());
    let (allow, no, busy) = banner_button_labels(requests, &repo.main);
    let text = |m: SetupMsg| tr(lang, &Msg::Setup(m));
    let display = format_repo_display(Some(&repo.name), Some(&repo.main), false);
    let short_name = display
        .as_ref()
        .map(|d| d.label.clone())
        .unwrap_or_else(|| repo.name.clone());
    let ask_row = div()
        .id(SharedString::from(format!("repo-banner-ask:{}", repo.main)))
        .text_sm()
        .child(text(SetupMsg::RepoBannerAsk {
            name: short_name.clone(),
        }));
    let ask_el = if let Some(target) = display.as_ref().and_then(|d| d.tooltip_target.as_deref()) {
        with_rocky_tooltip(
            format!("repo-banner-ask:{}:tooltip", repo.main),
            TooltipPlacement::Top,
            theme,
            repo_tooltip_spec(short_name, Some(target), TooltipTone::Live, lang),
            ask_row,
        )
    } else {
        ask_row.into_any_element()
    };
    let mut out = div()
        .flex()
        .flex_col()
        .gap_1()
        .p_2()
        .rounded_sm()
        .bg(rgb(theme.status_attention.bg))
        .child(ask_el)
        .child(
            div()
                .flex()
                .gap_2()
                .child(action_button(
                    theme,
                    format!("banner-allow:{}", repo.main),
                    text(allow),
                    !busy,
                    SettingsAction::RepoAllow(repo.main.clone()),
                    cx,
                    on_action,
                ))
                .child(action_button(
                    theme,
                    format!("banner-no:{}", repo.main),
                    text(no),
                    !busy,
                    SettingsAction::RepoRevoke(repo.main.clone()),
                    cx,
                    on_action,
                )),
        );
    if let Some(error) = model.error(&control) {
        out = out.child(error_line(theme, lang, error));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_clicked_banner_button_shows_working_while_in_flight() {
        let root = "/repos/demo";
        let idle = Requests::default();
        assert_eq!(
            banner_button_labels(&idle, root),
            (SetupMsg::RepoAllow, SetupMsg::RepoBannerNo, false)
        );

        let mut allowing = Requests::default();
        allowing.start(RequestKind::RepoAllow(root.into()), 1, 0);
        assert_eq!(
            banner_button_labels(&allowing, root),
            (SetupMsg::SwitchWorking, SetupMsg::RepoBannerNo, true)
        );

        let mut declining = Requests::default();
        declining.start(RequestKind::RepoDecline(root.into()), 2, 0);
        assert_eq!(
            banner_button_labels(&declining, root),
            (SetupMsg::RepoAllow, SetupMsg::SwitchWorking, true)
        );
    }
}
