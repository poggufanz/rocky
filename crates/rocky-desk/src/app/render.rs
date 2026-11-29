//! Main GPUI render tree for `DeskView`.
//!
//! The title bar, focused page and status strip, and the card modal overlay.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, IntoElement, KeyDownEvent, Render, SharedString, Window, div, rgb,
};

use super::DeskView;
use crate::clock;
use crate::flow_model;
use crate::i18n::{Msg, tr};
use crate::settings_view::View;
use crate::setup_lines::setup_status_summary;
use crate::ui::block_diff::block_diff_view;
use crate::ui::card_detail::card_detail_view;
use crate::ui::consent::consent_screen;
use crate::ui::flow_view::flow_section;
use crate::ui::modal::card_modal;
use crate::ui::notices::{setup_diagnostics, setup_status_chip};
use crate::ui::settings_kit as kit;
use crate::ui::setup_settings::removed_screen;
use crate::ui::theme::ThemePalette;
use crate::ui::title_bar::{Tab, title_bar};
use rocky_proto::pipe::Status;

impl Render for DeskView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.ctl.ui_lang;
        let tabs = match self.ctl.view {
            View::Consent | View::Removed => None,
            _ => Some(self.active_tab()),
        };
        let theme = self.theme_mode.palette();
        let on_theme_toggle = cx.listener(|this, _, _, cx| {
            this.theme_mode = this.theme_mode.toggle();
            cx.notify();
        });
        let bar = title_bar(
            lang,
            self.theme_mode,
            tabs,
            window,
            cx,
            Self::select_tab,
            on_theme_toggle,
        );
        let warnings = self.ctl.model.warnings(&clock::local_hhmm);
        let body = self.page(theme, &warnings, window, cx);
        let page = div()
            .id(SharedString::from("desk-page"))
            .track_focus(&self.root_focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0();
        let page = if tabs.is_some() && self.ctl.view != View::Settings {
            let model = &self.ctl.model;
            let summary = setup_status_summary(
                lang,
                model.editable().then_some(&model.health().setup),
                self.setup.harness_off(),
                warnings.len(),
            );
            let chip = setup_status_chip(
                theme,
                lang,
                summary,
                cx.listener(|this, _, window, cx| {
                    this.select_tab(Tab::Settings, window, cx);
                    this.root_focus.focus(window);
                }),
            );
            page.child(div().flex().flex_col().flex_1().min_h_0().child(body))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .justify_end()
                        .border_t_1()
                        .border_color(rgb(theme.border_subtle))
                        .bg(rgb(theme.bg_sidebar))
                        .px_3()
                        .py_1()
                        .child(chip),
                )
        } else {
            page.child(body)
        };
        // With nothing focused, gpui sends keys to the window root only, past
        // this view's handler; holding page focus keeps Tab and Escape working.
        if window.focused(cx).is_none() {
            self.root_focus.focus(window);
        }

        // Opaque background: without one, gpui on Windows shows the desktop through.
        let mut root = div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme.bg_canvas))
            .text_color(rgb(theme.text_primary))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.on_root_key(ev, window, cx);
            }))
            .child(bar)
            // The focus target is the page, never an ancestor of the title bar:
            // a focusable element claims mouse-down, and on Windows that would
            // swallow the caption buttons and the drag area.
            .child(page);

        if matches!(self.ctl.view, View::CardDetail | View::BlockDiff) {
            let key = self
                .card_detail
                .as_ref()
                .map(|d| d.card_id().to_string())
                .unwrap_or_default();
            let body = if self.ctl.view == View::BlockDiff {
                block_diff_view(
                    theme,
                    lang,
                    self.card_detail.as_ref(),
                    self.block_diff.as_ref(),
                    cx,
                    Self::on_card_action,
                )
                .into_any_element()
            } else {
                card_detail_view(
                    theme,
                    lang,
                    self.card_detail.as_ref(),
                    cx,
                    Self::on_card_action,
                )
                .into_any_element()
            };
            root = root.child(card_modal(
                theme,
                lang,
                &key,
                body,
                &self.modal_focus,
                cx,
                Self::close_modal,
            ));
        }
        root
    }
}

