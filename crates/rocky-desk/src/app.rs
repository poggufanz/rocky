//! GPUI window, tray wiring, and connection controller for rocky-desk.
//!
//! The reader thread (see [`crate::client`]) pushes decoded messages into an
//! `mpsc` channel. A foreground `cx.spawn` pump drains that channel on a timer,
//! applies messages to the [`Model`], and refreshes the window and tray.
//! Connection decisions live in the pure [`crate::conn::ConnState`]; the actual
//! connect/spawn/retry work runs on a background worker thread so the UI never
//! blocks, and its result comes back through a second channel the pump drains.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};

#[cfg(test)]
use gpui::Decorations;
use gpui::{
    Bounds, Context, Entity, FocusHandle, ListAlignment, ListState, Pixels, ScrollHandle, Tiling,
    UniformListScrollHandle, Window, WindowAppearance, WindowControls, WindowHandle, px,
};
use gpui_tray::Tray;
use rocky_proto::pipe::{AgentKey, ClientMsg, ServerMsg, Status};
use rocky_proto::settings::Lang;
use rocky_proto::translate::QuoteLang;

use crate::atlas_model::{AtlasState, ProjectId};
use crate::card_detail_model::{DetailModel, DiffModel};
use crate::cards_model::{
    ActivityCache, PULSE_BUCKET_MS, PulseCache, StatusFilter, WorkspaceCards,
};
use crate::cards_nav;
use crate::client::Outbox;
use crate::clock::relative_time_bucket;
use crate::conn::{Action, ConnState, ConnectOutcome};
use crate::connect::{CONNECT_BUDGET, ConnectDone, connect_attempt};
use crate::desk_config_model::DeskConfigModel;
use crate::desklog::LogOnce;
use crate::flow_model::ProjectsCache;
use crate::i18n::{Msg, UiLang, resolve_lang};
use crate::inbox_model::InboxModel;
use crate::knowledge_model::KnowledgeModel;
use crate::notified::NotifiedStore;
use crate::notify::Notifier;
use crate::now_model::{LiveSelection, SessionLinger, TimelineFetch};
use crate::onboarding_view::OnboardingModel;
use crate::os_notice::OsNotices;
use crate::requests::Requests;
use crate::search_input::{Debounce, SearchInput};
use crate::settings_view::{SettingId, View, set_bool, set_lang};
use crate::setup_settings::SetupSettings;
use crate::spawn::daemon_exe_name;
use crate::syntax_glossary_model::SyntaxGlossaryModel;
use crate::syntax_note_model::SyntaxNoteModel;
use crate::theme_pref::{self, ThemePreference};
use crate::translate_model::{TranslateAction, TranslateFlow};
use crate::ui::cards_view::CardAction;
use crate::ui::desk_settings::SettingsFieldFocus;
use crate::ui::flow_view::FlowHover;
use crate::ui::harness_modal::HarnessModal;
use crate::ui::sidebar::WorkspaceAction;
use crate::ui::theme::ThemeMode;
use crate::ui::title_bar::{CaptionMode, Tab};
use crate::view::{Conn, Model};
use crate::workspace_model::WorkspaceState;

mod atlas_wiring;
mod autostart_wiring;
mod cards_wiring;
mod config_wiring;
mod inbox;
mod inbox_wiring;
mod knowledge_wiring;
mod notifications;
mod onboarding_wiring;
mod panels;
mod render;
mod setup_wiring;
mod subviews;
mod syntax_wiring;
mod translate_wiring;
mod tray;
mod window;

pub use window::run;
pub(crate) use window::window_visible;

gpui::actions!(rocky, [OpenRocky, StopRecording, QuitDesk]);

/// What the pump knows about the desk window's surface on this tick.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct WindowSurface {
    /// The OS currently shows the surface. A hidden or minimized window is not shown.
    pub visible: bool,
    /// Viewport width in pixels, for the inspector's side/overlay policy.
    pub width: f32,
}

