//! Contextual notes for the added side of a unified diff.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;

use rocky_facts::{
    DiffAnchorKey, DiffSyntax, Lang, SyntaxConceptId, SyntaxOccurrence, lang_for_path,
};
use rocky_proto::pipe::{DiffLine, DiffLineKind, DiffSyntaxNote};
use similar::{DiffOp, DiffTag, TextDiff};

use super::{MAX_SINGLE_LINE_BYTES, push_chunked_diff_lines_with_limit};

const HUNK_CONTEXT: usize = 3;
const NOTES_PER_HUNK: usize = 6;
const NOTES_PER_LINE: usize = 3;

/// Longest code line a live note carries, in characters.
const LIVE_LINE_CHARS: usize = 200;

// Three numeric notes, including their field name and optional symbol ranges.
pub(super) const WIRE_HEADROOM: usize = 288;

pub(super) fn annotated_rows(
    path: &str,
    before: &str,
    after: &str,
    diff: &TextDiff<'_, '_, str>,
    covered: &dyn Fn(Lang) -> bool,
    skip: &dyn Fn(u8, &str) -> bool,
) -> HashMap<usize, Vec<DiffLine>> {
    annotated_rows_with_skip(path, before, after, diff, covered, skip, None)
}

/// The first added line a live note can point at.
pub(crate) struct LiveLine {
    /// 1-based line number in the after-file.
    pub(crate) line_no: u32,
    /// The added line, trimmed and cut to [`LIVE_LINE_CHARS`].
    pub(crate) text: String,
    /// Concept notes on `text`, spans relative to `text`.
    pub(crate) notes: Vec<DiffSyntaxNote>,
    /// Byte range of exactly `text` inside the CRLF-normalized after-file.
    pub(crate) source_range: Range<usize>,
}

/// The first added line a live note can point at: its 1-based number, trimmed text, the
/// eligible concepts on it in source order, and where that text sits in the after-file.
///
/// Builds the diff exactly as the card detail does, then walks added rows in after-file order.
/// `skip` filters the concept occurrences the daemon will not send again today; it receives the
/// wire id and the occurrence's text in the row. Skipped concepts, and concepts outside the part
/// of the row a note can show, are removed before they can occupy a per-line or per-hunk slot,
/// so an earlier row full of them cannot hide a later eligible one. Spans come back relative to
/// the trimmed line, which is cut to [`LIVE_LINE_CHARS`].
pub(crate) fn first_live_line(
    path: &str,
    before: &str,
    after: &str,
    covered: &dyn Fn(Lang) -> bool,
    skip: &dyn Fn(u8, &str) -> bool,
) -> Option<LiveLine> {
    let before = before.replace("\r\n", "\n");
    let after = after.replace("\r\n", "\n");
    let diff = TextDiff::from_lines(&before, &after);
    let new_ranges = line_ranges(diff.iter_new_slices());
    let annotated = annotated_rows_with_skip(
        path,
        &before,
        &after,
        &diff,
        covered,
        skip,
        Some(LIVE_LINE_CHARS),
    );
    let mut rows: Vec<usize> = annotated.keys().copied().collect();
    rows.sort_unstable();

    for row in rows {
        let Some(chunks) = annotated.get(&row) else {
            continue;
        };
        let mut text = String::new();
        let mut notes = Vec::new();
        for chunk in chunks {
            for note in &chunk.syntax_notes {
                let shift = text.len() as u32;
                notes.push(DiffSyntaxNote {
                    concept: note.concept,
                    span: [note.span[0] + shift, note.span[1] + shift],
                    symbol: note
                        .symbol
                        .map(|[start, stop]| [start + shift, stop + shift]),
                });
            }
            text.push_str(&chunk.text);
        }

        let (line, lead, end) = live_line(&text, LIVE_LINE_CHARS);
        let mut kept: Vec<DiffSyntaxNote> = notes
            .into_iter()
            .filter(|note| note.span[0] as usize >= lead && note.span[1] as usize <= end)
            .take(NOTES_PER_LINE)
            .collect();
        if kept.is_empty() {
            continue;
        }
        let lead_u32 = lead as u32;
        for note in &mut kept {
            note.span = [note.span[0] - lead_u32, note.span[1] - lead_u32];
            note.symbol = note.symbol.and_then(|[start, stop]| {
                Some([start.checked_sub(lead_u32)?, stop.checked_sub(lead_u32)?])
            });
        }
        let Some(row_range) = new_ranges.get(row) else {
            continue;
        };
        let source_range = row_range.start + lead..row_range.start + end;
        return Some(LiveLine {
            line_no: row as u32 + 1,
            text: line,
            notes: kept,
            source_range,
        });
    }
    None
}

