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
    pub(super) static RANGE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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
    keyed: bool,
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
                keyed: false,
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
                let missing_pre_floor = (!win.pre_observed)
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
                    keyed: !win.tool_use_id.is_empty(),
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

    pub fn new(evidence: &TurnEvidence, results: &[CaptureResult]) -> Option<Self> {
        Self::from_windows(evidence, Some(results), None)
    }

    pub fn for_retention(evidence: &TurnEvidence, cursor_window: Option<usize>) -> Option<Self> {
        Self::from_windows(evidence, None, cursor_window)
    }

    fn from_windows(
        evidence: &TurnEvidence,
        results: Option<&[CaptureResult]>,
        cursor_window: Option<usize>,
    ) -> Option<Self> {
        let root = evidence.root.as_ref()?;
        let mut windows: Vec<_> = evidence
            .windows
            .iter()
            .enumerate()
            .filter_map(|(idx, win)| {
                let win = win.as_ref()?;
                let possible = win.command_bounds.as_ref()?;
                let end = results.map_or(*possible.end(), |results| win.end(root, results));
                // Cursor can supply the key after a unique native completion.
                let start = if results.is_none() && (win.keyed || cursor_window == Some(idx)) {
                    win.missing_pre_floor.unwrap_or(*possible.start())
                } else {
                    *possible.start()
                };
                let range = start..=(*possible.end()).min(end);
                (!range.is_empty()).then_some(range)
            })
            .collect();
        windows.sort_unstable_by_key(|range| *range.start());
        windows.dedup_by(|next, previous| {
            if *next.start() <= previous.end().saturating_add(1) {
                *previous = *previous.start()..=(*previous.end()).max(*next.end());
                true
            } else {
                false
            }
        });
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
        if !win.applies_to_root(root, &self.root, owned) {
            return None;
        }
        self.project_potential((root, win), results)
    }

    pub fn project_potential(
        &self,
        (root, win): EvidenceRef<'_>,
        results: &[CaptureResult],
    ) -> Option<Overlap> {
        if (root.is_some_and(|root| root != self.root) && !win.explicit_absolute_edit)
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
        if range.is_empty()
            || precedes(self.windows.last()?, &range)
            || precedes(&range, self.windows.first()?)
        {
            return None;
        }
        let first = self
            .windows
            .partition_point(|window| precedes(window, &range));
        let after_last = self.windows.partition_point(|window| {
            #[cfg(test)]
            RANGE_VISITS.with(|count| count.set(count.get() + 1));
            window.start() <= range.end()
        });
        (first < after_last).then(|| {
            (*self.windows[first].start()).max(*range.start())
                ..=(*self.windows[after_last - 1].end()).min(*range.end())
        })
    }
}

fn precedes(left: &RangeInclusive<u64>, right: &RangeInclusive<u64>) -> bool {
    #[cfg(test)]
    RANGE_VISITS.with(|count| count.set(count.get() + 1));
    left.end() < right.start()
}

#[derive(PartialEq, Eq)]
pub(super) struct Overlap {
    pub range: RangeInclusive<u64>,
    pub path: Option<String>,
    pub sibling_root: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_scope_keeps_gaps_and_inclusive_endpoints() {
        let windows = [7..=10, 40..=45, u64::MAX..=u64::MAX];
        let evidence = TurnEvidence {
            root: Some("repo".into()),
            windows: windows
                .into_iter()
                .rev()
                .map(|range| {
                    Some(WindowEvidence {
                        start: *range.start(),
                        anchor: None,
                        expects_capture: false,
                        edit_path: None,
                        explicit_absolute_edit: false,
                        command_bounds: Some(range),
                        missing_pre_floor: None,
                        keyed: true,
                    })
                })
                .collect(),
            ..Default::default()
        };
        let scope = BashScope::new(&evidence, &[]).unwrap();
        assert_eq!(scope.intersection(11..=39), None);
        assert_eq!(scope.intersection(10..=12), Some(10..=10));
        assert_eq!(scope.intersection(40..=42), Some(40..=42));
        assert_eq!(scope.intersection(9..=42), Some(9..=42));
        assert_eq!(
            scope.intersection(u64::MAX - 1..=u64::MAX),
            Some(u64::MAX..=u64::MAX)
        );
    }
}
