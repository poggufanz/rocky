//! Contextual notes for the added side of a unified diff.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use rocky_facts::{DiffSyntax, SyntaxNote, lang_for_path};
use rocky_proto::pipe::{DiffLine, DiffSyntaxNote};
use similar::{DiffTag, TextDiff};

const HUNK_CONTEXT: usize = 3;
const NOTES_PER_HUNK: usize = 6;
const NOTES_PER_LINE: usize = 3;

// Three numeric notes, including their field name and optional symbol ranges.
pub(super) const WIRE_HEADROOM: usize = 288;

pub(super) fn notes_by_row(
    path: &str,
    before: &str,
    after: &str,
    diff: &TextDiff<'_, '_, str>,
) -> HashMap<usize, Vec<SyntaxNote>> {
    if !diff
        .ops()
        .iter()
        .any(|op| matches!(op.tag(), DiffTag::Insert | DiffTag::Replace))
    {
        return HashMap::new();
    }
    let lang = lang_for_path(path);
    let Some(after) = DiffSyntax::new(lang, after) else {
        return HashMap::new();
    };
    let Some(before) = DiffSyntax::new(lang, before) else {
        return HashMap::new();
    };
    let old_ranges = line_ranges(diff.iter_old_slices());
    let new_ranges = line_ranges(diff.iter_new_slices());
    let mut notes = HashMap::new();

    for hunk in diff.grouped_ops(HUNK_CONTEXT) {
        let mut seen = HashSet::new();
        for op in hunk {
            if seen.len() == NOTES_PER_HUNK {
                break;
            }
            let (tag, old, new) = op.as_tag_tuple();
            let rows = match tag {
                DiffTag::Insert => new.map(|index| (index, None)).collect(),
                DiffTag::Replace => replacement_rows(diff, old, new),
                DiffTag::Equal | DiffTag::Delete => continue,
            };
            for (index, old_index) in rows {
                if seen.len() == NOTES_PER_HUNK {
                    break;
                }
                let old = old_index.map(|i| (&before, old_ranges[i].clone()));
                let selected: Vec<_> = after
                    .explain_line(new_ranges[index].clone(), old)
                    .into_iter()
                    .filter(|note| !seen.contains(&note.concept))
                    .take(NOTES_PER_LINE.min(NOTES_PER_HUNK - seen.len()))
                    .collect();
                if !selected.is_empty() {
                    seen.extend(selected.iter().map(|note| note.concept));
                    notes.insert(index, selected);
                }
            }
        }
    }
    notes
}

fn line_ranges<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<Range<usize>> {
    lines
        .scan(0, |start, raw| {
            let line = raw.strip_suffix('\n').unwrap_or(raw);
            let range = *start..*start + line.len();
            *start += raw.len();
            Some(range)
        })
        .collect()
}

fn replacement_rows(
    diff: &TextDiff<'_, '_, str>,
    old: Range<usize>,
    new: Range<usize>,
) -> Vec<(usize, Option<usize>)> {
    if old.len() == 1 && new.len() == 1 {
        return vec![(new.start, Some(old.start))];
    }

    // Pair unique leading names before using gap sizes, so an insertion cannot shift a replacement.
    let old_keys = unique_anchors(old.clone(), |i| diff.old_slice(i));
    let new_keys = unique_anchors(new.clone(), |i| diff.new_slice(i));
    let mut pairs: Vec<_> = new_keys
        .into_iter()
        .filter_map(|(key, index)| Some((index?, (*old_keys.get(key)?)?)))
        .collect();
    pairs.sort_unstable();
    if !pairs.windows(2).all(|p| p[0].1 < p[1].1) {
        return pairs
            .into_iter()
            .map(|(new, old)| (new, Some(old)))
            .collect();
    }

    let mut rows = Vec::new();
    let (mut next_old, mut next_new) = (old.start, new.start);
    for (new_index, old_index) in pairs.into_iter().chain([(new.end, old.end)]) {
        match (old_index - next_old, new_index - next_new) {
            (0, _) => rows.extend((next_new..new_index).map(|index| (index, None))),
            (1, 1) => rows.push((next_new, Some(next_old))),
            _ => {} // The source row is ambiguous in this replacement.
        }
        if new_index < new.end {
            rows.push((new_index, Some(old_index)));
            next_new = new_index + 1;
            next_old = old_index + 1;
        }
    }
    rows
}

fn unique_anchors<'a>(
    range: Range<usize>,
    line: impl Fn(usize) -> Option<&'a str>,
) -> HashMap<&'a str, Option<usize>> {
    let mut anchors = HashMap::new();
    for index in range {
        let Some(text) = line(index) else { continue };
        let text = text.trim_start();
        let end = text
            .find(|ch: char| {
                !(ch.is_alphanumeric() || matches!(ch, ' ' | '\t' | '_' | '$' | '#' | '|' | '&'))
            })
            .unwrap_or(text.len());
        let key = text[..end].trim_end();
        if key.chars().any(char::is_alphanumeric) {
            anchors
                .entry(key)
                .and_modify(|old| *old = None)
                .or_insert(Some(index));
        }
    }
    anchors
}

pub(super) fn attach_notes(chunks: &mut [DiffLine], text: &str, notes: Vec<SyntaxNote>) {
    let mut offset = 0;
    for chunk in chunks {
        let end = offset + chunk.text.len();
        let project = |start: usize, stop: usize| {
            (start >= offset && stop <= end)
                .then(|| [(start - offset) as u32, (stop - offset) as u32])
        };
        for note in &notes {
            let (start, stop) = note.token_span;
            if let Some(span) = project(start, stop) {
                let symbol = note.symbol.as_deref().and_then(|symbol| {
                    let prefix = text[..start].trim_end();
                    let preceding = prefix.strip_suffix(symbol)?;
                    project(preceding.len(), prefix.len())
                });
                chunk.syntax_notes.push(DiffSyntaxNote {
                    concept: note.concept.wire_id(),
                    span,
                    symbol,
                });
            }
        }
        offset = end;
    }
}
