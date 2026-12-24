//! Isolated GPUI sub-entity views and selective cache invalidation for `DeskView`.
//!
//! Splitting the workspace shell into dedicated `Entity` views wrapped in `AnyView::cached`
//! ensures scroll and hover invalidations inside `ActivityFeedView` (or `SidebarView` /
//! `InspectorView`) only re-render the active pane while every sibling panel hits cache.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, Context, Entity, FocusHandle, KeyDownEvent, ListAlignment, ListOffset,
    ListState, Render, ScrollHandle, StyleRefinement, Tiling, UniformListScrollHandle, WeakEntity,
    Window, WindowControls, div, list, px,
};
use rocky_proto::pipe::Status;

use super::DeskView;
use super::render::{MAX_CENTER_WIDTH, PAGE_PADDING};
use crate::atlas_model::ProjectId;
use crate::cards_model::{ActivityGroups, ActivityId, Pulse, StatusFilter};
use crate::cards_nav::CardAction;
use crate::flow_model::WorkspaceProject;
use crate::i18n::{CardMsg, UiLang};
use crate::search_input::SearchInput;
use crate::settings_view::View;
use crate::ui::cards_view::{
    Activity, ActivityNavigation, FeedItem, activity_card_el, build_feed_items, empty_activity_el,
    group_heading_el, load_more_el,
};
use crate::ui::inspector::{INSPECTOR_SLOT_WIDTH, inspector_column};
use crate::ui::motion;
use crate::ui::pulse_bar::{PULSE_BAR_H, pulse_bar};
use crate::ui::rail::{RAIL_W, RailNavigation, rail};
use crate::ui::sidebar::{SIDEBAR_WIDTH, Sidebar, SidebarNavigation, WorkspaceAction, sidebar};
use crate::ui::subbar::{SUBBAR_H, activity_controls, subbar};
use crate::ui::theme::{ThemeMode, enter_frame_chrome};
use crate::ui::title_bar::{CaptionMode, TITLE_BAR_H, Tab, TitleBarProps, title_bar};
use crate::view::Conn;

const FEED_OVERDRAW_PX: f32 = 220.0;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct TitleBarKey {
    pub theme_mode: ThemeMode,
    pub lang: UiLang,
    pub show_brand: bool,
    pub keyboard_nav: bool,
    pub maximized: bool,
    pub caption_mode: CaptionMode,
    pub tiling: Tiling,
    pub window_controls: WindowControls,
}

pub(super) struct TitleBarView {
    desk: WeakEntity<DeskView>,
    key: Option<TitleBarKey>,
    #[cfg(test)]
    pub(super) renders: usize,
}

impl TitleBarView {
    fn new(desk: WeakEntity<DeskView>) -> Self {
        Self {
            desk,
            key: None,
            #[cfg(test)]
            renders: 0,
        }
    }

    pub(super) fn sync(&mut self, next: TitleBarKey) -> bool {
        if self.key.as_ref() == Some(&next) {
            return false;
        }
        self.key = Some(next);
        true
    }
}

impl Render for TitleBarView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let Some(key) = self.key.as_ref() else {
            return div().w_full().h(px(TITLE_BAR_H));
        };
        let _chrome = enter_frame_chrome(key.keyboard_nav, window);
        let desk = self.desk.clone();
        let desk_close = self.desk.clone();
        title_bar(
            key.theme_mode.palette(),
            TitleBarProps {
                lang: key.lang,
                theme_mode: key.theme_mode,
                show_brand: key.show_brand,
                keyboard_nav: key.keyboard_nav,
                caption_mode: key.caption_mode,
                tiling: key.tiling,
                window_controls: key.window_controls,
            },
            window,
            move |_, window, cx| {
                let _ = desk.update(cx, |this, cx| {
                    this.on_workspace_action(WorkspaceAction::ToggleTheme, window, cx);
                });
            },
            move |window, cx| {
                let _ = desk_close.update(cx, |this, cx| {
                    this.handle_close_request(window, cx);
                });
            },
        )
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RailKey {
    pub theme_mode: ThemeMode,
    pub lang: UiLang,
    pub tab: Tab,
    pub badge: Option<Status>,
    pub inbox_count: u32,
    pub connections: String,
    pub connections_open: bool,
    pub help_open: bool,
    pub show_theme_toggle: bool,
    pub keyboard_nav: bool,
    pub motion_live: bool,
}

pub(super) struct RailView {
    desk: WeakEntity<DeskView>,
    key: Option<RailKey>,
    scroll: ScrollHandle,
    nav: Rc<RefCell<Option<RailNavigation>>>,
    #[cfg(test)]
    pub(super) renders: usize,
}

impl RailView {
    fn new(
        desk: WeakEntity<DeskView>,
        scroll: ScrollHandle,
        nav: Rc<RefCell<Option<RailNavigation>>>,
    ) -> Self {
        Self {
            desk,
            key: None,
            scroll,
            nav,
            #[cfg(test)]
            renders: 0,
        }
    }

    pub(super) fn sync(&mut self, next: RailKey) -> bool {
        if self.key.as_ref() == Some(&next) {
            return false;
        }
        self.key = Some(next);
        true
    }

