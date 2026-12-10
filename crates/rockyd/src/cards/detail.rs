//! Card detail assembly, list capping, and paged unified block diffing.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use rocky_facts::{
    FileInput, Side, SnippetLine as FactSnippetLine, Symbol as FactSymbol,
    SymbolKind as FactSymbolKind, snippets,
};
use rocky_proto::cards::{
    Block, BlockSymbol, Card, CoverageReason, CoverageState, Label, SymbolKind as ProtoSymbolKind,
};
use rocky_proto::paths::{canonical_path, listening_store_dir, repo_id};
use rocky_proto::pipe::{
    BlockSnippet, DiffLine, DiffLineKind, LINE_CAP, ServerMsg, SnippetLine, encode,
};
use similar::{ChangeTag, TextDiff};

use crate::cards::store::{ObjectRead, read_object};
use crate::syntax_pack::PackCoverage;

pub(crate) mod syntax;

/// Maximum number of cards returned in a single `Cards` page reply.
pub const MAX_CARD_LIST_LIMIT: usize = 20;

/// Maximum Unicode scalar characters kept in a block's quote inside list replies.
pub const LIST_QUOTE_MAX_CHARS: usize = 200;

/// Maximum number of blocks in a `CardDetail` reply that carry code snippets.
pub const MAX_DETAIL_CODE_BLOCKS: usize = 20;

/// Maximum serialized JSON bytes of `DiffLine` entries per `BlockDiff` page.
pub const DIFF_PAGE_BYTES: usize = 48 * 1024;

/// Maximum serialized JSON bytes kept in a single emitted `DiffLine` before wrapping onto the next line.
const MAX_SINGLE_LINE_BYTES: usize = 16 * 1024;

/// Formats the opaque pagination cursor `<key_ms>:<card_id>` for `card`.
pub fn card_cursor(card: &Card) -> String {
    let key_ms = card.ended_ms.unwrap_or(card.started_ms);
    format!("{key_ms}:{}", card.card_id)
}

/// Pairs a list-view quote (`shown`, truncated to [`LIST_QUOTE_MAX_CHARS`]) with its full stored text (`full`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardsQuote {
    pub shown: String,
    pub full: String,
}

/// Truncates list-view fields on a card (block `quote.text` capped to 200 chars).
pub fn prepare_list_card(card: &mut Card) {
    for block in &mut card.blocks {
        if let Some(quote) = &mut block.quote {
            truncate_chars_in_place(&mut quote.text, LIST_QUOTE_MAX_CHARS);
        }
    }
}

/// Builds a `ServerMsg::Cards` reply that fits within `LINE_CAP`.
pub fn build_cards_reply(id: u64, items: Vec<Card>, next: Option<String>) -> ServerMsg {
    build_cards_reply_with_quotes(id, items, next).0
}

/// Builds a `ServerMsg::Cards` reply that fits within `LINE_CAP` along with
/// unambiguous `(shown, full)` quote pairs for the surviving reply blocks.
pub fn build_cards_reply_with_quotes(
    id: u64,
    mut items: Vec<Card>,
    mut next: Option<String>,
) -> (ServerMsg, Vec<CardsQuote>) {
    if items.len() > MAX_CARD_LIST_LIMIT {
        items.truncate(MAX_CARD_LIST_LIMIT);
        next = items.last().map(card_cursor);
    }
    let full_quotes: Vec<Vec<Option<String>>> = items
        .iter()
        .map(|card| {
            card.blocks
                .iter()
                .map(|b| b.quote.as_ref().map(|q| q.text.clone()))
                .collect()
        })
        .collect();
    for card in &mut items {
        prepare_list_card(card);
    }

    let mut msg = ServerMsg::Cards {
        id,
        items,
        next,
        translations: Vec::new(),
    };
    let finish = |reply: ServerMsg| {
        let quotes = collect_surviving_cards_quotes(&reply, &full_quotes);
        (reply, quotes)
    };
    if encode(&msg).len() <= LINE_CAP {
        return finish(msg);
    }

    // Step 1: Trim flow steps proportionally before touching blocks or dropping cards.
    shrink_cards_vec_field(&mut msg, CardTrimField::Flow);
    if encode(&msg).len() <= LINE_CAP {
        return finish(msg);
    }

    // Step 2: Trim blocks proportionally before dropping whole cards from the page.
    shrink_cards_vec_field(&mut msg, CardTrimField::Blocks);
    if encode(&msg).len() <= LINE_CAP {
        return finish(msg);
    }

    // Step 3: Truncate or clear prompts before dropping trailing cards.
    if let ServerMsg::Cards { ref mut items, .. } = msg {
        for card in items.iter_mut() {
            if truncate_chars_in_place(&mut card.prompt, LIST_QUOTE_MAX_CHARS) {
                card.prompt_truncated = true;
            }
        }
    }
    if encode(&msg).len() <= LINE_CAP {
        return finish(msg);
    }
    if let ServerMsg::Cards { ref mut items, .. } = msg {
        for card in items.iter_mut() {
            if !card.prompt.is_empty() {
                card.prompt.clear();
                card.prompt_truncated = true;
            }
        }
    }
    if encode(&msg).len() <= LINE_CAP {
        return finish(msg);
    }

    // Step 4: Drop trailing cards only while more than one card remains on the page.
    while let ServerMsg::Cards {
        items: ref mut list,
        next: ref mut cursor,
        ..
    } = msg
    {
        if list.len() <= 1 || encode_len_cards(id, list, cursor.as_deref()) <= LINE_CAP {
            break;
        }
        list.pop();
        *cursor = list.last().map(card_cursor);
    }
    if encode(&msg).len() <= LINE_CAP {
        return finish(msg);
    }

    // Step 5: Never silently drop the last remaining card; collapse oversized metadata fields.
    if let ServerMsg::Cards { ref mut items, .. } = msg
        && let Some(card) = items.first_mut()
    {
        card.main_root = None;
        card.branch = None;
        card.parent_card_id = None;
    }
    if encode(&msg).len() > LINE_CAP
        && let ServerMsg::Cards { ref mut items, .. } = msg
        && let Some(card) = items.first_mut()
    {
        truncate_chars_in_place(&mut card.root, LIST_QUOTE_MAX_CHARS);
        truncate_chars_in_place(&mut card.session_id, LIST_QUOTE_MAX_CHARS);
        truncate_chars_in_place(&mut card.agent_id, LIST_QUOTE_MAX_CHARS);
        truncate_chars_in_place(&mut card.agent_type, LIST_QUOTE_MAX_CHARS);
    }
    if encode(&msg).len() > LINE_CAP
        && let ServerMsg::Cards { ref mut items, .. } = msg
        && let Some(card) = items.first_mut()
    {
        card.root.clear();
        card.coverage.reasons.clear();
        truncate_chars_in_place(&mut card.card_id, LIST_QUOTE_MAX_CHARS);
        truncate_chars_in_place(&mut card.repo_id, LIST_QUOTE_MAX_CHARS);
    }
    finish(msg)
}

/// Collects `(shown, full)` pairs for surviving blocks in `msg`, omitting any
/// `shown` text produced by two different `full` quotes in the reply.
fn collect_surviving_cards_quotes(
    msg: &ServerMsg,
    full_quotes: &[Vec<Option<String>>],
) -> Vec<CardsQuote> {
    let ServerMsg::Cards { items, .. } = msg else {
        return Vec::new();
    };
    let mut order: Vec<String> = Vec::new();
    let mut by_shown: HashMap<String, Option<String>> = HashMap::new();
    for (card_idx, card) in items.iter().enumerate() {
        let card_full = &full_quotes[card_idx];
        for (block_idx, block) in card.blocks.iter().enumerate() {
            let Some(quote) = &block.quote else {
                continue;
            };
            let Some(full) = card_full[block_idx].as_deref() else {
                continue;
            };
            match by_shown.get_mut(&quote.text) {
                None => {
                    order.push(quote.text.clone());
                    by_shown.insert(quote.text.clone(), Some(full.to_string()));
                }
                Some(slot) => {
                    if let Some(prev_full) = slot
                        && prev_full != full
                    {
                        *slot = None;
                    }
                }
            }
        }
    }
    order
        .into_iter()
        .filter_map(|shown| {
            by_shown
                .remove(&shown)
                .flatten()
                .map(|full| CardsQuote { shown, full })
        })
        .collect()
}

#[derive(Clone, Copy)]
enum CardTrimField {
    Flow,
    Blocks,
}

fn encode_len_cards(id: u64, items: &[Card], next: Option<&str>) -> usize {
    let probe = ServerMsg::Cards {
        id,
        items: items.to_vec(),
        next: next.map(str::to_string),
        translations: Vec::new(),
    };
    encode(&probe).len()
}

