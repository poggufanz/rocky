use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use tree_sitter::{Node, Tree};

use crate::model::MAX_BYTES;
use crate::syntax::{
    TokenIndex, first_non_comment_named_child, is_comment_kind, node_text, normalized_code_text,
    parse_tree, single_non_comment_named_child, walk_leaves,
};
use crate::{Lang, SyntaxConceptId, is_path_concept};

/// A detected concept attached to a half-open UTF-8 byte range in the new line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxNote {
    pub concept: SyntaxConceptId,
    pub token_span: (usize, usize),
    pub symbol: Option<String>,
}

/// A diff occurrence whose optional symbol borrows the snapshot.
pub struct SyntaxOccurrence<'a> {
    pub concept: SyntaxConceptId,
    pub token_span: (usize, usize),
    pub symbol: Option<&'a str>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum SyntaxIdentity {
    Text(Rc<str>),
    ComputedKey(u64),
    PrivateKey(Rc<str>),
    ObjectProperty(u64),
    Callee(u128),
    CallTarget(u64),
}

#[derive(Clone, Copy)]
struct ChainIdentity {
    exact: u128,
    target: u64,
}

#[derive(Clone)]
struct Candidate<'a> {
    concept: SyntaxConceptId,
    span: (usize, usize),
    identity: Option<SyntaxIdentity>,
    owner: Option<SyntaxIdentity>,
    chain: Option<ChainIdentity>,
    symbol: Option<&'a str>,
}

impl<'a> Candidate<'a> {
    fn key(&self) -> (SyntaxConceptId, Option<SyntaxIdentity>) {
        (self.concept, self.identity.clone())
    }

    fn object_owner(&self) -> Option<u64> {
        match &self.owner {
            Some(SyntaxIdentity::ObjectProperty(key)) => Some(*key),
            _ => None,
        }
    }

    fn note(self) -> SyntaxNote {
        SyntaxNote {
            concept: self.concept,
            token_span: self.span,
            symbol: self.symbol.map(String::from),
        }
    }
}

/// Explains up to three distinct concepts introduced or changed on a diff line, in source order.
///
/// Input lines start in code. Callers with file context should exclude or mask regions that
/// continue a multiline comment or literal from a previous line before calling this function.
pub fn explain_diff_change(lang: Lang, old_line: Option<&str>, new_line: &str) -> Vec<SyntaxNote> {
    if old_line == Some(new_line)
        || new_line.len() > MAX_BYTES
        || old_line.is_some_and(|line| line.len() > MAX_BYTES)
    {
        return Vec::new();
    }

    let (mut added, new_context) = collect(lang, new_line, false);
    if let Some(old_line) =
        old_line.filter(|_| !added.is_empty() || new_context == LineContext::PossibleMember)
    {
        let (before, old_context) = collect(lang, old_line, new_context == LineContext::Member);
        if new_context == LineContext::PossibleMember && old_context == LineContext::Member {
            added = collect(lang, new_line, true).0;
        }
        remove_unchanged(old_line, new_line, before, &mut added);
    }
    distinct_notes(added).take(3).collect()
}

fn distinct_notes(added: Vec<Candidate<'_>>) -> impl Iterator<Item = SyntaxNote> {
    let mut seen = HashSet::new();
    added
        .into_iter()
        .filter(move |note| seen.insert(note.concept))
        .map(Candidate::note)
}

/// Stable identity of a parsed declaration within a replacement run.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct DiffAnchorKey(&'static str, SyntaxIdentity);

/// Syntax candidates from one bounded file snapshot, indexed by their source byte offsets.
pub struct DiffSyntax<'a> {
    lang: Lang,
    source: &'a str,
    tree: Tree,
    tokens: TokenIndex<'a>,
    computed_keys: ComputedKeys,
    candidates: Vec<Candidate<'a>>,
}

impl<'a> DiffSyntax<'a> {
    /// Parses a supported snapshot once. Oversized or unsupported snapshots yield no index.
    pub fn new(lang: Lang, source: &'a str) -> Option<Self> {
        if source.len() > MAX_BYTES {
            return None;
        }
        let tree = parse_tree(lang, source)?;
        let tokens = TokenIndex::new(tree.root_node(), source);
        let (candidates, _, computed_keys) =
            collect_nodes(lang, &tree, source, source, 0, Some(&tokens));
        Some(Self {
            lang,
            source,
            tree,
            tokens,
            computed_keys,
            candidates,
        })
    }

    /// Finds a declaration or statement covering the start of this row and its byte end.
    /// Calls also supply a fallback that tolerates edits to optional operators.
    pub fn row_anchor(
        &self,
        row: Range<usize>,
    ) -> Option<(DiffAnchorKey, usize, Option<DiffAnchorKey>)> {
        let text = self.source.get(row.clone())?.trim_start();
        let start = row.end - text.len();
        let end = start + text.chars().next()?.len_utf8();
        let mut node = self
            .tree
            .root_node()
            .named_descendant_for_byte_range(start, end)?;
        loop {
            if opaque(node.kind()) && node.parent().and_then(member_name) != Some(node) {
                return None;
            }
            if let Some(name) = member_name(node) {
                let key =
                    member_identity(self.lang, name, self.source.get(name.byte_range())?, || {
                        self.computed_keys.hashes.get(&name.start_byte()).copied()
                    })?;
                let kind = if node.kind() == "pair" {
                    "property"
                } else {
                    "member"
                };
                return Some((DiffAnchorKey(kind, key), node.end_byte(), None));
            }
            if node.kind() == "call_expression"
                && let Some(statement) =
                    node.parent().filter(|p| p.kind() == "expression_statement")
                && let Some(callee) = node.child_by_field_name("function")
            {
                // Include optional invocation and type arguments before the argument list.
                let header_end = node
                    .child_by_field_name("arguments")
                    .map_or(callee.end_byte(), |args| args.start_byte());
                let key =
                    SyntaxIdentity::Callee(self.tokens.range_hash(callee.start_byte()..header_end));
                let target = call_target_hash(callee, &self.tokens, &mut HashMap::new());
                return Some((
                    DiffAnchorKey("call", key),
                    statement.end_byte(),
                    Some(DiffAnchorKey("call", SyntaxIdentity::CallTarget(target))),
                ));
            }
            let binding = match node.kind() {
                "lexical_declaration" | "variable_declaration" => {
                    let mut cursor = node.walk();
                    let mut declarators = node
                        .named_children(&mut cursor)
                        .filter(|child| child.kind() == "variable_declarator");
                    let declaration = declarators.next();
                    declaration
                        .filter(|_| declarators.next().is_none())
                        .and_then(|declaration| declaration.child_by_field_name("name"))
                }
                "variable_declarator" => node.child_by_field_name("name"),
                "let_declaration" => node.child_by_field_name("pattern"),
                _ => None,
            };
            if let Some(name) = binding.filter(|name| name.kind() == "identifier") {
                let key = SyntaxIdentity::Text(Rc::from(node_text(name, self.source)));
                return Some((DiffAnchorKey("binding", key), node.end_byte(), None));
            }
            if matches!(node.kind(), "import_statement" | "export_statement")
                && let Some(module) = node.child_by_field_name("source")
            {
                let key = ecma_property_identity(module.kind(), node_text(module, self.source));
                let kind = if node.kind() == "import_statement" {
                    "import"
                } else {
                    "export"
                };
                return Some((DiffAnchorKey(kind, key), node.end_byte(), None));
            }
            if matches!(node.kind(), "return_statement" | "return_expression") {
                return Some((
                    DiffAnchorKey("return", SyntaxIdentity::Text(Rc::from("return"))),
                    node.end_byte(),
                    None,
                ));
            }
            node = node.parent()?;
        }
    }

    /// Finds changed occurrences, in source order, within corresponding snapshot ranges.
    /// Use `None` for a known insertion. The caller projects occurrences into display rows.
    pub fn explain_region(
        &self,
        after: Range<usize>,
        before: Option<(&Self, Range<usize>)>,
    ) -> Vec<SyntaxOccurrence<'a>> {
        self.explain_region_filtered(after, before, |_| true, |_| true)
    }

    /// Compare corresponding ranges with candidate positions filtered by absolute token offsets.
    pub fn explain_region_filtered(
        &self,
        after: Range<usize>,
        before: Option<(&Self, Range<usize>)>,
        keep_new: impl Fn(usize) -> bool,
        keep_old: impl Fn(usize) -> bool,
    ) -> Vec<SyntaxOccurrence<'a>> {
        let Some(new_text) = self.source.get(after.clone()) else {
            return Vec::new();
        };
        let new_start = after.start;
        let mut added = self.region_candidates(after);
        added.retain(|candidate| keep_new(new_start + candidate.span.0));
        if let Some((old, range)) = before {
            let Some(old_text) = old.source.get(range.clone()) else {
                return Vec::new();
            };
            let old_start = range.start;
            let mut removed = old.region_candidates(range);
            removed.retain(|candidate| keep_old(old_start + candidate.span.0));
            remove_unchanged(old_text, new_text, removed, &mut added);
        }
        added
            .into_iter()
            .map(|candidate| SyntaxOccurrence {
                concept: candidate.concept,
                token_span: candidate.span,
                symbol: candidate.symbol,
            })
            .collect()
    }

    fn region_candidates(&self, range: Range<usize>) -> Vec<Candidate<'a>> {
        let start = self.candidates.partition_point(|c| c.span.0 < range.start);
        self.candidates[start..]
            .iter()
            .take_while(|c| c.span.0 < range.end)
            .filter(|c| c.span.1 <= range.end)
            .cloned()
            .map(|mut c| {
                c.span = (c.span.0 - range.start, c.span.1 - range.start);
                c
            })
            .collect()
    }
}