    fn on_workspace_action(
        &mut self,
        action: WorkspaceAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.desk.update(cx, |desk, cx| {
            desk.on_workspace_action(action, window, cx);
        });
    }
}

impl Render for RailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let Some(key) = self.key.as_ref() else {
            return div().w(px(RAIL_W)).h_full().into_any_element();
        };
        let _chrome = enter_frame_chrome(key.keyboard_nav, window);
        let _motion = motion::enter_motion_live(key.motion_live);
        let (el, nav) = rail(
            key.theme_mode.palette(),
            key.lang,
            key.theme_mode,
            key.tab,
            key.badge,
            key.inbox_count,
            key.connections.clone(),
            key.connections_open,
            key.help_open,
            key.show_theme_toggle,
            &self.scroll,
            window,
            cx,
            Self::on_workspace_action,
        );
        *self.nav.borrow_mut() = Some(nav);
        el.into_any_element()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct PulseBarKey {
    pub theme_mode: ThemeMode,
    pub lang: UiLang,
    pub pulse: Pulse,
    pub keyboard_nav: bool,
}

pub(super) struct PulseBarView {
    key: Option<PulseBarKey>,
    #[cfg(test)]
    pub(super) renders: usize,
}

impl PulseBarView {
    fn new() -> Self {
        Self {
            key: None,
            #[cfg(test)]
            renders: 0,
        }
    }

    pub(super) fn sync(&mut self, next: PulseBarKey) -> bool {
        if self.key.as_ref() == Some(&next) {
            return false;
        }
        self.key = Some(next);
        true
    }
}

impl Render for PulseBarView {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let Some(key) = self.key.as_ref() else {
            return div().w_full().h(px(PULSE_BAR_H));
        };
        let _chrome = enter_frame_chrome(key.keyboard_nav, window);
        pulse_bar(key.theme_mode.palette(), key.lang, &key.pulse)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct SubbarKey {
    pub theme_mode: ThemeMode,
    pub lang: UiLang,
    pub tab: Tab,
    pub title: String,
    pub title_tooltip: Option<String>,
    pub sidebar_toggle: Option<bool>,
    pub inspector_toggle: Option<bool>,
    pub align_max_w_bits: Option<u32>,
    pub controls_in_subbar: bool,
    pub filter: StatusFilter,
    pub group_counts: [usize; 4],
    pub search_text: String,
    pub keyboard_nav: bool,
}

pub(super) struct SubbarView {
    desk: WeakEntity<DeskView>,
    key: Option<SubbarKey>,
    groups: Rc<ActivityGroups>,
    search: SearchInput,
    search_focus: FocusHandle,
    #[cfg(test)]
    pub(super) renders: usize,
}

impl SubbarView {
    fn new(desk: WeakEntity<DeskView>, search_focus: FocusHandle) -> Self {
        Self {
            desk,
            key: None,
            groups: Rc::new(ActivityGroups::default()),
            search: SearchInput::default(),
            search_focus,
            #[cfg(test)]
            renders: 0,
        }
    }

    pub(super) fn sync(
        &mut self,
        next: SubbarKey,
        groups: Rc<ActivityGroups>,
        search: SearchInput,
    ) -> bool {
        let changed = self.key.as_ref() != Some(&next) || self.search != search;
        self.groups = groups;
        self.search = search;
        if changed {
            self.key = Some(next);
        }
        changed
    }

    fn on_workspace_action(
        &mut self,
        action: WorkspaceAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.desk.update(cx, |desk, cx| {
            desk.on_workspace_action(action, window, cx);
        });
    }

    fn on_card_action(&mut self, action: CardAction, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.desk.update(cx, |desk, cx| {
            desk.on_card_action(action, window, cx);
        });
    }

    fn on_search_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let _ = self.desk.update(cx, |desk, cx| {
            desk.on_search_key(ev, cx);
        });
    }
}

impl Render for SubbarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let Some(key) = self.key.as_ref() else {
            return div().w_full().h(px(SUBBAR_H));
        };
        let _chrome = enter_frame_chrome(key.keyboard_nav, window);
        let theme = key.theme_mode.palette();
        let controls = if key.controls_in_subbar {
            activity_controls(
                theme,
                key.lang,
                &self.groups,
                key.filter,
                &self.search,
                &self.search_focus,
                false,
                cx,
                Self::on_card_action,
                Self::on_search_key,
                Self::on_workspace_action,
            )
        } else {
            div().into_any_element()
        };
        subbar(
            theme,
            key.lang,
            key.title.clone(),
            key.title_tooltip.clone(),
            key.sidebar_toggle,
            key.inspector_toggle,
            key.align_max_w_bits.map(f32::from_bits),
            controls,
            cx,
            Self::on_workspace_action,
        )
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct SidebarKey {
    pub theme_mode: ThemeMode,
    pub lang: UiLang,
    pub active: Tab,
    pub conn: Conn,
    pub active_agents: usize,
    pub inbox_count: u32,
    pub inbox_focus: bool,
    pub projects_gen: u64,
    pub timeline_project: Option<ProjectId>,
    pub project: Option<ProjectId>,
    pub session: Option<String>,
    pub compact: bool,
    pub stacked_max_h_bits: u32,
    pub show_projects: bool,
    pub earlier_open: bool,
    pub now_ms: u64,
    pub keyboard_nav: bool,
}