fn now_ms() -> u64 {
    crate::clock::now_ms()
}

struct Controller {
    model: Model,
    /// Per-key 500 ms debounce and trailing refresh tracker for active timelines.
    timeline_fetch: TimelineFetch,
    /// Notification rules; remembers statuses across messages.
    notifier: Notifier,
    /// Live inbox, or `None` once its disconnect has been handled. The
    /// `None` flip is what makes disconnect handling run exactly once.
    inbox: Option<Receiver<Option<ServerMsg>>>,
    outbox: Option<Outbox>,
    /// Background worker results; at most one worker runs at a time.
    worker_rx: Receiver<ConnectDone>,
    worker_tx: mpsc::Sender<ConnectDone>,
    state: ConnState,
    cmd_id: u64,
    rocky_home: PathBuf,
    last_aggregate: Status,
    last_tooltip: Msg,
    /// Language every desk string renders in.
    ui_lang: UiLang,
    /// Detected UI language; the language setting resolves against it.
    detected: UiLang,
    /// Panel the window shows.
    view: View,
    /// Started with `--tray`, so the sign-in question is suppressed.
    tray_start: bool,
    /// Sign-in registration as last read; `None` until the settings view reads it.
    autostart_on: Option<bool>,
    /// A sign-in read or write failed; cleared by the next successful read.
    autostart_failed: bool,
}

impl Controller {
    fn set_conn(&mut self, c: Conn) {
        self.model.set_conn(c);
    }

    /// Ask the daemon for one agent's timeline; a no-op while disconnected.
    fn request_timeline(&mut self, key: AgentKey) {
        let Some(outbox) = self.outbox.as_ref() else {
            return;
        };
        self.cmd_id += 1;
        let _ = outbox.send(ClientMsg::Timeline {
            id: self.cmd_id,
            key,
        });
    }

    fn set_inspected_timeline(&mut self, key: Option<AgentKey>, now_ms: u64) {
        if let Some(key) = self.model.set_inspected(key)
            && self
                .timeline_fetch
                .on_wanted(&key, &self.model.active_timeline_keys(), now_ms)
        {
            self.request_timeline(key);
        }
    }

    /// Collects due timeline keys after `self.model.apply(msg)`.
    fn collect_timeline_requests(
        &mut self,
        msg: &ServerMsg,
        legacy_requests: Vec<AgentKey>,
        now_ms: u64,
    ) -> Vec<AgentKey> {
        let active_keys = self.model.active_timeline_keys();
        let mut requests = self.timeline_fetch.on_msg(msg, &active_keys, now_ms);
        for key in legacy_requests {
            if !active_keys.contains(&key)
                && self.model.accepts_timeline(&key)
                && !requests.contains(&key)
            {
                requests.push(key);
            }
        }
        requests
    }

    /// Dispatches deferred active timeline requests whose cooldown has elapsed.
    fn poll_timelines(&mut self, now_ms: u64) {
        let active_keys = self.model.active_timeline_keys();
        for key in self.timeline_fetch.poll(&active_keys, now_ms) {
            self.request_timeline(key);
        }
    }

    /// Handle one decision from `ConnState` (foreground, non-blocking).
    fn act(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::Show(c) => self.set_conn(c),
            Action::GiveUp => self.set_conn(Conn::KeepsCrashing),
            Action::Connect | Action::Respawn => {
                self.set_conn(Conn::Connecting);
                spawn_connect_worker(self.rocky_home.clone(), self.worker_tx.clone());
            }
        }
    }

    /// Drain finished worker results (at most one is ever pending).
    fn on_worker(&mut self) -> bool {
        let mut changed = false;
        while let Ok(done) = self.worker_rx.try_recv() {
            changed = true;
            let action = self.state.on_connect_result(done.outcome);
            if let Some((outbox, inbox)) = done.live {
                self.outbox = Some(outbox);
                self.inbox = Some(inbox);
            }
            if done.tied_to_job {
                self.state.set_tied();
                self.set_conn(Conn::TiedToJob);
            } else {
                self.act(action);
                // `Connected` maps to `Action::None`; still update the chip.
                if done.outcome == ConnectOutcome::Connected {
                    self.set_conn(Conn::Connected);
                    self.model.set_daemon_version(done.daemon_version);
                }
            }
        }
        changed
    }
}