fn remove_unchanged<'a>(
    old: &str,
    new: &str,
    before: Vec<Candidate<'a>>,
    after: &mut Vec<Candidate<'a>>,
) {
    let prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = old.as_bytes()[prefix..]
        .iter()
        .rev()
        .zip(new.as_bytes()[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut previous: HashMap<_, _> = before.iter().map(|c| ((c.span, c.key()), c)).collect();
    let match_edges = |after: &mut Vec<Candidate<'a>>,
                       previous: &mut HashMap<_, &Candidate<'a>>,
                       require_same_expression: bool| {
        after.retain(|c| {
            let (start, end) = c.span;
            let span = if end <= prefix {
                (start, end)
            } else if start >= new.len() - suffix {
                (
                    old.len() - (new.len() - start),
                    old.len() - (new.len() - end),
                )
            } else {
                return true;
            };
            let key = (span, c.key());
            if previous.get(&key).is_some_and(|candidate| {
                candidate.owner == c.owner
                    && (!require_same_expression
                        || candidate.chain.map(|chain| chain.exact)
                            == c.chain.map(|chain| chain.exact))
            }) {
                previous.remove(&key);
                false
            } else {
                true
            }
        });
    };

    // Byte edges disambiguate repeated identical expressions. Conflicting expressions must wait.
    match_edges(after, &mut previous, true);

    // Keep intact expressions that moved away from the shared byte edges.
    let reflow = old.contains('\n') || new.contains('\n');
    if reflow || previous.values().any(|candidate| candidate.chain.is_some()) {
        // Normalize upstream optional operators only after preserving exact expression matches.
        for relaxed in [false, true] {
            let mut by_context: HashMap<_, Vec<_>> = HashMap::new();
            for ((span, key), candidate) in &previous {
                if let Some(context) = occurrence_context(old, candidate, reflow, relaxed) {
                    by_context
                        .entry((key.clone(), candidate.owner.clone(), context))
                        .or_default()
                        .push(*span);
                }
            }
            after.retain(|candidate| {
                let key = candidate.key();
                let Some(span) =
                    occurrence_context(new, candidate, reflow, relaxed).and_then(|context| {
                        by_context
                            .get_mut(&(key.clone(), candidate.owner.clone(), context))
                            .and_then(Vec::pop)
                    })
                else {
                    return true;
                };
                previous.remove(&(span, key));
                false
            });
        }
    }

    match_edges(after, &mut previous, false);

    // Keep the existing type-member fallback while confining object values to their own keys.
    let mut by_owner = HashMap::new();
    let mut counts = HashMap::new();
    for ((_, key), candidate) in previous {
        let scope = candidate.object_owner();
        if let Some(owner) = &candidate.owner {
            *by_owner.entry((key.clone(), owner.clone())).or_insert(0) += 1;
        }
        *counts.entry((key, scope)).or_insert(0) += 1;
    }
    after.retain(|c| {
        if let Some(owner) = &c.owner
            && consume(&mut by_owner, (c.key(), owner.clone()))
        {
            consume(&mut counts, (c.key(), c.object_owner()));
            false
        } else {
            true
        }
    });
    after.retain(|c| !consume(&mut counts, (c.key(), c.object_owner())));
}

#[derive(PartialEq, Eq, Hash)]
enum OccurrenceContext<'a> {
    Expression(u128),
    ChainTarget(u64),
    Words(&'a str, &'a str),
}

fn occurrence_context<'a>(
    text: &'a str,
    candidate: &Candidate<'_>,
    reflow: bool,
    relaxed: bool,
) -> Option<OccurrenceContext<'a>> {
    if relaxed {
        return candidate
            .chain
            .map(|chain| OccurrenceContext::ChainTarget(chain.target));
    }
    candidate
        .chain
        .map(|chain| OccurrenceContext::Expression(chain.exact))
        .or_else(|| {
            if !reflow {
                return None;
            }
            let (left, right) = adjacent_words(text, candidate.span)?;
            Some(OccurrenceContext::Words(left, right))
        })
}

fn adjacent_words(text: &str, (start, end): (usize, usize)) -> Option<(&str, &str)> {
    let delimiter = |c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '#'));
    let left = text.get(..start)?.trim_end().rsplit(delimiter).next()?;
    let right = text.get(end..)?.trim_start().split(delimiter).next()?;
    (!left.is_empty() && !right.is_empty()).then_some((left, right))
}

fn consume<K: std::hash::Hash + Eq>(counts: &mut HashMap<K, usize>, key: K) -> bool {
    match counts.get_mut(&key) {
        Some(count) if *count > 0 => {
            *count -= 1;
            true
        }
        _ => false,
    }
}

fn token<'tree>(node: Node<'tree>, kind: &str) -> Option<Node<'tree>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| child.kind() == kind && !child.is_missing())
}

fn member_name(node: Node<'_>) -> Option<Node<'_>> {
    match node.kind() {
        "property_signature" | "public_field_definition" | "field_declaration" => {
            node.child_by_field_name("name")
        }
        "pair" => node.child_by_field_name("key"),
        _ => None,
    }
}

fn member_identity(
    lang: Lang,
    name: Node<'_>,
    source: &str,
    computed_hash: impl FnOnce() -> Option<u64>,
) -> Option<SyntaxIdentity> {
    Some(if lang == Lang::Rust {
        SyntaxIdentity::Text(Rc::from(source))
    } else if name.kind() == "computed_property_name" {
        SyntaxIdentity::ComputedKey(computed_hash()?)
    } else {
        ecma_property_identity(name.kind(), source)
    })
}

#[derive(Default)]
struct ComputedKeys {
    hashes: HashMap<usize, u64>,
    #[cfg(test)]
    visited: usize,
}

impl ComputedKeys {
    fn hash(&mut self, key: Node<'_>, source: &str) -> Option<u64> {
        let start = key.start_byte();
        if !self.hashes.contains_key(&start) {
            self.index(key, source);
        }
        self.hashes.get(&start).copied()
    }

    fn index(&mut self, key: Node<'_>, source: &str) {
        // Hash the parsed shape and leaf text once, including all nested computed keys.
        let mut finish = |node: Node<'_>, hash: DefaultHasher, parents: &mut [DefaultHasher]| {
            #[cfg(test)]
            {
                self.visited += 1;
            }
            let hash = hash.finish();
            if node.kind() == "computed_property_name" {
                self.hashes.insert(node.start_byte(), hash);
            }
            if let Some(parent) = parents.last_mut() {
                hash.hash(parent);
            }
        };
        let mut cursor = key.walk();
        let mut parents = Vec::new();
        loop {
            let node = cursor.node();
            if !is_comment_kind(node.kind()) {
                let mut hash = DefaultHasher::new();
                node.kind_id().hash(&mut hash);
                if cursor.goto_first_child() {
                    parents.push(hash);
                    continue;
                }
                node_text(node, source).hash(&mut hash);
                finish(node, hash, &mut parents);
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return;
                }
                let hash = parents.pop().unwrap();
                finish(cursor.node(), hash, &mut parents);
            }
        }
    }
}

fn type_arguments_hash(node: Node<'_>, tokens: &TokenIndex<'_>) -> Option<u128> {
    node.child_by_field_name("type_arguments")
        .map(|arguments| tokens.node_hash(arguments))
}

fn call_target_hash<'tree>(
    mut node: Node<'tree>,
    tokens: &TokenIndex<'_>,
    cache: &mut HashMap<Node<'tree>, u64>,
) -> u64 {
    // Fold the receiver spine once, treating ordinary and optional operations alike.
    let mut spine = Vec::new();
    let cached = loop {
        if let Some(&hash) = cache.get(&node) {
            break Some(hash);
        }
        let (receiver_field, selector_field) = match node.kind() {
            "member_expression" => ("object", "property"),
            "subscript_expression" => ("object", "index"),
            "call_expression" => ("function", "arguments"),
            _ => break None,
        };
        let (Some(receiver), Some(selector)) = (
            node.child_by_field_name(receiver_field),
            node.child_by_field_name(selector_field),
        ) else {
            break None;
        };
        spine.push((node, selector));
        node = receiver;
    };
    let mut hash = cached.unwrap_or_else(|| {
        let mut base = DefaultHasher::new();
        tokens.node_hash(node).hash(&mut base);
        base.finish()
    });
    for (node, selector) in spine.into_iter().rev() {
        let mut step = DefaultHasher::new();
        (
            hash,
            node.kind_id(),
            tokens.node_hash(selector),
            type_arguments_hash(node, tokens),
        )
            .hash(&mut step);
        hash = step.finish();
        cache.insert(node, hash);
    }
    hash
}