pub(super) struct SidebarView {
    desk: WeakEntity<DeskView>,
    key: Option<SidebarKey>,
    projects: Rc<Vec<WorkspaceProject>>,
    scroll: ScrollHandle,
    earlier_scroll: UniformListScrollHandle,
    nav: Rc<RefCell<Option<SidebarNavigation>>>,
    #[cfg(test)]
    pub(super) renders: usize,
    #[cfg(test)]
    pub(super) sync_invalidations: usize,
}

impl SidebarView {
    fn new(
        desk: WeakEntity<DeskView>,
        scroll: ScrollHandle,
        nav: Rc<RefCell<Option<SidebarNavigation>>>,
    ) -> Self {
        Self {
            desk,
            key: None,
            projects: Rc::new(Vec::new()),
            scroll,
            earlier_scroll: UniformListScrollHandle::new(),
            nav,
            #[cfg(test)]
            renders: 0,
            #[cfg(test)]
            sync_invalidations: 0,
        }
    }

    pub(super) fn sync(&mut self, next: SidebarKey, projects: Rc<Vec<WorkspaceProject>>) -> bool {
        let changed = self.key.as_ref() != Some(&next);
        self.projects = projects;
        if changed {
            #[cfg(test)]
            {
                self.sync_invalidations += 1;
            }
            self.key = Some(next);
        }
        changed
    }

    fn on_workspace_action(
        &mut self,
        action: WorkspaceAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.desk.update(cx, |desk, cx| {
            desk.on_workspace_action(action, window, cx);
        });
    }
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let Some(key) = self.key.as_ref() else {
            return div().w(px(SIDEBAR_WIDTH)).h_full();
        };
        let _chrome = enter_frame_chrome(key.keyboard_nav, window);
        let timeline_project = key
            .timeline_project
            .as_ref()
            .and_then(|id| self.projects.iter().find(|p| &p.id == id));
        let (side, nav) = sidebar(
            Sidebar {
                mode: key.theme_mode,
                lang: key.lang,
                active: key.active,
                conn: key.conn,
                active_agents: key.active_agents,
                inbox_count: key.inbox_count,
                inbox_focus: key.inbox_focus,
                projects: &self.projects,
                timeline_project,
                project: key.project.as_ref(),
                session: key.session.as_deref(),
                scroll: &self.scroll,
                earlier_scroll: Some(&self.earlier_scroll),
                compact: key.compact,
                stacked_max_h: f32::from_bits(key.stacked_max_h_bits),
                show_projects: key.show_projects,
                earlier_open: key.earlier_open,
                now_ms: key.now_ms,
            },
            window,
            cx,
            Self::on_workspace_action,
        );
        *self.nav.borrow_mut() = Some(nav);
        side
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct ActivityFeedKey {
    pub theme_mode: ThemeMode,
    pub lang: UiLang,
    pub activity_gen: u64,
    pub selected: Option<ActivityId>,
    pub filter: StatusFilter,
    pub search_text: String,
    pub controls_in_feed: bool,
    pub has_banners: bool,
    pub banner_sig: u64,
    pub has_inbox_dock: bool,
    pub inbox_focus: bool,
    pub inbox_rev: u64,
    pub canvas_width_bits: u32,
    pub notes_hidden: bool,
    pub loading: bool,
    pub empty: CardMsg,
    pub has_more: bool,
    pub syntax_rev: u64,
    pub now_ms: u64,
    pub keyboard_nav: bool,
    pub motion_live: bool,
    pub width_bucket: u32,
}

pub(super) struct ActivityFeedView {
    desk: WeakEntity<DeskView>,
    key: Option<ActivityFeedKey>,
    groups: Rc<ActivityGroups>,
    items: Vec<FeedItem>,
    list_state: ListState,
    search: SearchInput,
    search_focus: FocusHandle,
    nav: Rc<RefCell<ActivityNavigation>>,
    last_height_marks: FeedHeightMarks,
    #[cfg(test)]
    pub(super) renders: usize,
    #[cfg(test)]
    pub(super) sync_invalidations: usize,
    #[cfg(test)]
    pub(super) remeasure_splices: usize,
    #[cfg(test)]
    pub(super) last_rendered_item_count: Rc<std::cell::Cell<usize>>,
}

/// Marks that can change virtualized item heights: width, syntax notes,
/// inbox content, and the banner signature (which covers repo banner
/// identities, in-flight buttons, and errors).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct FeedHeightMarks {
    width_bucket: u32,
    syntax_rev: u64,
    inbox_rev: u64,
    banner_sig: u64,
}

fn feed_remeasure_needed(next: FeedHeightMarks, last: FeedHeightMarks) -> bool {
    next != last
}