/// The trimmed line a live note points at, the byte offset its first character sits at, and the
/// byte end of the part a note may cover.
fn live_line(text: &str, max_chars: usize) -> (String, usize, usize) {
    let lead = text.len() - text.trim_start().len();
    let line: String = text.trim().chars().take(max_chars).collect();
    let end = lead + line.len();
    (line, lead, end)
}

/// Annotates the added side, optionally as far as a live note can show it.
///
/// `max_live_chars` drops every concept outside the trimmed, cut line before it can mark that
/// concept seen or spend a per-line or per-hunk slot on a row that produces no note. `None` keeps
/// the card diff, which carries the whole line.
fn annotated_rows_with_skip(
    path: &str,
    before: &str,
    after: &str,
    diff: &TextDiff<'_, '_, str>,
    covered: &dyn Fn(Lang) -> bool,
    skip: &dyn Fn(u8, &str) -> bool,
    max_live_chars: Option<usize>,
) -> HashMap<usize, Vec<DiffLine>> {
    if !diff
        .ops()
        .iter()
        .any(|op| matches!(op.tag(), DiffTag::Insert | DiffTag::Replace))
    {
        return HashMap::new();
    }
    let lang = lang_for_path(path);
    if !covered(lang) {
        return HashMap::new();
    }
    let Some(after) = DiffSyntax::new(lang, after) else {
        return HashMap::new();
    };
    let Some(before) = DiffSyntax::new(lang, before) else {
        return HashMap::new();
    };
    let old_ranges = line_ranges(diff.iter_old_slices());
    let new_ranges = line_ranges(diff.iter_new_slices());
    let mut annotated = HashMap::new();

    for hunk in diff.grouped_ops(HUNK_CONTEXT) {
        let (moved_old, moved_new) = moved_rows(diff, &hunk);
        let mut seen = HashSet::new();
        for op in hunk {
            if seen.len() == NOTES_PER_HUNK {
                break;
            }
            let (tag, old, new) = op.as_tag_tuple();
            let groups = match tag {
                DiffTag::Insert => vec![(new.clone(), None)],
                DiffTag::Replace if old.clone().all(|row| moved_old.contains(&row)) => {
                    vec![(new.clone(), None)]
                }
                DiffTag::Replace => replacement_rows(
                    diff,
                    (&before, &old_ranges, old),
                    (&after, &new_ranges, new.clone()),
                ),
                DiffTag::Equal | DiffTag::Delete => continue,
            };
            let mut notes_by_row = BTreeMap::new();
            // Compare a moved row with its own parsed counterpart, even across opaque syntax.
            for (&new_row, &old_row) in moved_new.range(new) {
                let notes = after.explain_region(
                    new_ranges[new_row].clone(),
                    Some((&before, old_ranges[old_row].clone())),
                );
                if !notes.is_empty() {
                    notes_by_row.insert(new_row, notes);
                }
            }
            for (new, old) in groups {
                let old = old.map(|rows| (&before, region(&old_ranges, rows)));
                let bytes = region(&new_ranges, new.clone());
                let start = bytes.start;
                let mut notes = after
                    .explain_region_filtered(
                        bytes,
                        old,
                        |offset| {
                            moved_new.is_empty()
                                || !moved_new.contains_key(&row_at_offset(&new_ranges, offset))
                        },
                        |offset| {
                            moved_old.is_empty()
                                || !moved_old.contains(&row_at_offset(&old_ranges, offset))
                        },
                    )
                    .into_iter()
                    .peekable();
                for row in new {
                    let range = &new_ranges[row];
                    let mut row_notes = Vec::new();
                    while notes
                        .peek()
                        .is_some_and(|note| start + note.token_span.0 < range.end)
                    {
                        let mut note = notes.next().unwrap();
                        if start + note.token_span.0 >= range.start
                            && start + note.token_span.1 <= range.end
                        {
                            note.token_span = (
                                start + note.token_span.0 - range.start,
                                start + note.token_span.1 - range.start,
                            );
                            row_notes.push(note);
                        }
                    }
                    if !row_notes.is_empty() {
                        notes_by_row.insert(row, row_notes);
                    }
                }
            }
            for (row, mut notes) in notes_by_row {
                if seen.len() == NOTES_PER_HUNK {
                    break;
                }
                let text = display_text(diff.new_slice(row).unwrap_or_default());
                let window = max_live_chars.map(|max| {
                    let (_, lead, end) = live_line(text, max);
                    (lead, end)
                });
                notes.retain(|note| {
                    window.is_none_or(|(lead, end)| {
                        note.token_span.0 >= lead && note.token_span.1 <= end
                    }) && !skip(
                        note.concept.wire_id(),
                        span_text(text, note.token_span.0, note.token_span.1),
                    ) && !seen.contains(&note.concept)
                });
                if notes.is_empty() {
                    continue;
                }
                let mut chunks = Vec::new();
                push_chunked_diff_lines_with_limit(
                    &mut chunks,
                    DiffLineKind::Added,
                    text,
                    MAX_SINGLE_LINE_BYTES - WIRE_HEADROOM,
                );
                attach_notes(&mut chunks, text, notes, &mut seen);
                annotated.insert(row, chunks);
            }
        }
    }
    annotated
}

