//! Window visibility helpers, tray startup, and the GPUI application loop.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

#[cfg(not(windows))]
use gpui::WindowHandle;
use gpui::prelude::*;
use gpui::{
    App, Application, Bounds, Entity, FocusHandle, MenuItem, Pixels, SharedString, Tiling,
    TitlebarOptions, Window, WindowBounds, WindowControls, WindowDecorations, WindowOptions, px,
    size,
};
use gpui_tray::Tray;
use rocky_proto::paths::desk_dir;
use rocky_proto::pipe::{ClientMsg, CmdName, Status};

use super::{Controller, DeskView, OpenRocky, QuitDesk, StopRecording, WindowSurface};
use crate::autostart::RunOptions;
use crate::conn::ConnState;
use crate::connect::ConnectDone;
use crate::desk_config_model::DeskConfigModel;
use crate::desklog::LogOnce;
use crate::i18n::{Msg, detect_ui_lang, tr};
use crate::icons::tray_icon;
use crate::inbox_model::InboxModel;
use crate::knowledge_model::KnowledgeModel;
use crate::notified::NotifiedStore;
use crate::notify::Notifier;
use crate::now_model::TimelineFetch;
use crate::onboarding_view::OnboardingModel;
use crate::os_notice::OsNotices;
use crate::requests::Requests;
use crate::search_input::{Debounce, SearchInput};
use crate::settings_view::View;
use crate::setup_settings::SetupSettings;
use crate::syntax_glossary_model::SyntaxGlossaryModel;
use crate::syntax_note_model::SyntaxNoteModel;
use crate::theme_pref;
#[cfg(windows)]
use crate::toast::set_process_aumid;
use crate::translate_model::TranslateFlow;
use crate::ui::desk_settings::SettingsFieldFocus;
use crate::ui::theme::ThemeMode;
use crate::ui::title_bar::{CaptionMode, caption_mode, client_content_size};
use crate::view::Model;

/// Restore and focus the desk window. Call it outside any `view.update`: the
/// window's root view is `view`, so updating the window inside that lease
/// double-borrows the entity and panics, which aborts inside the tray callback.
/// Every user path that opens the window comes through here.
fn show_window(view: &Entity<DeskView>, cx: &mut App) {
    // Before the window shows, so a pending `--tray` retry cannot undo it.
    #[cfg(not(windows))]
    view.update(cx, |v, _| v.user_shown = true);
    if let Some(handle) = view.read(cx).window {
        let _ = handle.update(cx, |_, window, _| {
            set_visible(window, true);
            window.activate_window();
        });
    }
}

/// Whether the OS currently shows the desk window's surface.
///
/// A hidden or minimized window is not visible: a syntax note painted behind it must not ack
/// as rendered.
#[cfg(windows)]
pub(crate) fn window_visible(window: &Window) -> bool {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    // Fully qualified: gpui's inherent `Window::window_handle` returns its own handle type.
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return false;
    };
    let RawWindowHandle::Win32(w) = handle.as_raw() else {
        return false;
    };
    let hwnd = w.hwnd.get() as _;
    // SAFETY: the HWND belongs to this live gpui window on this (UI) thread; both calls only
    // read its state.
    unsafe { IsWindowVisible(hwnd) != 0 && IsIconic(hwnd) == 0 }
}

/// gpui 0.2.2 cannot tell a hidden window from a minimized one off Windows. Only the active
/// window is proven on screen, so the fallback is conservative: an unfocused or minimized desk
/// neither admits, keeps, nor acks a note. Windows, where the probe runs, checks the real
/// window state above.
#[cfg(not(windows))]
pub(crate) fn window_visible(window: &Window) -> bool {
    window.is_window_active()
}

/// Hide or show the desk window. gpui 0.2.2 has no hide on Windows, so close
/// (vetoed) hides the HWND directly; the tray and the show relay bring it back.
#[cfg(windows)]
pub(super) fn set_visible(window: &Window, visible: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, SW_HIDE, SW_RESTORE, SW_SHOW, ShowWindow,
    };
    // Fully qualified: gpui's inherent `Window::window_handle` returns its own handle type.
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    if let RawWindowHandle::Win32(w) = handle.as_raw() {
        let hwnd = w.hwnd.get() as _;
        // SAFETY: the HWND belongs to this live gpui window on this (UI) thread;
        // these calls only change its visibility or restore state.
        let cmd = unsafe {
            if visible {
                // SW_SHOW leaves a minimized window minimized; restore it
                // instead so a second launch brings the window forward.
                if IsIconic(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                }
            } else {
                SW_HIDE
            }
        };
        unsafe { ShowWindow(hwnd, cmd) };
    }
}

