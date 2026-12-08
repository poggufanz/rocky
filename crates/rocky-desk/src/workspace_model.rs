//! Project workspace navigation and inspector presentation without GPUI.

use crate::atlas_model::ProjectId;
use crate::cards_model::InspectorPlacement;
use crate::settings_view::View;

/// Pages available from the workspace header and Settings utility.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Agents,
    Flow,
    Knowledge,
    Settings,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Agents, Tab::Flow, Tab::Knowledge, Tab::Settings];
}

#[derive(Default)]
pub(crate) struct WorkspaceState {
    tab: Tab,
    pub project: Option<ProjectId>,
    pub session: Option<String>,
    pub inspector_open: bool,
}

impl WorkspaceState {
    pub(crate) fn active_tab(&self, view: View) -> Tab {
        if view == View::Settings {
            Tab::Settings
        } else {
            self.tab
        }
    }

    pub(crate) fn select_tab(&mut self, tab: Tab, view: &mut View) -> bool {
        if matches!(*view, View::Onboarding | View::Removed) || self.active_tab(*view) == tab {
            return false;
        }
        *view = match tab {
            Tab::Settings => View::Settings,
            Tab::Agents | Tab::Flow | Tab::Knowledge => {
                self.tab = tab;
                View::Agents
            }
        };
        self.set_inspector_open(false);
        true
    }

    pub(crate) fn select_scope(
        &mut self,
        project: Option<ProjectId>,
        session: Option<String>,
        view: &mut View,
    ) {
        if *view == View::Settings {
            self.tab = Tab::Agents;
        }
        *view = View::Agents;
        self.project = project;
        self.session = session;
        self.set_inspector_open(false);
    }

    pub(crate) fn set_inspector_open(&mut self, open: bool) {
        self.inspector_open = open;
    }

    pub(crate) fn toggle_inspector(&mut self) {
        self.set_inspector_open(!self.inspector_open);
    }

    pub(crate) fn close_inspector_if_selection_lost(&mut self, previous: View, view: View) {
        if matches!(previous, View::CardDetail | View::BlockDiff) && view == View::Agents {
            self.set_inspector_open(false);
        }
    }

    pub(crate) fn inspector_placement(&self, width: f32, view: View) -> Option<InspectorPlacement> {
        match view {
            View::Onboarding | View::Removed | View::Settings => None,
            View::BlockDiff => Some(InspectorPlacement::Overlay),
            _ => self
                .inspector_open
                .then(|| InspectorPlacement::for_window(width, false)),
        }
    }
}

#[cfg(test)]
mod tests;