fn object_property_owner(parent: Option<&SyntaxIdentity>, key: &SyntaxIdentity) -> SyntaxIdentity {
    // Fold the path once per property, including nested objects with repeated leaf keys.
    let mut hash = DefaultHasher::new();
    (parent, key).hash(&mut hash);
    SyntaxIdentity::ObjectProperty(hash.finish())
}

fn ecma_property_identity(kind: &str, source: &str) -> SyntaxIdentity {
    match kind {
        "private_property_identifier" => SyntaxIdentity::PrivateKey(Rc::from(source)),
        _ => SyntaxIdentity::Text(Rc::from(ecma_property_name(kind, source).as_ref())),
    }
}

fn ecma_property_name<'a>(kind: &str, source: &'a str) -> Cow<'a, str> {
    let body = match kind {
        "string" => source
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .or_else(|| source.strip_prefix('\'').and_then(|s| s.strip_suffix('\''))),
        "property_identifier" => Some(source),
        _ => None,
    };
    let Some(body) = body else {
        return Cow::Borrowed(source);
    };
    if !body.contains('\\') {
        return Cow::Borrowed(body);
    }

    // Escaped JavaScript names represent UTF-16 code units, including surrogate pairs.
    decode_property_escapes(body).map_or(Cow::Borrowed(source), Cow::Owned)
}

fn decode_property_escapes(mut body: &str) -> Option<String> {
    let mut units = Vec::new();
    while let Some((plain, escaped)) = body.split_once('\\') {
        units.extend(plain.encode_utf16());
        let mut chars = escaped.chars();
        let escape = chars.next()?;
        body = chars.as_str();
        let value = match escape {
            'u' | 'x' => {
                let hex = if escape == 'u'
                    && let Some(braced) = body.strip_prefix('{')
                {
                    let (hex, rest) = braced.split_once('}')?;
                    body = rest;
                    hex
                } else {
                    let (hex, rest) = body.split_at_checked(if escape == 'u' { 4 } else { 2 })?;
                    body = rest;
                    hex
                };
                if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return None;
                }
                u32::from_str_radix(hex, 16).ok()?
            }
            'b' => 8,
            'f' => 12,
            'n' => 10,
            'r' => 13,
            't' => 9,
            'v' => 11,
            '0' if !body.as_bytes().first().is_some_and(u8::is_ascii_digit) => 0,
            '0'..='9' => return None,
            '\r' => {
                body = body.strip_prefix('\n').unwrap_or(body);
                continue;
            }
            '\n' | '\u{2028}' | '\u{2029}' => continue,
            c => c as u32,
        };
        if let Ok(unit) = u16::try_from(value) {
            units.push(unit);
        } else {
            units.extend_from_slice(char::from_u32(value)?.encode_utf16(&mut [0; 2]));
        }
    }
    units.extend(body.encode_utf16());
    String::from_utf16(&units).ok()
}

fn classify_ecma(
    node: Node<'_>,
    src: &str,
    mut emit: impl FnMut(SyntaxConceptId, Range<usize>, Option<Range<usize>>),
) {
    use SyntaxConceptId::*;

    let mut mark = |concept, node: Node<'_>| emit(concept, node.byte_range(), None);
    let mut keyword = |concept, kind| {
        if let Some(keyword) = token(node, kind) {
            mark(concept, keyword);
        }
    };
    match node.kind() {
        "property_signature" | "public_field_definition" => {
            keyword(Readonly, "readonly");
            if let (Some(name), Some(question)) =
                (node.child_by_field_name("name"), token(node, "?"))
            {
                emit(
                    OptionalProperty,
                    question.byte_range(),
                    Some(name.byte_range()),
                );
            }
        }
        "required_parameter" | "optional_parameter" => {
            if let Some(readonly) = token(node, "readonly")
                && let Some(method) = node.parent().and_then(|params| params.parent())
                && method.kind() == "method_definition"
                && method
                    .parent()
                    .is_some_and(|body| body.kind() == "class_body")
                && method.child_by_field_name("name").is_some_and(|name| {
                    name.kind() != "computed_property_name"
                        && matches!(
                            ecma_property_identity(name.kind(), node_text(name, src)),
                            SyntaxIdentity::Text(name) if name.as_ref() == "constructor"
                        )
                })
                && token(method, "static").is_none()
            {
                mark(Readonly, readonly);
            }
        }
        "readonly_type" | "index_signature" => keyword(Readonly, "readonly"),
        "predefined_type" => match node_text(node, src) {
            "unknown" => mark(UnknownType, node),
            "any" => mark(AnyType, node),
            _ => {}
        },
        "generic_type" => {
            if let Some(name) = node.child_by_field_name("name")
                && name.kind() == "type_identifier"
            {
                let concept = match node_text(name, src) {
                    "Pick" => PickType,
                    "Omit" => OmitType,
                    "Record" => RecordType,
                    "Partial" => PartialType,
                    "Required" => RequiredType,
                    _ => return,
                };
                mark(concept, name);
            }
        }
        "as_expression" => {
            if let (Some(start), Some(end)) = (token(node, "as"), token(node, "const")) {
                emit(AsConst, start.start_byte()..end.end_byte(), None);
            }
        }
        "non_null_expression" => keyword(NonNullAssertion, "!"),
        "binary_expression" => keyword(NullishCoalescing, "??"),
        "optional_chain" => mark(OptionalChaining, node),
        "member_expression" | "subscript_expression" | "call_expression" => {
            keyword(OptionalChaining, "?.");
        }
        "import_statement" | "export_statement" => {
            let (concept, first) = if node.kind() == "import_statement" {
                (ImportType, "import")
            } else {
                (ExportType, "export")
            };
            let type_token = token(node, "type").or_else(|| {
                let declaration = node.child_by_field_name("declaration")?;
                (declaration.kind() == "type_alias_declaration")
                    .then(|| token(declaration, "type"))
                    .flatten()
            });
            if let (Some(start), Some(end)) = (token(node, first), type_token) {
                let start = if start.start_position().row == end.start_position().row {
                    start
                } else {
                    end
                };
                emit(concept, start.start_byte()..end.end_byte(), None);
            }
        }
        "import_specifier" => keyword(ImportType, "type"),
        "export_specifier" => keyword(ExportType, "type"),
        "union_type" => keyword(UnionType, "|"),
        "intersection_type" => keyword(IntersectionType, "&"),
        "extends_clause"
        | "class_heritage"
        | "extends_type_clause"
        | "constraint"
        | "conditional_type" => {
            keyword(Extends, "extends");
        }
        "function_declaration"
        | "function_expression"
        | "arrow_function"
        | "method_definition"
        | "generator_function"
        | "generator_function_declaration" => keyword(Async, "async"),
        "await_expression" | "for_in_statement" => keyword(Await, "await"),
        _ => {}
    }
}

fn rust_type<'tree>(node: Node<'tree>, src: &str) -> Option<(SyntaxConceptId, Node<'tree>)> {
    use SyntaxConceptId::*;
    let name = node.child_by_field_name("name").unwrap_or(node);
    let (concept, module, alternate_crate) = match node_text(name, src) {
        "Option" => (OptionType, "option", "core"),
        "Result" => (ResultType, "result", "core"),
        "Arc" => (Arc, "sync", "alloc"),
        "Mutex" => (Mutex, "sync", "std"),
        "Cow" => (Cow, "borrow", "alloc"),
        _ => return None,
    };
    if node == name {
        return Some((concept, name));
    }
    let mut segments = Vec::new();
    walk_leaves(node, src, |_, _, text, is_comment| {
        if !is_comment && text != "::" {
            segments.push(text);
        }
    });
    matches!(segments.as_slice(), [krate, path, _] if (*krate == "std" || *krate == alternate_crate) && *path == module)
        .then_some((concept, name))
}

/// True when `kind` occurs anywhere inside `node`, including nested use lists.
fn tree_contains(node: Node<'_>, kind: &str) -> bool {
    let mut cursor = node.walk();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if current.kind() == kind {
            return true;
        }
        cursor.reset(current);
        stack.extend(current.named_children(&mut cursor));
    }
    false
}