fn row_at_offset(ranges: &[Range<usize>], offset: usize) -> usize {
    ranges.partition_point(|range| range.end <= offset)
}

/// The text a span covers, or `""` when it is not a valid range of `text`.
fn span_text(text: &str, start: usize, end: usize) -> &str {
    text.get(start..end).unwrap_or("")
}

fn display_text(raw: &str) -> &str {
    raw.strip_suffix('\n').unwrap_or(raw)
}

fn moved_rows(
    diff: &TextDiff<'_, '_, str>,
    hunk: &[DiffOp],
) -> (HashSet<usize>, BTreeMap<usize, usize>) {
    let mut deleted = HashMap::new();
    let mut added = HashMap::new();
    for (index, op) in hunk.iter().enumerate() {
        let (tag, old, new) = op.as_tag_tuple();
        if tag == DiffTag::Equal {
            continue;
        }
        for row in old {
            let text = display_text(diff.old_slice(row).unwrap_or_default());
            deleted
                .entry(text)
                .and_modify(|row| *row = None)
                .or_insert(Some((row, index)));
        }
        for row in new {
            let text = display_text(diff.new_slice(row).unwrap_or_default());
            added
                .entry(text)
                .and_modify(|row| *row = None)
                .or_insert(Some((row, index)));
        }
    }
    added
        .into_iter()
        .filter_map(|(text, row)| {
            let (new, new_op) = row?;
            let (old, old_op) = deleted.remove(text)??;
            (old_op != new_op).then_some((old, (new, old)))
        })
        .unzip()
}

fn line_ranges<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<Range<usize>> {
    lines
        .scan(0, |start, raw| {
            let line = display_text(raw);
            let range = *start..*start + line.len();
            *start += raw.len();
            Some(range)
        })
        .collect()
}

fn region(ranges: &[Range<usize>], rows: Range<usize>) -> Range<usize> {
    ranges[rows.start].start..ranges[rows.end - 1].end
}

type RowGroup = (Range<usize>, Option<Range<usize>>);

