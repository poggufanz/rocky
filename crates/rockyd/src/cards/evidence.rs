//! Time and path evidence shared by command cards in the same capture root.

use std::collections::{BTreeSet, HashSet};
use std::ops::RangeInclusive;

use rocky_proto::paths::canonical_path;

use super::WINDOW_CAP_MS;
use super::attribute::{MAX_BASH_ATTR_MS, capture_window_end, edit_path_key, resolve_edit_target};
use super::windows::{ToolKind, ToolWindow, Turn};
use crate::capture::CaptureResult;

#[cfg(test)]
thread_local! {
    pub(super) static WINDOW_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Default)]
pub(super) struct TurnEvidence {
    pub root: Option<String>,
    cwd: Option<String>,
    ended_ms: Option<u64>,
    windows: Vec<Option<WindowEvidence>>,
}

impl TurnEvidence {
    pub fn from_turn(turn: &Turn) -> Self {
        Self {
            root: turn_root(turn),
            cwd: turn.cwd.clone(),
            ended_ms: turn.ended_ms,
            windows: turn
                .windows
                .iter()
                .map(|win| WindowEvidence::new(turn, win))
                .collect(),
        }
    }

    pub fn update(&mut self, turn: &Turn, touched: &HashSet<usize>) -> Vec<WindowChange> {
        let root = turn_root(turn);
        let root_changed = self.root != root;
        let context_changed =
            root_changed || self.cwd != turn.cwd || self.ended_ms != turn.ended_ms;
        let previous_root = std::mem::replace(&mut self.root, root);
        self.cwd.clone_from(&turn.cwd);
        self.ended_ms = turn.ended_ms;
        self.windows.resize_with(turn.windows.len(), || None);
        let mut update = |idx: usize| {
            let next = WindowEvidence::new(turn, &turn.windows[idx]);
            let prior = std::mem::replace(&mut self.windows[idx], next);
            let current = &self.windows[idx];
            if !root_changed && prior.as_ref() == current.as_ref() {
                return None;
            }
            Some((
                prior.map(|win| (previous_root.clone(), win)),
                current.clone().map(|win| (self.root.clone(), win)),
            ))
        };
        if context_changed {
            (0..turn.windows.len()).filter_map(update).collect()
        } else {
            touched.iter().filter_map(|&idx| update(idx)).collect()
        }
    }

    pub fn windows(&self) -> impl Iterator<Item = &WindowEvidence> {
        self.windows.iter().flatten()
    }

    pub fn edit_windows(&self) -> impl Iterator<Item = &WindowEvidence> {
        self.windows().filter(|win| win.edit_path.is_some())
    }

    pub fn command_windows(&self) -> impl Iterator<Item = &WindowEvidence> {
        self.windows().filter(|win| win.edit_path.is_none())
    }
}