#[cfg(not(windows))]
pub(super) fn set_visible(window: &Window, visible: bool) {
    if !visible {
        window.minimize_window();
    }
}

/// Offsets from start, in milliseconds, at which a `--tray` start minimizes
/// the window again. A window manager that starts after the desk, as at
/// login, can drop the first request and leave the window showing.
#[cfg(not(windows))]
const TRAY_MINIMIZE_RETRY_MS: [u64; 3] = [1_000, 3_000, 8_000];

/// Minimize the window again at each `TRAY_MINIMIZE_RETRY_MS` offset. Stops at
/// the first offset where the user has opened the window, the view is gone, or
/// the window update fails.
#[cfg(not(windows))]
fn retry_tray_minimize(view: &Entity<DeskView>, window: WindowHandle<DeskView>, cx: &mut App) {
    // ponytail: fixed schedule; a taskbar restore in the first 8 s is minimized once more. Upgrade: wait for _NET_SUPPORTING_WM_CHECK on the root window.
    cx.spawn({
        let view = view.downgrade();
        async move |cx| {
            // Offsets count from start, so each wait is the gap since the previous one.
            let mut waited = 0;
            for at in TRAY_MINIMIZE_RETRY_MS {
                cx.background_executor()
                    .timer(Duration::from_millis(at.saturating_sub(waited)))
                    .await;
                waited = at;
                let again = cx
                    .update(|cx| {
                        let Some(v) = view.upgrade() else {
                            return false;
                        };
                        // Read the flag and drop the borrow first: updating
                        // the window leases this entity, its root view.
                        if v.read(cx).user_shown {
                            return false;
                        }
                        let minimized = window
                            .update(cx, |_, window, _| window.minimize_window())
                            .is_ok();
                        if minimized {
                            // A minimized window is hidden: a note behind it must not return
                            // on restore or ack a frame nobody saw.
                            v.update(cx, |desk, cx| {
                                if desk.syntax_notes.clear(super::now_ms()) {
                                    cx.notify();
                                }
                            });
                        }
                        minimized
                    })
                    .unwrap_or(false);
                if !again {
                    break;
                }
            }
        }
    })
    .detach();
}

/// Minimum supported desk window width in pixels.
pub(crate) const WINDOW_MIN_W: f32 = 480.0;
/// Minimum supported desk window height in pixels.
pub(crate) const WINDOW_MIN_H: f32 = 420.0;

/// Platform window decorations requested when opening the desk window.
///
/// Linux requests client-side decorations (`WindowDecorations::Client`) so the
/// desk draws a themed title bar that matches its dark/light palette; compositors
/// or WMs that enforce server-side decorations are handled at runtime via
/// `window.window_decorations()`. Windows and macOS leave this unset (`None`).
pub(crate) const fn window_decorations_for_platform(is_linux: bool) -> Option<WindowDecorations> {
    if is_linux {
        Some(WindowDecorations::Client)
    } else {
        None
    }
}

/// Titlebar options configured when opening the desk window.
///
/// Windows and Linux request a transparent title bar so Rocky's custom title bar
/// renders cleanly at the top edge; macOS keeps its native system title bar.
pub(crate) fn titlebar_options_for_platform(is_windows: bool, is_linux: bool) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(SharedString::from(crate::ui::title_bar::BRAND_WORDMARK)),
        appears_transparent: is_windows || is_linux,
        traffic_light_position: None,
    }
}

/// Builds the [`WindowOptions`] used to open the main desk window.
pub(crate) fn desk_window_options(
    tray: bool,
    bounds: Bounds<Pixels>,
    is_windows: bool,
    is_linux: bool,
) -> WindowOptions {
    WindowOptions {
        // Windows can open straight into the tray; elsewhere the
        // window is opened and then minimized, since a window that
        // was never shown has no surface to minimize.
        show: !tray || !is_windows,
        // The consent and settings views scroll when the window is small.
        is_resizable: true,
        titlebar: Some(titlebar_options_for_platform(is_windows, is_linux)),
        window_decorations: window_decorations_for_platform(is_linux),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(WINDOW_MIN_W), px(WINDOW_MIN_H))),
        ..Default::default()
    }
}