/// The daemon beside this exe, when the desk runs from a build or install dir.
fn daemon_exe() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(daemon_exe_name())))
}

/// Spawn one worker running `connect_attempt` and delivering the result.
fn spawn_connect_worker(rocky_home: PathBuf, tx: mpsc::Sender<ConnectDone>) {
    std::thread::spawn(move || {
        let exe = daemon_exe();
        let _ = tx.send(connect_attempt(&rocky_home, exe.as_deref(), CONNECT_BUDGET));
    });
}

#[derive(PartialEq, Eq)]
pub(super) struct DiffListKey {
    pub card_id: String,
    pub seq: u32,
    pub page: u32,
    pub lines_len: usize,
    pub open_syntax_note: Option<(usize, usize)>,
}

struct DeskView {
    ctl: Controller,
    window: Option<WindowHandle<Self>>,
    tray: Option<Tray>,
    log: LogOnce,
    /// Platform notifications; Windows keeps the latest toast per session, so
    /// a late click still reaches its handler.
    notices: OsNotices,
    /// Toast clicks cross from a WinRT thread on this channel.
    click_tx: mpsc::Sender<()>,
    clicks: Receiver<()>,
    /// Set by a toast click or the `show` relay; the pump reveals the window
    /// outside the view lease.
    show_requested: bool,
    /// The notification identity is prepared at most once per process.
    notices_ready: bool,
    /// Repos and harnesses already announced, kept in `desk/notified.json`.
    notified: NotifiedStore,
    notified_path: PathBuf,
    /// Setup requests in flight, matched to their replies by id.
    requests: Requests,
    /// Onboarding, upgrade verification, and interactive tour state.
    onboarding: OnboardingModel,
    /// Settings setup sections: switches, repos and Remove Rocky.
    setup: SetupSettings,
    /// Quote translation download consent, status, and request error state.
    translate: TranslateFlow,
    /// Last resolved quote translation target language, for change detection.
    last_target: Option<QuoteLang>,
    /// Paginated, searchable change cards list state.
    cards: WorkspaceCards,
    /// Protocol v10 two-lane Inbox attention router state.
    attention: InboxModel,
    /// Protocol v11 Knowledge Explorer (`Tab::Knowledge`) state.
    knowledge: KnowledgeModel,
    /// Keyboard focus handle for the Knowledge Explorer search input.
    knowledge_search_focus: FocusHandle,
    /// Scroll handle for the Knowledge Explorer left sidebar.
    knowledge_sidebar_scroll: ScrollHandle,
    /// Virtualized scroll handle for the Knowledge Explorer `uniform_list`.
    knowledge_list_scroll: UniformListScrollHandle,
    /// Protocol v11 Desk configuration (AI / Decision / Watch & Check / Syntax Packs).
    desk_config: DeskConfigModel,
    /// Keyboard focus handles for editable text and secret inputs in Settings.
    settings_field_focus: SettingsFieldFocus,
    /// Cached scoped timestamps/statuses driving the two-hour Pulse bar.
    pulse_cache: PulseCache,
    /// Revision-memoized workspace project & session projection.
    projects_cache: ProjectsCache,
    /// Revision-memoized scoped activity groups.
    activity_cache: ActivityCache,
    linger: SessionLinger,
    /// The one live syntax note shown in Activity, and its frame acks.
    syntax_notes: SyntaxNoteModel,
    /// Installed syntax dictionary as last served by the daemon.
    syntax_glossary: SyntaxGlossaryModel,
    /// Open change card detail view-model, when viewing a card.
    card_detail: Option<DetailModel>,
    live_detail: Option<LiveSelection>,
    /// Open paged unified diff view-model, when viewing a block diff.
    block_diff: Option<DiffModel>,
    /// Current query text inside the change cards search box.
    search: SearchInput,
    /// 300 ms debounce state driving card search requests.
    search_debounce: Debounce,
    /// Keyboard focus handle for the cards search input.
    search_focus: FocusHandle,
    activity_scroll: ScrollHandle,
    rail_scroll: ScrollHandle,
    sidebar_scroll: ScrollHandle,
    timeline_scroll: ScrollHandle,
    settings_scroll: ScrollHandle,
    onboarding_scroll: ScrollHandle,
    #[cfg(test)]
    last_onboarding_nav: Option<crate::ui::onboarding::OnboardingNavigation>,
    #[cfg(test)]
    last_timeline_nav: Option<crate::ui::atlas::TimelineNavigation>,
    #[cfg(test)]
    last_legend_hooks: Option<crate::ui::atlas::LegendTestHooks>,
    /// When the final screen gives up waiting for the daemon's quit broadcast.
    removed_quit_at: Option<u64>,
    /// User home directory resolved once at startup for atlas step paths.
    home_dir: Option<String>,
    /// The tray menu must be rebuilt for the new language. Done by the pump
    /// outside the view lease, since the builder reads this entity.
    menu_stale: bool,
    /// The user has opened the window since start, which ends the `--tray`
    /// start's minimize retries. Only that retry reads it.
    #[cfg(not(windows))]
    user_shown: bool,
    workspace_state: WorkspaceState,
    flow_project: Option<ProjectId>,
    activity_filter: StatusFilter,
    sidebar_open: bool,
    compact_projects_open: bool,
    earlier_open: bool,
    harness_modal: HarnessModal,
    last_clock_minute: u64,
    last_slow_tick_ms: u64,
    /// Stable timestamp shared with cached sub-entities so scroll/hover redraws
    /// do not invalidate sibling panels on every millisecond tick.
    display_now_ms: u64,
    /// Monotonic counter bumped when card/live detail state changes.
    detail_revision: u64,
    /// Monotonic counter bumped when syntax note or glossary state changes.
    syntax_revision: u64,
    /// Last rendered viewport dimensions and chrome flags for selective subview sync.
    last_render_width: f32,
    last_render_height: f32,
    last_motion_live: bool,
    last_maximized: bool,
    last_caption_mode: CaptionMode,
    last_tiling: Tiling,
    last_window_controls: WindowControls,
    /// Virtualized list state for paged unified block diffs.
    diff_list: ListState,
    diff_list_key: Option<DiffListKey>,
    /// Isolated sub-entity views lazily created on first render.
    subviews: Option<subviews::DeskSubviews>,
    /// Isolated per-window tooltip overlay lazily created on first render.
    tooltip_overlay: Option<Entity<crate::ui::tooltip::TooltipOverlayView>>,
    /// Tracks whether a modal or legend popover was open on the previous render so opening one dismisses tooltips.
    last_overlay_blocking_tooltips: bool,
    theme_pref: ThemePreference,
    os_theme: ThemeMode,
    theme_mode: ThemeMode,
    theme_path: PathBuf,
    lang_pref: Lang,
    lang_path: PathBuf,
    whats_new_state: crate::whats_new::WhatsNewState,
    whats_new_path: PathBuf,
    /// Flow row under the pointer, whose strands are drawn forward.
    flow_hover: Option<FlowHover>,
    /// Star atlas selection: project, layout, window, step, and turn.
    atlas: AtlasState,
    /// Last rendered window viewport size; a resize closes the legend and clears its anchor.
    last_viewport_size: Option<(f32, f32)>,
    #[cfg(test)]
    viewport_override: Option<(f32, f32)>,
    #[cfg(test)]
    caption_override: Option<(CaptionMode, Decorations)>,
    /// Measured window bounds of the `?` legend button for popover placement.
    legend_anchor_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// True when the current left mouse-down on `?` started while the legend was open.
    legend_closing_click: bool,
    /// Rail Help / Panduan popover state.
    help_popover_open: bool,
    help_shortcuts_open: bool,
    help_closing_click: bool,
    /// Session-scoped dismissal of the Activity upgrade-reminder banner.
    upgrade_banner_dismissed: bool,
    /// Expiry timestamp (ms) for temporary "Copied" feedback on atlas step copy.
    atlas_copied_until: Option<u64>,
    /// Expiry timestamp (ms) for temporary "Copied" feedback on removed screen uninstall copy.
    removed_copied_until: Option<u64>,
    /// Focus inside the card modal, so Escape reaches it.
    modal_focus: FocusHandle,
    /// Trigger focus saved when opening a modal or overlay, restored on close.
    return_focus: Option<FocusHandle>,
    /// Focus on the window root, so Tab and Escape reach the desk's key
    /// handler while no control has focus yet.
    root_focus: FocusHandle,
    /// True after keyboard navigation (Tab/arrows/shortcuts), cleared on pointer down.
    /// Emulates CSS `:focus-visible` so mouse clicks never leave focus outlines stuck.
    keyboard_nav: bool,
    /// Last known OS window visibility (false when minimized or hidden in tray).
    window_visible: bool,
}