fn turn_root(turn: &Turn) -> Option<String> {
    turn.repo
        .root
        .as_deref()
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(|root| canonical_path(root, cfg!(windows)))
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct WindowEvidence {
    start: u64,
    pub anchor: Option<u64>,
    pub expects_capture: bool,
    edit_path: Option<String>,
    explicit_absolute_edit: bool,
    command_bounds: Option<RangeInclusive<u64>>,
    missing_pre_floor: Option<u64>,
}

impl WindowEvidence {
    fn new(turn: &Turn, win: &ToolWindow) -> Option<Self> {
        #[cfg(test)]
        WINDOW_VISITS.with(|count| count.set(count.get() + 1));
        let anchor = win.post_ms.or(turn.ended_ms);
        match win.kind {
            ToolKind::Edit => Some(Self {
                start: win.pre_ms,
                anchor: anchor.or(Some(win.pre_ms)),
                expects_capture: win.post_ms.is_some(),
                edit_path: Some(resolve_edit_target(
                    win.target_path.as_deref()?,
                    [turn.cwd.as_deref(), None, None],
                )),
                explicit_absolute_edit: win.target_was_absolute,
                command_bounds: None,
                missing_pre_floor: None,
            }),
            ToolKind::Bash => {
                let command_bounds = if win.pre_observed {
                    let latest_post = win.pre_ms.saturating_add(MAX_BASH_ATTR_MS);
                    let post = win.post_ms.unwrap_or(latest_post);
                    (win.pre_ms..=latest_post)
                        .contains(&post)
                        .then(|| win.pre_ms..=post.saturating_add(WINDOW_CAP_MS))
                } else {
                    win.post_ms
                        .map(|post| post..=post.saturating_add(WINDOW_CAP_MS))
                };
                let missing_pre_floor = (!win.pre_observed && !win.tool_use_id.is_empty())
                    .then_some(win.post_ms)
                    .flatten()
                    .map(|post| turn.started_ms.max(post.saturating_sub(MAX_BASH_ATTR_MS)));
                Some(Self {
                    start: if win.pre_observed {
                        win.pre_ms
                    } else {
                        turn.started_ms
                    },
                    anchor,
                    expects_capture: anchor.is_some(),
                    edit_path: None,
                    explicit_absolute_edit: false,
                    command_bounds,
                    missing_pre_floor,
                })
            }
            ToolKind::Other => None,
        }
    }

    pub fn applies_to_root(
        &self,
        source: Option<&str>,
        target: &str,
        owned: &BTreeSet<String>,
    ) -> bool {
        source.is_none_or(|root| {
            root == target
                || (self.explicit_absolute_edit && owned.contains(root) && owned.contains(target))
        })
    }

    fn max_end(&self) -> u64 {
        self.anchor
            .map_or(u64::MAX, |ms| ms.saturating_add(WINDOW_CAP_MS))
    }

    fn end(&self, root: &str, results: &[CaptureResult]) -> u64 {
        self.anchor
            .map_or(u64::MAX, |ms| capture_window_end(ms, Some(root), results).0)
    }
}

pub(super) type EvidenceRef<'a> = (Option<&'a str>, &'a WindowEvidence);
pub(super) type OwnedEvidence = (Option<String>, WindowEvidence);
pub(super) type WindowChange = (Option<OwnedEvidence>, Option<OwnedEvidence>);

pub(super) struct BashScope {
    pub root: String,
    windows: Vec<RangeInclusive<u64>>,
}

impl BashScope {
    pub fn version_range(root: &str, range: RangeInclusive<u64>) -> Self {
        Self {
            root: root.to_owned(),
            windows: vec![range],
        }
    }

    pub fn new(evidence: &TurnEvidence, results: Option<&[CaptureResult]>) -> Option<Self> {
        let root = evidence.root.as_ref()?;
        let windows: Vec<_> = evidence
            .command_windows()
            .filter_map(|win| {
                let possible = win.command_bounds.as_ref()?;
                let end = results.map_or(*possible.end(), |results| win.end(root, results));
                // Retention admits a future keyed pre. Attribution still uses the observed window.
                let start = if results.is_none() {
                    win.missing_pre_floor.unwrap_or(*possible.start())
                } else {
                    *possible.start()
                };
                let range = start..=(*possible.end()).min(end);
                (!range.is_empty()).then_some(range)
            })
            .collect();
        (!windows.is_empty()).then(|| Self {
            root: root.clone(),
            windows,
        })
    }

    pub fn project(
        &self,
        (root, win): EvidenceRef<'_>,
        results: &[CaptureResult],
        owned: &BTreeSet<String>,
    ) -> Option<Overlap> {
        if !win.applies_to_root(root, &self.root, owned)
            || self.intersection(win.start..=win.max_end()).is_none()
        {
            return None;
        }
        let range = self.intersection(win.start..=win.end(&self.root, results))?;
        let path = match &win.edit_path {
            Some(abs) => Some(edit_path_key(abs, &self.root)?),
            None => None,
        };
        Some(Overlap {
            range,
            path,
            sibling_root: root.filter(|root| *root != self.root).map(str::to_owned),
        })
    }

    pub fn intersection(&self, range: RangeInclusive<u64>) -> Option<RangeInclusive<u64>> {
        let mut start = u64::MAX;
        let mut end = 0;
        for win in &self.windows {
            let lo = (*win.start()).max(*range.start());
            let hi = (*win.end()).min(*range.end());
            if lo <= hi {
                start = start.min(lo);
                end = end.max(hi);
            }
        }
        (start <= end).then_some(start..=end)
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Overlap {
    pub range: RangeInclusive<u64>,
    pub path: Option<String>,
    pub sibling_root: Option<String>,
}