/// A complete Rust path worth explaining, excluding nested prefixes, use trees,
/// macro names, and attribute paths. A single segment has no `path` field.
fn is_rust_path_occurrence(node: Node<'_>) -> bool {
    if node.child_by_field_name("path").is_none() {
        return false;
    }
    let mut current = node.parent();
    while let Some(parent) = current {
        if matches!(
            parent.kind(),
            "scoped_identifier"
                | "scoped_type_identifier"
                | "use_declaration"
                | "macro_invocation"
                | "macro_definition"
                | "attribute"
        ) {
            return false;
        }
        current = parent.parent();
    }
    true
}

fn classify_rust(
    node: Node<'_>,
    src: &str,
    mut emit: impl FnMut(SyntaxConceptId, Range<usize>, Option<Range<usize>>),
) {
    use SyntaxConceptId::*;

    let mut mark = |concept, node: Node<'_>| emit(concept, node.byte_range(), None);
    if matches!(node.kind(), "scoped_identifier" | "scoped_type_identifier")
        && is_rust_path_occurrence(node)
    {
        mark(TypePath, node);
    }
    match node.kind() {
        "try_expression" => {
            if let Some(question) = token(node, "?") {
                mark(TryOperator, question);
            }
        }
        "type_identifier" | "scoped_type_identifier" => {
            let parent = node.parent();
            if parent.is_some_and(|p| p.child_by_field_name("name") == Some(node)) {
                return;
            }
            if let Some((concept, name)) = rust_type(node, src)
                && (!matches!(concept, OptionType | ResultType)
                    || parent.is_some_and(|p| p.kind() == "generic_type"))
            {
                mark(concept, name);
            }
        }
        "scoped_identifier" => {
            if let Some(path) = node.child_by_field_name("path")
                && let Some((concept @ (Arc | Mutex | Cow), name)) = rust_type(path, src)
            {
                mark(concept, name);
            }
        }
        "abstract_type" => {
            if let Some(keyword) = token(node, "impl") {
                mark(ImplTrait, keyword);
            }
        }
        "call_expression" => {
            let Some(callee) = node.child_by_field_name("function") else {
                return;
            };
            let callee = crate::syntax::rust::unwrap_callee(callee);
            if callee.kind() == "field_expression"
                && let Some(field) = callee.child_by_field_name("field")
            {
                match node_text(field, src) {
                    "unwrap" => mark(Unwrap, field),
                    "expect" => mark(Expect, field),
                    _ => {}
                }
            }
        }
        "if_expression" => {
            if let Some(start) = token(node, "if")
                && let Some(condition) = node.child_by_field_name("condition")
            {
                let first = if condition.kind() == "let_chain" {
                    first_non_comment_named_child(condition).unwrap_or(condition)
                } else {
                    condition
                };
                if first.kind() == "let_condition"
                    && let Some(end) = token(first, "let")
                {
                    emit(IfLet, start.start_byte()..end.end_byte(), None);
                }
            }
        }
        "let_declaration" => {
            if let Some(keyword) = token(node, "else") {
                mark(LetElse, keyword);
            }
        }
        "use_declaration" => {
            if let Some(argument) = node.child_by_field_name("argument") {
                let concept = if tree_contains(argument, "use_as_clause") {
                    UseAlias
                } else {
                    UseImport
                };
                mark(concept, argument);
            }
        }
        "lifetime" => emit(Lifetime, node.byte_range(), Some(node.byte_range())),
        "attribute" => {
            if let Some(path) = first_non_comment_named_child(node)
                && path.kind() == "identifier"
                && node_text(path, src) == "serde"
                && let Some(args) = node.child_by_field_name("arguments")
            {
                serde_args(args, src, emit);
            }
        }
        _ => {}
    }
}

fn serde_args(
    args: Node<'_>,
    src: &str,
    mut emit: impl FnMut(SyntaxConceptId, Range<usize>, Option<Range<usize>>),
) {
    use SyntaxConceptId::*;

    let mut cursor = args.walk();
    let children: Vec<_> = args
        .children(&mut cursor)
        .filter(|c| !is_comment_kind(c.kind()))
        .collect();
    let [open, items @ .., close] = children.as_slice() else {
        return;
    };
    if open.kind() != "(" || close.kind() != ")" || close.is_missing() {
        return;
    }
    for item in items.split(|n| n.kind() == ",") {
        let (name, value) = match item {
            [name] => (*name, None),
            [name, equals, value]
                if equals.kind() == "="
                    && matches!(value.kind(), "string_literal" | "raw_string_literal") =>
            {
                (*name, Some(value.byte_range()))
            }
            _ => continue,
        };
        let concept = match (node_text(name, src), value.is_some()) {
            ("default", _) => Some(SerdeDefault),
            ("flatten", false) => Some(SerdeFlatten),
            ("skip_serializing_if", true) => Some(SerdeSkipSerializingIf),
            _ => None,
        };
        if let Some(concept) = concept {
            emit(concept, name.byte_range(), value);
        }
    }
}

fn opaque(kind: &str) -> bool {
    is_comment_kind(kind)
        || matches!(
            kind,
            "string"
                | "string_fragment"
                | "escape_sequence"
                | "regex"
                | "regex_pattern"
                | "jsx_text"
                | "string_literal"
                | "raw_string_literal"
                | "char_literal"
                | "token_tree"
        )
}

fn unterminated_start(lang: Lang, node: Node<'_>, src: &str, last_end: usize) -> Option<usize> {
    let start = node.start_byte();
    let gap = src.get(last_end..start)?.trim_start();
    let tail = src.get(start..)?;
    // Recovery can omit an unfinished Rust raw string opener from the tree.
    let gap_start = start - gap.len();
    if lang == Lang::Rust
        && (!gap.is_empty() || node.child_count() == 0)
        && ["r", "br", "cr"].iter().any(|prefix| {
            src[gap_start..]
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.trim_start_matches('#').starts_with('"'))
        })
    {
        return Some(gap_start);
    }
    if node.child_count() != 0 {
        return None;
    }
    match node.kind() {
        "/*" | "/" if tail.starts_with("/*") => Some(start),
        "\"" => Some(start),
        "'" if lang != Lang::Rust
            || node
                .parent()
                .is_none_or(|p| !matches!(p.kind(), "lifetime" | "label")) =>
        {
            Some(start)
        }
        "`" => {
            let closed_template = node.parent().is_some_and(|parent| {
                parent.kind() == "template_string"
                    && parent.child_count() > 1
                    && parent
                        .child(parent.child_count() - 1)
                        .is_some_and(|last| last.kind() == "`" && !last.is_missing())
            });
            (!closed_template).then_some(start)
        }
        _ => None,
    }
}

enum Unterminated {
    Opaque,
    Template { start: usize, end: usize },
}

fn template_prefix_end(opener: Node<'_>, line_end: usize) -> usize {
    if let Some(parent) = opener.parent() {
        let mut cursor = parent.walk();
        for sibling in parent
            .children(&mut cursor)
            .skip_while(|node| *node != opener)
            .skip(1)
        {
            match sibling.kind() {
                "string_fragment" | "escape_sequence" | "template_substitution" => {}
                // An unmatched opener is a sibling of the complete substitution nodes.
                "${" if !sibling.is_missing() => return sibling.start_byte(),
                _ => break,
            }
        }
    }
    line_end
}