impl DeskView {
    /// Start one background connect+spawn when there is no live connection and none in flight.
    pub(super) fn reconnect(&mut self, cx: &mut Context<Self>) {
        if self.ctl.outbox.is_none() && !self.ctl.state.is_connecting() {
            let action = self.ctl.state.on_user_open();
            self.ctl.act(action);
            cx.notify();
        }
    }

    fn next_id(&mut self) -> u64 {
        self.ctl.next_id()
    }

    /// Send a `set` and remember its id so a failed ack can be attributed.
    fn send_set(&mut self, id: u64, msg: ClientMsg) {
        self.ctl.send_set(id, msg);
    }

    /// Toggle one daemon setting; the UI moves only on the next broadcast.
    fn toggle_setting(&mut self, setting: SettingId) {
        if !self.ctl.model.editable() {
            return;
        }
        let Some(on) = self.ctl.model.settings().map(|s| setting.get(s)) else {
            return;
        };
        let id = self.next_id();
        self.send_set(id, set_bool(id, setting, !on));
    }

    /// Apply a UI language immediately and persist locally; also sync to the daemon when connected.
    fn choose_lang(&mut self, lang: Lang, cx: &mut Context<Self>) {
        self.lang_pref = lang;
        self.ctl.ui_lang = resolve_lang(lang, self.ctl.detected);
        if let Err(e) = theme_pref::save_lang(&self.lang_path, lang) {
            self.log.once("lang", &format!("save lang failed: {e}"));
        }
        self.menu_stale = true;
        if self.ctl.model.editable() {
            let id = self.next_id();
            self.send_set(id, set_lang(id, lang));
        }
        cx.notify();
    }