fn shrink_cards_vec_field(msg: &mut ServerMsg, field: CardTrimField) {
    let ServerMsg::Cards {
        id, items, next, ..
    } = msg
    else {
        unreachable!();
    };
    enum Saved {
        Flow(Vec<Vec<rocky_proto::cards::FlowStep>>, Vec<u32>),
        Blocks(Vec<Vec<Block>>, Vec<u32>),
    }
    let (max_len, saved) = match field {
        CardTrimField::Flow => {
            let max_len = items.iter().map(|c| c.flow.len()).max().unwrap_or(0);
            if max_len == 0 {
                return;
            }
            let flows: Vec<_> = items
                .iter_mut()
                .map(|c| std::mem::take(&mut c.flow))
                .collect();
            let base_more: Vec<u32> = items.iter().map(|c| c.flow_more).collect();
            for (c, orig) in items.iter_mut().zip(&flows) {
                c.flow_more = c
                    .flow_more
                    .saturating_add(u32::try_from(orig.len()).unwrap_or(u32::MAX));
            }
            (max_len, Saved::Flow(flows, base_more))
        }
        CardTrimField::Blocks => {
            let max_len = items.iter().map(|c| c.blocks.len()).max().unwrap_or(0);
            if max_len == 0 {
                return;
            }
            let blks: Vec<_> = items
                .iter_mut()
                .map(|c| std::mem::take(&mut c.blocks))
                .collect();
            let base_more: Vec<u32> = items.iter().map(|c| c.more_count).collect();
            for (c, orig) in items.iter_mut().zip(&blks) {
                c.more_count = c
                    .more_count
                    .saturating_add(u32::try_from(orig.len()).unwrap_or(u32::MAX));
            }
            (max_len, Saved::Blocks(blks, base_more))
        }
    };

    if encode_len_cards(*id, items, next.as_deref()) > LINE_CAP {
        return;
    }

    let apply_cap = |cards: &mut [Card], saved: &Saved, cap: usize| match saved {
        Saved::Flow(flows, base_more) => {
            for ((card, orig), &base) in cards.iter_mut().zip(flows).zip(base_more) {
                let keep = orig.len().min(cap);
                card.flow = orig[..keep].to_vec();
                card.flow_more =
                    base.saturating_add(u32::try_from(orig.len() - keep).unwrap_or(u32::MAX));
            }
        }
        Saved::Blocks(blks, base_more) => {
            for ((card, orig), &base) in cards.iter_mut().zip(blks).zip(base_more) {
                let keep = orig.len().min(cap);
                card.blocks = orig[..keep].to_vec();
                card.more_count =
                    base.saturating_add(u32::try_from(orig.len() - keep).unwrap_or(u32::MAX));
            }
        }
    };

    let mut lo = 0usize;
    let mut hi = max_len;
    while lo < hi {
        let mid = lo + (hi - lo).div_ceil(2);
        apply_cap(items, &saved, mid);
        if encode_len_cards(*id, items, next.as_deref()) <= LINE_CAP {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    apply_cap(items, &saved, lo);
}

/// Builds a live `ServerMsg::Card` broadcast message that fits within `LINE_CAP`,
/// or `None` when the remaining metadata still exceeds `LINE_CAP`.
pub fn build_card_broadcast(mut item: Card) -> Option<ServerMsg> {
    prepare_list_card(&mut item);
    let mut msg = ServerMsg::Card { item };
    shrink_card_msg(&mut msg).then_some(msg)
}

/// Returns true when `card.root` is non-empty and canonicalizes to a root in `owned_roots`.
pub fn is_card_root_owned(card: &Card, owned_roots: &BTreeSet<String>) -> bool {
    let trimmed = card.root.trim();
    if trimmed.is_empty() {
        return false;
    }
    let card_canon = canonical_path(trimmed, cfg!(windows));
    owned_roots
        .iter()
        .any(|root| canonical_path(root, cfg!(windows)) == card_canon)
}

/// Builds a `ServerMsg::CardDetail` reply for a card whose repo is not capture-owned,
/// keeping block metadata without code snippets and marking `CoverageReason::CaptureOff`.
pub fn build_card_detail_unowned(id: u64, card: &Card) -> ServerMsg {
    let mut reply_card = card.clone();
    let mut reasons: BTreeSet<CoverageReason> =
        reply_card.coverage.reasons.iter().copied().collect();
    reasons.insert(CoverageReason::CaptureOff);
    reply_card.coverage.reasons = reasons.into_iter().collect();
    reply_card.coverage.state = CoverageState::Partial;

    let mut msg = ServerMsg::CardDetail {
        id,
        card: reply_card,
        snippets: Vec::new(),
        translations: Vec::new(),
        pending: Vec::new(),
    };
    if shrink_card_msg(&mut msg) {
        msg
    } else {
        error_ack(id, "too_large")
    }
}

/// Builds a `ServerMsg::CardDetail` reply reading Listening objects from `home`.
pub fn build_card_detail(id: u64, card: &Card, home: &Path) -> ServerMsg {
    let store_dir = card_store_dir(card, home);
    build_card_detail_with(id, card, |sha| match store_dir.as_deref() {
        Some(dir) => read_object(dir, sha),
        None => ObjectRead::Missing,
    })
}

/// Testable core of [`build_card_detail`] taking an explicit object reader.
pub fn build_card_detail_with<F>(id: u64, card: &Card, mut read_obj: F) -> ServerMsg
where
    F: FnMut(&str) -> ObjectRead,
{
    let selected: Vec<usize> = card
        .blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| block_is_codable(b))
        .take(MAX_DETAIL_CODE_BLOCKS)
        .map(|(idx, _)| idx)
        .collect();

    // Cache every object read by SHA so files edited across multiple blocks are read once.
    let mut objects: HashMap<String, ObjectRead> = HashMap::new();
    for &idx in &selected {
        let b = &card.blocks[idx];
        for sha in [&b.before, &b.after].into_iter().flatten() {
            if !objects.contains_key(sha) {
                objects.insert(sha.clone(), read_obj(sha));
            }
        }
    }

    // Group valid selected blocks by (path, before, after, absent flags) so `rocky_facts::snippets`
    // runs once per distinct file version pair while failed reads suppress snippets and update coverage.
    type GroupKey<'a> = (&'a str, Option<&'a str>, Option<&'a str>, bool, bool);
    let mut group_order: Vec<(GroupKey<'_>, Vec<usize>)> = Vec::new();
    let mut group_index: HashMap<GroupKey<'_>, usize> = HashMap::new();
    let mut extra_reasons: BTreeSet<CoverageReason> = BTreeSet::new();

    for &idx in &selected {
        let b = &card.blocks[idx];
        let is_new = b.labels.iter().any(|l| matches!(l, Label::FileNew {}));
        let is_deleted = b.labels.iter().any(|l| matches!(l, Label::FileDeleted {}));
        let before_res = resolve_checked_side(b.before.as_deref(), is_new, &objects);
        let after_res = resolve_checked_side(b.after.as_deref(), is_deleted, &objects);

        let mut failed = false;
        for res in [&before_res, &after_res] {
            match res {
                SideResolution::Side(_) => {}
                SideResolution::MissingOrInvalid => {
                    extra_reasons.insert(CoverageReason::CaptureOff);
                    failed = true;
                }
                SideResolution::TooLarge => {
                    extra_reasons.insert(CoverageReason::TooLarge);
                    failed = true;
                }
            }
        }
        if failed {
            continue;
        }

        let (SideResolution::Side(before_side), SideResolution::Side(after_side)) =
            (before_res, after_res)
        else {
            unreachable!();
        };
        if !matches!(before_side, Side::Text(_)) && !matches!(after_side, Side::Text(_)) {
            continue;
        }

        let key: GroupKey<'_> = (
            b.path.as_str(),
            b.before.as_deref(),
            b.after.as_deref(),
            b.before.is_none() && is_new,
            b.after.is_none() && is_deleted,
        );
        if let Some(&pos) = group_index.get(&key) {
            group_order[pos].1.push(idx);
        } else {
            let pos = group_order.len();
            group_index.insert(key, pos);
            group_order.push((key, vec![idx]));
        }
    }

    let mut per_block: Vec<Option<BlockSnippet>> = vec![None; card.blocks.len()];
    for ((path, before_sha, after_sha, before_absent, after_absent), block_indices) in group_order {
        let SideResolution::Side(before_side) =
            resolve_checked_side(before_sha, before_absent, &objects)
        else {
            unreachable!();
        };
        let SideResolution::Side(after_side) =
            resolve_checked_side(after_sha, after_absent, &objects)
        else {
            unreachable!();
        };

        let converted_syms: Vec<Option<FactSymbol>> = block_indices
            .iter()
            .map(|&i| card.blocks[i].symbol.as_ref().map(to_fact_symbol))
            .collect();
        let sym_refs: Vec<Option<&FactSymbol>> =
            converted_syms.iter().map(|s| s.as_ref()).collect();

        let rendered = snippets(
            &FileInput {
                path,
                before: before_side,
                after: after_side,
            },
            &sym_refs,
        );

        for (block_idx, lines) in block_indices.into_iter().zip(rendered) {
            if lines.is_empty() {
                continue;
            }
            per_block[block_idx] = Some(BlockSnippet {
                seq: card.blocks[block_idx].seq,
                lines: lines.into_iter().map(to_wire_snippet_line).collect(),
            });
        }
    }

    let mut reply_card = card.clone();
    if !extra_reasons.is_empty() {
        let mut all_reasons: BTreeSet<CoverageReason> =
            reply_card.coverage.reasons.iter().copied().collect();
        all_reasons.extend(extra_reasons);
        reply_card.coverage.reasons = all_reasons.into_iter().collect();
        reply_card.coverage.state = CoverageState::Partial;
    }

    let snippets: Vec<BlockSnippet> = per_block.into_iter().flatten().collect();
    let mut msg = ServerMsg::CardDetail {
        id,
        card: reply_card,
        snippets,
        translations: Vec::new(),
        pending: Vec::new(),
    };
    if shrink_card_msg(&mut msg) {
        msg
    } else {
        error_ack(id, "too_large")
    }
}

/// Builds a paged `ServerMsg::BlockDiff` reply reading Listening objects from `home`.
pub fn build_block_diff(
    id: u64,
    card: &Card,
    seq: u32,
    page: u32,
    home: &Path,
    syntax_notes: bool,
    coverage: PackCoverage,
) -> ServerMsg {
    match build_block_diff_pages(card, seq, home, syntax_notes, coverage) {
        Some(pages_vec) => build_block_diff_page_reply(id, &pages_vec, page),
        None => missing_diff(id),
    }
}

/// Builds all paginated `DiffLine` pages for a block, reading Listening objects from `home`.
/// Returns `None` when the block is missing, unrecorded, or either object cannot be read.
pub fn build_block_diff_pages(
    card: &Card,
    seq: u32,
    home: &Path,
    syntax_notes: bool,
    coverage: PackCoverage,
) -> Option<Vec<Vec<DiffLine>>> {
    let store_dir = card_store_dir(card, home);
    build_block_diff_pages_with(card, seq, syntax_notes, coverage, |sha| {
        match store_dir.as_deref() {
            Some(dir) => read_object(dir, sha),
            None => ObjectRead::Missing,
        }
    })
}

/// Testable core of [`build_block_diff`] taking an explicit object reader.
pub fn build_block_diff_with<F>(
    id: u64,
    card: &Card,
    seq: u32,
    page: u32,
    syntax_notes: bool,
    coverage: PackCoverage,
    read_obj: F,
) -> ServerMsg
where
    F: FnMut(&str) -> ObjectRead,
{
    match build_block_diff_pages_with(card, seq, syntax_notes, coverage, read_obj) {
        Some(pages_vec) => build_block_diff_page_reply(id, &pages_vec, page),
        None => missing_diff(id),
    }
}

/// Builds all paginated `DiffLine` pages for a block using an explicit object reader.
/// Returns `None` when the block is missing, unrecorded, or either object cannot be read.
pub fn build_block_diff_pages_with<F>(
    card: &Card,
    seq: u32,
    syntax_notes: bool,
    coverage: PackCoverage,
    mut read_obj: F,
) -> Option<Vec<Vec<DiffLine>>>
where
    F: FnMut(&str) -> ObjectRead,
{
    let block = card.blocks.iter().find(|b| b.seq == seq)?;
    if !block.recorded {
        return None;
    }

    let is_new = block.labels.iter().any(|l| matches!(l, Label::FileNew {}));
    let is_deleted = block
        .labels
        .iter()
        .any(|l| matches!(l, Label::FileDeleted {}));

    let before_text = resolve_diff_text(block.before.as_deref(), is_new, &mut read_obj)?;
    let after_text = resolve_diff_text(block.after.as_deref(), is_deleted, &mut read_obj)?;

    let before_norm = before_text.replace("\r\n", "\n");
    let after_norm = after_text.replace("\r\n", "\n");
    let diff = TextDiff::from_lines(&before_norm, &after_norm);

    let mut annotated = if syntax_notes {
        let covered = |lang| coverage.covers(lang);
        let skip = |concept: u8, _text: &str| !coverage.covers_concept(concept);
        syntax::annotated_rows(
            &block.path,
            &before_norm,
            &after_norm,
            &diff,
            &covered,
            &skip,
        )
    } else {
        HashMap::new()
    };
    let mut all_lines = Vec::new();
    for change in diff.iter_all_changes() {
        let kind = match change.tag() {
            ChangeTag::Equal => DiffLineKind::Context,
            ChangeTag::Insert => DiffLineKind::Added,
            ChangeTag::Delete => DiffLineKind::Removed,
        };
        let raw = change.as_str().unwrap_or_default();
        let line_text = raw.strip_suffix('\n').unwrap_or(raw);
        if kind == DiffLineKind::Added
            && let Some(chunks) = change
                .new_index()
                .and_then(|index| annotated.remove(&index))
        {
            all_lines.extend(chunks);
        } else {
            push_chunked_diff_lines(&mut all_lines, kind, line_text);
        }
    }

    Some(paginate_diff_lines(all_lines))
}

/// Assembles a `ServerMsg::BlockDiff` reply for `page` from pre-paginated diff pages
/// and enforces `LINE_CAP`.
pub fn build_block_diff_page_reply(id: u64, pages_vec: &[Vec<DiffLine>], page: u32) -> ServerMsg {
    let total_pages = u32::try_from(pages_vec.len()).unwrap_or(u32::MAX);
    let lines = pages_vec.get(page as usize).cloned().unwrap_or_default();

    let msg = ServerMsg::BlockDiff {
        id,
        lines,
        page,
        pages: total_pages,
        missing: false,
    };
    if encode(&msg).len() > LINE_CAP {
        return error_ack(id, "too_large");
    }
    msg
}

fn error_ack(id: u64, code: &str) -> ServerMsg {
    ServerMsg::Ack {
        id,
        ok: false,
        error: Some(code.to_string()),
        cleanup_errors: 0,
        notes: Vec::new(),
    }
}

pub fn missing_diff(id: u64) -> ServerMsg {
    ServerMsg::BlockDiff {
        id,
        lines: Vec::new(),
        page: 0,
        pages: 0,
        missing: true,
    }
}

fn card_store_dir(card: &Card, home: &Path) -> Option<PathBuf> {
    if card.root.is_empty() {
        return None;
    }
    let rid = repo_id(&card.root, cfg!(windows));
    Some(listening_store_dir(home, &rid))
}

fn block_is_codable(block: &Block) -> bool {
    block.recorded && (block.before.is_some() || block.after.is_some())
}

fn msg_card_mut(msg: &mut ServerMsg) -> &mut Card {
    match msg {
        ServerMsg::Card { item } => item,
        ServerMsg::CardDetail { card, .. } => card,
        _ => unreachable!(),
    }
}