fn collect_nodes<'a>(
    lang: Lang,
    tree: &Tree,
    src: &str,
    line: &'a str,
    prefix: usize,
    tokens: Option<&TokenIndex<'_>>,
) -> (Vec<Candidate<'a>>, Option<Unterminated>, ComputedKeys) {
    let root = tree.root_node();
    let mut cursor = root.walk();
    let mut stack: Vec<(_, Option<SyntaxIdentity>)> = vec![(root, None)];
    let mut found = Vec::new();
    let mut last_end = 0;
    let mut unterminated = None;
    let recovering = root.has_error() && prefix == 0;
    let mut computed_keys = ComputedKeys::default();
    let mut targets = HashMap::new();
    while let Some((node, owner)) = stack.pop() {
        if node.is_missing() {
            continue;
        }
        let opaque = opaque(node.kind());
        let cutoff = if node.kind() == "regex" && node_text(node, src).starts_with("/*") {
            // A recovered ECMAScript regex can begin at an unfinished block comment.
            Some(node.start_byte())
        } else if recovering && !opaque {
            unterminated_start(lang, node, src, last_end)
        } else {
            None
        };
        if let Some(start) = cutoff {
            found.retain(|c: &Candidate<'_>| c.span.1 + prefix <= start);
            unterminated = Some(
                if lang != Lang::Rust && node.kind() == "`" && start == node.start_byte() {
                    Unterminated::Template {
                        start,
                        end: template_prefix_end(node, line.len()),
                    }
                } else {
                    Unterminated::Opaque
                },
            );
            break;
        }
        if !opaque {
            let original_text = |range: Range<usize>| {
                if range.start < prefix {
                    return None;
                }
                line.get(range.start - prefix..range.end - prefix)
            };
            let owner = member_name(node)
                .and_then(|name| {
                    let text = original_text(name.byte_range())?;
                    let key = member_identity(lang, name, text, || computed_keys.hash(name, src))?;
                    Some(if node.kind() == "pair" {
                        object_property_owner(owner.as_ref(), &key)
                    } else {
                        key
                    })
                })
                .or(owner);
            let emit = |concept: SyntaxConceptId,
                        span: Range<usize>,
                        detail: Option<Range<usize>>| {
                if span.start < prefix || span.is_empty() {
                    return;
                }
                let span = (span.start - prefix, span.end - prefix);
                if line.get(span.0..span.1).is_some() {
                    let detail = detail.and_then(original_text);
                    let symbol = detail.filter(|_| concept == SyntaxConceptId::OptionalProperty);
                    found.push(Candidate {
                        concept,
                        span,
                        identity: if symbol.is_some() {
                            owner.clone()
                        } else if is_path_concept(concept.wire_id()) {
                            let path = node.child_by_field_name("argument").unwrap_or(node);
                            Some(SyntaxIdentity::Text(Rc::from(normalized_code_text(
                                path, src,
                            ))))
                        } else {
                            detail.map(|text| SyntaxIdentity::Text(Rc::from(text)))
                        },
                        owner: owner.clone(),
                        chain: match concept {
                            SyntaxConceptId::OptionalChaining => tokens.and_then(|tokens| {
                                let expr = if node.kind() == "optional_chain" {
                                    node.parent()?
                                } else {
                                    node
                                };
                                Some(ChainIdentity {
                                    exact: tokens.node_hash(expr),
                                    target: call_target_hash(expr, tokens, &mut targets),
                                })
                            }),
                            _ => None,
                        },
                        symbol,
                    });
                }
            };
            if lang == Lang::Rust {
                classify_rust(node, src, emit);
            } else {
                classify_ecma(node, src, emit);
            }
            if node.child_count() > 0 {
                let start = stack.len();
                cursor.reset(node);
                stack.extend(
                    node.children(&mut cursor)
                        .map(|child| (child, owner.clone())),
                );
                stack[start..].reverse();
                continue;
            }
        }
        last_end = node.end_byte();
    }
    found.sort_by_key(|c| c.span);
    found.dedup_by(|a, b| a.span == b.span && a.key() == b.key());
    (found, unterminated, computed_keys)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LineContext {
    AsWritten,
    PossibleMember,
    Member,
}

fn collect_fragment<'a>(
    lang: Lang,
    line: &'a str,
    prefix: &str,
    suffix: &str,
) -> Option<Vec<Candidate<'a>>> {
    let source = format!("{prefix}{line}{suffix}");
    let tree = parse_tree(lang, &source)?;
    (!tree.root_node().has_error())
        .then(|| collect_nodes(lang, &tree, &source, line, prefix.len(), None).0)
}

fn collect_open_template(
    lang: Lang,
    line: &str,
    start: usize,
    end: usize,
) -> Option<Vec<Candidate<'_>>> {
    let visible = line.get(..end)?;
    let source = format!("{visible}\n`");
    let tree = parse_tree(lang, &source)?;
    let template = tree
        .root_node()
        .descendant_for_byte_range(start, source.len())?;
    // Require the synthetic delimiter to close this opener, including all its substitutions.
    (template.kind() == "template_string"
        && !template.has_error()
        && template.byte_range() == (start..source.len()))
        .then(|| collect_nodes(lang, &tree, &source, visible, 0, None).0)
}

fn collect(lang: Lang, line: &str, prefer_member: bool) -> (Vec<Candidate<'_>>, LineContext) {
    use LineContext::*;

    let Some(tree) = parse_tree(lang, line) else {
        return (Vec::new(), AsWritten);
    };
    let (direct, unterminated, _) = collect_nodes(lang, &tree, line, line, 0, None);
    if let Some(tail) = unterminated {
        let notes = match tail {
            Unterminated::Opaque => direct,
            Unterminated::Template { start, end } => {
                collect_open_template(lang, line, start, end).unwrap_or(direct)
            }
        };
        return (notes, AsWritten);
    }

    let ts = matches!(lang, Lang::Typescript | Lang::Tsx);
    let root = tree.root_node();
    if !root.has_error() {
        if ts
            && single_non_comment_named_child(root).is_some_and(|n| n.kind() == "labeled_statement")
        {
            // Well-known utility types can indicate an indented member even on an added row.
            // A paired member can disambiguate other labels, including `field: unknown`.
            if (prefer_member || line.starts_with(char::is_whitespace))
                && let Some(member) = collect_type_member(lang, line)
                && (prefer_member
                    || member.iter().any(|c| {
                        matches!(
                            c.concept,
                            SyntaxConceptId::PickType
                                | SyntaxConceptId::OmitType
                                | SyntaxConceptId::RecordType
                                | SyntaxConceptId::PartialType
                                | SyntaxConceptId::RequiredType
                        )
                    }))
            {
                return (member, Member);
            }
            return (direct, PossibleMember);
        }
        return (direct, AsWritten);
    }

    // Prefer the original parse. Try narrow fragment contexts only after a syntax error,
    // and only accept a context that parses cleanly with its synthetic scaffolding.
    let trimmed = line.trim();
    let rust = lang == Lang::Rust;
    let has_brace = trimmed.contains('{');
    let fragments = [
        (has_brace, "", "\n}"),
        (rust && has_brace, "", "\n};"),
        (
            rust && has_brace && trimmed.starts_with("else "),
            "if false {} ",
            "\n}",
        ),
        (
            ts && trimmed.starts_with("import ") && has_brace,
            "",
            "\n} from '';",
        ),
        (rust && trimmed.starts_with('.'), "__rocky_value", "\n;"),
        (
            !rust && (trimmed.starts_with("?.") || trimmed.starts_with("??")),
            "__rocky_value",
            "\n;",
        ),
        (ts && trimmed.starts_with("as "), "__rocky_value ", "\n;"),
        (
            ts && trimmed.starts_with(['|', '&']),
            "type __Rocky = ",
            "\n;",
        ),
        (
            !rust && has_brace && trimmed.starts_with("async "),
            "class __Rocky {\n",
            "\n}\n}",
        ),
        (rust, "struct __Rocky {\n", "\n}"),
    ];
    for (enabled, prefix, suffix) in fragments {
        if enabled && let Some(notes) = collect_fragment(lang, line, prefix, suffix) {
            return (notes, AsWritten);
        }
    }
    if ts && let Some(notes) = collect_type_member(lang, line) {
        return (notes, Member);
    }
    (direct, AsWritten)
}

fn collect_type_member(lang: Lang, line: &str) -> Option<Vec<Candidate<'_>>> {
    collect_fragment(lang, line, "type __Rocky = {\n", "\n};")
}

#[cfg(test)]
mod tests {
    use super::*;
    use Lang::{Javascript, Rust, Tsx, Typescript};
    use SyntaxConceptId::*;

    fn assert_notes(
        lang: Lang,
        old: Option<&str>,
        new: &str,
        expected: &[(SyntaxConceptId, &str)],
    ) {
        let notes = explain_diff_change(lang, old, new);
        let observed: Vec<_> = notes
            .iter()
            .map(|note| {
                let (start, end) = note.token_span;
                (note.concept, &new[start..end])
            })
            .collect();
        assert_eq!(observed, expected, "{lang:?}: {old:?} -> {new}");
    }

    #[test]
    fn round3_nested_computed_keys_use_bounded_token_index_work() {
        use crate::syntax::take_token_index_work;

        const DEPTH: usize = 96;
        const KEY_BYTES: usize = 4096;
        let key = "x".repeat(KEY_BYTES);
        let before = format!(
            "const data = {{ {}[{key}]: leaf?.value, {} }};",
            "[{ ".repeat(DEPTH),
            "}]: leaf?.value, ".repeat(DEPTH),
        );
        let after = format!(
            "const data = {{ {}[ /* deepest */ {key} ]: leaf?.value, {} }};",
            "[ /* layout */ { ".repeat(DEPTH),
            "} ]: leaf?.value, ".repeat(DEPTH),
        );

        take_token_index_work();
        let old = DiffSyntax::new(Typescript, &before).unwrap();
        let new = DiffSyntax::new(Typescript, &after).unwrap();
        assert_eq!(old.candidates.len(), DEPTH + 1);
        assert_eq!(new.candidates.len(), DEPTH + 1);
        assert!(
            new.explain_region(0..after.len(), Some((&old, 0..before.len())))
                .is_empty()
        );

        let [builds, indexed_bytes, queries] = take_token_index_work();
        assert_eq!(builds, 2);
        assert!(indexed_bytes <= before.len() + after.len());
        assert!(queries <= 6 * (DEPTH + 1));
        assert!(2 * (DEPTH + 1) * KEY_BYTES > 30 * indexed_bytes);
        assert_eq!(old.computed_keys.hashes.len(), DEPTH + 1);
        assert_eq!(new.computed_keys.hashes.len(), DEPTH + 1);
        let key_visits = old.computed_keys.visited + new.computed_keys.visited;
        assert!(
            key_visits
                <= old.tree.root_node().descendant_count()
                    + new.tree.root_node().descendant_count()
        );
        eprintln!(
            "nested computed key work: {builds} indexes, {indexed_bytes} token bytes, {queries} range queries, {key_visits} key node visits"
        );
    }