    /// Apply a quote translation settings action and emit any outgoing commands.
    fn translate_act(&mut self, action: TranslateAction) {
        let not_connected = self.not_connected_text();
        self.ctl.translate_act(
            &mut self.translate,
            &mut self.requests,
            action,
            &not_connected,
        );
    }

    fn active_tab(&self) -> Tab {
        self.workspace_state.active_tab(self.ctl.view)
    }

    /// Handles the 5-second slow pump tick: refreshes cached OS reduced-motion state
    /// and notifies the window only when visible AND a displayed relative timestamp,
    /// pulse bucket, or live timeline actually changed.
    pub(super) fn on_slow_tick(&mut self, visible: bool, now: u64, cx: &mut Context<Self>) -> bool {
        let (_, reduced_changed) = crate::ui::motion::refresh_reduced_motion();
        if !visible {
            return false;
        }
        let should_notify = reduced_changed || self.slow_tick_has_visible_change(now);
        if should_notify {
            self.last_slow_tick_ms = now;
            self.display_now_ms = now;
            cx.notify();
        }
        should_notify
    }

    fn slow_tick_has_visible_change(&self, now: u64) -> bool {
        if matches!(self.ctl.view, View::Onboarding | View::Removed) {
            return false;
        }
        let tab = self.active_tab();
        if tab == Tab::Settings {
            return false;
        }
        if tab == Tab::Knowledge {
            let prev = self.last_slow_tick_ms;
            return self.knowledge.items().iter().any(|item| {
                let at = item.updated_ms.unwrap_or(item.created_ms);
                relative_time_bucket(prev, at) != relative_time_bucket(now, at)
            });
        }
        let prev = self.last_slow_tick_ms;
        let age_changed = |at: u64| relative_time_bucket(prev, at) != relative_time_bucket(now, at);
        let any_agent_age_changed = self
            .ctl
            .model
            .agents()
            .values()
            .any(|a| age_changed(a.last_event_ms))
            || self
                .linger
                .visible(now)
                .any(|(a, _)| age_changed(a.last_event_ms));
        if tab == Tab::Flow {
            if !self.ctl.model.agents().is_empty() || self.linger.next_expiry_after(now).is_some() {
                return true;
            }
            return self.cards.history.items().iter().any(|c| {
                let at = c.ended_ms.unwrap_or(c.started_ms);
                age_changed(at)
                    || (prev.saturating_sub(at) < 600_000) != (now.saturating_sub(at) < 600_000)
            });
        }
        if any_agent_age_changed {
            return true;
        }
        let pulse_rolled = (prev / PULSE_BUCKET_MS) != (now / PULSE_BUCKET_MS)
            && (!self.cards.history.items().is_empty() || !self.ctl.model.agents().is_empty());
        if pulse_rolled {
            return true;
        }
        self.cards
            .history
            .items()
            .iter()
            .chain(self.cards.search.iter().flat_map(|s| s.items()))
            .any(|c| age_changed(c.ended_ms.unwrap_or(c.started_ms)))
    }