fn shrink_card_msg(msg: &mut ServerMsg) -> bool {
    if encode(msg).len() <= LINE_CAP {
        return true;
    }

    // Step 1: Trim flow steps first (preserving blocks and code snippets when flow causes overflow).
    let (saved_flow, base_flow_more) = {
        let card = msg_card_mut(msg);
        (std::mem::take(&mut card.flow), card.flow_more)
    };
    if !saved_flow.is_empty() {
        let orig_len = saved_flow.len();
        msg_card_mut(msg).flow_more =
            base_flow_more.saturating_add(u32::try_from(orig_len).unwrap_or(u32::MAX));
        if encode(msg).len() <= LINE_CAP {
            let mut lo = 0usize;
            let mut hi = orig_len;
            while lo < hi {
                let mid = lo + (hi - lo).div_ceil(2);
                let card = msg_card_mut(msg);
                card.flow = saved_flow[..mid].to_vec();
                card.flow_more = base_flow_more
                    .saturating_add(u32::try_from(orig_len - mid).unwrap_or(u32::MAX));
                if encode(msg).len() <= LINE_CAP {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            let card = msg_card_mut(msg);
            card.flow = saved_flow[..lo].to_vec();
            card.flow_more =
                base_flow_more.saturating_add(u32::try_from(orig_len - lo).unwrap_or(u32::MAX));
            return true;
        }
    }

    // Step 2: Trim detail snippets before dropping block summaries.
    if matches!(msg, ServerMsg::CardDetail { .. }) {
        loop {
            let popped = {
                let ServerMsg::CardDetail { snippets, .. } = msg else {
                    unreachable!();
                };
                snippets.pop()
            };
            if popped.is_none() {
                break;
            }
            if encode(msg).len() <= LINE_CAP {
                return true;
            }
        }
    }

    // Step 3: Trim blocks, tracking dropped items in `more_count`.
    loop {
        let popped = msg_card_mut(msg).blocks.pop();
        if popped.is_none() {
            break;
        }
        let card = msg_card_mut(msg);
        card.more_count = card.more_count.saturating_add(1);
        if encode(msg).len() <= LINE_CAP {
            return true;
        }
    }

    // Step 4: Truncate prompt to list-quote bound as last resort.
    {
        let card = msg_card_mut(msg);
        if truncate_chars_in_place(&mut card.prompt, LIST_QUOTE_MAX_CHARS) {
            card.prompt_truncated = true;
        }
    }
    encode(msg).len() <= LINE_CAP
}

enum SideResolution<'a> {
    Side(Side<'a>),
    MissingOrInvalid,
    TooLarge,
}

fn resolve_checked_side<'a>(
    sha: Option<&str>,
    absent_allowed: bool,
    objects: &'a HashMap<String, ObjectRead>,
) -> SideResolution<'a> {
    match sha {
        Some(hash) => match objects.get(hash) {
            Some(ObjectRead::Text(text)) => SideResolution::Side(Side::Text(text.as_str())),
            Some(ObjectRead::TooLarge) => SideResolution::TooLarge,
            Some(ObjectRead::Missing | ObjectRead::Invalid) | None => {
                SideResolution::MissingOrInvalid
            }
        },
        None => {
            if absent_allowed {
                SideResolution::Side(Side::Absent)
            } else {
                SideResolution::Side(Side::Unknown)
            }
        }
    }
}

fn resolve_diff_text<F>(sha: Option<&str>, absent_allowed: bool, read_obj: &mut F) -> Option<String>
where
    F: FnMut(&str) -> ObjectRead,
{
    match sha {
        Some(hash) => match read_obj(hash) {
            ObjectRead::Text(text) => Some(text),
            ObjectRead::Missing | ObjectRead::TooLarge | ObjectRead::Invalid => None,
        },
        None => absent_allowed.then(String::new),
    }
}

fn to_fact_symbol(sym: &BlockSymbol) -> FactSymbol {
    FactSymbol {
        kind: match sym.kind {
            ProtoSymbolKind::Function => FactSymbolKind::Function,
            ProtoSymbolKind::Method => FactSymbolKind::Method,
            ProtoSymbolKind::Class => FactSymbolKind::Class,
            ProtoSymbolKind::Struct => FactSymbolKind::Struct,
            ProtoSymbolKind::Enum => FactSymbolKind::Enum,
            ProtoSymbolKind::Trait => FactSymbolKind::Trait,
            ProtoSymbolKind::Interface => FactSymbolKind::Interface,
            ProtoSymbolKind::Type => FactSymbolKind::Type,
            ProtoSymbolKind::Const => FactSymbolKind::Const,
            ProtoSymbolKind::Test => FactSymbolKind::Test,
            ProtoSymbolKind::Key => FactSymbolKind::Key,
        },
        name: sym.name.clone(),
        container: sym.container.clone(),
        exported: sym.exported,
        nth: sym.nth,
    }
}

fn to_wire_snippet_line(line: FactSnippetLine) -> SnippetLine {
    match line {
        FactSnippetLine::Context { text } => SnippetLine::Context { text },
        FactSnippetLine::Added { text } => SnippetLine::Added { text },
        FactSnippetLine::Removed { text } => SnippetLine::Removed { text },
        FactSnippetLine::Fold { lines } => SnippetLine::Fold { lines },
        FactSnippetLine::More { lines } => SnippetLine::More { lines },
    }
}

fn truncate_chars_in_place(text: &mut String, max_chars: usize) -> bool {
    if let Some((byte_idx, _)) = text.char_indices().nth(max_chars) {
        text.truncate(byte_idx);
        true
    } else {
        false
    }
}

struct CountingWriter(usize);

impl std::io::Write for CountingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn diff_line_json_bytes(line: &DiffLine) -> Option<usize> {
    let mut counter = CountingWriter(0);
    serde_json::to_writer(&mut counter, line).ok()?;
    Some(counter.0)
}

fn json_escaped_char_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        c if (c as u32) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

fn diff_line_wrapper_bytes(kind: DiffLineKind) -> usize {
    match kind {
        DiffLineKind::Context => r#"{"kind":"context","text":""}"#.len(),
        DiffLineKind::Added => r#"{"kind":"added","text":""}"#.len(),
        DiffLineKind::Removed => r#"{"kind":"removed","text":""}"#.len(),
    }
}

fn push_chunked_diff_lines(out: &mut Vec<DiffLine>, kind: DiffLineKind, text: &str) {
    let limit = MAX_SINGLE_LINE_BYTES.min(DIFF_PAGE_BYTES - 2);
    push_chunked_diff_lines_with_limit(out, kind, text, limit);
}

fn push_chunked_diff_lines_with_limit(
    out: &mut Vec<DiffLine>,
    kind: DiffLineKind,
    mut text: &str,
    max_elem_bytes: usize,
) {
    let wrapper = diff_line_wrapper_bytes(kind);
    let exact_total = wrapper + text.chars().map(json_escaped_char_len).sum::<usize>();
    if exact_total <= max_elem_bytes {
        out.push(DiffLine {
            syntax_notes: Vec::new(),
            kind,
            text: text.to_string(),
        });
        return;
    }

    while !text.is_empty() {
        let mut acc = wrapper;
        let mut split_at = 0usize;
        for (idx, ch) in text.char_indices() {
            let next = acc + json_escaped_char_len(ch);
            if next > max_elem_bytes && split_at > 0 {
                break;
            }
            acc = next;
            split_at = idx + ch.len_utf8();
        }
        if split_at == 0 {
            split_at = text.chars().next().map(char::len_utf8).unwrap_or(0);
        }

        out.push(DiffLine {
            syntax_notes: Vec::new(),
            kind,
            text: text[..split_at].to_string(),
        });
        text = &text[split_at..];
    }
}

fn push_paged_diff_line(
    pages: &mut Vec<Vec<DiffLine>>,
    cur: &mut Vec<DiffLine>,
    cur_bytes: &mut usize,
    line: DiffLine,
    elem_bytes: usize,
) {
    let sep = usize::from(!cur.is_empty());
    if !cur.is_empty() && *cur_bytes + sep + elem_bytes > DIFF_PAGE_BYTES {
        pages.push(std::mem::take(cur));
        *cur_bytes = 2 + elem_bytes;
        cur.push(line);
    } else {
        *cur_bytes += sep + elem_bytes;
        cur.push(line);
    }
}