    #[test]
    fn round4_optional_receiver_spine_reuses_normalized_prefixes() {
        use crate::syntax::take_token_index_work;

        const SELECTORS: usize = 128;
        let source = format!("api{};", "?.selector".repeat(SELECTORS));
        take_token_index_work();
        let index = DiffSyntax::new(Typescript, &source).unwrap();
        assert_eq!(index.candidates.len(), SELECTORS);
        let [builds, _, queries] = take_token_index_work();
        assert_eq!(builds, 1);
        assert!(queries <= 2 * SELECTORS + 1);
    }

    #[test]
    fn codex_hook_array_diff_preserves_existing_record() {
        let old = "type CodexHookArrays = Record<string, { hooks: JsonObject[] }[]>;";
        let new =
            "type CodexHookArrays = Record<string, { matcher?: unknown; hooks: JsonObject[] }[]>;";
        assert_notes(
            Typescript,
            Some(old),
            new,
            &[(OptionalProperty, "?"), (UnknownType, "unknown")],
        );
        let notes = explain_diff_change(Typescript, Some(old), new);
        assert_eq!(notes[0].symbol.as_deref(), Some("matcher"));
    }

    #[test]
    fn typescript_glossary_constructs() {
        let cases: &[_] = &[
            (
                Typescript,
                "  readonly naïve?: unknown;",
                &[
                    (Readonly, "readonly"),
                    (OptionalProperty, "?"),
                    (UnknownType, "unknown"),
                ][..],
            ),
            (
                Typescript,
                "  nested?: Pick<T, 'a'>,",
                &[(OptionalProperty, "?"), (PickType, "Pick")],
            ),
            (
                Typescript,
                "type T = Omit<Target, 'a'> & Record<string, any>;",
                &[
                    (OmitType, "Omit"),
                    (IntersectionType, "&"),
                    (RecordType, "Record"),
                ],
            ),
            (
                Typescript,
                "type T = Required<Partial<X>> | any;",
                &[
                    (RequiredType, "Required"),
                    (PartialType, "Partial"),
                    (UnionType, "|"),
                ],
            ),
            (
                Typescript,
                "type T = string | any;",
                &[(UnionType, "|"), (AnyType, "any")],
            ),
            (
                Typescript,
                "let a = value!; let b = {} as const;",
                &[(NonNullAssertion, "!"), (AsConst, "as const")],
            ),
            (
                Typescript,
                "import type { T } from './f'; export type { T };",
                &[(ImportType, "import type"), (ExportType, "export type")],
            ),
            (
                Typescript,
                "import { type T, type S } from './f';",
                &[(ImportType, "type")],
            ),
            (
                Typescript,
                "export type T = unknown;",
                &[(ExportType, "export type"), (UnknownType, "unknown")],
            ),
            (
                Typescript,
                "type T<X extends P> = X extends Q ? X : P;",
                &[(Extends, "extends")],
            ),
            (
                Typescript,
                "interface T extends P {}",
                &[(Extends, "extends")],
            ),
            (Javascript, "class T extends P {}", &[(Extends, "extends")]),
            (
                Javascript,
                "async () => await obj?.value ?? other",
                &[(Async, "async"), (Await, "await"), (OptionalChaining, "?.")],
            ),
            (
                Javascript,
                "const a = obj?.[0] ?? fallback;",
                &[(OptionalChaining, "?."), (NullishCoalescing, "??")],
            ),
            (
                Tsx,
                "const a = <div>{handler?.()}</div>;",
                &[(OptionalChaining, "?.")],
            ),
        ];
        for (lang, line, expected) in cases {
            assert_notes(*lang, None, line, expected);
        }
    }

    #[test]
    fn rust_glossary_constructs_and_fragments() {
        let cases: &[_] = &[
            (
                "    café: Option<Result<T, E>>,",
                &[(OptionType, "Option"), (ResultType, "Result")][..],
            ),
            (
                "    field: std::sync::Arc<Mutex<Cow<'a, str>>>,",
                &[(TypePath, "std::sync::Arc"), (Arc, "Arc"), (Mutex, "Mutex")][..],
            ),
            (
                "    #[serde(default, flatten, skip_serializing_if = \"Option::is_none\")]",
                &[
                    (SerdeDefault, "default"),
                    (SerdeFlatten, "flatten"),
                    (SerdeSkipSerializingIf, "skip_serializing_if"),
                ],
            ),
            (
                "    #[serde(default = \"make_default\")]",
                &[(SerdeDefault, "default")],
            ),
            ("    let value = input.parse()?;", &[(TryOperator, "?")]),
            (
                "    let first = opt.unwrap(); let second = res.expect(\"valid\");",
                &[(Unwrap, "unwrap"), (Expect, "expect")],
            ),
            (
                "        .expect(\"valid\")?;",
                &[(Expect, "expect"), (TryOperator, "?")],
            ),
            (
                "    fn items<'a>() -> impl Iterator<Item = &'a str> {",
                &[(Lifetime, "'a"), (ImplTrait, "impl")],
            ),
            ("    if let Some(value) = input {", &[(IfLet, "if let")]),
            ("    let Some(value) = input else {", &[(LetElse, "else")]),
            (
                "    let m = Arc::new(Mutex::new(value));",
                &[(Arc, "Arc"), (TypePath, "Arc::new"), (Mutex, "Mutex")],
            ),
        ];
        for (line, expected) in cases {
            assert_notes(Rust, None, line, expected);
        }
        assert_notes(
            Rust,
            Some("    value: Option<T>,"),
            "    #[serde(default)] value: Option<T>,",
            &[(SerdeDefault, "default")],
        );
        assert_notes(
            Rust,
            Some("    let first = opt.unwrap();"),
            "    let first = opt.unwrap()?;",
            &[(TryOperator, "?")],
        );
        assert_notes(
            Rust,
            Some("    #[serde(skip_serializing_if = \"is_empty\")]"),
            "    #[serde(skip_serializing_if = \"is_zero\")]",
            &[(SerdeSkipSerializingIf, "skip_serializing_if")],
        );
    }

    #[test]
    fn type_path_detected_on_associated_call() {
        assert_notes(
            Rust,
            None,
            "let p = ThemePalette::dark();",
            &[(TypePath, "ThemePalette::dark")],
        );
        assert_notes(
            Rust,
            None,
            "let p = crate::ui::theme::ThemePalette::dark();",
            &[(TypePath, "crate::ui::theme::ThemePalette::dark")],
        );
    }

    #[test]
    fn type_path_not_detected_in_use_or_macro() {
        let concepts = |line: &str| -> Vec<SyntaxConceptId> {
            explain_diff_change(Rust, None, line)
                .into_iter()
                .map(|note| note.concept)
                .collect()
        };
        assert!(!concepts("use a::B;").contains(&TypePath));
        assert!(!concepts("use a::{b::C, d as E};").contains(&TypePath));
        assert!(!concepts("#[foo::bar]").contains(&TypePath));
        assert!(!concepts("println!(\"{}\", x);").contains(&TypePath));
        assert!(!concepts("std::println!(\"{}\", x);").contains(&TypePath));
    }

    #[test]
    fn use_import_detected() {
        assert_notes(
            Rust,
            None,
            "use crate::ui::theme::ThemePalette;",
            &[(UseImport, "crate::ui::theme::ThemePalette")],
        );
    }

    #[test]
    fn use_alias_detected_alone() {
        assert_notes(
            Rust,
            None,
            "use std::io::Result as IoResult;",
            &[(UseAlias, "std::io::Result as IoResult")],
        );
    }