impl ActivityFeedView {
    fn new(
        desk: WeakEntity<DeskView>,
        search_focus: FocusHandle,
        list_state: ListState,
        nav: Rc<RefCell<ActivityNavigation>>,
    ) -> Self {
        Self {
            desk,
            key: None,
            groups: Rc::new(ActivityGroups::default()),
            items: Vec::new(),
            list_state,
            search: SearchInput::default(),
            search_focus,
            nav,
            last_height_marks: FeedHeightMarks::default(),
            #[cfg(test)]
            renders: 0,
            #[cfg(test)]
            sync_invalidations: 0,
            #[cfg(test)]
            remeasure_splices: 0,
            #[cfg(test)]
            last_rendered_item_count: Rc::new(std::cell::Cell::new(0)),
        }
    }

    pub(super) fn sync(
        &mut self,
        next: ActivityFeedKey,
        groups: Rc<ActivityGroups>,
        search: SearchInput,
    ) -> bool {
        let changed = self.key.as_ref() != Some(&next) || self.search != search;
        let reset_scroll = self.key.as_ref().is_some_and(|prev| {
            prev.filter != next.filter
                || prev.search_text != next.search_text
                || prev.inbox_focus != next.inbox_focus
        });
        let structure_changed = self.key.as_ref().is_none_or(|prev| {
            prev.activity_gen != next.activity_gen
                || prev.filter != next.filter
                || prev.controls_in_feed != next.controls_in_feed
                || prev.has_banners != next.has_banners
                || prev.has_inbox_dock != next.has_inbox_dock
                || prev.inbox_focus != next.inbox_focus
                || prev.has_more != next.has_more
        });
        let next_marks = FeedHeightMarks {
            width_bucket: next.width_bucket,
            syntax_rev: next.syntax_rev,
            inbox_rev: next.inbox_rev,
            banner_sig: next.banner_sig,
        };
        let remeasure_needed = feed_remeasure_needed(next_marks, self.last_height_marks);
        self.groups = groups;
        self.search = search;
        if structure_changed {
            let (next_items, rows, row_to_feed_index) = build_feed_items(
                &self.groups,
                next.filter,
                next.controls_in_feed,
                next.has_banners,
                next.has_inbox_dock,
                next.inbox_focus,
                next.has_more,
            );
            self.sync_list_items(next_items, reset_scroll);
            let mut nav = self.nav.borrow_mut();
            nav.rows = rows;
            nav.row_to_feed_index = row_to_feed_index;
            nav.list_state = Some(self.list_state.clone());
            nav.row_focus
                .borrow_mut()
                .retain(|id, _| nav.rows.binary_search(id).is_ok() || nav.rows.contains(id));
        } else if remeasure_needed && !self.items.is_empty() {
            #[cfg(test)]
            {
                self.remeasure_splices += 1;
            }
            let top = self.list_state.logical_scroll_top();
            self.list_state
                .splice(0..self.items.len(), self.items.len());
            self.list_state.scroll_to(top);
        }
        self.last_height_marks = next_marks;
        if changed {
            #[cfg(test)]
            {
                self.sync_invalidations += 1;
            }
            self.key = Some(next);
        }
        changed
    }

    fn sync_list_items(&mut self, next_items: Vec<FeedItem>, reset_scroll: bool) {
        apply_feed_list_sync(&self.list_state, &mut self.items, next_items, reset_scroll);
    }

    fn on_card_action(&mut self, action: CardAction, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.desk.update(cx, |desk, cx| {
            desk.on_card_action(action, window, cx);
        });
    }