fn paginate_diff_lines(all_lines: Vec<DiffLine>) -> Vec<Vec<DiffLine>> {
    if all_lines.is_empty() {
        return vec![Vec::new()];
    }
    let max_elem_bytes = DIFF_PAGE_BYTES - 2;
    let mut pages = Vec::new();
    let mut cur: Vec<DiffLine> = Vec::new();
    let mut cur_bytes = 2usize; // JSON array `[` + `]`
    let mut overflow_chunks = Vec::new();

    for line in all_lines {
        let elem_bytes = diff_line_json_bytes(&line).unwrap_or(usize::MAX);
        if elem_bytes <= max_elem_bytes {
            push_paged_diff_line(&mut pages, &mut cur, &mut cur_bytes, line, elem_bytes);
        } else {
            overflow_chunks.clear();
            push_chunked_diff_lines_with_limit(
                &mut overflow_chunks,
                line.kind,
                &line.text,
                max_elem_bytes,
            );
            for chunk in overflow_chunks.drain(..) {
                let chunk_bytes = diff_line_json_bytes(&chunk).unwrap_or(0);
                push_paged_diff_line(&mut pages, &mut cur, &mut cur_bytes, chunk, chunk_bytes);
            }
        }
    }
    if !cur.is_empty() {
        pages.push(cur);
    }
    pages
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use rocky_proto::cards::{
        Block, BlockSymbol, BlockVia, CARD_VERSION, Card, CardStatus, Coverage, CoverageReason,
        CoverageState, FlowKind, FlowStep, Importance, Label, Quote, SymbolKind,
    };
    use rocky_proto::pipe::{LINE_CAP, ServerMsg, encode};

    use super::*;

    fn syntax_review_lines(before: &str, after: &str) -> Vec<DiffLine> {
        let card = test_card(
            "syntax-review",
            vec![test_block(
                1,
                "case.ts",
                None,
                Some("old"),
                Some("new"),
                true,
            )],
        );
        let page = |index| {
            build_block_diff_with(1, &card, 1, index, true, PackCoverage::all(), |sha| {
                ObjectRead::Text(if sha == "old" { before } else { after }.into())
            })
        };
        let ServerMsg::BlockDiff { pages, .. } = page(0) else {
            panic!("expected diff")
        };
        (0..pages)
            .flat_map(|index| {
                let wire = encode(&page(index));
                let ServerMsg::BlockDiff { lines, .. } = rocky_proto::pipe::decode(&wire).unwrap()
                else {
                    panic!("expected diff")
                };
                assert!(serde_json::to_vec(&lines).unwrap().len() <= DIFF_PAGE_BYTES);
                assert!(
                    lines.iter().all(
                        |line| serde_json::to_vec(line).unwrap().len() <= MAX_SINGLE_LINE_BYTES
                    )
                );
                lines
            })
            .collect()
    }

    fn syntax_review_notes(lines: &[DiffLine]) -> Vec<(&str, rocky_facts::SyntaxConceptId, &str)> {
        lines
            .iter()
            .flat_map(|row| {
                row.syntax_notes.iter().map(|note| {
                    let [start, end] = note.span;
                    assert_eq!(row.kind, DiffLineKind::Added);
                    (
                        row.text.as_str(),
                        rocky_facts::SyntaxConceptId::from_wire_id(note.concept).unwrap(),
                        &row.text[start as usize..end as usize],
                    )
                })
            })
            .collect()
    }

    fn stored_syntax_rows(before: &str, after: &str) -> Vec<DiffLine> {
        let home = tempfile::tempdir().unwrap();
        let old = "a".repeat(64);
        let new = "b".repeat(64);
        let card = test_card(
            "syntax-review",
            vec![test_block(1, "case.ts", None, Some(&old), Some(&new), true)],
        );
        let objects = card_store_dir(&card, home.path()).unwrap().join("objects");
        std::fs::create_dir_all(&objects).unwrap();
        std::fs::write(objects.join(old), before).unwrap();
        std::fs::write(objects.join(new), after).unwrap();
        let page = build_block_diff(1, &card, 1, 0, home.path(), true, PackCoverage::all());
        let ServerMsg::BlockDiff {
            lines,
            missing: false,
            pages: 1,
            ..
        } = rocky_proto::pipe::decode(&encode(&page)).unwrap()
        else {
            panic!("expected the stored diff");
        };
        lines
    }

    #[test]
    fn syntax_followup_unterminated_move_leaves_the_note_on_the_introduction() {
        let middle = "const a = 1;\nconst b = 2;\nconst c = 3;\n";
        let before = format!("{middle}const x = inp?.foo;");
        let after = format!("const x = inp?.foo;\nconst ý = other?.foo;\n{middle}");
        assert_optional_chain(
            &stored_syntax_rows(&before, &after),
            "const ý = other?.foo;",
            [16, 18],
        );
        let before = format!("const x = inp?.foo;\n{middle}");
        let after = format!("{middle}const ý = other?.foo;\nconst x = inp?.foo;");
        assert_optional_chain(
            &stored_syntax_rows(&before, &after),
            "const ý = other?.foo;",
            [16, 18],
        );
    }

    #[test]
    fn syntax_followup_moves_compare_parsed_comment_and_literal_context() {
        use rocky_facts::SyntaxConceptId::{NullishCoalescing, OptionalChaining};
        let row = "const x = inp?.foo;";
        let moved = "const moved = old?.foo;";
        let middle = "const a = 1;\nconst kept = same?.value;\nconst c = 3;\n";
        for (open, close) in [("/*", "*/"), ("const message = `", "`;")] {
            let before = format!("{open}\n{row}\n{close}\n{moved}\n{middle}");
            let after = format!(
                "{open}\nplaceholder\n{close}\n{middle}{moved}\n{row}\nconst z = val ?? fallback;\n"
            );
            let diff = stored_syntax_rows(&before, &after);
            assert_eq!(
                syntax_review_notes(&diff),
                [
                    (row, OptionalChaining, "?."),
                    ("const z = val ?? fallback;", NullishCoalescing, "??")
                ]
            );
            let x = diff
                .iter()
                .find(|line| line.text == row && line.kind == DiffLineKind::Added)
                .unwrap();
            assert_eq!(x.syntax_notes[0].span, [13, 15]);

            let before = format!("{row}\n{middle}{open}\nplaceholder\n{close}\n");
            let after = format!("const y = other?.foo;\n{middle}{open}\n{row}\n{close}\n");
            assert_optional_chain(
                &stored_syntax_rows(&before, &after),
                "const y = other?.foo;",
                [15, 17],
            );
        }
    }

    #[test]
    fn syntax_final_review_moved_row_does_not_spend_the_hunk_budget() {
        let before = "const x = input?.value;\nconst a = 1;\nconst b = 2;\nconst c = 3;\n";
        let moved = "const a = 1;\nconst b = 2;\nconst c = 3;\nconst x = input?.value;\n";
        assert!(syntax_review_notes(&syntax_review_lines(before, moved)).is_empty());
        let after = format!("{moved}const y = other?.value;\n");
        assert_optional_chain(
            &syntax_review_lines(before, &after),
            "const y = other?.value;",
            [15, 17],
        );
        let replacement = format!("const z = added?.value;\n{moved}");
        assert_optional_chain(
            &syntax_review_lines(before, &replacement),
            "const z = added?.value;",
            [15, 17],
        );
        let middle: String = (0..12).map(|i| format!("const a{i} = {i};\n")).collect();
        assert_optional_chain(
            &syntax_review_lines(
                &format!("const x = input?.value;\n{middle}"),
                &format!("{middle}const x = input?.value;\n"),
            ),
            "const x = input?.value;",
            [15, 17],
        );
    }

    #[test]
    fn syntax_review_round5_reordered_calls_keep_the_third_callee_edit() {
        let before = "first(a);\nsecond(b);\napi.emit(c);\n";
        let after = "second(\n  b\n);\nfirst(\n  a\n);\napi?.emit(\n  c\n);\n";
        assert_optional_chain(&syntax_review_lines(before, after), "api?.emit(", [3, 5]);
    }

    #[test]
    fn syntax_review_round5_reordered_exact_pairs_stay_reserved() {
        use rocky_facts::SyntaxConceptId::{NullishCoalescing, OptionalChaining};
        let before = "api?.emit(a);\nsecond(b?.leaf);\napi.emit(c);\n";
        let layout = "second(\n  b?.leaf\n);\napi?.emit(\n  a\n);\napi.emit(\n  c\n);\n";
        assert!(syntax_review_notes(&syntax_review_lines(before, layout)).is_empty());

        let after =
            "second(\n  b?.leaf ?? fallback\n);\napi?.emit(\n  a\n);\napi.emit?.(\n  c\n);\n";
        let rows = syntax_review_lines(before, after);
        assert_eq!(
            syntax_review_notes(&rows),
            [
                ("  b?.leaf ?? fallback", NullishCoalescing, "??"),
                ("api.emit?.(", OptionalChaining, "?."),
            ]
        );
        let callee = rows.iter().find(|row| row.text == "api.emit?.(").unwrap();
        assert_eq!(callee.syntax_notes[0].span, [8, 10]);
    }

    #[test]
    fn syntax_review_round5_reordered_calls_leave_duplicate_targets_unpaired() {
        let before = "first(a);\nsecond(b);\napi.emit(c);\n";
        let after = "second(\n  b\n);\nfirst(\n  a\n);\napi?.emit(\n  c\n);\n";
        let duplicate_before = format!("{before}api.emit(d);\n");
        let duplicate_after = format!("{after}api.emit?.(\n  d\n);\n");
        for (before, after) in [
            (duplicate_before.as_str(), after),
            (before, duplicate_after.as_str()),
        ] {
            assert!(syntax_review_notes(&syntax_review_lines(before, after)).is_empty());
        }
    }

    #[test]
    fn syntax_review_round5_ordered_gaps_match_targets_independently() {
        let before = "api.emit(a?.x);\nmiddle(m);\napi.emit(b);\n";
        let after = "api?.emit(\n  a?.x\n);\nmiddle(\n  m\n);\napi.emit?.(\n  b\n);\n";
        assert_optional_chain(&syntax_review_lines(before, after), "api?.emit(", [3, 5]);
    }

    #[test]
    fn syntax_review_round4_retained_selector_does_not_take_the_note() {
        let single = "api.channel?.emit(value)\n";
        let split = "api.channel?.emit(\n  value\n)\n";
        for (before, after, row) in [
            (
                single,
                "api?.channel?.emit(\n  value\n)\n",
                "api?.channel?.emit(",
            ),
            (
                split,
                "api?.channel?.emit(value)\n",
                "api?.channel?.emit(value)",
            ),
        ] {
            let rows = syntax_review_lines(before, after);
            assert_optional_chain(&rows, row, [3, 5]);
        }
        for (before, after) in [(single, split), (split, single)] {
            assert!(syntax_review_notes(&syntax_review_lines(before, after)).is_empty());
        }
    }

    #[test]
    fn syntax_review_round4_exact_callees_pair_before_fallback() {
        let before = "api.emit(a);\napi?.emit(b);\n";
        let layout = "api.emit(\n  a\n);\napi?.emit(\n  b\n);\n";
        for (before, after) in [(before, layout), (layout, before)] {
            assert!(syntax_review_notes(&syntax_review_lines(before, after)).is_empty());
        }
        let after = "api.emit(\n  a?.x\n);\napi?.emit(\n  b\n);\n";
        assert_optional_chain(&syntax_review_lines(before, after), "  a?.x", [3, 5]);

        let before = "api.emit?.(a);\napi.emit(b);\n";
        let after = "api.emit?.(\n  a\n);\napi.emit(\n  b?.x\n);\n";
        assert_optional_chain(&syntax_review_lines(before, after), "  b?.x", [3, 5]);

        let before = "api.emit(a);\napi?.emit(b);\n";
        let after = "api.emit?.(\n  a\n);\napi?.emit(\n  b\n);\n";
        assert_optional_chain(&syntax_review_lines(before, after), "api.emit?.(", [8, 10]);
    }

    #[test]
    fn syntax_review_round4_computed_key_uses_parsed_statement_boundaries() {
        let before = "const v = { [(() => { return 'key' })()]: a?.b };\n";
        let after = "const v = { [(() => { return\n'key' })()]: a?.b };\n";
        assert_optional_chain(
            &syntax_review_lines(before, after),
            "'key' })()]: a?.b };",
            [14, 16],
        );

        let layout =
            "const v = { [(() => { /* comment */\n return /* comment */ 'key' })()]: a?.b };\n";
        for (before, after) in [(before, layout), (layout, before)] {
            assert!(syntax_review_notes(&syntax_review_lines(before, after)).is_empty());
        }
    }

    fn assert_optional_chain(rows: &[DiffLine], text: &str, span: [u32; 2]) {
        use rocky_facts::SyntaxConceptId::OptionalChaining;
        assert_eq!(syntax_review_notes(rows), [(text, OptionalChaining, "?.")]);
        let row = rows
            .iter()
            .find(|row| !row.syntax_notes.is_empty())
            .unwrap();
        assert_eq!(row.syntax_notes[0].span, span, "{text}");
    }

    #[test]
    fn syntax_review_round3_shared_suffix_reserves_the_retained_expression() {
        use rocky_facts::SyntaxConceptId::OptionalChaining;
        let before = "const value = getValue()?.bar;\n";
        for (after, new_chain) in [
            (
                "const value = cond ? getValue()?.bar : other()?.bar;",
                "other()?.bar",
            ),
            (
                "const value = cond ? other()?.bar : getValue()?.bar;",
                "other()?.bar",
            ),
            (
                "const value = cond ? getValue()?.bar : getValue()?.bar;",
                "getValue()?.bar",
            ),
        ] {
            let rows = syntax_review_lines(before, &format!("{after}\n"));
            assert_eq!(
                syntax_review_notes(&rows),
                [(after, OptionalChaining, "?.")]
            );
            let row = rows
                .iter()
                .find(|row| !row.syntax_notes.is_empty())
                .unwrap();
            let expected = after.find(new_chain).unwrap() + new_chain.find("?.").unwrap();
            assert_eq!(
                row.syntax_notes[0].span,
                [expected as u32, expected as u32 + 2],
                "{after}"
            );
        }
    }

    #[test]
    fn syntax_review_round3_optional_callee_pairs_across_layouts() {
        use rocky_facts::SyntaxConceptId::OptionalChaining;
        for (before, after, changed) in [
            (
                "api.emit(value)\n",
                "api?.emit(\n  value\n)\n",
                "api?.emit(",
            ),
            (
                "api.emit(\n  value\n)\n",
                "api?.emit(value)\n",
                "api?.emit(value)",
            ),
            (
                "api.nested.emit(value)\n",
                "api?.nested.emit(\n  value\n)\n",
                "api?.nested.emit(",
            ),
            (
                "api['emit'](value)\n",
                "api?.['emit'](\n  value\n)\n",
                "api?.['emit'](",
            ),
            (
                "api.getEmitter().emit(value)\n",
                "api?.getEmitter().emit(\n  value\n)\n",
                "api?.getEmitter().emit(",
            ),
            (
                "api.emit(value?.leaf)\n",
                "api?.emit(\n  value?.leaf\n)\n",
                "api?.emit(",
            ),
        ] {
            let rows = syntax_review_lines(before, after);
            assert_eq!(
                syntax_review_notes(&rows),
                [(changed, OptionalChaining, "?.")]
            );
            let row = rows
                .iter()
                .find(|row| !row.syntax_notes.is_empty())
                .unwrap();
            assert_eq!(row.syntax_notes[0].span, [3, 5]);
        }

        for (before, after) in [
            ("api?.emit(\n  value\n)\n", "api.emit(value)\n"),
            ("api.emit(value)\n", "other?.emit(\n  value\n)\n"),
            ("api['emit'](value)\n", "api?.emit(\n  value\n)\n"),
            (
                "api.emit(first);\napi.emit(second);\n",
                "api?.emit(\n  first\n);\napi?.emit(\n  second\n);\n",
            ),
        ] {
            let rows = syntax_review_lines(before, after);
            assert!(
                syntax_review_notes(&rows).is_empty(),
                "{before:?} -> {after:?}"
            );
        }
    }

    #[test]
    fn syntax_review_round3_computed_key_layout_preserves_its_owner() {
        use rocky_facts::SyntaxConceptId::{OptionalChaining, OptionalProperty};
        let before = "const v = { [key]: a?.b };\n";
        for after in [
            "const v = { [ key ]: a?.b };\n",
            "const v = { [ /* layout */ key ]: a?.b };\n",
        ] {
            let rows = syntax_review_lines(before, after);
            assert!(syntax_review_notes(&rows).is_empty(), "{after}");
        }
        for (before, after) in [
            (before, "const v = { [other]: a?.b };"),
            (before, "const v = { \"[key]\": a?.b };"),
            (
                "const v = { ['a b']: a?.b };\n",
                "const v = { ['ab']: a?.b };",
            ),
        ] {
            let rows = syntax_review_lines(before, &format!("{after}\n"));
            assert_eq!(
                syntax_review_notes(&rows),
                [(after, OptionalChaining, "?.")]
            );
            let row = rows
                .iter()
                .find(|row| !row.syntax_notes.is_empty())
                .unwrap();
            let pos = after.find("?.").unwrap() as u32;
            assert_eq!(row.syntax_notes[0].span, [pos, pos + 2]);
        }

        let rows = syntax_review_lines(
            "class C { [key]: string; }\n",
            "class C { [ key ]?: string; }\n",
        );
        assert_eq!(
            syntax_review_notes(&rows),
            [("class C { [ key ]?: string; }", OptionalProperty, "?")]
        );
        let row = rows
            .iter()
            .find(|row| !row.syntax_notes.is_empty())
            .unwrap();
        let [start, end] = row.syntax_notes[0].symbol.unwrap();
        assert_eq!(&row.text[start as usize..end as usize], "[ key ]");

        let rows = syntax_review_lines(
            "class C { [key]?: string; }\n",
            "class C { #key?: string; }\n",
        );
        assert_eq!(
            syntax_review_notes(&rows),
            [("class C { #key?: string; }", OptionalProperty, "?")]
        );
    }

    #[test]
    fn syntax_review_round2_call_split_and_join_keep_existing_tokens_quiet() {
        let single = "emit(value?.bar)\n";
        let split = "emit(\n    value?.bar\n)\n";
        let split_rows = syntax_review_lines(single, split);
        let joined_rows = syntax_review_lines(split, single);
        assert_eq!(
            [
                syntax_review_notes(&split_rows),
                syntax_review_notes(&joined_rows)
            ],
            [vec![], vec![]]
        );
    }

    #[test]
    fn syntax_review_round2_mixed_call_reflow_shows_only_the_new_operator() {
        use rocky_facts::SyntaxConceptId::NullishCoalescing;
        let single = "emit(value?.bar)\n";
        let split_added = "emit(\n    value?.bar ?? fallback\n)\n";
        let split = "emit(\n    value?.bar\n)\n";
        let single_added = "emit(value?.bar ?? fallback)\n";
        for (before, after, text, span) in [
            (single, split_added, "    value?.bar ?? fallback", [15, 17]),
            (
                split,
                single_added,
                "emit(value?.bar ?? fallback)",
                [16, 18],
            ),
        ] {
            let rows = syntax_review_lines(before, after);
            assert_eq!(
                syntax_review_notes(&rows),
                [(text, NullishCoalescing, "??")]
            );
            let row = rows
                .iter()
                .find(|line| !line.syntax_notes.is_empty())
                .unwrap();
            assert_eq!(row.syntax_notes[0].span, span);
        }
    }

    #[test]
    fn syntax_review_round2_retains_the_chain_on_a_call_result() {
        use rocky_facts::SyntaxConceptId::OptionalChaining;
        let before = "const value = getValue()?.bar;\n";
        for (after, text, span) in [
            (
                "const value = combine(\n    other?.field,\n    getValue()?.bar,\n    fallback,\n);\n",
                "    other?.field,",
                [9, 11],
            ),
            (
                "const value = combine(\n    other?.field, getValue( )?.bar,\n    fallback,\n);\n",
                "    other?.field, getValue( )?.bar,",
                [9, 11],
            ),
            (
                "const value = combine(other?.field, getValue()?.bar, fallback);\n",
                "const value = combine(other?.field, getValue()?.bar, fallback);",
                [27, 29],
            ),
        ] {
            let rows = syntax_review_lines(before, after);
            assert_eq!(syntax_review_notes(&rows), [(text, OptionalChaining, "?.")]);
            let row = rows
                .iter()
                .find(|line| !line.syntax_notes.is_empty())
                .unwrap();
            assert_eq!(row.syntax_notes[0].span, span);
        }
    }

    #[test]
    fn syntax_review_round2_distinct_object_properties_cannot_cancel_notes() {
        use rocky_facts::SyntaxConceptId::OptionalChaining;
        for (before, after, text, span) in [
            (
                "const value = {\n    first: a?.b,\n    second: c.d,\n};\n",
                "const value = {\n    first: a.b,\n    second: c?.d,\n};\n",
                "    second: c?.d,",
                [13, 15],
            ),
            (
                "const value = {\n    second: c.d,\n    first: a?.b,\n};\n",
                "const value = {\n    second: c?.d,\n    first: a.b,\n};\n",
                "    second: c?.d,",
                [13, 15],
            ),
            (
                "const value = { first: { prop: a?.b }, second: { prop: a.b } };\n",
                "const value = { first: { prop: a.b }, second: { prop: a?.b } };\n",
                "const value = { first: { prop: a.b }, second: { prop: a?.b } };",
                [55, 57],
            ),
        ] {
            let rows = syntax_review_lines(before, after);
            assert_eq!(syntax_review_notes(&rows), [(text, OptionalChaining, "?.")]);
            let row = rows
                .iter()
                .find(|line| !line.syntax_notes.is_empty())
                .unwrap();
            assert_eq!(row.syntax_notes[0].span, span);
        }
    }

    #[test]
    fn syntax_review_split_and_join_do_not_reannounce_retained_tokens() {
        let joined = "const foo = value?.bar;\n";
        let split = "const foo =\n    value?.bar;\n";
        let continuation = "const foo =\n    value?.bar ?? fallback;\n";
        let split_continuation = "const foo =\n    value?.bar\n    ?? fallback;\n";
        for (old, new) in [
            (joined, split),
            (split, joined),
            (continuation, split_continuation),
            (split_continuation, continuation),
            (
                "function get() {\n    return value?.bar;\n}\n",
                "function get() {\n    return (\n        value?.bar\n    );\n}\n",
            ),
        ] {
            let lines = syntax_review_lines(old, new);
            assert_eq!(syntax_review_notes(&lines), []);
        }
    }

    #[test]
    fn syntax_review_split_and_join_preserve_genuinely_new_occurrences() {
        use rocky_facts::SyntaxConceptId::*;
        let joined = "const foo = value?.bar;\n";
        let split = "const foo =\n    value?.bar;\n";
        let after_split = "const foo =\n    value?.bar ?? fallback;\nconst added = other?.field;\n";
        let after_join = "const foo = value?.bar ?? fallback;\nconst added = other?.field;\n";
        for (old, new, modified) in [
            (joined, after_split, "    value?.bar ?? fallback;"),
            (split, after_join, "const foo = value?.bar ?? fallback;"),
        ] {
            let lines = syntax_review_lines(old, new);
            assert_eq!(
                syntax_review_notes(&lines),
                [
                    (modified, NullishCoalescing, "??"),
                    ("const added = other?.field;", OptionalChaining, "?."),
                ]
            );
        }
    }

    #[test]
    fn syntax_review_reflow_preserves_a_new_occurrence_of_the_same_concept() {
        use rocky_facts::SyntaxConceptId::OptionalChaining;
        let before = "const foo = value?.bar;\n";
        let after = "const foo = combine(\n    other?.field,\n    value?.bar,\n    fallback,\n);\n";
        let lines = syntax_review_lines(before, after);
        assert_eq!(
            syntax_review_notes(&lines),
            [("    other?.field,", OptionalChaining, "?.")]
        );
    }

    #[test]
    fn syntax_review_pairs_named_members_across_modifiers_and_quoted_keys() {
        use rocky_facts::SyntaxConceptId::*;
        let before = "type Config = {\n    a: string;\n    b: number;\n};\n";
        for (a, b) in [("a", "b"), ("\"a\"", "'b'")] {
            let after = format!(
                "type Config = {{\n    readonly {a}?: unknown;\n    readonly {b}?: any;\n}};\n"
            );
            let lines = syntax_review_lines(before, &after);
            let first = format!("    readonly {a}?: unknown;");
            let second = format!("    readonly {b}?: any;");
            assert_eq!(
                syntax_review_notes(&lines),
                [
                    (first.as_str(), Readonly, "readonly"),
                    (first.as_str(), OptionalProperty, "?"),
                    (first.as_str(), UnknownType, "unknown"),
                    (second.as_str(), AnyType, "any"),
                ]
            );
        }
    }

    #[test]
    fn syntax_review_projects_multiline_import_to_the_type_keyword() {
        use rocky_facts::SyntaxConceptId::ImportType;
        let before = "import\n  { Widget } from './widget';\n";
        let after = "import\n  type { Widget } from './widget';\n";
        let lines = syntax_review_lines(before, after);
        assert_eq!(
            syntax_review_notes(&lines),
            [("  type { Widget } from './widget';", ImportType, "type")]
        );

        let lines = syntax_review_lines(before, "import type { Widget } from './widget';\n");
        assert_eq!(
            syntax_review_notes(&lines),
            [(
                "import type { Widget } from './widget';",
                ImportType,
                "import type"
            )]
        );

        let lines = syntax_review_lines("import type { Widget } from './widget';\n", after);
        assert!(syntax_review_notes(&lines).is_empty());

        let before = "const text = `import\n  { Widget } from './widget';`;\n";
        let after = "const text = `import\n  type { Widget } from './widget';`;\n";
        let lines = syntax_review_lines(before, after);
        assert!(syntax_review_notes(&lines).is_empty());
    }

    #[test]
    fn syntax_review_wrapped_out_note_does_not_spend_the_hunk_budget() {
        use rocky_facts::SyntaxConceptId::AsConst;
        let limit = MAX_SINGLE_LINE_BYTES
            - syntax::WIRE_HEADROOM
            - diff_line_wrapper_bytes(DiffLineKind::Added);
        let padding = "x".repeat(limit - r#"const x = "" as"#.len() - 2);
        let after = format!("const x = \"{padding}\" as const;\nconst y = 1 as const;\n");
        let lines = syntax_review_lines("", &after);
        assert!(lines[0].text.ends_with(" as"));
        assert_eq!(
            syntax_review_notes(&lines),
            [("const y = 1 as const;", AsConst, "as const")]
        );
    }

    #[test]
    fn diff_syntax_pairs_replacements_and_uses_snapshot_context_for_both_origins() {
        let common = "type Kept = Record<string, string>;\n".repeat(8);
        let before = format!(
            "type CodexHookArrays = {{\n    matcher: Record<string, string>;\n    retired: any;\n}};\n/*\n{common}    fake: string;\n*/\nconst ok = value;\n"
        );
        let after = format!(
            "type CodexHookArrays = {{\n    first: number;\n    matcher?: Record<string, unknown>;\n}};\n/*\n{common}    fake?: unknown;\n*/\nconst ok = value?.prop;\n"
        );
        for via in [BlockVia::Edit, BlockVia::Bash] {
            let mut block = test_block(1, "hooks.ts", None, Some("old"), Some("new"), true);
            block.via = via;
            let card = test_card("syntax", vec![block]);
            let msg = build_block_diff_with(1, &card, 1, 0, true, PackCoverage::all(), |sha| {
                ObjectRead::Text(if sha == "old" {
                    before.clone()
                } else {
                    after.clone()
                })
            });
            let ServerMsg::BlockDiff { lines, .. } =
                rocky_proto::pipe::decode::<ServerMsg>(&encode(&msg)).unwrap()
            else {
                panic!("expected diff");
            };
            let notes: Vec<_> = lines
                .iter()
                .flat_map(|line| {
                    line.syntax_notes.iter().map(|note| {
                        assert_eq!(line.kind, DiffLineKind::Added);
                        (
                            line.text.as_str(),
                            &line.text[note.span[0] as usize..note.span[1] as usize],
                            note.symbol
                                .map(|[start, end]| &line.text[start as usize..end as usize]),
                        )
                    })
                })
                .collect();
            assert_eq!(
                notes,
                [
                    (
                        "    matcher?: Record<string, unknown>;",
                        "?",
                        Some("matcher")
                    ),
                    ("    matcher?: Record<string, unknown>;", "unknown", None),
                    ("const ok = value?.prop;", "?.", None),
                ]
            );
        }
    }

    #[test]
    fn diff_syntax_uses_typescript_type_and_expression_context() {
        let before = "type Variant =\n    A\n    | B;\nconst value =\n    a\n    | b;\n";
        let after =
            "type Variant =\n    A\n    | B\n    | C;\nconst value =\n    a\n    | b\n    | c;\n";
        let card = test_card(
            "syntax",
            vec![test_block(
                1,
                "src/types.ts",
                None,
                Some("old"),
                Some("new"),
                true,
            )],
        );
        let msg = build_block_diff_with(1, &card, 1, 0, true, PackCoverage::all(), |sha| {
            ObjectRead::Text(if sha == "old" { before } else { after }.into())
        });
        let ServerMsg::BlockDiff { lines, .. } = msg else {
            panic!("expected diff")
        };
        let annotated: Vec<_> = lines
            .iter()
            .filter(|line| !line.syntax_notes.is_empty())
            .collect();
        assert_eq!(annotated.len(), 1);
        assert_eq!(annotated[0].text, "    | C;");
        assert_eq!(
            annotated[0].syntax_notes[0].concept,
            rocky_facts::SyntaxConceptId::UnionType.wire_id()
        );
    }

    #[test]
    fn diff_syntax_ignores_rust_raw_strings_and_preserves_utf8_positions() {
        let before = concat!(
            "const TEXT: &str = r#\"\n",
            "/// unchanged\n",
            "/// unchanged\n",
            "/// unchanged\n",
            "/// unchanged\n",
            "    let ghost: i32 = old;\n",
            "\"#;\n",
            "fn open() -> Result<(), Error> {\n    let café = read();\n    Ok(())\n}\n",
        );
        let after = before
            .replace("let ghost: i32 = old;", "let ghost: Option<i32> = old?;")
            .replace("let café = read();", "let café = read()?;");
        let card = test_card(
            "syntax",
            vec![test_block(
                1,
                "src/lib.rs",
                None,
                Some("old"),
                Some("new"),
                true,
            )],
        );
        let msg = build_block_diff_with(1, &card, 1, 0, true, PackCoverage::all(), |sha| {
            ObjectRead::Text(if sha == "old" { before } else { &after }.into())
        });
        let ServerMsg::BlockDiff { lines, .. } = msg else {
            panic!("expected diff")
        };
        let annotated: Vec<_> = lines
            .iter()
            .filter(|line| !line.syntax_notes.is_empty())
            .collect();
        assert_eq!(annotated.len(), 1);
        assert_eq!(annotated[0].text, "    let café = read()?;");
        let note = &annotated[0].syntax_notes[0];
        assert_eq!(
            note.concept,
            rocky_facts::SyntaxConceptId::TryOperator.wire_id()
        );
        let [start, end] = note.span;
        assert_eq!(&annotated[0].text[start as usize..end as usize], "?");
    }

    #[test]
    fn diff_syntax_caps_follow_real_hunks_across_escape_heavy_pages() {
        use rocky_facts::SyntaxConceptId::*;

        let context: String = (0..7).map(|i| format!("const kept{i} = {i};\n")).collect();
        let padding = "\\u0001".repeat(13_000);
        let after = format!(
            "type A = {{ readonly a?: Record<string, unknown> }};\nconst pad = \"{padding}\" as const;\ntype U = unknown;\ntype U2 = unknown;\ntype B = Pick<Partial<A>, 'a'>;\ntype Overflow = Required<A>;\n{context}type U3 = unknown;\n"
        );
        let card = test_card(
            "syntax",
            vec![test_block(
                1,
                "src/types.ts",
                None,
                Some("old"),
                Some("new"),
                true,
            )],
        );
        let page = |index, enabled| {
            build_block_diff_with(1, &card, 1, index, enabled, PackCoverage::all(), |sha| {
                ObjectRead::Text(if sha == "old" {
                    context.clone()
                } else {
                    after.clone()
                })
            })
        };
        let ServerMsg::BlockDiff { pages, .. } = page(0, true) else {
            panic!("expected diff")
        };
        assert!(pages >= 2);
        let mut by_page = Vec::new();
        for index in 0..pages {
            let wire = encode(&page(index, true));
            assert!(wire.len() <= LINE_CAP);
            let ServerMsg::BlockDiff { lines, .. } =
                rocky_proto::pipe::decode::<ServerMsg>(&wire).unwrap()
            else {
                panic!("expected diff")
            };
            assert!(serde_json::to_vec(&lines).unwrap().len() <= DIFF_PAGE_BYTES);
            let mut notes = Vec::new();
            for line in lines {
                assert!(serde_json::to_vec(&line).unwrap().len() <= MAX_SINGLE_LINE_BYTES);
                assert!(line.syntax_notes.len() <= 3);
                for note in line.syntax_notes {
                    if note.concept == AsConst.wire_id() {
                        let [start, end] = note.span;
                        assert_eq!(&line.text[start as usize..end as usize], "as const");
                    }
                    notes.push(note.concept);
                }
            }
            by_page.push(notes);
        }
        assert_eq!(
            by_page[0],
            [Readonly, OptionalProperty, RecordType].map(|id| id.wire_id())
        );
        assert_eq!(
            by_page.into_iter().flatten().collect::<Vec<_>>(),
            [
                Readonly,
                OptionalProperty,
                RecordType,
                AsConst,
                UnknownType,
                PickType,
                UnknownType
            ]
            .map(|id| id.wire_id())
        );
        let ServerMsg::BlockDiff { lines, .. } = page(0, false) else {
            panic!("expected diff")
        };
        assert!(lines.iter().all(|line| line.syntax_notes.is_empty()));
    }

    fn test_block(
        seq: u32,
        path: &str,
        symbol: Option<&str>,
        before: Option<&str>,
        after: Option<&str>,
        recorded: bool,
    ) -> Block {
        Block {
            seq,
            path: path.to_string(),
            symbol: symbol.map(|name| BlockSymbol {
                kind: SymbolKind::Function,
                name: name.to_string(),
                container: None,
                exported: true,
                nth: 0,
            }),
            labels: Vec::new(),
            importance: Importance::Medium,
            via: BlockVia::Edit,
            tool_use_ids: vec!["tu-1".to_string()],
            bash: None,
            before: before.map(str::to_string),
            after: after.map(str::to_string),
            recorded,
            line: Some(1),
            added: Some(1),
            removed: Some(1),
            quote: None,
        }
    }

    fn quoted_block(mut block: Block, text: &str) -> Block {
        block.quote = Some(Quote {
            text: text.to_string(),
            shared: false,
        });
        block
    }

    fn labeled_block(mut block: Block, labels: Vec<Label>) -> Block {
        block.labels = labels;
        block
    }

    fn test_card(card_id: &str, blocks: Vec<Block>) -> Card {
        Card {
            v: CARD_VERSION,
            card_id: card_id.to_string(),
            rev: 1,
            repo_id: "r1".to_string(),
            root: "C:/repo".to_string(),
            main_root: None,
            branch: Some("main".to_string()),
            session_id: "s1".to_string(),
            agent_id: "a1".to_string(),
            agent_type: "claude".to_string(),
            parent_card_id: None,
            started_ms: 1_000,
            ended_ms: Some(2_000),
            status: CardStatus::Done,
            prompt: "fix bug".to_string(),
            prompt_truncated: false,
            importance: Importance::Medium,
            blocks,
            more_count: 0,
            flow: Vec::new(),
            flow_more: 0,
            outside_count: 0,
            reads: Vec::new(),
            reads_more: 0,
            sequence: None,
            cwd: None,
            coverage: Coverage {
                state: CoverageState::Full,
                reasons: Vec::new(),
            },
        }
    }

    #[test]
    fn cards_reply_fits_line_cap_with_20_large_cards() {
        let long_quote = "q".repeat(350);
        let big_blocks: Vec<Block> = (1..=16)
            .map(|seq| {
                quoted_block(
                    test_block(
                        seq,
                        &format!(
                            "src/very/deep/nested/module_{seq:02}/component_implementation.rs"
                        ),
                        Some("process_request_payload"),
                        Some(&"a".repeat(64)),
                        Some(&"b".repeat(64)),
                        true,
                    ),
                    &long_quote,
                )
            })
            .collect();
        let cards: Vec<Card> = (0..20)
            .map(|i| {
                let mut c = test_card(&format!("card-{i:02}"), big_blocks.clone());
                c.ended_ms = Some(10_000 - i as u64);
                c
            })
            .collect();
        let expected_items = cards.clone();

        let reply = build_cards_reply(7, cards, Some("initial-next".into()));
        let wire = encode(&reply);
        assert!(
            wire.len() <= LINE_CAP,
            "reply exceeded LINE_CAP: {}",
            wire.len()
        );

        let ServerMsg::Cards {
            id, items, next, ..
        } = reply
        else {
            panic!("expected ServerMsg::Cards");
        };
        assert_eq!(id, 7);
        assert_eq!(items.len(), expected_items.len());
        assert!(items.iter().all(|c| c.more_count > 0));
        for item in &items {
            for block in &item.blocks {
                if let Some(q) = &block.quote {
                    assert!(
                        q.text.chars().count() <= LIST_QUOTE_MAX_CHARS,
                        "quote not truncated: {}",
                        q.text.chars().count()
                    );
                }
            }
        }
        assert_eq!(next, Some("initial-next".into()));
    }

    #[test]
    fn cards_reply_shrinks_single_oversized_card_to_metadata_instead_of_dropping() {
        let mut card = test_card(
            "card-huge",
            vec![test_block(
                1,
                "src/lib.rs",
                Some("work"),
                Some("sha-a"),
                Some("sha-b"),
                true,
            )],
        );
        card.root = "r".repeat(LINE_CAP + 2048);
        card.prompt = "p".repeat(5_000);
        card.flow = flow_steps(100);

        let reply = build_cards_reply(8, vec![card], None);
        let wire = encode(&reply);
        assert!(
            wire.len() <= LINE_CAP,
            "reply exceeded LINE_CAP: {}",
            wire.len()
        );
        let ServerMsg::Cards {
            id, items, next, ..
        } = reply
        else {
            panic!("expected ServerMsg::Cards");
        };
        assert_eq!(id, 8);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].card_id, "card-huge");
        assert!(items[0].blocks.is_empty());
        assert!(items[0].flow.is_empty());
        assert_eq!(items[0].more_count, 1);
        assert_eq!(items[0].flow_more, 100);
        assert_eq!(next, None);
    }

    #[test]
    fn cards_reply_trims_flow_before_blocks() {
        let mut c0 = test_card(
            "c0",
            vec![test_block(
                1,
                "src/a.rs",
                Some("alpha"),
                Some("sha-a"),
                Some("sha-b"),
                true,
            )],
        );
        c0.flow = flow_steps(1_500);
        let c1 = test_card(
            "c1",
            vec![test_block(
                1,
                "src/b.rs",
                Some("beta"),
                Some("sha-c"),
                Some("sha-d"),
                true,
            )],
        );

        let reply = build_cards_reply(9, vec![c0, c1], None);
        assert!(encode(&reply).len() <= LINE_CAP);
        let ServerMsg::Cards { items, next, .. } = reply else {
            panic!("expected ServerMsg::Cards");
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].blocks.len(), 1);
        assert_eq!(items[1].blocks.len(), 1);
        assert_eq!(items[0].more_count, 0);
        assert!(items[0].flow_more > 0);
        assert_eq!(items[0].flow.len() + items[0].flow_more as usize, 1_500);
        assert_eq!(next, None);
    }

    #[test]
    fn card_detail_reads_each_file_once() {
        let card = test_card(
            "c-reads",
            vec![
                test_block(
                    1,
                    "src/a.rs",
                    Some("alpha"),
                    Some("sha-a-old"),
                    Some("sha-a-new"),
                    true,
                ),
                test_block(
                    2,
                    "src/a.rs",
                    Some("beta"),
                    Some("sha-a-old"),
                    Some("sha-a-new"),
                    true,
                ),
                labeled_block(
                    test_block(3, "src/unrecorded.rs", None, Some("sha-unrec"), None, false),
                    vec![Label::NotCaptured {}],
                ),
                test_block(4, "src/path_only.rs", None, None, None, true),
                labeled_block(
                    test_block(5, "src/b.rs", Some("gamma"), None, Some("sha-b-new"), true),
                    vec![Label::FileNew {}],
                ),
            ],
        );

        let a_old = "fn alpha() {\n    let x = 1;\n}\n\nfn beta() {\n    let y = 2;\n}\n";
        let a_new = "fn alpha() {\n    let x = 2;\n}\n\nfn beta() {\n    let y = 3;\n}\n";
        let b_new = "fn gamma() {\n    println!(\"hi\");\n}\n";

        let mut reads: BTreeMap<String, usize> = BTreeMap::new();
        let reply = build_card_detail_with(11, &card, |sha| {
            *reads.entry(sha.to_string()).or_insert(0) += 1;
            match sha {
                "sha-a-old" => ObjectRead::Text(a_old.to_string()),
                "sha-a-new" => ObjectRead::Text(a_new.to_string()),
                "sha-b-new" => ObjectRead::Text(b_new.to_string()),
                _ => ObjectRead::Missing,
            }
        });

        let ServerMsg::CardDetail { id, snippets, .. } = &reply else {
            panic!("expected CardDetail");
        };
        assert_eq!(*id, 11);
        assert_eq!(reads.get("sha-a-old").copied(), Some(1));
        assert_eq!(reads.get("sha-a-new").copied(), Some(1));
        assert_eq!(reads.get("sha-b-new").copied(), Some(1));
        assert!(!reads.contains_key("sha-unrec"));

        let seqs: Vec<u32> = snippets.iter().map(|s| s.seq).collect();
        assert_eq!(seqs, vec![1, 2, 5]);
        assert!(snippets.iter().all(|s| !s.lines.is_empty()));
        assert!(encode(&reply).len() <= LINE_CAP);
    }

    #[test]
    fn card_detail_caps_20_code_blocks() {
        let mut blocks = vec![labeled_block(
            test_block(1, "src/unrecorded.rs", None, Some("sha-u"), None, false),
            vec![Label::NotCaptured {}],
        )];
        for seq in 2..=26 {
            blocks.push(test_block(
                seq,
                &format!("src/f{seq}.rs"),
                Some("work"),
                Some("sha-before"),
                Some("sha-after"),
                true,
            ));
        }
        let card = test_card("c-cap", blocks);

        let reply = build_card_detail_with(22, &card, |sha| match sha {
            "sha-before" => ObjectRead::Text("fn work() {\n    1\n}\n".to_string()),
            "sha-after" => ObjectRead::Text("fn work() {\n    2\n}\n".to_string()),
            _ => ObjectRead::Missing,
        });

        let ServerMsg::CardDetail { snippets, .. } = &reply else {
            panic!("expected CardDetail");
        };
        assert_eq!(snippets.len(), MAX_DETAIL_CODE_BLOCKS);
        let seqs: Vec<u32> = snippets.iter().map(|s| s.seq).collect();
        let expected: Vec<u32> = (2..=21).collect();
        assert_eq!(seqs, expected);
        assert!(encode(&reply).len() <= LINE_CAP);
    }

    #[test]
    fn block_diff_pages_under_48_kib() {
        let mut before = String::new();
        let mut after = String::new();
        for i in 0..1_200 {
            let suffix = "x".repeat(80);
            before.push_str(&format!("line {i:04} old {suffix}\n"));
            after.push_str(&format!("line {i:04} new {suffix}\n"));
        }

        let card = test_card(
            "c-diff",
            vec![test_block(
                1,
                "src/big.txt",
                None,
                Some("sha-before"),
                Some("sha-after"),
                true,
            )],
        );

        let read = |sha: &str| match sha {
            "sha-before" => ObjectRead::Text(before.clone()),
            "sha-after" => ObjectRead::Text(after.clone()),
            _ => ObjectRead::Missing,
        };

        let first = build_block_diff_with(31, &card, 1, 0, true, PackCoverage::all(), read);
        let ServerMsg::BlockDiff {
            lines,
            page,
            pages,
            missing,
            ..
        } = &first
        else {
            panic!("expected BlockDiff");
        };
        assert!(!missing);
        assert_eq!(*page, 0);
        assert!(*pages >= 3, "expected multiple pages, got {pages}");
        assert!(!lines.is_empty());

        let mut total_lines = 0usize;
        for p in 0..*pages {
            let reply = build_block_diff_with(31, &card, 1, p, true, PackCoverage::all(), read);
            assert!(encode(&reply).len() <= LINE_CAP);
            let ServerMsg::BlockDiff {
                lines,
                page: got_page,
                pages: got_pages,
                missing,
                ..
            } = reply
            else {
                panic!("expected BlockDiff");
            };
            assert!(!missing);
            assert_eq!(got_page, p);
            assert_eq!(got_pages, *pages);
            assert!(!lines.is_empty());
            let page_bytes = serde_json::to_vec(&lines).unwrap().len();
            assert!(
                page_bytes <= DIFF_PAGE_BYTES,
                "page {p} too large: {page_bytes} > {DIFF_PAGE_BYTES}"
            );
            total_lines += lines.len();
        }
        assert_eq!(total_lines, 2_400);
    }

    #[test]
    fn block_diff_missing_object() {
        let card = test_card(
            "c-miss",
            vec![
                test_block(
                    1,
                    "src/a.rs",
                    None,
                    Some("sha-missing"),
                    Some("sha-after"),
                    true,
                ),
                test_block(2, "src/b.rs", None, Some("sha-a"), Some("sha-b"), false),
            ],
        );

        let reply_missing_obj = build_block_diff_with(
            41,
            &card,
            1,
            0,
            true,
            PackCoverage::all(),
            |sha| match sha {
                "sha-after" => ObjectRead::Text("hello\n".to_string()),
                _ => ObjectRead::Missing,
            },
        );
        assert_eq!(
            reply_missing_obj,
            ServerMsg::BlockDiff {
                id: 41,
                lines: Vec::new(),
                page: 0,
                pages: 0,
                missing: true,
            }
        );

        let reply_unrecorded =
            build_block_diff_with(42, &card, 2, 0, true, PackCoverage::all(), |_| {
                ObjectRead::Text("should not matter".to_string())
            });
        assert_eq!(
            reply_unrecorded,
            ServerMsg::BlockDiff {
                id: 42,
                lines: Vec::new(),
                page: 0,
                pages: 0,
                missing: true,
            }
        );

        let reply_unknown_seq =
            build_block_diff_with(43, &card, 99, 0, true, PackCoverage::all(), |_| {
                ObjectRead::Missing
            });
        assert_eq!(
            reply_unknown_seq,
            ServerMsg::BlockDiff {
                id: 43,
                lines: Vec::new(),
                page: 0,
                pages: 0,
                missing: true,
            }
        );
    }

    fn flow_steps(count: usize) -> Vec<FlowStep> {
        (0..count)
            .map(|_| FlowStep {
                kind: FlowKind::Cmd,
                text: "cargo test".to_string(),
                ok: true,
                dur_ms: 10,
                seqs: Vec::new(),
                exit_code: None,
                error: None,
                start_ms: None,
                end_ms: None,
                cwd: None,
                tool_use_id: None,
                desc: None,
            })
            .collect()
    }

    #[test]
    fn block_diff_splits_escape_heavy_first_line_within_limits() {
        let escaped_line: String = "\u{0001}".repeat(16_384);
        let after = format!("{escaped_line}\n");
        let card = test_card(
            "c-esc",
            vec![test_block(
                1,
                "src/ctrl.txt",
                None,
                Some("sha-before"),
                Some("sha-after"),
                true,
            )],
        );

        let read = |sha: &str| match sha {
            "sha-before" => ObjectRead::Text("ok\n".to_string()),
            "sha-after" => ObjectRead::Text(after.clone()),
            _ => ObjectRead::Missing,
        };

        let first = build_block_diff_with(51, &card, 1, 0, true, PackCoverage::all(), read);
        let ServerMsg::BlockDiff { pages, missing, .. } = first else {
            panic!("expected BlockDiff");
        };
        assert!(!missing);
        assert!(pages > 1, "expected multi-page diff, got {pages}");

        let mut reassembled = String::new();
        for p in 0..pages {
            let reply = build_block_diff_with(51, &card, 1, p, true, PackCoverage::all(), read);
            let wire = encode(&reply);
            assert!(
                wire.len() <= LINE_CAP,
                "page {p} frame exceeded LINE_CAP: {}",
                wire.len()
            );
            let ServerMsg::BlockDiff {
                lines,
                page: got_page,
                pages: got_pages,
                missing,
                ..
            } = reply
            else {
                panic!("expected BlockDiff");
            };
            assert!(!missing);
            assert_eq!(got_page, p);
            assert_eq!(got_pages, pages);
            assert!(!lines.is_empty());
            let page_bytes = serde_json::to_vec(&lines).unwrap().len();
            assert!(
                page_bytes <= DIFF_PAGE_BYTES,
                "page {p} serialized bytes exceeded DIFF_PAGE_BYTES: {page_bytes}"
            );
            for line in lines {
                if line.kind == DiffLineKind::Added {
                    reassembled.push_str(&line.text);
                }
            }
        }
        assert_eq!(reassembled, escaped_line);
    }

    #[test]
    fn card_broadcast_drops_flow_steps_to_fit_line_cap() {
        let mut card = test_card(
            "c-flow-bcast",
            vec![quoted_block(
                test_block(
                    1,
                    "src/lib.rs",
                    Some("work"),
                    Some("sha-a"),
                    Some("sha-b"),
                    true,
                ),
                &"q".repeat(300),
            )],
        );
        card.prompt = "p".repeat(900);
        card.flow = flow_steps(1_000);

        let msg = build_card_broadcast(card).expect("trimmed broadcast should fit LINE_CAP");
        let wire = encode(&msg);
        assert!(
            wire.len() <= LINE_CAP,
            "broadcast exceeded LINE_CAP: {}",
            wire.len()
        );
        let ServerMsg::Card { item } = msg else {
            panic!("expected ServerMsg::Card");
        };
        assert_eq!(item.blocks.len(), 1);
        assert!(item.flow.len() < 1_000);
        assert!(item.flow_more > 0);
        assert_eq!(item.flow.len() + item.flow_more as usize, 1_000);
    }

    #[test]
    fn card_broadcast_returns_none_when_metadata_exceeds_line_cap() {
        let mut card = test_card("c-huge-bcast", Vec::new());
        card.root = "r".repeat(LINE_CAP + 1024);
        assert!(build_card_broadcast(card).is_none());
    }

    #[test]
    fn card_detail_drops_flow_steps_to_fit_line_cap() {
        let mut card = test_card(
            "c-flow-detail",
            vec![test_block(
                1,
                "src/lib.rs",
                Some("work"),
                Some("sha-before"),
                Some("sha-after"),
                true,
            )],
        );
        card.prompt = "p".repeat(900);
        card.flow = flow_steps(1_000);

        let msg = build_card_detail_with(61, &card, |sha| match sha {
            "sha-before" => ObjectRead::Text("fn work() {\n    1\n}\n".to_string()),
            "sha-after" => ObjectRead::Text("fn work() {\n    2\n}\n".to_string()),
            _ => ObjectRead::Missing,
        });
        let wire = encode(&msg);
        assert!(
            wire.len() <= LINE_CAP,
            "card_detail exceeded LINE_CAP: {}",
            wire.len()
        );
        let ServerMsg::CardDetail {
            id,
            card: out_card,
            snippets,
            ..
        } = msg
        else {
            panic!("expected ServerMsg::CardDetail");
        };
        assert_eq!(id, 61);
        assert_eq!(snippets.len(), 1);
        assert_eq!(out_card.blocks.len(), 1);
        assert!(out_card.flow.len() < 1_000);
        assert!(out_card.flow_more > 0);
        assert_eq!(out_card.flow.len() + out_card.flow_more as usize, 1_000);
    }

    #[test]
    fn card_detail_returns_too_large_when_metadata_exceeds_line_cap() {
        let mut card = test_card("c-huge-meta", Vec::new());
        card.root = "r".repeat(LINE_CAP + 1024);

        let msg = build_card_detail_with(62, &card, |_| ObjectRead::Missing);
        assert_eq!(
            msg,
            ServerMsg::Ack {
                id: 62,
                ok: false,
                error: Some("too_large".to_string()),
                cleanup_errors: 0,
                notes: Vec::new(),
            }
        );
    }

    #[test]
    fn card_detail_missing_before_produces_no_snippet_and_capture_off() {
        let card = test_card(
            "c-miss-before",
            vec![test_block(
                1,
                "src/lib.rs",
                Some("work"),
                Some("sha-missing"),
                Some("sha-after"),
                true,
            )],
        );
        let original = card.clone();

        let msg = build_card_detail_with(71, &card, |sha| match sha {
            "sha-after" => ObjectRead::Text("fn work() {\n    2\n}\n".to_string()),
            _ => ObjectRead::Missing,
        });
        let ServerMsg::CardDetail {
            card: out_card,
            snippets,
            ..
        } = msg
        else {
            panic!("expected CardDetail");
        };
        assert!(
            snippets.is_empty(),
            "expected no snippets, got {snippets:?}"
        );
        assert_eq!(out_card.coverage.state, CoverageState::Partial);
        assert_eq!(out_card.coverage.reasons, vec![CoverageReason::CaptureOff]);
        assert_eq!(card, original);
    }

    #[test]
    fn card_detail_missing_after_produces_no_snippet_and_capture_off() {
        let card = test_card(
            "c-miss-after",
            vec![test_block(
                1,
                "src/lib.rs",
                Some("work"),
                Some("sha-before"),
                Some("sha-missing"),
                true,
            )],
        );

        let msg = build_card_detail_with(72, &card, |sha| match sha {
            "sha-before" => ObjectRead::Text("fn work() {\n    1\n}\n".to_string()),
            _ => ObjectRead::Missing,
        });
        let ServerMsg::CardDetail {
            card: out_card,
            snippets,
            ..
        } = msg
        else {
            panic!("expected CardDetail");
        };
        assert!(snippets.is_empty());
        assert_eq!(out_card.coverage.state, CoverageState::Partial);
        assert_eq!(out_card.coverage.reasons, vec![CoverageReason::CaptureOff]);
    }

    #[test]
    fn card_detail_invalid_object_produces_no_snippet_and_capture_off() {
        let card = test_card(
            "c-invalid-obj",
            vec![test_block(
                1,
                "src/lib.rs",
                Some("work"),
                Some("sha-invalid"),
                Some("sha-after"),
                true,
            )],
        );

        let msg = build_card_detail_with(73, &card, |sha| match sha {
            "sha-after" => ObjectRead::Text("fn work() {\n    2\n}\n".to_string()),
            _ => ObjectRead::Invalid,
        });
        let ServerMsg::CardDetail {
            card: out_card,
            snippets,
            ..
        } = msg
        else {
            panic!("expected CardDetail");
        };
        assert!(snippets.is_empty());
        assert_eq!(out_card.coverage.state, CoverageState::Partial);
        assert_eq!(out_card.coverage.reasons, vec![CoverageReason::CaptureOff]);
    }

    #[test]
    fn card_detail_too_large_object_produces_no_snippet_and_too_large() {
        let card = test_card(
            "c-too-large-obj",
            vec![test_block(
                1,
                "src/lib.rs",
                Some("work"),
                Some("sha-big"),
                Some("sha-after"),
                true,
            )],
        );

        let msg = build_card_detail_with(74, &card, |sha| match sha {
            "sha-after" => ObjectRead::Text("fn work() {\n    2\n}\n".to_string()),
            _ => ObjectRead::TooLarge,
        });
        let ServerMsg::CardDetail {
            card: out_card,
            snippets,
            ..
        } = msg
        else {
            panic!("expected CardDetail");
        };
        assert!(snippets.is_empty());
        assert_eq!(out_card.coverage.state, CoverageState::Partial);
        assert_eq!(out_card.coverage.reasons, vec![CoverageReason::TooLarge]);
    }

    #[test]
    fn card_detail_preserves_originally_unknown_baseline_snippet() {
        let card = test_card(
            "c-orig-unknown",
            vec![test_block(
                1,
                "src/lib.rs",
                Some("work"),
                None,
                Some("sha-after"),
                true,
            )],
        );

        let msg = build_card_detail_with(75, &card, |sha| match sha {
            "sha-after" => ObjectRead::Text("fn work() {\n    2\n}\n".to_string()),
            _ => ObjectRead::Missing,
        });
        let ServerMsg::CardDetail {
            card: out_card,
            snippets,
            ..
        } = msg
        else {
            panic!("expected CardDetail");
        };
        assert_eq!(snippets.len(), 1);
        assert!(!snippets[0].lines.is_empty());
        assert_eq!(out_card.coverage.state, CoverageState::Full);
        assert!(out_card.coverage.reasons.is_empty());
    }

    #[test]
    fn build_cards_reply_with_quotes_tracks_full_text_and_ambiguity() {
        let prefix = "x".repeat(LIST_QUOTE_MAX_CHARS);
        let full_a = format!("{prefix}-alpha");
        let full_b = format!("{prefix}-beta");
        let unique_full = format!("{}z", "y".repeat(LIST_QUOTE_MAX_CHARS));
        let unique_shown = "y".repeat(LIST_QUOTE_MAX_CHARS);

        let mut card_keep = test_card(
            "c-keep",
            vec![
                Block {
                    quote: Some(Quote {
                        text: unique_full.clone(),
                        shared: false,
                    }),
                    ..test_block(1, "src/u.rs", None, None, None, true)
                },
                Block {
                    quote: Some(Quote {
                        text: full_a.clone(),
                        shared: false,
                    }),
                    ..test_block(2, "src/a.rs", None, None, None, true)
                },
            ],
        );
        card_keep.ended_ms = Some(3_000);

        let mut card_ambig = test_card(
            "c-ambig",
            vec![Block {
                quote: Some(Quote {
                    text: full_b,
                    shared: false,
                }),
                ..test_block(1, "src/b.rs", None, None, None, true)
            }],
        );
        card_ambig.ended_ms = Some(2_000);

        let (reply, quotes) = build_cards_reply_with_quotes(1, vec![card_keep, card_ambig], None);
        assert!(matches!(reply, ServerMsg::Cards { .. }));
        assert_eq!(
            quotes,
            vec![CardsQuote {
                shown: unique_shown,
                full: unique_full,
            }]
        );
    }

    #[test]
    fn single_pass_sizing_matches_serde_json_to_vec_exact_lengths() {
        let samples = [
            "",
            "plain ascii line",
            r#"quotes " and \ backslashes"#,
            "\x00\x01\x07\x08\x09\x0a\x0b\x0c\x0d\x1f\x20\x7f",
            "unicode: café 日本語 🚀",
        ];
        for kind in [
            DiffLineKind::Context,
            DiffLineKind::Added,
            DiffLineKind::Removed,
        ] {
            for text in samples {
                let unannotated = DiffLine {
                    kind,
                    text: text.to_string(),
                    syntax_notes: Vec::new(),
                };
                let expected = serde_json::to_vec(&unannotated).unwrap().len();
                let formula = diff_line_wrapper_bytes(kind)
                    + text.chars().map(json_escaped_char_len).sum::<usize>();
                assert_eq!(formula, expected, "formula mismatch for {kind:?} {text:?}");
                assert_eq!(
                    diff_line_json_bytes(&unannotated),
                    Some(expected),
                    "CountingWriter mismatch for {kind:?} {text:?}"
                );
            }
        }

        let annotated = DiffLine {
            kind: DiffLineKind::Added,
            text: "let x = \"hello\\nworld\";".to_string(),
            syntax_notes: vec![
                rocky_proto::pipe::DiffSyntaxNote {
                    concept: 3,
                    span: [0, 3],
                    symbol: None,
                },
                rocky_proto::pipe::DiffSyntaxNote {
                    concept: 12,
                    span: [4, 5],
                    symbol: Some([4, 5]),
                },
            ],
        };
        assert_eq!(
            diff_line_json_bytes(&annotated),
            Some(serde_json::to_vec(&annotated).unwrap().len())
        );
    }

    #[test]
    fn paginate_diff_lines_matches_serde_json_page_budget_with_annotated_and_oversized_lines() {
        let mut lines = Vec::new();
        for i in 0..800usize {
            let kind = match i % 3 {
                0 => DiffLineKind::Context,
                1 => DiffLineKind::Added,
                _ => DiffLineKind::Removed,
            };
            let text = format!("line {i}: \"quote\" \\ \t \x01 café 🚀 {}", "x".repeat(40));
            let syntax_notes = if kind == DiffLineKind::Added && i % 7 == 1 {
                vec![rocky_proto::pipe::DiffSyntaxNote {
                    concept: 2,
                    span: [0, 4],
                    symbol: Some([5, 6]),
                }]
            } else {
                Vec::new()
            };
            lines.push(DiffLine {
                kind,
                text,
                syntax_notes,
            });
        }
        // Oversized annotated line that exceeds DIFF_PAGE_BYTES - 2 and must be chunked.
        lines.push(DiffLine {
            kind: DiffLineKind::Added,
            text: "\"".repeat(DIFF_PAGE_BYTES / 2 + 100),
            syntax_notes: vec![rocky_proto::pipe::DiffSyntaxNote {
                concept: 1,
                span: [0, 1],
                symbol: None,
            }],
        });

        let pages = paginate_diff_lines(lines.clone());
        assert!(pages.len() >= 3);
        for (idx, page) in pages.iter().enumerate() {
            let wire_len = serde_json::to_vec(page).unwrap().len();
            assert!(
                wire_len <= DIFF_PAGE_BYTES,
                "page {idx} exceeded DIFF_PAGE_BYTES: {wire_len} > {DIFF_PAGE_BYTES}"
            );
        }

        // Reference two-pass packer using serde_json::to_vec to verify exact page equivalence.
        let max_elem_bytes = DIFF_PAGE_BYTES - 2;
        let mut ref_bounded = Vec::new();
        for line in lines {
            if serde_json::to_vec(&line).unwrap().len() <= max_elem_bytes {
                ref_bounded.push(line);
            } else {
                push_chunked_diff_lines_with_limit(
                    &mut ref_bounded,
                    line.kind,
                    &line.text,
                    max_elem_bytes,
                );
            }
        }
        let mut ref_pages = Vec::new();
        let mut cur = Vec::new();
        let mut cur_bytes = 2usize;
        for line in ref_bounded {
            let elem_bytes = serde_json::to_vec(&line).unwrap().len();
            let sep = usize::from(!cur.is_empty());
            if !cur.is_empty() && cur_bytes + sep + elem_bytes > DIFF_PAGE_BYTES {
                ref_pages.push(std::mem::take(&mut cur));
                cur_bytes = 2 + elem_bytes;
                cur.push(line);
            } else {
                cur_bytes += sep + elem_bytes;
                cur.push(line);
            }
        }
        if !cur.is_empty() {
            ref_pages.push(cur);
        }
        assert_eq!(pages, ref_pages);
    }

    #[test]
    fn build_block_diff_pages_with_and_page_reply_match_build_block_diff_with() {
        let before = (0..600)
            .map(|i| format!("let before_{i} = \"value_{i}\";\n"))
            .collect::<String>();
        let after = (0..600)
            .map(|i| format!("let after_{i} = \"value_{i}\";\n"))
            .collect::<String>();
        let card = test_card(
            "pages-split",
            vec![test_block(
                1,
                "src/lib.rs",
                None,
                Some("old"),
                Some("new"),
                true,
            )],
        );
        let reader = |sha: &str| {
            ObjectRead::Text(if sha == "old" {
                before.clone()
            } else {
                after.clone()
            })
        };

        let pages = build_block_diff_pages_with(&card, 1, true, PackCoverage::all(), reader)
            .expect("expected pages");
        assert!(pages.len() >= 2);

        for p in 0..=pages.len() as u32 {
            let via_split = build_block_diff_page_reply(99, &pages, p);
            let via_full =
                build_block_diff_with(99, &card, 1, p, true, PackCoverage::all(), reader);
            assert_eq!(via_split, via_full);
        }

        // Out-of-range page returns empty lines with total pages count.
        let oob = build_block_diff_page_reply(100, &pages, pages.len() as u32);
        assert_eq!(
            oob,
            ServerMsg::BlockDiff {
                id: 100,
                lines: Vec::new(),
                page: pages.len() as u32,
                pages: pages.len() as u32,
                missing: false,
            }
        );

        // Missing object returns None.
        assert!(
            build_block_diff_pages_with(&card, 1, true, PackCoverage::all(), |_| {
                ObjectRead::Missing
            })
            .is_none()
        );
    }

    #[test]
    #[ignore = "manual benchmark"]
    fn bench_paginate_diff_lines_large_synthetic_diff() {
        let mut lines = Vec::with_capacity(6_000);
        for i in 0..6_000usize {
            let kind = match i % 3 {
                0 => DiffLineKind::Context,
                1 => DiffLineKind::Added,
                _ => DiffLineKind::Removed,
            };
            let text = format!(
                "    let value_{i} = \"escaped \\\"quote\\\" and \\\\ slash {i}\"; // line {i}"
            );
            let syntax_notes = if kind == DiffLineKind::Added && i % 15 == 1 {
                vec![rocky_proto::pipe::DiffSyntaxNote {
                    concept: 1,
                    span: [4, 7],
                    symbol: Some([8, 15]),
                }]
            } else {
                Vec::new()
            };
            lines.push(DiffLine {
                kind,
                text,
                syntax_notes,
            });
        }

        let warmup = paginate_diff_lines(lines.clone());
        let page_count = warmup.len();

        let iterations = 20u32;
        let start = std::time::Instant::now();
        let mut total_pages = 0usize;
        for _ in 0..iterations {
            total_pages += paginate_diff_lines(lines.clone()).len();
        }
        let elapsed = start.elapsed();
        assert_eq!(total_pages, page_count * iterations as usize);
        println!(
            "bench_paginate_diff_lines: lines={} pages={} iterations={} total_ms={:.3} per_iter_ms={:.3}",
            lines.len(),
            page_count,
            iterations,
            elapsed.as_secs_f64() * 1000.0,
            elapsed.as_secs_f64() * 1000.0 / f64::from(iterations),
        );
    }
}