    #[test]
    fn rust_path_delta_uses_normalized_targets() {
        let cases = [
            (
                "let p = ThemePalette::dark();",
                "let p = ThemePalette::light();",
                Some((TypePath, "ThemePalette::light")),
            ),
            (
                "let x = Foo::a(Bar::b());",
                "let x = Foo::a(Baz::c());",
                Some((TypePath, "Baz::c")),
            ),
            ("use a::B;", "use a::C;", Some((UseImport, "a::C"))),
            (
                "use a::B as C;",
                "use a::D as C;",
                Some((UseAlias, "a::D as C")),
            ),
            (
                "let p = ThemePalette::dark();",
                "let q = ThemePalette /* retained */ :: dark();",
                None,
            ),
            ("use a::{B as D, C};", "use a :: { B as D,  C };", None),
        ];
        let prefix = "fn example() {\n";
        for (before, after, expected) in cases {
            let expected = expected.as_slice();
            assert_notes(Rust, Some(before), after, expected);
            let before_file = format!("{prefix}{before}\n}}\n");
            let after_file = format!("{prefix}{after}\n}}\n");
            let old = DiffSyntax::new(Rust, &before_file).unwrap();
            let new = DiffSyntax::new(Rust, &after_file).unwrap();
            let notes = new.explain_region(
                prefix.len()..prefix.len() + after.len(),
                Some((&old, prefix.len()..prefix.len() + before.len())),
            );
            let observed: Vec<_> = notes
                .iter()
                .map(|note| (note.concept, &after[note.token_span.0..note.token_span.1]))
                .collect();
            assert_eq!(observed, expected, "{before:?} -> {after:?}");
        }
    }