fn replacement_rows(
    diff: &TextDiff<'_, '_, str>,
    (before, old_ranges, old): (&DiffSyntax<'_>, &[Range<usize>], Range<usize>),
    (after, new_ranges, new): (&DiffSyntax<'_>, &[Range<usize>], Range<usize>),
) -> Vec<RowGroup> {
    if old.len() == 1 && new.len() == 1 {
        return vec![(new, Some(old))];
    }

    // Parsed statements can occupy several rows after a split or join.
    let mut old_anchors = row_anchors(before, old_ranges, old.clone(), |i| diff.old_slice(i));
    let mut new_anchors = row_anchors(after, new_ranges, new.clone(), |i| diff.new_slice(i));
    let mut pairs = anchor_pairs(&old_anchors, &new_anchors, |anchor| Some(&anchor.key));
    if pairs.windows(2).all(|p| p[0].1.end <= p[1].1.start) {
        // A normalized call target only competes within the gaps left by exact pairs.
        let mut fallback = Vec::new();
        let (mut next_old, mut next_new) = (old.start, new.start);
        for (new_rows, old_rows) in pairs
            .iter()
            .chain(std::iter::once(&(new.end..new.end, old.end..old.end)))
        {
            fallback.extend(anchor_pairs(
                anchors_in(&old_anchors, next_old..old_rows.start),
                anchors_in(&new_anchors, next_new..new_rows.start),
                |anchor| anchor.fallback.as_ref(),
            ));
            next_old = old_rows.end;
            next_new = new_rows.end;
        }
        pairs.extend(fallback);
    } else {
        // Reordered exact pairs leave no ordered gaps. Use unique unmatched call targets.
        let used_old: HashSet<_> = pairs.iter().map(|(_, old)| old.start).collect();
        let used_new: HashSet<_> = pairs.iter().map(|(new, _)| new.start).collect();
        old_anchors.retain(|anchor| !used_old.contains(&anchor.rows.start));
        new_anchors.retain(|anchor| !used_new.contains(&anchor.rows.start));
        pairs.extend(anchor_pairs(&old_anchors, &new_anchors, |anchor| {
            anchor.fallback.as_ref()
        }));
    }
    pairs.sort_unstable_by_key(|(new, _)| new.start);
    if !pairs.windows(2).all(|p| p[0].1.end <= p[1].1.start) {
        return pairs
            .into_iter()
            .map(|(new, old)| (new, Some(old)))
            .collect();
    }

    let mut groups = Vec::new();
    let (mut next_old, mut next_new) = (old.start, new.start);
    for (new_rows, old_rows) in pairs
        .into_iter()
        .chain([(new.end..new.end, old.end..old.end)])
    {
        let old_gap = next_old..old_rows.start;
        let new_gap = next_new..new_rows.start;
        match (old_gap.len(), new_gap.len()) {
            (0, 1..) => groups.push((new_gap, None)),
            (1, 1) => groups.push((new_gap, Some(old_gap))),
            _ => {} // No reliable counterpart in this part of the replacement.
        }
        if !new_rows.is_empty() {
            next_new = new_rows.end;
            next_old = old_rows.end;
            groups.push((new_rows, Some(old_rows)));
        }
    }
    groups
}

#[derive(PartialEq, Eq, Hash)]
enum Anchor<'a> {
    Parsed(DiffAnchorKey),
    Text(&'a str),
}

struct RowAnchor<'a> {
    rows: Range<usize>,
    key: Anchor<'a>,
    fallback: Option<Anchor<'a>>,
}

fn row_anchors<'a>(
    syntax: &DiffSyntax<'_>,
    ranges: &[Range<usize>],
    rows: Range<usize>,
    line: impl Fn(usize) -> Option<&'a str>,
) -> Vec<RowAnchor<'a>> {
    let mut anchors = Vec::new();
    let mut next = rows.start;
    while next < rows.end {
        let start = next;
        next += 1;
        let (key, fallback) =
            if let Some((key, end, fallback)) = syntax.row_anchor(ranges[start].clone()) {
                next = next.max(ranges.partition_point(|row| row.start < end).min(rows.end));
                (Anchor::Parsed(key), fallback.map(Anchor::Parsed))
            } else {
                let Some(key) = line(start).and_then(text_anchor) else {
                    continue;
                };
                (Anchor::Text(key), None)
            };
        anchors.push(RowAnchor {
            rows: start..next,
            key,
            fallback,
        });
    }
    anchors
}

fn anchors_in<'a, 'text>(
    anchors: &'a [RowAnchor<'text>],
    rows: Range<usize>,
) -> &'a [RowAnchor<'text>] {
    let start = anchors.partition_point(|anchor| anchor.rows.start < rows.start);
    let end = anchors.partition_point(|anchor| anchor.rows.start < rows.end);
    &anchors[start..end]
}

fn anchor_pairs<'a>(
    old: &'a [RowAnchor<'a>],
    new: &'a [RowAnchor<'a>],
    key: impl Fn(&'a RowAnchor<'a>) -> Option<&'a Anchor<'a>>,
) -> Vec<(Range<usize>, Range<usize>)> {
    let unique = |anchors: &'a [RowAnchor<'a>]| {
        let mut keys = HashMap::new();
        for anchor in anchors {
            if let Some(key) = key(anchor) {
                keys.entry(key)
                    .and_modify(|rows| *rows = None)
                    .or_insert(Some(&anchor.rows));
            }
        }
        keys
    };
    let mut old_keys = unique(old);
    let mut pairs: Vec<_> = unique(new)
        .into_iter()
        .filter_map(|(key, rows)| Some((rows?.clone(), old_keys.remove(key)??.clone())))
        .collect();
    pairs.sort_unstable_by_key(|(new, _)| new.start);
    pairs
}

fn text_anchor(line: &str) -> Option<&str> {
    let text = line.trim_start();
    let end = text
        .find(|ch: char| {
            !(ch.is_alphanumeric() || matches!(ch, ' ' | '\t' | '_' | '$' | '#' | '|' | '&'))
        })
        .unwrap_or(text.len());
    let key = text[..end].trim_end();
    key.chars().any(char::is_alphanumeric).then_some(key)
}