    fn on_search_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let _ = self.desk.update(cx, |desk, cx| {
            desk.on_search_key(ev, cx);
        });
    }

    fn on_workspace_action(
        &mut self,
        action: WorkspaceAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.desk.update(cx, |desk, cx| {
            desk.on_workspace_action(action, window, cx);
        });
    }

    fn render_feed_item(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(key) = self.key.as_ref() else {
            return div().into_any_element();
        };
        let Some(item) = self.items.get(ix) else {
            return div().into_any_element();
        };
        #[cfg(test)]
        self.last_rendered_item_count
            .set(self.last_rendered_item_count.get() + 1);
        let _chrome = enter_frame_chrome(key.keyboard_nav, window);
        let _motion = motion::enter_motion_live(key.motion_live);
        let theme = key.theme_mode.palette();
        let is_first = ix == 0;
        let is_last = ix + 1 == self.items.len();
        let top_pad = if is_first {
            PAGE_PADDING
        } else {
            match item {
                FeedItem::ControlsInFeed
                | FeedItem::Banners
                | FeedItem::InboxDock
                | FeedItem::EmptyState => 12.0,
                FeedItem::GroupHeading { first_section, .. } => {
                    if *first_section {
                        12.0
                    } else {
                        16.0
                    }
                }
                FeedItem::Card { .. } => 6.0,
                FeedItem::LoadMore => 16.0,
            }
        };
        let bottom_pad = if is_last { PAGE_PADDING } else { 0.0 };

        let content: AnyElement = match item {
            FeedItem::ControlsInFeed => activity_controls(
                theme,
                key.lang,
                &self.groups,
                key.filter,
                &self.search,
                &self.search_focus,
                true,
                cx,
                Self::on_card_action,
                Self::on_search_key,
                Self::on_workspace_action,
            ),
            FeedItem::Banners => self
                .desk
                .update(cx, |desk, cx| desk.render_activity_banners(cx))
                .unwrap_or_else(|_| div().into_any_element()),
            FeedItem::InboxDock => {
                let canvas_width = f32::from_bits(key.canvas_width_bits);
                let now_ms = key.now_ms;
                self.desk
                    .update(cx, |desk, cx| {
                        desk.render_inbox_dock(canvas_width, now_ms, cx)
                    })
                    .unwrap_or_else(|_| div().into_any_element())
            }
            FeedItem::GroupHeading { group, count, .. } => {
                group_heading_el(theme, key.lang, *group, *count).into_any_element()
            }
            FeedItem::Card {
                group, group_index, ..
            } => {
                let Some(row) = self.groups.slice(*group).get(*group_index) else {
                    return div().into_any_element();
                };
                let focus = {
                    let nav = self.nav.borrow();
                    nav.focus_for(&row.id, cx)
                };
                let Some(desk_entity) = self.desk.upgrade() else {
                    return div().into_any_element();
                };
                let search_empty = self.search.text.is_empty();
                let key_lang = key.lang;
                let key_selected = key.selected.clone();
                let key_filter = key.filter;
                let key_notes_hidden = key.notes_hidden;
                let key_loading = key.loading;
                let key_empty = key.empty.clone();
                let key_now_ms = key.now_ms;
                let card = desk_entity.update(cx, |desk, desk_cx| {
                    let data = Activity {
                        lang: key_lang,
                        selected: key_selected.as_ref(),
                        filter: key_filter,
                        search_empty,
                        syntax_note: &desk.syntax_notes,
                        syntax_glossary: &desk.syntax_glossary,
                        notes_hidden: key_notes_hidden,
                        loading: key_loading,
                        empty: key_empty,
                        now_ms: key_now_ms,
                    };
                    activity_card_el(theme, &data, row, &focus, desk_cx, DeskView::on_card_action)
                });
                card.into_any_element()
            }
            FeedItem::EmptyState => {
                let Some(desk_entity) = self.desk.upgrade() else {
                    return div().into_any_element();
                };
                let desk = desk_entity.read(cx);
                let data = Activity {
                    lang: key.lang,
                    selected: key.selected.as_ref(),
                    filter: key.filter,
                    search_empty: self.search.text.is_empty(),
                    syntax_note: &desk.syntax_notes,
                    syntax_glossary: &desk.syntax_glossary,
                    notes_hidden: key.notes_hidden,
                    loading: key.loading,
                    empty: key.empty.clone(),
                    now_ms: key.now_ms,
                };
                empty_activity_el(theme, &data).into_any_element()
            }
            FeedItem::LoadMore => {
                load_more_el(theme, key.lang, key.loading, cx, Self::on_card_action)
                    .into_any_element()
            }
        };

        div()
            .w_full()
            .flex()
            .justify_center()
            .px(px(PAGE_PADDING))
            .pt(px(top_pad))
            .pb(px(bottom_pad))
            .child(div().w_full().max_w(px(MAX_CENTER_WIDTH)).child(content))
            .into_any_element()
    }
}

impl Render for ActivityFeedView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
            self.last_rendered_item_count.set(0);
        }
        let keyboard_nav = self.key.as_ref().is_some_and(|k| k.keyboard_nav);
        let _chrome = enter_frame_chrome(keyboard_nav, window);
        let entity = cx.entity().clone();
        list(self.list_state.clone(), move |ix, window, cx| {
            entity.update(cx, |this, cx| this.render_feed_item(ix, window, cx))
        })
        .size_full()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct InspectorKey {
    pub theme_mode: ThemeMode,
    pub lang: UiLang,
    pub view: View,
    pub selected: Option<ActivityId>,
    pub activity_gen: u64,
    pub agents_rev: u64,
    pub timelines_rev: u64,
    pub detail_rev: u64,
    pub inbox_rev: u64,
    pub now_ms: u64,
    pub keyboard_nav: bool,
    pub motion_live: bool,
}

pub(super) struct InspectorView {
    desk: WeakEntity<DeskView>,
    key: Option<InspectorKey>,
    #[cfg(test)]
    pub(super) renders: usize,
    #[cfg(test)]
    pub(super) sync_invalidations: usize,
}

impl InspectorView {
    fn new(desk: WeakEntity<DeskView>) -> Self {
        Self {
            desk,
            key: None,
            #[cfg(test)]
            renders: 0,
            #[cfg(test)]
            sync_invalidations: 0,
        }
    }

    pub(super) fn sync(&mut self, next: InspectorKey) -> bool {
        if self.key.as_ref() == Some(&next) {
            return false;
        }
        #[cfg(test)]
        {
            self.sync_invalidations += 1;
        }
        self.key = Some(next);
        true
    }

    fn on_card_action(&mut self, action: CardAction, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.desk.update(cx, |desk, cx| {
            desk.on_card_action(action, window, cx);
        });
    }
}