    #[test]
    fn ignores_literals_comments_and_other_syntax() {
        let cases = [
            (Typescript, r#"const value = "matcher?: unknown";"#),
            (Typescript, r#"const value = "matcher?: unknown"#),
            (Typescript, "// matcher?: unknown"),
            (Typescript, "/* matcher?: unknown"),
            (Typescript, "/* matcher?: unknown */"),
            (Typescript, "const value = `matcher?: unknown`;"),
            (Typescript, "const value = `matcher?: unknown"),
            (Javascript, "const value = /matcher?: unknown/;"),
            (Javascript, "let x = a ? b : c; const y = !a; a | b; a & b;"),
            (
                Typescript,
                "let unknown = any; const readonly = obj.Record; Record<T>();",
            ),
            (
                Typescript,
                "type T = other.Record<X>; type U = { unknown: string; any: string };",
            ),
            (Typescript, "type T = { readonly: boolean; };"),
            (Typescript, "type T = () => void;"),
            (
                Typescript,
                "import type from './runtime'; const x = obj.async();",
            ),
            (Tsx, "const x = <div>readonly property?: unknown ??</div>;"),
            (
                Rust,
                r##"const S: &str = r#"#[serde(default)] opt.unwrap()?"#;"##,
            ),
            (
                Rust,
                r##"const S: &str = r#"#[serde(default)] opt.unwrap()?"##,
            ),
            (Rust, "// #[serde(default)] opt.unwrap()?"),
            (Rust, "/* #[serde(default)] opt.unwrap()?"),
            (Rust, "/* outer /* opt.unwrap()? */ #[serde(default)] */"),
            (Rust, "#[allow(default)] #[serde(rename = \"flatten\")]"),
            (Rust, "impl Trait for Value {}"),
            (
                Rust,
                "let x = a.expect; let label = '?'; 'retry: loop { break 'retry; }",
            ),
            (Rust, "while let Some(x) = iter.next() {}"),
            (Rust, "let t = opt.unwrap_or(0); let a = unwrap();"),
            (Lang::Plain, "matcher?: unknown"),
            (Lang::Json, "matcher?: unknown"),
        ];
        for (lang, line) in cases {
            assert_notes(lang, None, line, &[]);
        }
        assert_notes(
            Typescript,
            None,
            "const x = `literal ${obj?.foo}`;",
            &[(OptionalChaining, "?.")],
        );
    }

    #[test]
    fn delta_preserves_the_span_of_the_new_repeated_concept() {
        let old = "type Old = { a: string; b: unknown; };";
        let new = "type New = { a: unknown; b: unknown; c: string; };";
        assert_notes(Typescript, Some(old), new, &[(UnknownType, "unknown")]);
        assert_eq!(
            explain_diff_change(Typescript, Some(old), new)[0].token_span,
            (16, 23)
        );

        let old = "type Old = { a: string; b: unknown };";
        let new = "type New = { a: unknown; b: unknown; c: unknown };";
        assert_eq!(
            explain_diff_change(Typescript, Some(old), new)[0].token_span,
            (16, 23)
        );
    }

    #[test]
    fn type_members_use_a_shared_context_on_both_sides() {
        assert_notes(
            Typescript,
            Some("  field: unknown;"),
            "  field?: unknown;",
            &[(OptionalProperty, "?")],
        );
        assert_notes(
            Typescript,
            Some("  field?: string;"),
            "  field: unknown;",
            &[(UnknownType, "unknown")],
        );
        assert_notes(
            Typescript,
            Some("  field?: unknown;"),
            "  field: unknown;",
            &[],
        );
        assert_notes(
            Typescript,
            None,
            "  value: Record<string, string>;",
            &[(RecordType, "Record")],
        );
        assert_notes(
            Typescript,
            Some("  value: Record<string, string>;"),
            "  value?: Record<string, string>;",
            &[(OptionalProperty, "?")],
        );
        assert_notes(Typescript, None, "  label: unknown;", &[]);
        assert_notes(
            Typescript,
            None,
            "  label: run<Record<string, string>>();",
            &[(RecordType, "Record")],
        );
        assert_notes(Javascript, None, "  label: unknown;", &[]);
    }

    #[test]
    fn readonly_constructor_parameter_property_has_a_note() {
        assert_notes(
            Typescript,
            None,
            "class X { constructor(readonly count: number) {} }",
            &[(Readonly, "readonly")],
        );
        assert_notes(
            Typescript,
            None,
            "class X { constructor(public readonly café: number) {} }",
            &[(Readonly, "readonly")],
        );
        assert_notes(
            Typescript,
            None,
            "class X { constructor(readonly: number) {} }",
            &[],
        );
        assert_notes(
            Typescript,
            None,
            "const x = { constructor(readonly value: number) {} };",
            &[],
        );
    }

    #[test]
    fn leading_nullish_coalescing_keeps_its_original_span() {
        let new = "    ?? defaultValue;";
        assert_notes(Javascript, None, new, &[(NullishCoalescing, "??")]);
        assert_eq!(
            explain_diff_change(Javascript, None, new)[0].token_span,
            (4, 6)
        );
        assert_notes(
            Typescript,
            None,
            "  ?? obj?.fallback",
            &[(NullishCoalescing, "??"), (OptionalChaining, "?.")],
        );
        assert_notes(Javascript, None, "  ??= defaultValue;", &[]);
    }

    #[test]
    fn an_open_template_keeps_complete_substitutions() {
        let new = "const s = `é raw?.text ${obj?.x}";
        for lang in [Javascript, Typescript, Tsx] {
            assert_notes(
                lang,
                None,
                "const s = `literal ${obj?.x}",
                &[(OptionalChaining, "?.")],
            );
            assert_notes(lang, None, new, &[(OptionalChaining, "?.")]);
            let start = new.rfind("?.").unwrap();
            assert_eq!(
                explain_diff_change(lang, None, new)[0].token_span,
                (start, start + 2)
            );
            assert_notes(
                lang,
                None,
                "const s = `literal ${obj?.x}tail\\",
                &[(OptionalChaining, "?.")],
            );
            assert_notes(lang, None, "const s = `literal \\${obj?.x}", &[]);
            assert_notes(lang, None, "const s = `literal ${obj?.x", &[]);
            assert_notes(lang, None, "// const s = `literal ${obj?.x}", &[]);
            assert_notes(lang, Some("const s = `old ${obj?.x}"), new, &[]);
        }
    }

    #[test]
    fn readonly_parameter_properties_accept_quoted_constructor_names() {
        for new in [
            r#"class X { "constructor"(readonly count: number) {} }"#,
            "class X { 'constructor'(readonly café: number) {} }",
            r#"class X { "\x63onstructor"(readonly count: number) {} }"#,
        ] {
            assert_notes(Typescript, None, new, &[(Readonly, "readonly")]);
            let start = new.find("readonly").unwrap();
            assert_eq!(
                explain_diff_change(Typescript, None, new)[0].token_span,
                (start, start + 8)
            );
        }
        assert_notes(
            Typescript,
            None,
            r#"class X { "not constructor"(readonly count: number) {} }"#,
            &[],
        );
        assert_notes(
            Typescript,
            None,
            r#"const x = { "constructor"(readonly count: number) {} };"#,
            &[],
        );
        assert_notes(
            Typescript,
            None,
            r#"class X { ["constructor"](readonly count: number) {} }"#,
            &[],
        );
    }

    #[test]
    fn equivalent_property_spellings_keep_the_existing_occurrence() {
        let old = "type T = { a: unknown };";
        for new in [
            r#"type T = { b: unknown; "a": unknown };"#,
            "type T = { b: unknown; 'a': unknown };",
            r#"type T = { b: unknown; "\u0061": unknown };"#,
        ] {
            assert_notes(Typescript, Some(old), new, &[(UnknownType, "unknown")]);
            assert_eq!(
                explain_diff_change(Typescript, Some(old), new)[0].token_span,
                (14, 21)
            );
        }
        assert_notes(
            Typescript,
            Some("type T = { café?: unknown };"),
            r#"type T = { 'caf\u00E9'?: unknown };"#,
            &[],
        );
        assert_notes(
            Typescript,
            Some("type T = { a?: unknown };"),
            r#"type T = { "\u{61}"?: unknown };"#,
            &[],
        );
        assert_notes(
            Typescript,
            Some(r#"type T = { "a"?: unknown };"#),
            r#"type T = { \u0061?: unknown };"#,
            &[],
        );
        assert_notes(
            Typescript,
            Some(r#"type T = { "😀"?: unknown };"#),
            r#"type T = { "\uD83D\uDE00"?: unknown };"#,
            &[],
        );
        assert_notes(
            Typescript,
            Some("type T = { a?: unknown };"),
            r#"type T = { " a"?: unknown };"#,
            &[(OptionalProperty, "?")],
        );
        let new = r#"type T = { "café"?: string };"#;
        let result = explain_diff_change(Typescript, None, new);
        assert_eq!(result[0].symbol.as_deref(), Some(r#""café""#));
        assert_eq!(&new[result[0].token_span.0..result[0].token_span.1], "?");
        assert_notes(
            Typescript,
            Some(old),
            r#"type T = { "b": unknown; " a": unknown };"#,
            &[(UnknownType, "unknown")],
        );
    }

    #[test]
    fn computed_and_public_string_keys_own_distinct_occurrences() {
        let old = r#"type T = { "[Symbol.iterator]": unknown };"#;
        let new =
            r#"type T = { [Symbol.iterator]: unknown; "[Symbol.iterator]": unknown; z: number };"#;
        assert_notes(Typescript, Some(old), new, &[(UnknownType, "unknown")]);
        assert_eq!(
            explain_diff_change(Typescript, Some(old), new)[0].token_span,
            (30, 37)
        );

        let old = "type T = { [Symbol.iterator]?: number };";
        let new = r#"type T = { "[Symbol.iterator]"?: number };"#;
        assert_notes(Typescript, Some(old), new, &[(OptionalProperty, "?")]);
        assert_notes(
            Typescript,
            Some(old),
            "type T = { [Symbol.iterator]?: string };",
            &[],
        );
    }

    #[test]
    fn private_and_public_string_keys_have_distinct_optional_identity() {
        let old = "class C { #id?: number }";
        let new = r##"class C { "#id"?: number }"##;
        assert_notes(Typescript, Some(old), new, &[(OptionalProperty, "?")]);
        let note = &explain_diff_change(Typescript, Some(old), new)[0];
        assert_eq!(note.token_span, (15, 16));
        assert_eq!(note.symbol.as_deref(), Some(r##""#id""##));
        assert_notes(Typescript, Some(new), old, &[(OptionalProperty, "?")]);
        assert_eq!(
            explain_diff_change(Typescript, Some(new), old)[0]
                .symbol
                .as_deref(),
            Some("#id")
        );
        assert_notes(Typescript, Some(old), "class C { #id?: string }", &[]);
        assert_notes(
            Typescript,
            Some("class C { id?: number }"),
            r#"class C { "id"?: number }"#,
            &[],
        );
    }

    #[test]
    fn a_later_unfinished_substitution_keeps_earlier_complete_code() {
        for lang in [Javascript, Typescript, Tsx] {
            let repro = "const s = `literal ${obj?.x} xx ${";
            assert_notes(lang, None, repro, &[(OptionalChaining, "?.")]);
            let start = repro.find("?.").unwrap();
            assert_eq!(
                explain_diff_change(lang, None, repro)[0].token_span,
                (start, start + 2)
            );

            let new = "const s = `é fake?.y \\${fake?.z} ${obj?.x} xx ${unused ?? obj?.later";
            assert_notes(lang, None, new, &[(OptionalChaining, "?.")]);
            let start = new.find("?.x").unwrap();
            assert_eq!(
                explain_diff_change(lang, None, new)[0].token_span,
                (start, start + 2)
            );
            assert_notes(lang, Some("const s = `${obj?.x}"), new, &[]);
            assert_notes(
                lang,
                None,
                "const s = `${obj?.x} unfinished ${call(\"${ fake?.y",
                &[(OptionalChaining, "?.")],
            );
            assert_notes(
                lang,
                None,
                "const s = `${`nested ${obj?.x}`} ${a ?? b} incomplete ${`raw ${should?.ignore}",
                &[(OptionalChaining, "?."), (NullishCoalescing, "??")],
            );
            assert_notes(lang, None, "// `${obj?.x} xx ${", &[]);
            assert_notes(lang, None, "const s = `some text ${obj?.x", &[]);
        }
    }

    #[test]
    fn async_generator_note_detects_the_async_concept_and_its_pack_key() {
        let source = "async function* values() { yield 1; }";
        assert_notes(Javascript, None, source, &[(Async, "async")]);
        let note = &explain_diff_change(Javascript, None, source)[0];
        assert_eq!(note.concept, Async);
        assert_eq!(note.concept.key(), "typescript.async");
    }

    #[test]
    fn recovers_common_fragment_contexts_without_annotating_literal_text() {
        assert_notes(
            Typescript,
            None,
            "   | unknown",
            &[(UnionType, "|"), (UnknownType, "unknown")],
        );
        assert_notes(
            Typescript,
            None,
            "    ?.value ?? fallback",
            &[(OptionalChaining, "?."), (NullishCoalescing, "??")],
        );
        assert_notes(
            Typescript,
            None,
            "  export type { // names below",
            &[(ExportType, "export type")],
        );
        assert_notes(
            Typescript,
            None,
            "  import type {",
            &[(ImportType, "import type")],
        );
        assert_notes(
            Typescript,
            None,
            "  private readonly café?: any;",
            &[
                (Readonly, "readonly"),
                (OptionalProperty, "?"),
                (AnyType, "any"),
            ],
        );
        assert_notes(Javascript, None, "  async handler() {", &[(Async, "async")]);
        assert_notes(
            Rust,
            None,
            "    if let Some(x) = value { // comment",
            &[(IfLet, "if let")],
        );
        assert_notes(
            Rust,
            None,
            "    else if let Some(x) = value {",
            &[(IfLet, "if let")],
        );
        assert_notes(
            Rust,
            None,
            "/* opted out */    field: Option<T>,",
            &[(OptionType, "Option")],
        );
        assert_notes(
            Rust,
            None,
            "    let x = input?; let s = \"str.unwrap()?;",
            &[(TryOperator, "?")],
        );
        assert_notes(
            Javascript,
            None,
            "    const x = data?.v; /* /i; a ?? b",
            &[(OptionalChaining, "?.")],
        );
        assert_notes(
            Rust,
            None,
            "#[serde(default + \"invalid\", skip_serializing_if \"invalid\")]",
            &[],
        );
        assert_notes(
            Rust,
            None,
            "struct Arc; type Mutex = unrelated::Mutex; struct Cow<T>(T);",
            &[(TypePath, "unrelated::Mutex")],
        );
    }

    #[test]
    fn compares_full_lines_before_deduplication_and_cap() {
        let old = "type T = { a?: Pick<T, 'a'>; b?: Omit<T, 'b'>; c: Record<string, unknown>; };";
        let new = "type T = { a?: Pick<T, 'a'>; b?: Omit<T, 'b'>; c: Record<string, unknown>; d?: Partial<T>; };";
        assert_notes(
            Typescript,
            Some(old),
            new,
            &[(OptionalProperty, "?"), (PartialType, "Partial")],
        );
        assert_eq!(
            explain_diff_change(Typescript, Some(old), new)[0]
                .symbol
                .as_deref(),
            Some("d")
        );
        assert_notes(
            Typescript,
            Some("type T = { existing?: unknown };"),
            "type T = { added?: unknown; existing?: unknown };",
            &[(OptionalProperty, "?"), (UnknownType, "unknown")],
        );
        let new = "type T = { added?: unknown; existing?: unknown };";
        let notes = explain_diff_change(Typescript, Some("type T = { existing?: unknown };"), new);
        assert_eq!(notes[1].token_span.0, new.find("unknown").unwrap());
        assert_notes(
            Typescript,
            None,
            "type T = { a?: unknown; b?: unknown; c?: any; d?: Partial<X> };",
            &[
                (OptionalProperty, "?"),
                (UnknownType, "unknown"),
                (AnyType, "any"),
            ],
        );
        assert_notes(
            Typescript,
            Some("x?: unknown;"),
            "x? /* comment */ : unknown;",
            &[],
        );
        assert_notes(
            Typescript,
            Some("type T = Record<string, { hooks: A[] }[]>;"),
            "type T = Record<string, { hooks: B[] }[]>;",
            &[],
        );
        assert_notes(
            Typescript,
            Some("type T = unknown;"),
            "type T = string;",
            &[],
        );
        assert_notes(
            Typescript,
            Some("a?: string"),
            "b?: string",
            &[(OptionalProperty, "?")],
        );
    }
}