fn attach_notes(
    chunks: &mut [DiffLine],
    text: &str,
    notes: Vec<SyntaxOccurrence<'_>>,
    seen: &mut HashSet<SyntaxConceptId>,
) {
    let mut notes = notes.into_iter().peekable();
    let mut offset = 0;
    let mut attached = 0;
    for chunk in chunks {
        let end = offset + chunk.text.len();
        let project = |start: usize, stop: usize| {
            (start >= offset && stop <= end)
                .then(|| [(start - offset) as u32, (stop - offset) as u32])
        };
        while notes.peek().is_some_and(|note| note.token_span.0 < end) {
            if attached == NOTES_PER_LINE || seen.len() == NOTES_PER_HUNK {
                return;
            }
            let note = notes.next().unwrap();
            let (start, stop) = note.token_span;
            if let Some(span) = project(start, stop)
                && seen.insert(note.concept)
            {
                let symbol = note.symbol.and_then(|symbol| {
                    let prefix = text[..start].trim_end();
                    let preceding = prefix.strip_suffix(symbol)?;
                    project(preceding.len(), prefix.len())
                });
                chunk.syntax_notes.push(DiffSyntaxNote {
                    concept: note.concept.wire_id(),
                    span,
                    symbol,
                });
                attached += 1;
            }
        }
        offset = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn annotated_concepts(covered: &dyn Fn(Lang) -> bool) -> Vec<u8> {
        let before = "type Hooks = {\n};\n";
        let after = "type Hooks = {\n    matcher?: unknown;\n};\n";
        let diff = TextDiff::from_lines(before, after);
        annotated_rows("hooks.ts", before, after, &diff, covered, &|_, _| false)
            .into_values()
            .flatten()
            .flat_map(|line| line.syntax_notes.into_iter().map(|note| note.concept))
            .collect()
    }

    #[test]
    fn uncovered_language_yields_no_rows() {
        assert!(annotated_concepts(&|_| false).is_empty());
        assert!(
            annotated_concepts(&|_| true).contains(&SyntaxConceptId::OptionalProperty.wire_id())
        );
    }

    #[test]
    fn first_live_line_picks_first_added_concept_line() {
        let before = "type A = Record<string, { hooks: J[] }[]>;";
        let after = "type A = Record<string, { matcher?: unknown; hooks: J[] }[]>;";

        let live = first_live_line("hooks.ts", before, after, &|_| true, &|_, _| false)
            .expect("the added optional property is a live line");

        assert_eq!(live.line_no, 1);
        assert_eq!(
            live.text,
            "type A = Record<string, { matcher?: unknown; hooks: J[] }[]>;"
        );
        let notes = live.notes;
        let concepts: Vec<u8> = notes.iter().map(|note| note.concept).collect();
        assert_eq!(
            concepts,
            vec![
                SyntaxConceptId::OptionalProperty.wire_id(),
                SyntaxConceptId::UnknownType.wire_id(),
            ]
        );
        assert!(
            !concepts.contains(&SyntaxConceptId::RecordType.wire_id()),
            "an unchanged concept must not ride along: {concepts:?}"
        );
        assert_eq!(
            notes[0].span,
            [33, 34],
            "the ? span is relative to the line"
        );
        assert_eq!(notes[0].symbol, Some([26, 33]), "the property name span");
    }

    #[test]
    fn first_live_line_respects_skip() {
        let before = "type A = Record<string, { hooks: J[] }[]>;";
        let after = "type A = Record<string, { matcher?: unknown; hooks: J[] }[]>;";

        let live = first_live_line("hooks.ts", before, after, &|_| true, &|concept, _| {
            concept == SyntaxConceptId::OptionalProperty.wire_id()
        })
        .expect("the unknown type is still eligible");

        assert_eq!(
            live.text,
            "type A = Record<string, { matcher?: unknown; hooks: J[] }[]>;"
        );
        let concepts: Vec<u8> = live.notes.iter().map(|note| note.concept).collect();
        assert_eq!(concepts, vec![SyntaxConceptId::UnknownType.wire_id()]);
    }

    #[test]
    fn first_live_line_none_when_uncovered() {
        let before = "type A = Record<string, { hooks: J[] }[]>;";
        let after = "type A = Record<string, { matcher?: unknown; hooks: J[] }[]>;";

        assert!(
            first_live_line("hooks.ts", before, after, &|_| false, &|_, _| false).is_none(),
            "no installed pack means no live note"
        );
    }

    #[test]
    fn first_live_line_none_for_pure_deletion() {
        let before = "type A = Record<string, { matcher?: unknown; hooks: J[] }[]>;";
        let after = "type A = Record<string, { hooks: J[] }[]>;";

        assert!(
            first_live_line("hooks.ts", before, after, &|_| true, &|_, _| false).is_none(),
            "a removed line adds nothing to note"
        );
    }

    #[test]
    fn first_live_line_keeps_an_eligible_line_past_a_filled_hunk_cap() {
        // Earlier rows alone would fill the six-concept hunk budget. Every one of them is
        // already shown today, so they must not spend a slot and hide the last eligible line.
        let before = "type T = {\n};\n";
        let after = "type T = {\n    readonly a?: unknown;\n    b?: Pick<T, 'a'>;\n    \
                     c?: Omit<T, 'a'>;\n    d: Record<string, any>;\n    e?: Partial<T>;\n};\n";

        let live = first_live_line("t.ts", before, after, &|_| true, &|concept, _| {
            concept != SyntaxConceptId::PartialType.wire_id()
        })
        .expect("the later Partial type is still eligible");

        assert_eq!(live.line_no, 6);
        assert_eq!(live.text, "e?: Partial<T>;");
        let concepts: Vec<u8> = live.notes.iter().map(|note| note.concept).collect();
        assert_eq!(concepts, vec![SyntaxConceptId::PartialType.wire_id()]);
    }

    #[test]
    fn first_live_line_ignores_concepts_past_the_cut_on_an_earlier_row() {
        // The first added row runs past the 200-character cut, so its concepts sit where a
        // live note cannot point. They must not mark the concepts seen or spend the hunk
        // budget, or the same concepts on the short row after them would be hidden.
        let filler: String = (0..30)
            .map(|index| format!("p{index:03}: string; "))
            .collect();
        let before = "type T = {\n};\n";
        let after = format!("type T = {{\n    {filler}zz?: unknown;\n    y?: unknown;\n}};\n");

        let diff = TextDiff::from_lines(before, &after);
        let annotated = annotated_rows("t.ts", before, &after, &diff, &|_| true, &|_, _| false);
        assert!(
            annotated.contains_key(&1),
            "the long row must carry concepts or this test proves nothing"
        );

        let live = first_live_line("t.ts", before, &after, &|_| true, &|_, _| false)
            .expect("the short row after the long one is eligible");

        assert_eq!(live.line_no, 3);
        assert_eq!(live.text, "y?: unknown;");
        assert_eq!(
            live.notes
                .iter()
                .map(|note| note.concept)
                .collect::<Vec<_>>(),
            vec![
                SyntaxConceptId::OptionalProperty.wire_id(),
                SyntaxConceptId::UnknownType.wire_id(),
            ]
        );
    }

    #[test]
    fn first_live_line_cuts_the_line_at_200_chars() {
        let filler: String = (0..40)
            .map(|index| format!("p{index:02}: string; "))
            .collect();

        let before = format!("type T = {{ {filler}}};\n");
        let far = format!("type T = {{ {filler}zz?: unknown; }};\n");
        assert!(
            first_live_line("t.ts", &before, &far, &|_| true, &|_, _| false).is_none(),
            "a concept past the 200-character cut cannot be shown"
        );

        let near = format!("type T = {{ yy?: unknown; {filler}}};\n");
        let live = first_live_line("t.ts", &before, &near, &|_| true, &|_, _| false)
            .expect("a concept inside the cut is shown");
        assert_eq!(live.text.chars().count(), 200);
        let concepts: Vec<u8> = live.notes.iter().map(|note| note.concept).collect();
        assert_eq!(
            concepts,
            vec![
                SyntaxConceptId::OptionalProperty.wire_id(),
                SyntaxConceptId::UnknownType.wire_id(),
            ]
        );
    }

    #[test]
    fn live_line_source_range_matches_text_with_crlf() {
        let before = "type A = {\r\n};\r\n";
        let after = "type A = {\r\n    matcher?: unknown;\r\n};\r\n";

        let live = first_live_line("hooks.ts", before, after, &|_| true, &|_, _| false)
            .expect("the added optional property is a live line");
        let normalized = after.replace("\r\n", "\n");

        assert_eq!(live.line_no, 2);
        assert_eq!(live.text, "matcher?: unknown;");
        assert_eq!(&normalized[live.source_range.clone()], live.text.as_str());
    }
}