impl Render for InspectorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let Some(key) = self.key.as_ref() else {
            return div().w(px(INSPECTOR_SLOT_WIDTH)).h_full();
        };
        let _chrome = enter_frame_chrome(key.keyboard_nav, window);
        let _motion = motion::enter_motion_live(key.motion_live);
        let theme = key.theme_mode.palette();
        let Some(desk_entity) = self.desk.upgrade() else {
            return div().w(px(INSPECTOR_SLOT_WIDTH)).h_full();
        };
        let key_view = key.view;
        let key_selected = key.selected.clone();
        let key_now_ms = key.now_ms;
        let key_lang = key.lang;
        let body = (key_view == View::CardDetail).then(|| {
            let (anim_key, el) = desk_entity.update(cx, |desk, desk_cx| {
                let anim_key = key_selected
                    .as_ref()
                    .map(|id| format!("{id:?}"))
                    .or_else(|| desk.attention.selected().map(|sel| format!("{sel:?}")))
                    .unwrap_or_default();
                let groups = desk.activity_cache.current();
                let el = desk.build_inspector_body(
                    theme,
                    &groups,
                    key_selected.as_ref(),
                    key_now_ms,
                    desk_cx,
                    DeskView::on_card_action,
                    DeskView::on_inbox_action,
                );
                (anim_key, el)
            });
            (anim_key, el)
        });
        inspector_column(theme, key_lang, body, cx, Self::on_card_action)
    }
}

pub(super) struct DeskSubviews {
    pub(super) title_bar: Entity<TitleBarView>,
    pub(super) rail: Entity<RailView>,
    pub(super) sidebar: Entity<SidebarView>,
    pub(super) subbar: Entity<SubbarView>,
    pub(super) pulse_bar: Entity<PulseBarView>,
    pub(super) activity_feed: Entity<ActivityFeedView>,
    pub(super) inspector: Entity<InspectorView>,
    pub(super) activity_list_state: ListState,
    pub(super) activity_nav: Rc<RefCell<ActivityNavigation>>,
    pub(super) rail_nav: Rc<RefCell<Option<RailNavigation>>>,
    pub(super) sidebar_nav: Rc<RefCell<Option<SidebarNavigation>>>,
}

impl DeskSubviews {
    pub(super) fn new(
        desk: WeakEntity<DeskView>,
        search_focus: FocusHandle,
        rail_scroll: ScrollHandle,
        sidebar_scroll: ScrollHandle,
        cx: &mut Context<DeskView>,
    ) -> Self {
        let activity_list_state = ListState::new(0, ListAlignment::Top, px(FEED_OVERDRAW_PX));
        let activity_nav = Rc::new(RefCell::new(ActivityNavigation {
            rows: Vec::new(),
            row_to_feed_index: Vec::new(),
            row_focus: Rc::new(RefCell::new(BTreeMap::new())),
            list_state: Some(activity_list_state.clone()),
        }));
        let rail_nav = Rc::new(RefCell::new(None));
        let sidebar_nav = Rc::new(RefCell::new(None));
        Self {
            title_bar: cx.new(|_| TitleBarView::new(desk.clone())),
            rail: cx.new(|_| RailView::new(desk.clone(), rail_scroll, Rc::clone(&rail_nav))),
            sidebar: cx
                .new(|_| SidebarView::new(desk.clone(), sidebar_scroll, Rc::clone(&sidebar_nav))),
            subbar: cx.new(|_| SubbarView::new(desk.clone(), search_focus.clone())),
            pulse_bar: cx.new(|_| PulseBarView::new()),
            activity_feed: cx.new(|_| {
                ActivityFeedView::new(
                    desk.clone(),
                    search_focus,
                    activity_list_state.clone(),
                    Rc::clone(&activity_nav),
                )
            }),
            inspector: cx.new(|_| InspectorView::new(desk)),
            activity_list_state,
            activity_nav,
            rail_nav,
            sidebar_nav,
        }
    }

    pub(super) fn scroll_activity_to_top(&self) {
        self.activity_list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
    }
}

pub(super) fn cached_style_title_bar() -> StyleRefinement {
    div()
        .w_full()
        .h(px(TITLE_BAR_H))
        .flex_none()
        .style()
        .clone()
}

pub(super) fn cached_style_rail() -> StyleRefinement {
    div().w(px(RAIL_W)).h_full().flex_none().style().clone()
}

pub(super) fn cached_style_sidebar_docked() -> StyleRefinement {
    div()
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .flex_none()
        .style()
        .clone()
}

pub(super) fn cached_style_subbar() -> StyleRefinement {
    div().w_full().h(px(SUBBAR_H)).flex_none().style().clone()
}

pub(super) fn cached_style_pulse_bar(max_width: f32) -> StyleRefinement {
    div()
        .w_full()
        .max_w(px(max_width))
        .h(px(PULSE_BAR_H))
        .flex_none()
        .style()
        .clone()
}

pub(super) fn cached_style_activity_feed() -> StyleRefinement {
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .size_full()
        .style()
        .clone()
}

pub(super) fn cached_style_inspector() -> StyleRefinement {
    div()
        .w(px(INSPECTOR_SLOT_WIDTH))
        .h_full()
        .flex_none()
        .style()
        .clone()
}

