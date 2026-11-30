//! Time and path evidence shared by command cards in the same capture root.

use std::ops::RangeInclusive;

use rocky_proto::paths::canonical_path;

use super::WINDOW_CAP_MS;
use super::attribute::{MAX_BASH_ATTR_MS, capture_window_end, edit_path_key, resolve_edit_target};
use super::windows::{ToolKind, Turn};
use crate::capture::CaptureResult;

#[derive(PartialEq, Eq)]
pub(super) struct TurnEvidence {
    pub root: Option<String>,
    pub windows: Vec<WindowEvidence>,
}

impl TurnEvidence {
    pub fn from_turn(turn: &Turn) -> Option<Self> {
        let windows: Vec<_> = turn
            .windows
            .iter()
            .filter_map(|win| {
                let anchor = win.post_ms.or(turn.ended_ms);
                match win.kind {
                    ToolKind::Edit => Some(WindowEvidence {
                        start: win.pre_ms,
                        anchor: anchor.or(Some(win.pre_ms)),
                        expects_capture: win.post_ms.is_some(),
                        edit_path: Some(resolve_edit_target(
                            win.target_path.as_deref()?,
                            [turn.cwd.as_deref(), None, None],
                        )),
                        command_bounds: None,
                    }),
                    ToolKind::Bash => {
                        let (start, command_bounds) = if win.pre_observed {
                            let latest_post = win.pre_ms.saturating_add(MAX_BASH_ATTR_MS);
                            let post = win.post_ms.unwrap_or(latest_post);
                            let bounds = (win.pre_ms..=latest_post)
                                .contains(&post)
                                .then(|| win.pre_ms..=post.saturating_add(WINDOW_CAP_MS));
                            (win.pre_ms, bounds)
                        } else {
                            // The start is uncertain until a capture anchored after completion.
                            let bounds = win
                                .post_ms
                                .map(|post| post..=post.saturating_add(WINDOW_CAP_MS));
                            (turn.started_ms, bounds)
                        };
                        Some(WindowEvidence {
                            start,
                            anchor,
                            expects_capture: anchor.is_some(),
                            edit_path: None,
                            command_bounds,
                        })
                    }
                    ToolKind::Other => None,
                }
            })
            .collect();
        (!windows.is_empty()).then(|| Self {
            root: turn
                .repo
                .root
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(|root| canonical_path(root, cfg!(windows))),
            windows,
        })
    }

    pub fn edit_windows(&self) -> impl Iterator<Item = &WindowEvidence> {
        self.windows.iter().filter(|win| win.edit_path.is_some())
    }

    pub fn command_windows(&self) -> impl Iterator<Item = &WindowEvidence> {
        self.windows.iter().filter(|win| win.edit_path.is_none())
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct WindowEvidence {
    start: u64,
    pub anchor: Option<u64>,
    pub expects_capture: bool,
    edit_path: Option<String>,
    command_bounds: Option<RangeInclusive<u64>>,
}

impl WindowEvidence {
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

pub(super) fn changed_windows<'a>(
    before: Option<&'a TurnEvidence>,
    after: Option<&'a TurnEvidence>,
) -> impl Iterator<Item = (Option<EvidenceRef<'a>>, Option<EvidenceRef<'a>>)> {
    let len = |e: Option<&TurnEvidence>| e.map_or(0, |e| e.windows.len());
    let window = |e: Option<&'a TurnEvidence>, idx| {
        let e = e?;
        Some((e.root.as_deref(), e.windows.get(idx)?))
    };
    (0..len(before).max(len(after))).filter_map(move |idx| {
        let pair = (window(before, idx), window(after, idx));
        (pair.0 != pair.1).then_some(pair)
    })
}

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
            .windows
            .iter()
            .filter_map(|win| {
                let possible = win.command_bounds.as_ref()?;
                let end = results.map_or(*possible.end(), |results| win.end(root, results));
                let range = *possible.start()..=(*possible.end()).min(end);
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
    ) -> Option<Overlap> {
        if root.is_some_and(|known| known != self.root)
            || self.intersection(win.start..=win.max_end()).is_none()
        {
            return None;
        }
        let range = self.intersection(win.start..=win.end(&self.root, results))?;
        let path = match &win.edit_path {
            Some(abs) => Some(edit_path_key(abs, &self.root)?),
            None => None,
        };
        Some(Overlap { range, path })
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
}