pub(crate) fn search_focus_handle(cx: &App) -> FocusHandle {
    cx.focus_handle().tab_index(0).tab_stop(true)
}

pub fn run(rocky_home: PathBuf, opts: RunOptions) {
    Application::new()
        .with_assets(crate::assets::DeskAssets)
        .run(move |cx: &mut App| {
            let log_path = desk_dir(&rocky_home).join("rocky-desk.log");
            #[cfg(windows)]
            let log = {
                let mut log = LogOnce::new(log_path);
                if let Err(e) = set_process_aumid() {
                    log.once("aumid", &e);
                }
                log
            };
            #[cfg(not(windows))]
            let log = LogOnce::new(log_path);
            let notices = OsNotices::new(&rocky_home);
            let (click_tx, clicks) = mpsc::channel::<()>();
            let (worker_tx, worker_rx) = mpsc::channel::<ConnectDone>();
            let state = ConnState::new(3, 300_000);
            let detected = detect_ui_lang();
            let mut ctl = Controller {
                model: Model::new(),
                timeline_fetch: TimelineFetch::new(),
                notifier: Notifier::default(),
                inbox: None,
                outbox: None,
                worker_rx,
                worker_tx,
                state,
                cmd_id: 0,
                rocky_home,
                last_aggregate: Status::Idle,
                last_tooltip: Msg::Tooltip {
                    working: 0,
                    needs_you: 0,
                    failed: 0,
                    done: 0,
                    idle: 0,
                },
                ui_lang: detected,
                detected,
                view: View::default(),
                tray_start: opts.tray,
                autostart_on: None,
                autostart_failed: false,
            };
            let notified_path = desk_dir(&ctl.rocky_home).join("notified.json");
            let (notified, notified_unreadable) = NotifiedStore::load(&notified_path);
            let theme_path = desk_dir(&ctl.rocky_home).join("theme");
            let theme_pref = theme_pref::load(&theme_path);
            let lang_path = desk_dir(&ctl.rocky_home).join("lang");
            let lang_pref = theme_pref::load_lang(&lang_path);
            let whats_new_path = desk_dir(&ctl.rocky_home).join("whats-new.json");
            let whats_new_state = crate::whats_new::WhatsNewState::load(&whats_new_path);
            ctl.ui_lang = crate::i18n::resolve_lang(lang_pref, detected);
            let os_theme = ThemeMode::Dark;
            let theme_mode = theme_pref::resolve(theme_pref, os_theme);
            let mut log = log;
            if notified_unreadable {
                log.once(
                    "notified-read",
                    &"notified.json is unreadable; starting empty",
                );
            }
            crate::ui::motion::refresh_reduced_motion();
            let now_startup = super::now_ms();
            let view: Entity<DeskView> = cx.new(|cx| DeskView {
                ctl,
                window: None,
                tray: None,
                log,
                notices,
                click_tx,
                clicks,
                show_requested: false,
                notices_ready: false,
                notified,
                notified_path,
                requests: Requests::default(),
                onboarding: OnboardingModel::default(),
                setup: SetupSettings::default(),
                translate: TranslateFlow::default(),
                last_target: None,
                cards: Default::default(),
                attention: InboxModel::new(),
                knowledge: KnowledgeModel::default(),
                knowledge_search_focus: search_focus_handle(cx),
                knowledge_sidebar_scroll: Default::default(),
                knowledge_list_scroll: Default::default(),
                desk_config: DeskConfigModel::default(),
                settings_field_focus: SettingsFieldFocus::new(cx),
                pulse_cache: Default::default(),
                projects_cache: Default::default(),
                activity_cache: Default::default(),
                linger: Default::default(),
                syntax_notes: SyntaxNoteModel::new(),
                syntax_glossary: SyntaxGlossaryModel::new(),
                card_detail: None,
                live_detail: None,
                block_diff: None,
                search: SearchInput::default(),
                search_debounce: Debounce::default(),
                search_focus: search_focus_handle(cx),
                activity_scroll: Default::default(),
                rail_scroll: Default::default(),
                sidebar_scroll: Default::default(),
                timeline_scroll: Default::default(),
                settings_scroll: Default::default(),
                onboarding_scroll: Default::default(),
                #[cfg(test)]
                last_onboarding_nav: None,
                #[cfg(test)]
                last_timeline_nav: None,
                #[cfg(test)]
                last_legend_hooks: None,
                workspace_state: Default::default(),
                flow_project: None,
                activity_filter: Default::default(),
                sidebar_open: true,
                compact_projects_open: false,
                earlier_open: false,
                harness_modal: Default::default(),
                last_clock_minute: now_startup / 60_000,
                last_slow_tick_ms: now_startup,
                display_now_ms: now_startup,
                detail_revision: 0,
                syntax_revision: 0,
                last_render_width: 1120.0,
                last_render_height: 720.0,
                last_motion_live: true,
                last_maximized: false,
                last_caption_mode: if cfg!(windows) {
                    CaptionMode::Windows
                } else {
                    CaptionMode::Native
                },
                last_tiling: Tiling::default(),
                last_window_controls: WindowControls::default(),
                diff_list: super::default_diff_list_state(),
                diff_list_key: None,
                subviews: None,
                tooltip_overlay: None,
                last_overlay_blocking_tooltips: false,
                theme_pref,
                os_theme,
                theme_mode,
                theme_path,
                lang_pref,
                lang_path,
                whats_new_state,
                whats_new_path,
                flow_hover: None,
                atlas: Default::default(),
                last_viewport_size: None,
                #[cfg(test)]
                viewport_override: None,
                #[cfg(test)]
                caption_override: None,
                legend_anchor_bounds: Default::default(),
                legend_closing_click: false,
                help_popover_open: false,
                help_shortcuts_open: false,
                help_closing_click: false,
                upgrade_banner_dismissed: false,
                atlas_copied_until: None,
                removed_copied_until: None,
                modal_focus: cx.focus_handle().tab_stop(false),
                return_focus: None,
                // Ordered before every control (they use 0) and never a stop
                // itself, so the first Tab lands on a workspace control.
                root_focus: cx.focus_handle().tab_index(-1).tab_stop(false),
                keyboard_nav: false,
                window_visible: !opts.tray,
                removed_quit_at: None,
                home_dir: std::env::home_dir().map(|p| p.to_string_lossy().into_owned()),
                menu_stale: false,
                #[cfg(not(windows))]
                user_shown: false,
            });

            let bounds = Bounds::centered(None, size(px(1120.), px(720.)), cx);
            let window = cx
                .open_window(
                    desk_window_options(
                        opts.tray,
                        bounds,
                        cfg!(windows),
                        cfg!(target_os = "linux"),
                    ),
                    |_, _| view.clone(),
                )
                .expect("open window");
            view.update(cx, |v, cx| {
                v.window = Some(window);
                // Open immediately in Conn::Connecting and run the initial connect in the background.
                v.reconnect(cx);
            });
            if let Err(e) = window.update(cx, |v, window, cx| {
                v.sync_os_theme(window.appearance());
                cx.observe_window_appearance(window, |v, window, cx| {
                    v.sync_os_theme(window.appearance());
                    cx.notify();
                })
                .detach();
                cx.observe_window_activation(window, |_, _, cx| {
                    cx.notify();
                })
                .detach();
                cx.notify();
            }) {
                view.update(cx, |v, _| {
                    v.log.once("theme_sync", &e);
                });
            }
            // A `--tray` launch stays out of the way: Windows opened it hidden
            // above; elsewhere the window had to be opened first, so minimize it.
            #[cfg(not(windows))]
            {
                if opts.tray {
                    let _ = window.update(cx, |_, window, _| window.minimize_window());
                    retry_tray_minimize(&view, window, cx);
                }
            }
            // Closing the window hides it: veto the close and minimize instead.
            // On the final screen it quits instead.
            if let Err(e) = window.update(cx, |_, window, cx| {
                let view = view.clone();
                window.on_window_should_close(&*cx, move |window, cx| {
                    view.update(cx, |v, cx| v.handle_close_request(window, cx));
                    false
                });
            }) {
                view.update(cx, |v, _| {
                    v.log.once("close_veto", &e);
                });
            }

            let lang = view.read(cx).ctl.ui_lang;
            let agg = view.read(cx).ctl.model.aggregate();
            let tip = view.read(cx).ctl.model.tooltip();
            let tray = Tray::builder()
                .icon(tray_icon(agg))
                .tooltip(tr(lang, &tip))
                .on_activate_with({
                    let view = view.clone();
                    move |_, cx| show_window(&view, cx)
                })
                .menu({
                    let view = view.clone();
                    move |cx| {
                        let lang = view.read(cx).ctl.ui_lang;
                        vec![
                            MenuItem::action(tr(lang, &Msg::MenuOpen), OpenRocky),
                            MenuItem::action(tr(lang, &Msg::MenuStop), StopRecording),
                            MenuItem::action(tr(lang, &Msg::MenuQuit), QuitDesk),
                        ]
                    }
                })
                .build(cx);
            let tray = match tray {
                Ok(tray) => Some(tray),
                Err(e) => {
                    // A bus-less session or a stale Windows Explorer tray entry
                    // after an unclean exit has no tray; the rest of the desk
                    // works without one (`self.tray = None` is handled everywhere).
                    view.update(cx, |v, _| {
                        v.log.once("tray", &e);
                    });
                    None
                }
            };
            view.update(cx, |v, _| {
                v.ctl.last_aggregate = agg;
                v.ctl.last_tooltip = tip;
                v.tray = tray;
            });

            cx.on_action({
                let view = view.clone();
                move |_: &OpenRocky, cx: &mut App| {
                    view.update(cx, |v, cx| v.reconnect(cx));
                    show_window(&view, cx);
                }
            });
            cx.on_action({
                let view = view.clone();
                move |_: &StopRecording, cx: &mut App| {
                    view.update(cx, |v, cx| {
                        v.ctl.cmd_id += 1;
                        let id = v.ctl.cmd_id;
                        if let Some(outbox) = v.ctl.outbox.as_ref() {
                            let _ = outbox.send(ClientMsg::Cmd {
                                name: CmdName::Stop,
                                id,
                            });
                            v.ctl.state.stop_sent(id);
                        }
                        cx.notify();
                    });
                }
            });
            cx.on_action({
                let view = view.clone();
                move |_: &QuitDesk, cx: &mut App| {
                    view.update(cx, |v, cx| v.quit(cx));
                }
            });

            // Pump: drain the reader inbox every 100 ms; age text refreshes
            // every 5 s while visible.
            cx.spawn({
                let view = view.downgrade();
                async move |cx| {
                    let mut tick = 0u32;
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        tick = tick.wrapping_add(1);
                        let slow = tick.is_multiple_of(50);
                        let alive = cx
                            .update(|cx| {
                                let Some(v) = view.upgrade() else {
                                    return false;
                                };
                                // Read outside the view lease: the window's root
                                // view is this entity, so updating it inside
                                // `v.update` would double-borrow.
                                let handle = v.read(cx).window;
                                let (active, surface) = handle
                                    .and_then(|h| {
                                        h.update(cx, |_, window, _| {
                                            let viewport = window.viewport_size();
                                            let (width, _) = client_content_size(
                                                (
                                                    f32::from(viewport.width),
                                                    f32::from(viewport.height),
                                                ),
                                                caption_mode(window),
                                                window.window_decorations(),
                                            );
                                            (
                                                window.is_window_active(),
                                                WindowSurface {
                                                    visible: window_visible(window),
                                                    width,
                                                },
                                            )
                                        })
                                        .ok()
                                    })
                                    .unwrap_or_default();
                                let mut menu_stale = false;
                                let mut show = false;
                                v.update(cx, |v, cx| {
                                    if v.window_visible != surface.visible {
                                        v.window_visible = surface.visible;
                                        cx.notify();
                                    }
                                    v.on_inbox(cx, active, surface);
                                    v.poll_timelines();
                                    v.poll_search_debounce(cx);
                                    v.poll_knowledge_search_debounce(cx);
                                    v.on_clicks();
                                    v.refresh_tray(cx);
                                    menu_stale = std::mem::take(&mut v.menu_stale);
                                    show = std::mem::take(&mut v.show_requested);
                                    if slow {
                                        v.on_slow_tick(surface.visible, super::now_ms(), cx);
                                    }
                                });
                                // The menu builder reads this view, so the
                                // rebuild must run outside the lease above.
                                if menu_stale
                                    && let Some(tray) = v.read(cx).tray.clone()
                                    && let Err(e) = tray.refresh_menu(cx)
                                {
                                    v.update(cx, |v, _| {
                                        v.log.once("refresh_menu", &e);
                                    });
                                }
                                if show {
                                    show_window(&v, cx);
                                }
                                true
                            })
                            .unwrap_or(false);
                        if !alive {
                            break;
                        }
                    }
                }
            })
            .detach();
        });
}