pub(super) fn cached_view<V: Render>(view: &Entity<V>, style: StyleRefinement) -> AnyView {
    AnyView::from(view.clone()).cached(style)
}

fn feed_item_same_slot(a: &FeedItem, b: &FeedItem) -> bool {
    a == b
        || matches!(
            (a, b),
            (
                FeedItem::GroupHeading { group: ga, .. },
                FeedItem::GroupHeading { group: gb, .. }
            ) if ga == gb
        )
}

fn feed_item_matches_identity(a: &FeedItem, b: &FeedItem) -> bool {
    match (a, b) {
        (FeedItem::ControlsInFeed, FeedItem::ControlsInFeed)
        | (FeedItem::Banners, FeedItem::Banners)
        | (FeedItem::InboxDock, FeedItem::InboxDock)
        | (FeedItem::EmptyState, FeedItem::EmptyState)
        | (FeedItem::LoadMore, FeedItem::LoadMore) => true,
        (FeedItem::GroupHeading { group: ga, .. }, FeedItem::GroupHeading { group: gb, .. }) => {
            ga == gb
        }
        (FeedItem::Card { row_id: ra, .. }, FeedItem::Card { row_id: rb, .. }) => ra == rb,
        _ => false,
    }
}

fn restored_scroll_offset(
    old_items: &[FeedItem],
    next_items: &[FeedItem],
    prev_top: ListOffset,
) -> Option<ListOffset> {
    if old_items.is_empty() || next_items.is_empty() {
        return None;
    }
    if prev_top.item_ix == 0 && prev_top.offset_in_item <= px(0.0) {
        return Some(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
    }
    let anchor_ix = prev_top.item_ix.min(old_items.len() - 1);
    let anchor = &old_items[anchor_ix];
    if let Some(new_ix) = next_items
        .iter()
        .position(|candidate| feed_item_matches_identity(anchor, candidate))
    {
        return Some(ListOffset {
            item_ix: new_ix,
            offset_in_item: prev_top.offset_in_item,
        });
    }
    for neighbor in old_items[anchor_ix + 1..]
        .iter()
        .chain(old_items[..anchor_ix].iter().rev())
    {
        if let Some(new_ix) = next_items
            .iter()
            .position(|candidate| feed_item_matches_identity(neighbor, candidate))
        {
            return Some(ListOffset {
                item_ix: new_ix,
                offset_in_item: px(0.0),
            });
        }
    }
    Some(ListOffset {
        item_ix: prev_top.item_ix.min(next_items.len() - 1),
        offset_in_item: px(0.0),
    })
}

fn apply_feed_list_sync(
    list_state: &ListState,
    items: &mut Vec<FeedItem>,
    next_items: Vec<FeedItem>,
    reset_scroll: bool,
) {
    if *items == next_items {
        return;
    }
    let old_len = items.len();
    let new_len = next_items.len();
    if reset_scroll || old_len == 0 || new_len == 0 {
        list_state.reset(new_len);
        *items = next_items;
        return;
    }
    let prev_top = list_state.logical_scroll_top();
    let restored = restored_scroll_offset(items, &next_items, prev_top);

    // Fast path: unchanged prefix modulo GroupHeading count/first_section updates,
    // plus a tail append or trim (e.g. Load more).
    let slot_prefix = items
        .iter()
        .zip(&next_items)
        .take_while(|(a, b)| feed_item_same_slot(a, b))
        .count();
    if slot_prefix > 0 && slot_prefix >= old_len.saturating_sub(1) {
        for ix in 0..slot_prefix {
            if items[ix] != next_items[ix] {
                list_state.splice(ix..ix + 1, 1);
            }
        }
        if slot_prefix < old_len || slot_prefix < new_len {
            list_state.splice(slot_prefix..old_len, new_len - slot_prefix);
        }
    } else {
        let prefix = items
            .iter()
            .zip(&next_items)
            .take_while(|(a, b)| a == b)
            .count();
        let max_suffix = old_len.min(new_len) - prefix;
        let suffix = items[prefix..]
            .iter()
            .rev()
            .zip(next_items[prefix..].iter().rev())
            .take(max_suffix)
            .take_while(|(a, b)| a == b)
            .count();
        list_state.splice(prefix..(old_len - suffix), new_len - prefix - suffix);
    }
    if let Some(target) = restored {
        list_state.scroll_to(target);
    }
    *items = next_items;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offset_pair(off: ListOffset) -> (usize, f32) {
        (off.item_ix, f32::from(off.offset_in_item))
    }

    #[test]
    fn banner_signature_change_alone_triggers_remeasure() {
        let last = FeedHeightMarks {
            width_bucket: 3,
            syntax_rev: 7,
            inbox_rev: 11,
            banner_sig: 42,
        };
        assert!(!feed_remeasure_needed(last, last));
        // A banner that resizes (error appears, button switches to working)
        // keeps the same structure but must remeasure so items below do not
        // clip or overlap.
        assert!(feed_remeasure_needed(
            FeedHeightMarks {
                banner_sig: 43,
                ..last
            },
            last
        ));
        assert!(feed_remeasure_needed(
            FeedHeightMarks {
                width_bucket: 4,
                ..last
            },
            last
        ));
        assert!(feed_remeasure_needed(
            FeedHeightMarks {
                syntax_rev: 8,
                ..last
            },
            last
        ));
        assert!(feed_remeasure_needed(
            FeedHeightMarks {
                inbox_rev: 12,
                ..last
            },
            last
        ));
    }

    fn done_card(index: usize, id: &str) -> FeedItem {
        FeedItem::Card {
            group: StatusFilter::Done,
            group_index: index,
            row_id: ActivityId::Card(id.to_owned()),
        }
    }

    #[test]
    fn sync_list_items_preserves_scroll_on_done_load_more_and_incoming_cards() {
        let initial = vec![
            FeedItem::GroupHeading {
                group: StatusFilter::Done,
                count: 3,
                first_section: true,
            },
            done_card(0, "c1"),
            done_card(1, "c2"),
            done_card(2, "c3"),
            FeedItem::LoadMore,
        ];
        let list_state = ListState::new(0, ListAlignment::Top, px(FEED_OVERDRAW_PX));
        let mut feed_items = Vec::new();

        apply_feed_list_sync(&list_state, &mut feed_items, initial, false);

        // User scrolls down to card c2 with an in-item offset.
        let scrolled = ListOffset {
            item_ix: 2,
            offset_in_item: px(14.0),
        };
        list_state.scroll_to(scrolled);
        assert_eq!(offset_pair(list_state.logical_scroll_top()), (2, 14.0));

        // Load more appends c4 and c5 and updates GroupHeading.count 3 -> 5.
        let after_load_more = vec![
            FeedItem::GroupHeading {
                group: StatusFilter::Done,
                count: 5,
                first_section: true,
            },
            done_card(0, "c1"),
            done_card(1, "c2"),
            done_card(2, "c3"),
            done_card(3, "c4"),
            done_card(4, "c5"),
            FeedItem::LoadMore,
        ];
        apply_feed_list_sync(&list_state, &mut feed_items, after_load_more, false);
        assert_eq!(
            offset_pair(list_state.logical_scroll_top()),
            (2, 14.0),
            "Load more in a Done-only feed must keep the scrolled card in place"
        );

        // Incoming card c0 prepends above c1 while the user is reading c2.
        let after_incoming = vec![
            FeedItem::GroupHeading {
                group: StatusFilter::Done,
                count: 6,
                first_section: true,
            },
            done_card(0, "c0"),
            done_card(1, "c1"),
            done_card(2, "c2"),
            done_card(3, "c3"),
            done_card(4, "c4"),
            done_card(5, "c5"),
            FeedItem::LoadMore,
        ];
        apply_feed_list_sync(&list_state, &mut feed_items, after_incoming, false);
        assert_eq!(
            offset_pair(list_state.logical_scroll_top()),
            (3, 14.0),
            "Incoming cards must anchor to the visible card's new index instead of jumping to top"
        );

        // Switching filter (reset_scroll = true) resets scroll to top.
        let filtered = vec![
            FeedItem::GroupHeading {
                group: StatusFilter::Live,
                count: 1,
                first_section: true,
            },
            FeedItem::Card {
                group: StatusFilter::Live,
                group_index: 0,
                row_id: ActivityId::Card("live1".to_owned()),
            },
        ];
        apply_feed_list_sync(&list_state, &mut feed_items, filtered, true);
        assert_eq!(offset_pair(list_state.logical_scroll_top()), (0, 0.0));

        // When already at top (0, 0px), incoming cards keep scroll at top.
        let with_new_live = vec![
            FeedItem::GroupHeading {
                group: StatusFilter::Live,
                count: 2,
                first_section: true,
            },
            FeedItem::Card {
                group: StatusFilter::Live,
                group_index: 0,
                row_id: ActivityId::Card("live2".to_owned()),
            },
            FeedItem::Card {
                group: StatusFilter::Live,
                group_index: 1,
                row_id: ActivityId::Card("live1".to_owned()),
            },
        ];
        apply_feed_list_sync(&list_state, &mut feed_items, with_new_live, false);
        assert_eq!(offset_pair(list_state.logical_scroll_top()), (0, 0.0));
    }

    #[test]
    fn restored_scroll_offset_falls_back_to_surviving_neighbor_when_anchor_removed() {
        let old = vec![
            FeedItem::GroupHeading {
                group: StatusFilter::Done,
                count: 2,
                first_section: true,
            },
            done_card(0, "c1"),
            done_card(1, "c2"),
            FeedItem::LoadMore,
        ];
        let next = vec![
            FeedItem::GroupHeading {
                group: StatusFilter::Done,
                count: 2,
                first_section: true,
            },
            done_card(0, "c1"),
            done_card(1, "c2"),
        ];
        // Anchor was LoadMore (index 3), which disappeared -> falls back to c2 (index 2).
        assert_eq!(
            restored_scroll_offset(
                &old,
                &next,
                ListOffset {
                    item_ix: 3,
                    offset_in_item: px(8.0),
                },
            )
            .map(offset_pair),
            Some((2, 0.0))
        );
    }
}