    fn clear_detail(&mut self) {
        self.clear_live_detail();
        self.attention.clear_selection();
        self.detail_revision = self.detail_revision.wrapping_add(1);
        cards_nav::back_from_detail(
            &mut self.ctl.view,
            &mut self.card_detail,
            &mut self.block_diff,
        );
    }

    fn clear_live_detail(&mut self) {
        if self.live_detail.take().is_some() {
            self.detail_revision = self.detail_revision.wrapping_add(1);
            self.ctl.set_inspected_timeline(None, now_ms());
        }
    }

    fn select_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let prev_tab = self.active_tab();
        if !self.workspace_state.select_tab(tab, &mut self.ctl.view) {
            return;
        }
        if prev_tab == Tab::Settings && tab != Tab::Settings {
            self.clear_settings_secrets();
            self.setup.cancel_remove();
            self.setup.cancel_purge();
            self.setup.cancel_disconnect();
        }
        self.attention.cancel_retire_ask();
        self.clear_detail();
        self.harness_modal = HarnessModal::Closed;
        self.atlas.legend_open = false;
        self.legend_closing_click = false;
        self.help_popover_open = false;
        self.help_shortcuts_open = false;
        self.help_closing_click = false;
        self.flow_hover = None;
        if tab == Tab::Settings {
            self.read_autostart();
            self.refresh_setup();
            self.refresh_desk_config();
        } else if tab == Tab::Knowledge && self.knowledge.needs_initial_fetch() {
            self.request_knowledge_query();
        }
        self.root_focus.focus(window);
        cx.notify();
    }

    fn on_workspace_action(
        &mut self,
        action: WorkspaceAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            WorkspaceAction::Navigate(tab) => self.select_tab(tab, window, cx),
            WorkspaceAction::Filter(filter) => {
                self.activity_filter = filter;
                self.select_tab(Tab::Agents, window, cx);
                self.sync_inbox_scope_after_filter();
            }
            WorkspaceAction::Project(project) => self.select_scope(project, None, window),
            WorkspaceAction::Session(project, session) => {
                self.select_scope(Some(project), Some(session), window);
            }
            WorkspaceAction::InboxFocus => {
                self.enter_inbox_focus(window, cx);
                return;
            }
            WorkspaceAction::ToggleSidebar => self.sidebar_open = !self.sidebar_open,
            WorkspaceAction::ToggleProjects => {
                self.compact_projects_open = !self.compact_projects_open
            }
            WorkspaceAction::ToggleEarlier => self.earlier_open = !self.earlier_open,
            WorkspaceAction::ToggleInspector => self.workspace_state.toggle_inspector(),
            WorkspaceAction::ToggleTheme => {
                self.set_theme_pref(theme_pref::explicit(self.theme_mode.toggle()));
            }
            WorkspaceAction::SetTheme(pref) => self.set_theme_pref(pref),
            WorkspaceAction::Connections => {
                self.help_popover_open = false;
                self.help_shortcuts_open = false;
                self.help_closing_click = false;
                self.show_harness_modal(HarnessModal::Picker, window, cx)
            }
            WorkspaceAction::HelpMouseDown => {
                self.help_closing_click = self.help_popover_open;
                return;
            }
            WorkspaceAction::HelpClick { is_mouse } => {
                let closing = std::mem::take(&mut self.help_closing_click);
                let next = if is_mouse && closing {
                    false
                } else {
                    !self.help_popover_open
                };
                self.help_popover_open = next;
                if !next {
                    self.help_shortcuts_open = false;
                    if let Some(prev) = self.return_focus.take() {
                        prev.focus(window);
                    }
                } else {
                    self.atlas.legend_open = false;
                    self.legend_closing_click = false;
                    self.return_focus = window.focused(cx);
                    self.modal_focus.focus(window);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn on_help_action(
        &mut self,
        action: crate::ui::rail::HelpPopoverAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::onboarding_view::OnboardingStep;
        use crate::ui::rail::HelpPopoverAction;
        match action {
            HelpPopoverAction::OpenSetupCheck => {
                self.open_onboarding_reopen(OnboardingStep::Verify, cx);
            }
            HelpPopoverAction::OpenTour => {
                self.open_onboarding_reopen(OnboardingStep::Tour, cx);
            }
            HelpPopoverAction::OpenWhatsNew => {
                self.open_onboarding_reopen(OnboardingStep::WhatsNew, cx);
            }
            HelpPopoverAction::ToggleShortcuts => {
                self.help_shortcuts_open = !self.help_shortcuts_open;
                cx.notify();
            }
            HelpPopoverAction::Close => {
                if self.help_popover_open {
                    self.help_popover_open = false;
                    self.help_shortcuts_open = false;
                    if let Some(prev) = self.return_focus.take() {
                        prev.focus(window);
                    }
                    cx.notify();
                }
            }
        }
    }

    fn select_scope(
        &mut self,
        project: Option<ProjectId>,
        session: Option<String>,
        window: &mut Window,
    ) {
        if self.active_tab() == Tab::Settings {
            self.clear_settings_secrets();
        }
        if self.workspace_state.project != project {
            self.earlier_open = false;
        }
        if project.is_some() {
            self.flow_project.clone_from(&project);
        }
        self.workspace_state
            .select_scope(project.clone(), session, &mut self.ctl.view);
        self.clear_detail();
        if self
            .attention
            .set_repo_scope(project.as_ref().map(|p| p.0.clone()))
        {
            self.request_inbox_query();
        }
        self.harness_modal = HarnessModal::Closed;
        self.atlas.session = None;
        self.atlas.step = None;
        self.atlas.turn = None;
        self.flow_hover = None;
        self.root_focus.focus(window);
    }

    /// The diff steps back to its card. Closing the inspector keeps selection.
    fn close_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.on_card_action(overlay_close_action(self.ctl.view), window, cx);
    }

    fn on_flow_hover(&mut self, row: FlowHover, entered: bool, cx: &mut Context<Self>) {
        // Moving between rows sends the enter and the leave in either order;
        // a leave clears only the row still marked.
        let next = if entered {
            Some(row)
        } else if self.flow_hover == Some(row) {
            None
        } else {
            return;
        };
        if next != self.flow_hover {
            self.flow_hover = next;
            cx.notify();
        }
    }

    /// Adopt a language broadcast: rebuild the tray menu and re-send the
    /// tooltip in the new language.
    fn sync_lang(&mut self, setting: Lang, cx: &mut Context<Self>) {
        let lang = resolve_lang(setting, self.ctl.detected);
        if lang == self.ctl.ui_lang {
            return;
        }
        self.ctl.ui_lang = lang;
        if self.translate.asking().is_some() {
            let enabled = self
                .ctl
                .model
                .settings()
                .is_some_and(|s| s.translate_quotes);
            let status = self.ctl.model.translate_status().clone();
            self.translate
                .act(TranslateAction::Cancel, enabled, &status, lang);
        }
        // A value `tooltip` never returns forces the next refresh to re-send it.
        self.ctl.last_tooltip = Msg::NoAgents;
        self.menu_stale = true;
        cx.notify();
    }

    /// Current quote translation target language, or `None` when disabled or not ready.
    fn translate_target(&self) -> Option<QuoteLang> {
        self.ctl.translate_target()
    }

    fn set_theme_pref(&mut self, pref: ThemePreference) {
        apply_theme_pref(
            &mut self.theme_pref,
            self.os_theme,
            &mut self.theme_mode,
            pref,
            &self.theme_path,
            &mut self.log,
        );
    }

    pub(super) fn sync_os_theme(&mut self, appearance: WindowAppearance) {
        apply_os_appearance(
            self.theme_pref,
            &mut self.os_theme,
            &mut self.theme_mode,
            appearance,
        );
    }

    /// Re-requests open views if the active translation target language changed.
    fn sync_translate_target(&mut self) -> bool {
        let changed = self.ctl.sync_translate_target(
            &mut self.last_target,
            &mut self.cards.history,
            self.card_detail.as_mut(),
        );
        if changed
            && let Some(search) = self.cards.search.as_mut()
            && let Some(msg) = search.set_target(self.last_target, self.ctl.next_id())
        {
            self.send_card_msg(msg);
        }
        if changed {
            self.detail_revision = self.detail_revision.wrapping_add(1);
        }
        changed
    }
}

pub(super) fn default_diff_list_state() -> ListState {
    ListState::new(0, ListAlignment::Top, px(160.0))
}

fn apply_theme_pref(
    theme_pref: &mut ThemePreference,
    os_theme: ThemeMode,
    theme_mode: &mut ThemeMode,
    pref: ThemePreference,
    path: &Path,
    log: &mut LogOnce,
) {
    *theme_pref = pref;
    *theme_mode = theme_pref::resolve(*theme_pref, os_theme);
    if let Err(e) = theme_pref::save(path, *theme_pref) {
        log.once("theme_save", &e);
    }
}

fn apply_os_appearance(
    theme_pref: ThemePreference,
    os_theme: &mut ThemeMode,
    theme_mode: &mut ThemeMode,
    appearance: WindowAppearance,
) {
    *os_theme = theme_pref::os_mode(appearance);
    *theme_mode = theme_pref::resolve(theme_pref, *os_theme);
}

#[cfg(test)]
mod tests;

/// Overlay close/backdrop action: block diff steps back to the card, while card detail closes.
fn overlay_close_action(view: View) -> CardAction {
    if view == View::BlockDiff {
        CardAction::BackFromDiff
    } else {
        CardAction::BackFromDetail
    }
}