impl DeskView {
    /// Tab moves keyboard focus through the controls in paint order; Escape
    /// closes an open card even when focus sits outside the modal.
    fn on_root_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "tab" => {
                if ev.keystroke.modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
                cx.notify();
            }
            "escape" if matches!(self.ctl.view, View::CardDetail | View::BlockDiff) => {
                self.close_modal(window, cx);
            }
            _ => {
                if self.on_atlas_key(ev, window, cx) {
                    cx.stop_propagation();
                }
            }
        }
    }

    /// The page under the title bar for the current view.
    fn page(
        &mut self,
        theme: &'static ThemePalette,
        warnings: &[Msg],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lang = self.ctl.ui_lang;
        if self.ctl.view == View::Consent {
            return consent_screen(
                theme,
                &self.consent,
                lang,
                cx.listener(|this, _, _, cx| {
                    this.consent.autostart = !this.consent.autostart;
                    cx.notify();
                }),
                cx.listener(|this, _, _, cx| this.agree_consent(cx)),
                cx.listener(|this, _, _, cx| this.later_consent(cx)),
                cx.listener(|this, _, _, cx| this.toggle_view(cx)),
            )
            .into_any_element();
        }
        if self.ctl.view == View::Removed {
            let home = self.ctl.rocky_home.display().to_string();
            return removed_screen(
                theme,
                lang,
                &home,
                self.setup.removed_cleanup_errors(),
                self.setup.notes(),
                Self::finish_removed,
                cx,
            )
            .into_any_element();
        }

        let mut page = div().flex().flex_col().gap_2().w_full();
        if let Some(banner) = self.banner(cx) {
            page = page.child(banner);
        }
        if self.ctl.view == View::Settings {
            if !warnings.is_empty() {
                page = page.child(setup_diagnostics(
                    theme,
                    lang,
                    warnings,
                    self.home_dir.as_deref(),
                ));
            }
            // Outside the panel, which returns early while settings are
            // unknown: Quit must stay reachable when the daemon is down.
            let page = page
                .child(self.settings_panel(cx))
                .child(self.setup_panel(cx))
                .child(div().flex().justify_end().pt_1().pb_3().child(kit::button(
                    theme,
                    SharedString::from("quit"),
                    tr(lang, &Msg::MenuQuit),
                    kit::Weight::Normal,
                    true,
                    cx.listener(|this, _, _, cx| this.quit(cx)),
                )));
            return scroll_page("settings", page);
        }

        let (top_banners, _) = self.repo_banners(&[], cx);
        for banner in top_banners {
            page = page.child(banner);
        }

        if self.main_tab == Tab::Flow {
            let working: Vec<flow_model::LaneKey> = self
                .ctl
                .model
                .agents()
                .values()
                .filter(|a| a.status == Status::Working)
                .map(|a| flow_model::LaneKey {
                    session_id: a.key.session_id.clone(),
                    agent_id: a.key.agent_id.clone(),
                })
                .collect();
            let graph = flow_model::build(self.cards.items(), &working);
            let no_cards = self
                .cards
                .items()
                .is_empty()
                .then(|| self.cards.empty_msg());
            page = page.child(flow_section(
                theme,
                lang,
                &graph,
                self.cards.loading(),
                no_cards,
                self.flow_hover,
                cx,
                Self::on_card_action,
                Self::on_flow_hover,
            ));
            return scroll_page("flow", page);
        }

        self.atlas_page(page, window, cx)
    }
}

/// Widest the content column grows. Past it, lines of a card run so long
/// that the time, title, and files at either end stop reading as one row.
const MAX_CONTENT_W: f32 = 880.0;

/// A scrolling page whose content column stays centered and capped.
///
/// The page is a flex column, not a block. In a block page with a capped
/// child, gpui's layout handed the uncapped page width down to block
/// containers inside the column, so a maximized window laid Settings rows out
/// wider than their card and the card clipped the switches.
fn scroll_page(id: &'static str, content: gpui::Div) -> AnyElement {
    div()
        .id(SharedString::from(id))
        .size_full()
        .overflow_y_scroll()
        .p_3()
        .flex()
        .flex_col()
        .items_center()
        .child(content.flex_none().w_full().max_w(gpui::px(MAX_CONTENT_W)))
        .into_any_element()
}
