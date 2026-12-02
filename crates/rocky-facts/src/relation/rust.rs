//! Same-file resolution for Rust paths written on one live syntax note line.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::{ControlFlow, Range};
use std::time::Instant;

use rocky_proto::syntax::{ItemKind, RelatedItem, RelationOutcome, SyntaxRelation};
use tree_sitter::{Node, ParseOptions, ParseState, Parser, Point};

use super::{DOC_CHARS, MAX_CANDIDATES, MAX_RELATIONS, SourceReader};
use crate::syntax::{is_comment_kind, node_text};

/// At most 80 characters of an `impl` header are kept as an item's owner.
const OWNER_CHARS: usize = 80;

// ponytail: fixed prelude subset; extend when a common std type reports NotFound.
const PRELUDE: &[&str] = &[
    "Vec", "String", "Box", "Option", "Result", "Some", "None", "Ok", "Err", "Default", "Iterator",
    "From", "Into", "ToString", "ToOwned", "Clone",
];

/// Resolves the paths inside each target range of `source` (the edited file, CRLF-normalized).
/// Spans in the result are relative to `line_start`. At most `MAX_RELATIONS`, in source order.
pub fn rust_relations(
    file_rel: &str,
    source: &str,
    targets: &[Range<usize>],
    line_start: usize,
    reader: &mut dyn SourceReader,
    deadline: Instant,
) -> Vec<SyntaxRelation> {
    if line_start >= source.len() || !source.is_char_boundary(line_start) {
        return Vec::new();
    }
    let line_end = source[line_start..]
        .find('\n')
        .map_or(source.len(), |newline| line_start + newline);

    let mut valid_targets: Vec<Range<usize>> = targets
        .iter()
        .filter(|target| valid_target(target, source, line_start, line_end))
        .cloned()
        .collect();
    valid_targets.sort_by_key(|target| target.start);
    valid_targets.dedup();
    if valid_targets.is_empty() {
        return Vec::new();
    }

    // An expired analysis reports the ranges it was given without parsing, indexing, or hashing.
    if Instant::now() >= deadline {
        return partial_for_targets(source, &valid_targets, line_start, reader.files_read());
    }

    let tree = match parse_rust(source, deadline) {
        ParseOutcome::Parsed(tree) => tree,
        ParseOutcome::Canceled => {
            return partial_for_targets(source, &valid_targets, line_start, reader.files_read());
        }
        ParseOutcome::Failed => return Vec::new(),
    };
    let root = tree.root_node();
    let occurrences = collect_occurrences(root, source, &valid_targets, line_start, line_end);
    if occurrences.is_empty() {
        return Vec::new();
    }
    if Instant::now() >= deadline {
        return partial_for_occurrences(occurrences, line_start, reader.files_read());
    }

    let Some(index) = build_index(root, source, deadline) else {
        return partial_for_occurrences(occurrences, line_start, reader.files_read());
    };
    if Instant::now() >= deadline {
        // The edited file was indexed, so it counts as checked; no resolution or hash ran.
        return partial_for_occurrences(
            occurrences,
            line_start,
            reader.files_read().saturating_add(1),
        );
    }

    let file_rel = file_rel.replace('\\', "/");
    let content_sha256 = OnceCell::new();
    let resolver = Resolver {
        index: &index,
        src: source,
        file_rel: &file_rel,
        content_sha256: &content_sha256,
        deadline,
        reader,
    };
    occurrences
        .into_iter()
        .map(|(written, node)| {
            let span = [
                (written.span.start - line_start) as u32,
                (written.span.end - line_start) as u32,
            ];
            let outcome = resolver.resolve(&written, node);
            SyntaxRelation {
                path: written.text,
                span,
                outcome,
            }
        })
        .collect()
}

fn valid_target(target: &Range<usize>, source: &str, line_start: usize, line_end: usize) -> bool {
    target.start < target.end
        && target.start >= line_start
        && target.end <= line_end
        && target.end <= source.len()
        && source.is_char_boundary(target.start)
        && source.is_char_boundary(target.end)
        && source[target.clone()].chars().any(|ch| !ch.is_whitespace())
}

/// Reports each valid range as stopped by the budget, without inspecting the AST.
fn partial_for_targets(
    source: &str,
    targets: &[Range<usize>],
    line_start: usize,
    files_checked: u32,
) -> Vec<SyntaxRelation> {
    targets
        .iter()
        .take(MAX_RELATIONS)
        .map(|target| SyntaxRelation {
            path: source[target.clone()].trim().to_string(),
            span: [
                (target.start - line_start) as u32,
                (target.end - line_start) as u32,
            ],
            outcome: RelationOutcome::Partial { files_checked },
        })
        .collect()
}

/// Reports already-expanded AST occurrences as stopped by the budget.
fn partial_for_occurrences(
    occurrences: Vec<(WrittenPath, Node<'_>)>,
    line_start: usize,
    files_checked: u32,
) -> Vec<SyntaxRelation> {
    occurrences
        .into_iter()
        .map(|(written, _)| SyntaxRelation {
            path: written.text,
            span: [
                (written.span.start - line_start) as u32,
                (written.span.end - line_start) as u32,
            ],
            outcome: RelationOutcome::Partial { files_checked },
        })
        .collect()
}

/// Collects at most `MAX_RELATIONS` written paths in source order, bounded by their note range.
fn collect_occurrences<'a>(
    root: Node<'a>,
    source: &str,
    targets: &[Range<usize>],
    line_start: usize,
    line_end: usize,
) -> Vec<(WrittenPath, Node<'a>)> {
    let mut occurrences = Vec::new();
    let mut seen: Vec<(usize, usize)> = Vec::new();
    for target in targets {
        let Some(node) = node_for_range(root, target) else {
            continue;
        };
        for written in paths_in_target(node, source) {
            if written.span.start < target.start || written.span.end > target.end {
                continue;
            }
            if written.span.start < line_start || written.span.end > line_end {
                continue;
            }
            if seen.contains(&(written.span.start, written.span.end)) {
                continue;
            }
            seen.push((written.span.start, written.span.end));
            occurrences.push((written, node));
        }
    }
    occurrences.sort_by_key(|(written, _)| written.span.start);
    occurrences.truncate(MAX_RELATIONS);
    occurrences
}

enum ParseOutcome {
    Parsed(tree_sitter::Tree),
    Canceled,
    Failed,
}

fn parse_rust(source: &str, deadline: Instant) -> ParseOutcome {
    #[cfg(test)]
    RELATION_PARSES.with(|count| count.set(count.get() + 1));
    // Avoid starting a parse that cannot finish inside the budget.
    if Instant::now() >= deadline {
        return ParseOutcome::Canceled;
    }
    let mut parser = Parser::new();
    let language: tree_sitter::Language = tree_sitter_rust::LANGUAGE.into();
    if parser.set_language(&language).is_err() {
        return ParseOutcome::Failed;
    }

    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut canceled = false;
    let mut progress = |_: &ParseState| {
        if Instant::now() >= deadline {
            canceled = true;
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    let options = ParseOptions::new().progress_callback(&mut progress);
    let mut input =
        |offset: usize, _: Point| -> &[u8] { if offset < len { &bytes[offset..] } else { &[] } };
    let tree = parser.parse_with_options(&mut input, None, Some(options));
    if canceled {
        ParseOutcome::Canceled
    } else {
        tree.map_or(ParseOutcome::Failed, ParseOutcome::Parsed)
    }
}

#[cfg(test)]
thread_local! {
    static RELATION_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn reset_relation_parses() {
    RELATION_PARSES.with(|count| count.set(0));
}

#[cfg(test)]
fn relation_parse_count() -> usize {
    RELATION_PARSES.with(|count| count.get())
}

/// One path as written, with the absolute byte span of its written occurrence.
struct WrittenPath {
    text: String,
    span: Range<usize>,
    segments: Vec<String>,
    /// A leading `::` roots the path outside the current module.
    absolute: bool,
    /// A shape such as `<T as Trait>::item` this stage refuses to interpret.
    unsupported: bool,
}

/// The parsed shape of a written path.
#[derive(Default)]
struct PathShape {
    segments: Vec<String>,
    absolute: bool,
    unsupported: bool,
    /// A turbofish, qualified type, function type, or other non-identifier syntax.
    complex: bool,
}

/// Returns the exact node covering `range`, or `None` when the note span is not a node boundary.
fn node_for_range<'a>(root: Node<'a>, range: &Range<usize>) -> Option<Node<'a>> {
    let mut node = root.descendant_for_byte_range(range.start, range.end - 1)?;
    loop {
        if node.start_byte() == range.start && node.end_byte() == range.end {
            return Some(node);
        }
        node = node.parent()?;
    }
}

/// Expands one note span into the paths it names.
///
/// A scoped path keeps its whole node. A `use` argument is a tree; aliases and groups are
/// expanded to the imported paths, bounded by the argument span.
fn paths_in_target(node: Node<'_>, src: &str) -> Vec<WrittenPath> {
    if matches!(node.kind(), "scoped_identifier" | "scoped_type_identifier") {
        let shape = path_shape(node, src);
        if shape.segments.is_empty() && !shape.unsupported {
            return Vec::new();
        }
        return vec![WrittenPath {
            text: written_path_text(node, src, &shape),
            span: node.byte_range(),
            segments: shape.segments,
            absolute: shape.absolute,
            unsupported: shape.unsupported,
        }];
    }
    let mut out = Vec::new();
    expand_use(node, src, &[], false, false, false, &mut out);
    out
}

fn path_shape(node: Node<'_>, src: &str) -> PathShape {
    let mut shape = PathShape::default();
    collect_segments(node, src, &mut shape);
    shape
}

fn collect_segments(node: Node<'_>, src: &str, shape: &mut PathShape) {
    match node.kind() {
        "scoped_identifier" | "scoped_type_identifier" => {
            match node.child_by_field_name("path") {
                Some(path) => collect_segments(path, src, shape),
                // A scoped node without a path is the `::name` root form.
                None => shape.absolute = true,
            }
            match node.child_by_field_name("name") {
                Some(name) => shape.segments.push(node_text(name, src).to_string()),
                None => shape.unsupported = true,
            }
        }
        // A turbofish is a parsed type plus arguments: keep the type, ignore the arguments.
        "generic_type" | "generic_type_with_turbofish" => {
            shape.complex = true;
            match node.child_by_field_name("type") {
                Some(ty) => collect_segments(ty, src, shape),
                None => {
                    shape.unsupported = true;
                }
            }
        }
        "generic_function" => {
            shape.complex = true;
            if let Some(function) = node.child_by_field_name("function") {
                collect_segments(function, src, shape);
            } else {
                shape.unsupported = true;
            }
        }
        "metavariable" => {
            shape.complex = true;
            shape.segments.push(node_text(node, src).to_string());
        }
        "identifier" | "type_identifier" | "field_identifier" | "crate" | "super" | "self"
        | "primitive_type" => {
            shape.segments.push(node_text(node, src).to_string());
        }
        // Bracketed and qualified type paths (`<T as Trait>::x`) are not simple paths. Never
        // flatten their children into segments that could look like a same-file match.
        _ => {
            shape.unsupported = true;
            shape.complex = true;
        }
    }
}

fn expand_use(
    node: Node<'_>,
    src: &str,
    prefix: &[String],
    absolute: bool,
    unsupported: bool,
    complex: bool,
    out: &mut Vec<WrittenPath>,
) {
    match node.kind() {
        "use_as_clause" => {
            if let Some(path) = node.child_by_field_name("path") {
                expand_use(path, src, prefix, absolute, unsupported, complex, out);
            }
        }
        "scoped_use_list" => {
            let Some(path) = node.child_by_field_name("path") else {
                return;
            };
            let shape = path_shape(path, src);
            if shape.segments.is_empty() && !shape.unsupported {
                return;
            }
            let mut next = prefix.to_vec();
            next.extend(shape.segments);
            if let Some(list) = node.child_by_field_name("list") {
                expand_use_list(
                    list,
                    src,
                    &next,
                    absolute || shape.absolute,
                    unsupported || shape.unsupported,
                    complex || shape.complex,
                    out,
                );
            }
        }
        "use_list" => expand_use_list(node, src, prefix, absolute, unsupported, complex, out),
        "use_wildcard" => {}
        "self" if !prefix.is_empty() => out.push(WrittenPath {
            text: display_path(prefix, absolute),
            span: node.byte_range(),
            segments: prefix.to_vec(),
            absolute,
            unsupported,
        }),
        "identifier" | "type_identifier" | "crate" | "super" | "self" => {
            let mut segments = prefix.to_vec();
            segments.push(node_text(node, src).to_string());
            out.push(WrittenPath {
                text: display_path(&segments, absolute),
                span: node.byte_range(),
                segments,
                absolute,
                unsupported,
            });
        }
        "scoped_identifier" | "scoped_type_identifier" => {
            let shape = path_shape(node, src);
            let text = if prefix.is_empty() {
                written_path_text(node, src, &shape)
            } else {
                // Expanded use leaves keep the reconstructed imported name.
                let mut joined = prefix.to_vec();
                joined.extend(shape.segments.iter().cloned());
                display_path(&joined, absolute || shape.absolute)
            };
            let mut segments = prefix.to_vec();
            segments.extend(shape.segments);
            if !segments.is_empty() || shape.unsupported {
                out.push(WrittenPath {
                    text,
                    span: node.byte_range(),
                    segments,
                    absolute: absolute || shape.absolute,
                    unsupported: unsupported || shape.unsupported,
                });
            }
        }
        _ => {
            let leaf = node_text(node, src).trim().to_string();
            if !leaf.is_empty() {
                let mut segments = prefix.to_vec();
                segments.push(leaf);
                out.push(WrittenPath {
                    text: display_path(&segments, absolute),
                    span: node.byte_range(),
                    segments,
                    absolute,
                    unsupported: true,
                });
            }
        }
    }
}

fn expand_use_list(
    list: Node<'_>,
    src: &str,
    prefix: &[String],
    absolute: bool,
    unsupported: bool,
    complex: bool,
    out: &mut Vec<WrittenPath>,
) {
    let mut cursor = list.walk();
    for child in list.named_children(&mut cursor) {
        if is_comment_kind(child.kind()) {
            continue;
        }
        expand_use(child, src, prefix, absolute, unsupported, complex, out);
    }
}

fn display_path(segments: &[String], absolute: bool) -> String {
    let joined = segments.join("::");
    if absolute {
        format!("::{joined}")
    } else {
        joined
    }
}

/// Keeps the trimmed written source for complex syntax; simple paths join their segments.
fn written_path_text(node: Node<'_>, src: &str, shape: &PathShape) -> String {
    if shape.complex || shape.unsupported {
        node_text(node, src).trim().to_string()
    } else {
        display_path(&shape.segments, shape.absolute)
    }
}

/// Resolves one written path, stopping at the first conclusive step.
struct Resolver<'a> {
    index: &'a Index,
    src: &'a str,
    file_rel: &'a str,
    content_sha256: &'a OnceCell<String>,
    deadline: Instant,
    reader: &'a dyn SourceReader,
}

impl Resolver<'_> {
    fn resolve(&self, written: &WrittenPath, occurrence: Node<'_>) -> RelationOutcome {
        // An expired analysis reports the path, but never claims certainty, std paths included.
        if Instant::now() >= self.deadline {
            return RelationOutcome::Partial {
                files_checked: self.files_checked(),
            };
        }
        let Some(first) = written.segments.first() else {
            return self.not_found();
        };
        // A shape this stage cannot interpret is never a same-file match.
        if written.unsupported {
            return self.not_found();
        }
        // An absolute path is rooted outside the current module. Only the standard crates are
        // conclusive; everything else needs the cross-file crate step this stage does not have.
        if written.absolute {
            if matches!(first.as_str(), "std" | "core" | "alloc") {
                return RelationOutcome::External {
                    crate_name: first.clone(),
                };
            }
            return self.miss();
        }

        let container = module_container(occurrence, self.src);
        if first == "Self" {
            return self
                .resolve_self(&written.segments, occurrence)
                .unwrap_or_else(|| self.not_found());
        }
        if is_modal(first) {
            // Modal paths need the edited file's imports and modules, which this stage does not
            // resolve; an exhausted reader makes that an incomplete rather than a definite miss.
            return self.miss();
        }
        // A local item, local import, or generic binding shadows outer and prelude names.
        if self.is_shadowed(occurrence, first) {
            return self.not_found();
        }
        // A module declared inside a function is not indexed. Its contents must never resolve
        // against a same-named module-level container.
        if in_local_module(occurrence) {
            return self.not_found();
        }
        if let Some(outcome) = self.resolve_in_file(&written.segments, &container) {
            return outcome;
        }

        // A same-file declaration of std/core/alloc or a prelude name wins over the external
        // fallback even when this stage cannot resolve the rest of the path.
        if matches!(first.as_str(), "std" | "core" | "alloc") {
            if self.declares_anywhere(first) {
                return self.miss();
            }
            return RelationOutcome::External {
                crate_name: first.clone(),
            };
        }
        // Unqualified prelude names are std types unless the file declares the name itself.
        // Task 3 inserts explicit imports ahead of this fallback.
        if PRELUDE.contains(&first.as_str()) {
            if self.declares_anywhere(first) {
                return self.miss();
            }
            return RelationOutcome::External {
                crate_name: "std".to_string(),
            };
        }
        self.miss()
    }

    fn resolve_in_file(&self, segments: &[String], container: &str) -> Option<RelationOutcome> {
        // A path that names a module item declared in the edited file.
        let last = segments.last()?;
        let prefix = segments[..segments.len() - 1].join("::");
        let target_container = join_container(container, &prefix);
        let mut matches: Vec<&Decl> = self
            .index
            .decls
            .iter()
            .filter(|decl| {
                decl.name.as_str() == last.as_str() && decl.container == target_container
            })
            .collect();
        matches.sort_by_key(|decl| decl.order);
        if matches.len() == 1 {
            return Some(RelationOutcome::Resolved {
                target: self.decl_item(matches[0]),
                item_name: None,
                item: None,
                possible: false,
            });
        }
        if matches.len() > 1 {
            return Some(RelationOutcome::Candidates {
                items: self.candidate_items(&matches),
            });
        }

        // `Module::Type::item` where every prefix segment names a module container in the file.
        if segments.len() < 2 {
            return None;
        }
        let item_name = segments.last()?;
        let type_name = &segments[segments.len() - 2];
        let type_prefix = segments[..segments.len() - 2].join("::");
        let type_container = join_container(container, &type_prefix);
        let mut types: Vec<&Decl> = self
            .index
            .decls
            .iter()
            .filter(|decl| {
                decl.name.as_str() == type_name.as_str()
                    && decl.container == type_container
                    && is_type_like(decl.kind)
            })
            .collect();
        types.sort_by_key(|decl| decl.order);
        match types.len() {
            0 => None,
            1 => Some(self.resolved_type(types[0], item_name)),
            _ => Some(RelationOutcome::Candidates {
                items: self.candidate_items(&types),
            }),
        }
    }

    fn resolve_self(&self, segments: &[String], occurrence: Node<'_>) -> Option<RelationOutcome> {
        let impl_node = enclosing_impl(occurrence)?;
        // Only a concrete impl declared at module scope is attributable. Local, reference,
        // pointer, and blanket impls are deliberately absent from the index.
        if !matches!(scope_of(impl_node), Scope::Module) {
            return None;
        }
        let &impl_idx = self.index.impl_by_start.get(&impl_node.start_byte())?;
        let implementation = &self.index.impls[impl_idx];
        let mut types: Vec<&Decl> = self
            .index
            .decls
            .iter()
            .filter(|decl| {
                decl.name.as_str() == implementation.type_name.as_str()
                    && decl.container == implementation.container
                    && is_type_like(decl.kind)
            })
            .collect();
        types.sort_by_key(|decl| decl.order);
        if types.is_empty() {
            return None;
        }
        if types.len() > 1 {
            return Some(RelationOutcome::Candidates {
                items: self.candidate_items(&types),
            });
        }
        let target = types[0];
        if segments.len() == 1 {
            return Some(RelationOutcome::Resolved {
                target: self.decl_item(target),
                item_name: None,
                item: None,
                possible: false,
            });
        }
        if segments.len() != 2 {
            return None;
        }
        Some(self.resolved_type(target, &segments[1]))
    }

    fn resolved_type(&self, target: &Decl, item_name: &str) -> RelationOutcome {
        let associated = self.associated(target, item_name);
        match associated.len() {
            1 => RelationOutcome::Resolved {
                target: self.decl_item(target),
                item_name: Some(item_name.to_string()),
                item: Some(associated[0].clone()),
                possible: false,
            },
            0 => RelationOutcome::Resolved {
                target: self.decl_item(target),
                item_name: Some(item_name.to_string()),
                item: None,
                possible: false,
            },
            _ => RelationOutcome::Candidates { items: associated },
        }
    }

    fn associated(&self, target: &Decl, name: &str) -> Vec<RelatedItem> {
        let mut matched: Vec<(usize, RelatedItem)> = Vec::new();
        match target.kind {
            ItemKind::Enum | ItemKind::Trait => {
                for member in &target.members {
                    if member.name == name {
                        matched.push((member.order, self.assoc_item(member, None)));
                    }
                }
                if target.kind == ItemKind::Enum {
                    self.push_impl_items(target, name, &mut matched);
                }
            }
            ItemKind::Struct | ItemKind::Union => {
                self.push_impl_items(target, name, &mut matched);
            }
            _ => {}
        }
        matched.sort_by_key(|(order, _)| *order);
        matched.truncate(MAX_CANDIDATES);
        matched.into_iter().map(|(_, item)| item).collect()
    }

    fn push_impl_items(&self, target: &Decl, name: &str, out: &mut Vec<(usize, RelatedItem)>) {
        for implementation in &self.index.impls {
            if implementation.type_name == target.name
                && implementation.container == target.container
            {
                for item in &implementation.items {
                    if item.name == name {
                        out.push((
                            item.order,
                            self.assoc_item(item, Some(&implementation.owner)),
                        ));
                    }
                }
            }
        }
    }

    fn decl_item(&self, decl: &Decl) -> RelatedItem {
        RelatedItem {
            name: decl.name.clone(),
            kind: decl.kind,
            owner: None,
            file_rel: self.file_rel.to_string(),
            line: decl.line,
            doc: decl.doc.clone(),
            working_tree: false,
            content_sha256: Some(self.content_sha256().to_string()),
        }
    }

    fn assoc_item(&self, item: &Assoc, owner: Option<&str>) -> RelatedItem {
        RelatedItem {
            name: item.name.clone(),
            kind: item.kind,
            owner: owner.map(str::to_string),
            file_rel: self.file_rel.to_string(),
            line: item.line,
            doc: item.doc.clone(),
            working_tree: false,
            content_sha256: Some(self.content_sha256().to_string()),
        }
    }

    fn candidate_items(&self, decls: &[&Decl]) -> Vec<RelatedItem> {
        decls
            .iter()
            .take(MAX_CANDIDATES)
            .map(|decl| self.decl_item(decl))
            .collect()
    }

    fn content_sha256(&self) -> &str {
        self.content_sha256
            .get_or_init(|| rocky_proto::syntax::sha256_hex(self.src.as_bytes()))
    }

    fn declares_anywhere(&self, name: &str) -> bool {
        self.index
            .decls
            .iter()
            .any(|decl| decl.name.as_str() == name)
    }

    /// True when a local item, local import, or generic binding shadows `name` at this path.
    fn is_shadowed(&self, occurrence: Node<'_>, name: &str) -> bool {
        let own_use = containing_use(occurrence);
        let mut current = occurrence.parent();
        while let Some(parent) = current {
            match parent.kind() {
                "block" => {
                    if declaration_list_binds(parent, name, self.src, own_use) {
                        return true;
                    }
                }
                "declaration_list" => {
                    // A module declared inside a function is not indexed; its own items and
                    // imports still shadow module-level and prelude names.
                    if let Some(owner) = parent.parent()
                        && owner.kind() == "mod_item"
                        && !matches!(scope_of(owner), Scope::Module)
                        && declaration_list_binds(parent, name, self.src, own_use)
                    {
                        return true;
                    }
                }
                "function_item"
                | "function_signature_item"
                | "impl_item"
                | "trait_item"
                | "struct_item"
                | "enum_item"
                | "union_item"
                | "type_item" => {
                    if type_parameters_include(parent, name, self.src) {
                        return true;
                    }
                }
                _ => {}
            }
            current = parent.parent();
        }
        false
    }

    fn files_checked(&self) -> u32 {
        // The edited file is examined in place and is not one of the reader's files.
        self.reader.files_read().saturating_add(1)
    }

    fn miss(&self) -> RelationOutcome {
        let files_checked = self.files_checked();
        if self.reader.exhausted() {
            RelationOutcome::Partial { files_checked }
        } else {
            RelationOutcome::NotFound { files_checked }
        }
    }

    fn not_found(&self) -> RelationOutcome {
        RelationOutcome::NotFound {
            files_checked: self.files_checked(),
        }
    }
}

fn join_container(container: &str, prefix: &str) -> String {
    match (container.is_empty(), prefix.is_empty()) {
        (true, _) => prefix.to_string(),
        (false, true) => container.to_string(),
        (false, false) => format!("{container}::{prefix}"),
    }
}

fn is_modal(first: &str) -> bool {
    matches!(first, "self" | "super" | "crate")
}

fn is_type_like(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Struct | ItemKind::Enum | ItemKind::Union | ItemKind::Trait | ItemKind::TypeAlias
    )
}

fn binds_type_name(kind: ItemKind) -> bool {
    is_type_like(kind) || kind == ItemKind::Module
}

/// True when a block or declaration list directly declares or imports `name`.
/// The use declaration containing the path is the path's own import, not a shadow.
fn declaration_list_binds(
    list: Node<'_>,
    name: &str,
    src: &str,
    ignore_use: Option<usize>,
) -> bool {
    let mut cursor = list.walk();
    for child in list.named_children(&mut cursor) {
        if child.kind() == "use_declaration" {
            if ignore_use == Some(child.start_byte()) {
                continue;
            }
            let bound = bound_use_names(child, src);
            if bound.glob || bound.names.iter().any(|bound| bound == name) {
                return true;
            }
            continue;
        }
        if let Some(kind) = item_kind(child.kind())
            && binds_type_name(kind)
            && child
                .child_by_field_name("name")
                .is_some_and(|node| node_text(node, src) == name)
        {
            return true;
        }
    }
    false
}

fn containing_use(node: Node<'_>) -> Option<usize> {
    let mut current = node.parent();
    while let Some(parent) = current {
        match parent.kind() {
            "use_declaration" => return Some(parent.start_byte()),
            "block" | "declaration_list" | "source_file" => return None,
            _ => {}
        }
        current = parent.parent();
    }
    None
}

#[derive(Default)]
struct BoundNames {
    names: Vec<String>,
    glob: bool,
}

fn bound_use_names(use_node: Node<'_>, src: &str) -> BoundNames {
    let mut out = BoundNames::default();
    if let Some(argument) = use_node.child_by_field_name("argument") {
        collect_bound_names(argument, src, &[], &mut out);
    }
    out
}

fn collect_bound_names(node: Node<'_>, src: &str, prefix: &[String], out: &mut BoundNames) {
    match node.kind() {
        "use_as_clause" => {
            if let Some(alias) = node.child_by_field_name("alias") {
                out.names.push(node_text(alias, src).to_string());
            }
        }
        "use_wildcard" => out.glob = true,
        "scoped_use_list" => {
            let mut next = prefix.to_vec();
            if let Some(path) = node.child_by_field_name("path") {
                next.extend(path_shape(path, src).segments);
            }
            if let Some(list) = node.child_by_field_name("list") {
                let mut cursor = list.walk();
                for child in list.named_children(&mut cursor) {
                    if !is_comment_kind(child.kind()) {
                        collect_bound_names(child, src, &next, out);
                    }
                }
            }
        }
        "use_list" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if !is_comment_kind(child.kind()) {
                    collect_bound_names(child, src, prefix, out);
                }
            }
        }
        "self" => {
            if let Some(last) = prefix.last() {
                out.names.push(last.clone());
            }
        }
        "identifier" | "type_identifier" | "crate" | "super" => {
            out.names.push(node_text(node, src).to_string());
        }
        "scoped_identifier" | "scoped_type_identifier" => {
            if let Some(name) = node.child_by_field_name("name") {
                out.names.push(node_text(name, src).to_string());
            }
        }
        _ => {
            if let Some(name) = node.child_by_field_name("name") {
                out.names.push(node_text(name, src).to_string());
            }
        }
    }
}

/// True when one of an item's declared type parameters binds `name`.
fn type_parameters_include(node: Node<'_>, name: &str, src: &str) -> bool {
    let Some(params) = node.child_by_field_name("type_parameters") else {
        return false;
    };
    let mut cursor = params.walk();
    for child in params.named_children(&mut cursor) {
        if matches!(
            child.kind(),
            "type_parameter" | "constrained_type_parameter" | "optional_type_parameter"
        ) && child
            .child_by_field_name("name")
            .is_some_and(|node| node_text(node, src) == name)
        {
            return true;
        }
    }
    false
}

struct Decl {
    name: String,
    kind: ItemKind,
    line: u32,
    order: usize,
    container: String,
    doc: Option<String>,
    /// Enum variants and trait items, in file order.
    members: Vec<Assoc>,
}

struct Assoc {
    name: String,
    kind: ItemKind,
    line: u32,
    order: usize,
    doc: Option<String>,
}

struct Impl {
    type_name: String,
    container: String,
    owner: String,
    items: Vec<Assoc>,
}

#[derive(Default)]
struct Index {
    decls: Vec<Decl>,
    impls: Vec<Impl>,
    trait_by_start: HashMap<usize, usize>,
    enum_by_start: HashMap<usize, usize>,
    impl_by_start: HashMap<usize, usize>,
}

fn build_index(root: Node<'_>, src: &str, deadline: Instant) -> Option<Index> {
    let mut index = Index::default();
    let mut stack = vec![root];
    let mut visited = 0usize;
    while let Some(node) = stack.pop() {
        if visited.is_multiple_of(256) && Instant::now() >= deadline {
            return None;
        }
        visited += 1;
        let kind = node.kind();
        if is_comment_kind(kind) {
            continue;
        }
        match kind {
            "impl_item" => {
                if matches!(scope_of(node), Scope::Module)
                    && let Some(type_name) = impl_type_name(node, src)
                    && !type_parameters_include(node, &type_name, src)
                {
                    let implementation = Impl {
                        type_name,
                        container: module_container(node, src),
                        owner: impl_owner(node, src),
                        items: Vec::new(),
                    };
                    index
                        .impl_by_start
                        .insert(node.start_byte(), index.impls.len());
                    index.impls.push(implementation);
                }
            }
            "struct_item"
            | "union_item"
            | "enum_item"
            | "trait_item"
            | "type_item"
            | "function_item"
            | "function_signature_item"
            | "const_item"
            | "static_item"
            | "mod_item"
            | "macro_definition" => index_decl(&mut index, node, kind, src),
            "enum_variant" => {
                if let Scope::Enum(start) = scope_of(node)
                    && let Some(&decl_idx) = index.enum_by_start.get(&start)
                    && let Some((name, line, order, doc)) = decl_parts(node, src)
                {
                    index.decls[decl_idx].members.push(Assoc {
                        name,
                        kind: ItemKind::Variant,
                        line,
                        order,
                        doc,
                    });
                }
            }
            _ => {}
        }

        if !traverse_index_children(kind) {
            continue;
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node
            .named_children(&mut cursor)
            .filter(|child| !is_comment_kind(child.kind()) && child.kind() != "attribute_item")
            .collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    Some(index)
}

/// Items that can never contain an indexed module, impl, trait, enum, or free declaration.
fn traverse_index_children(kind: &str) -> bool {
    !matches!(
        kind,
        "block"
            | "function_item"
            | "function_signature_item"
            | "const_item"
            | "static_item"
            | "struct_item"
            | "union_item"
            | "type_item"
            | "macro_definition"
            | "use_declaration"
            | "attribute_item"
            | "enum_variant"
            | "foreign_mod_item"
            | "extern_crate_declaration"
    )
}

fn index_decl(index: &mut Index, node: Node<'_>, kind: &str, src: &str) {
    let Some(item_kind) = item_kind(kind) else {
        return;
    };
    let Some((name, line, order, doc)) = decl_parts(node, src) else {
        return;
    };
    match scope_of(node) {
        Scope::Module => {
            let decl = Decl {
                name,
                kind: item_kind,
                line,
                order,
                container: module_container(node, src),
                doc,
                members: Vec::new(),
            };
            let idx = index.decls.len();
            index.decls.push(decl);
            match item_kind {
                ItemKind::Trait => {
                    index.trait_by_start.insert(node.start_byte(), idx);
                }
                ItemKind::Enum => {
                    index.enum_by_start.insert(node.start_byte(), idx);
                }
                _ => {}
            }
        }
        Scope::Impl(start) => {
            if let Some(&impl_idx) = index.impl_by_start.get(&start) {
                index.impls[impl_idx].items.push(Assoc {
                    name,
                    kind: item_kind,
                    line,
                    order,
                    doc,
                });
            }
        }
        Scope::Trait(start) => {
            if let Some(&decl_idx) = index.trait_by_start.get(&start) {
                index.decls[decl_idx].members.push(Assoc {
                    name,
                    kind: item_kind,
                    line,
                    order,
                    doc,
                });
            }
        }
        Scope::Enum(_) | Scope::Blocked => {}
    }
}

fn item_kind(node_kind: &str) -> Option<ItemKind> {
    match node_kind {
        "struct_item" => Some(ItemKind::Struct),
        "enum_item" => Some(ItemKind::Enum),
        "union_item" => Some(ItemKind::Union),
        "trait_item" => Some(ItemKind::Trait),
        "type_item" => Some(ItemKind::TypeAlias),
        "function_item" | "function_signature_item" => Some(ItemKind::Function),
        "const_item" => Some(ItemKind::Const),
        "static_item" => Some(ItemKind::Static),
        "mod_item" => Some(ItemKind::Module),
        "macro_definition" => Some(ItemKind::Macro),
        "enum_variant" => Some(ItemKind::Variant),
        _ => None,
    }
}

fn decl_parts(node: Node<'_>, src: &str) -> Option<(String, u32, usize, Option<String>)> {
    let name_node = node.child_by_field_name("name")?;
    Some((
        node_text(name_node, src).to_string(),
        name_node.start_position().row as u32 + 1,
        node.start_byte(),
        doc_above(node, src),
    ))
}

enum Scope {
    Module,
    Impl(usize),
    Trait(usize),
    Enum(usize),
    Blocked,
}

fn scope_of(node: Node<'_>) -> Scope {
    let mut current = node.parent();
    while let Some(parent) = current {
        match parent.kind() {
            "impl_item" => return Scope::Impl(parent.start_byte()),
            "trait_item" => return Scope::Trait(parent.start_byte()),
            "enum_item" => return Scope::Enum(parent.start_byte()),
            "function_item" | "function_signature_item" | "const_item" | "static_item" => {
                return Scope::Blocked;
            }
            _ => {}
        }
        current = parent.parent();
    }
    Scope::Module
}

fn module_container(node: Node<'_>, src: &str) -> String {
    let mut parts = Vec::new();
    let mut current = node.parent();
    while let Some(parent) = current {
        if parent.kind() == "mod_item"
            && let Some(name) = parent.child_by_field_name("name")
        {
            parts.push(node_text(name, src).to_string());
        }
        current = parent.parent();
    }
    parts.reverse();
    parts.join("::")
}

/// True when the occurrence sits inside a module declared in a function or block.
fn in_local_module(node: Node<'_>) -> bool {
    let mut current = node.parent();
    while let Some(parent) = current {
        if parent.kind() == "mod_item" && !matches!(scope_of(parent), Scope::Module) {
            return true;
        }
        current = parent.parent();
    }
    false
}

fn enclosing_impl(node: Node<'_>) -> Option<Node<'_>> {
    let mut functions = 0usize;
    let mut current = node.parent();
    while let Some(parent) = current {
        match parent.kind() {
            "impl_item" => return (functions <= 1).then_some(parent),
            "trait_item" | "mod_item" => return None,
            "function_item" | "function_signature_item" => {
                functions += 1;
                if functions > 1 {
                    return None;
                }
            }
            "struct_item" | "enum_item" | "union_item" | "type_item" | "const_item"
            | "static_item" | "macro_definition" | "foreign_mod_item" => {
                // Associated consts, statics, and types live directly in an impl and still see
                // `Self`; the same items nested in a method body do not.
                if !is_associated_item(parent) {
                    return None;
                }
            }
            _ => {}
        }
        current = parent.parent();
    }
    None
}

fn is_associated_item(node: Node<'_>) -> bool {
    node.parent().is_some_and(|parent| {
        parent.kind() == "declaration_list"
            && parent
                .parent()
                .is_some_and(|owner| owner.kind() == "impl_item")
    })
}

fn impl_type_name(node: Node<'_>, src: &str) -> Option<String> {
    let mut ty = node.child_by_field_name("type")?;
    while ty.kind() == "generic_type" {
        ty = ty.child_by_field_name("type")?;
    }
    (ty.kind() == "type_identifier").then(|| node_text(ty, src).to_string())
}

fn impl_owner(node: Node<'_>, src: &str) -> String {
    let end = node
        .child_by_field_name("body")
        .map_or(node.end_byte(), |body| body.start_byte());
    let header = src.get(node.start_byte()..end).unwrap_or_default();
    let collapsed = header.split_whitespace().collect::<Vec<_>>().join(" ");
    cap_chars(&collapsed, OWNER_CHARS)
}

fn doc_above(node: Node<'_>, src: &str) -> Option<String> {
    let mut expected_row = node.start_position().row;
    let mut current = node.prev_named_sibling();
    // Attributes sit between the docs and the item, and never carry the doc themselves.
    while let Some(previous) = current {
        if previous.kind() != "attribute_item" {
            break;
        }
        expected_row = previous.start_position().row;
        current = previous.prev_named_sibling();
    }

    let mut lines = Vec::new();
    while let Some(previous) = current {
        if previous.kind() != "line_comment" {
            break;
        }
        let text = node_text(previous, src);
        if !text.starts_with("///") || text.starts_with("////") {
            break;
        }
        // A line comment can end on the next line's first column when the token keeps its
        // newline; compare the last row that actually carries text.
        let end = previous.end_position();
        let last_text_row = if end.column == 0 && end.row > previous.start_position().row {
            end.row - 1
        } else {
            end.row
        };
        if last_text_row + 1 != expected_row {
            break;
        }
        lines.push(doc_line(text));
        expected_row = previous.start_position().row;
        current = previous.prev_named_sibling();
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    let joined = lines.join(" ").trim().to_string();
    if joined.is_empty() {
        return None;
    }
    Some(cap_chars(&first_sentence(&joined), DOC_CHARS))
}

fn doc_line(text: &str) -> String {
    let rest = text.strip_prefix("///").unwrap_or(text);
    rest.strip_prefix(' ')
        .unwrap_or(rest)
        .trim_end()
        .to_string()
}

fn first_sentence(text: &str) -> String {
    for (idx, ch) in text.char_indices() {
        if ch == '.' {
            let rest = &text[idx + 1..];
            if rest.chars().next().is_none_or(char::is_whitespace) {
                return text[..=idx].to_string();
            }
        }
    }
    text.to_string()
}

fn cap_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ops::Range;
    use std::time::{Duration, Instant};

    use rocky_proto::syntax::{ItemKind, RelatedItem, RelationOutcome, SyntaxRelation};

    use super::{relation_parse_count, reset_relation_parses, rust_relations};
    use crate::relation::SourceReader;

    struct MapReader {
        files: HashMap<String, String>,
        reads: u32,
        exhausted: bool,
    }

    impl MapReader {
        fn empty() -> Self {
            Self {
                files: HashMap::new(),
                reads: 0,
                exhausted: false,
            }
        }

        fn with_reads(reads: u32) -> Self {
            Self {
                files: HashMap::new(),
                reads,
                exhausted: false,
            }
        }

        fn with_exhausted() -> Self {
            Self {
                files: HashMap::new(),
                reads: 0,
                exhausted: true,
            }
        }
    }

    impl SourceReader for MapReader {
        fn read(&mut self, rel: &str) -> Option<String> {
            if self.exhausted {
                return None;
            }
            self.reads += 1;
            self.files.get(rel).cloned()
        }

        fn files_read(&self) -> u32 {
            self.reads
        }

        fn exhausted(&self) -> bool {
            self.exhausted
        }
    }

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    fn offset(source: &str, needle: &str) -> usize {
        source
            .find(needle)
            .unwrap_or_else(|| panic!("missing {needle:?}"))
    }

    fn target(source: &str, needle: &str) -> Range<usize> {
        let start = offset(source, needle);
        start..start + needle.len()
    }

    fn resolved(rel: &SyntaxRelation) -> (&RelatedItem, Option<&str>, Option<&RelatedItem>, bool) {
        match &rel.outcome {
            RelationOutcome::Resolved {
                target,
                item_name,
                item,
                possible,
            } => (target, item_name.as_deref(), item.as_ref(), *possible),
            other => panic!("expected resolved, got {other:?}"),
        }
    }

    #[test]
    fn same_file_type_and_associated_fn_with_doc() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    /// Builds the dark palette. Used by tests.\n    fn dark() -> Self {\n        Self\n    }\n}\nfn main() {\n    let p = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let p = Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "Palette::dark");
        assert_eq!(rels[0].span, [8, 21]);

        let (target, item_name, item, possible) = resolved(&rels[0]);
        assert_eq!(target.name, "Palette");
        assert_eq!(target.kind, ItemKind::Struct);
        assert_eq!(target.owner, None);
        assert_eq!(target.file_rel, "src/theme.rs");
        assert_eq!(target.line, 1);
        assert_eq!(target.doc, None);
        assert!(!target.working_tree);
        assert_eq!(target.content_sha256.as_deref().map(str::len), Some(64));

        assert_eq!(item_name, Some("dark"));
        let item = item.expect("associated function");
        assert_eq!(item.name, "dark");
        assert_eq!(item.kind, ItemKind::Function);
        assert_eq!(item.owner.as_deref(), Some("impl Palette"));
        assert_eq!(item.file_rel, "src/theme.rs");
        assert_eq!(item.line, 4);
        assert_eq!(item.doc.as_deref(), Some("Builds the dark palette."));
        assert!(!item.working_tree);
        assert_eq!(item.content_sha256, target.content_sha256);
        assert!(!possible);
    }

    #[test]
    fn self_path_uses_enclosing_impl_type() {
        const SOURCE: &str = "struct Card;\nimpl Card {\n    fn new() -> Self {\n        Self { id: 1 }\n    }\n    fn dup() -> Self {\n        Self::new()\n    }\n}\n";
        let line_start = offset(SOURCE, "Self::new()");
        let rels = rust_relations(
            "src/card.rs",
            SOURCE,
            &[target(SOURCE, "Self::new")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "Self::new");
        assert_eq!(rels[0].span, [0, 9]);

        let (target, item_name, item, possible) = resolved(&rels[0]);
        assert_eq!(target.name, "Card");
        assert_eq!(target.kind, ItemKind::Struct);
        assert_eq!(target.line, 1);
        assert_eq!(item_name, Some("new"));
        let item = item.expect("associated function");
        assert_eq!(item.name, "new");
        assert_eq!(item.owner.as_deref(), Some("impl Card"));
        assert_eq!(item.line, 3);
        assert!(!possible);
    }

    #[test]
    fn enum_variant_in_same_file() {
        const SOURCE: &str = "enum Status {\n    /// Finished.\n    Done,\n    Pending,\n}\nfn run() {\n    let s = Status::Done;\n}\n";
        let line_start = offset(SOURCE, "let s = Status::Done;");
        let rels = rust_relations(
            "src/status.rs",
            SOURCE,
            &[target(SOURCE, "Status::Done")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "Status::Done");

        let (target, item_name, item, possible) = resolved(&rels[0]);
        assert_eq!(target.name, "Status");
        assert_eq!(target.kind, ItemKind::Enum);
        assert_eq!(target.line, 1);
        assert_eq!(item_name, Some("Done"));
        let item = item.expect("enum variant");
        assert_eq!(item.name, "Done");
        assert_eq!(item.kind, ItemKind::Variant);
        assert_eq!(item.owner, None);
        assert_eq!(item.line, 3);
        assert_eq!(item.doc.as_deref(), Some("Finished."));
        assert!(!possible);
    }

    #[test]
    fn missing_doc_comment_is_none() {
        const SOURCE: &str = "/// Orphan doc.\n\nstruct Bare;\nimpl Bare {\n    fn make() -> Self {\n        Self\n    }\n}\nfn main() {\n    let _ = Bare::make();\n}\n";
        let line_start = offset(SOURCE, "let _ = Bare::make();");
        let rels = rust_relations(
            "src/bare.rs",
            SOURCE,
            &[target(SOURCE, "Bare::make")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);

        let (target, _, item, _) = resolved(&rels[0]);
        assert_eq!(target.line, 3);
        assert_eq!(target.doc, None);
        let item = item.expect("associated function");
        assert_eq!(item.line, 5);
        assert_eq!(item.doc, None);
    }

    #[test]
    fn doc_comment_above_attribute_is_kept() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    /// Builds the dark palette. Used by tests.\n    #[inline]\n    fn dark() -> Self {\n        Self\n    }\n}\nfn main() {\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (_, _, item, _) = resolved(&rels[0]);
        let item = item.expect("associated function");
        assert_eq!(item.doc.as_deref(), Some("Builds the dark palette."));
    }

    #[test]
    fn std_prelude_and_std_paths_are_external() {
        const SOURCE: &str = "fn main() {\n    let (a, b, c) = (Vec::new(), String::from(\"x\"), std::mem::take(&mut v));\n}\n";
        let line_start = offset(SOURCE, "let (a, b, c)");
        let targets = [
            target(SOURCE, "Vec::new"),
            target(SOURCE, "String::from"),
            target(SOURCE, "std::mem::take"),
        ];
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &targets,
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 3);
        for (rel, path) in rels
            .iter()
            .zip(["Vec::new", "String::from", "std::mem::take"])
        {
            assert_eq!(rel.path, path);
            assert_eq!(
                rel.outcome,
                RelationOutcome::External {
                    crate_name: "std".into()
                }
            );
        }
    }

    #[test]
    fn unknown_path_not_found_counts_files() {
        const SOURCE: &str = "fn main() {\n    Nope::x();\n}\n";
        let line_start = offset(SOURCE, "Nope::x();");
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &[target(SOURCE, "Nope::x")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "Nope::x");
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn past_deadline_yields_partial() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() -> Self {\n        Self\n    }\n}\nfn main() {\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let deadline = Instant::now() - Duration::from_millis(1);
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            deadline,
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "Palette::dark");
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::Partial { files_checked: 0 }
        );
    }

    #[test]
    fn at_most_three_relations_in_source_order() {
        const SOURCE: &str = "struct A;\nstruct B;\nstruct C;\nstruct D;\nimpl A { fn a() {} }\nimpl B { fn b() {} }\nimpl C { fn c() {} }\nimpl D { fn d() {} }\nfn main() {\n    A::a(); B::b(); C::c(); D::d();\n}\n";
        let line_start = offset(SOURCE, "A::a(); B::b(); C::c(); D::d();");
        let targets = vec![
            target(SOURCE, "D::d"),
            target(SOURCE, "B::b"),
            target(SOURCE, "A::a"),
            target(SOURCE, "C::c"),
        ];
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &targets,
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        let paths: Vec<&str> = rels.iter().map(|rel| rel.path.as_str()).collect();
        assert_eq!(paths, ["A::a", "B::b", "C::c"]);
        assert!(
            rels.windows(2)
                .all(|pair| pair[0].span[0] < pair[1].span[0])
        );
        for (rel, item_name) in rels.iter().zip(["a", "b", "c"]) {
            let (target, name, item, _) = resolved(rel);
            assert_eq!(target.name, item_name.to_uppercase());
            assert_eq!(name, Some(item_name));
            let item = item.expect("associated function");
            let expected_owner = format!("impl {}", item_name.to_uppercase());
            assert_eq!(item.owner.as_deref(), Some(expected_owner.as_str()));
        }
    }

    #[test]
    fn missing_associated_item_keeps_target() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() -> Self {\n        Self\n    }\n}\nfn main() {\n    let _ = Palette::missing();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::missing();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::missing")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, item_name, item, possible) = resolved(&rels[0]);
        assert_eq!(target.name, "Palette");
        assert_eq!(item_name, Some("missing"));
        assert_eq!(item, None);
        assert!(!possible);
    }

    #[test]
    fn ambiguous_associated_items_are_candidates() {
        const SOURCE: &str = "struct Once;\ntrait A { fn go(&self); }\ntrait B { fn go(&self); }\nimpl A for Once { fn go(&self) {} }\nimpl B for Once { fn go(&self) {} }\nfn main() {\n    Once::go();\n}\n";
        let line_start = offset(SOURCE, "Once::go();");
        let rels = rust_relations(
            "src/once.rs",
            SOURCE,
            &[target(SOURCE, "Once::go")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let items = match &rels[0].outcome {
            RelationOutcome::Candidates { items } => items,
            other => panic!("expected candidates, got {other:?}"),
        };
        let owners: Vec<Option<&str>> = items.iter().map(|item| item.owner.as_deref()).collect();
        assert_eq!(owners, [Some("impl A for Once"), Some("impl B for Once")]);
        assert!(items.iter().all(|item| item.kind == ItemKind::Function));
        assert!(items.windows(2).all(|pair| pair[0].line < pair[1].line));
    }

    #[test]
    fn use_alias_resolves_same_file_type() {
        const SOURCE: &str = "struct Palette;\nuse Palette as P;\nfn main() {\n    let _ = P;\n}\n";
        let line_start = offset(SOURCE, "use Palette as P;");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette as P")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "Palette");
        assert_eq!(rels[0].span, [4, 11]);
        let (target, item_name, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "Palette");
        assert_eq!(target.kind, ItemKind::Struct);
        assert_eq!(item_name, None);
        assert_eq!(item, None);
    }

    #[test]
    fn use_group_paths_stay_inside_the_note_span() {
        const SOURCE: &str = "struct Alpha;\nstruct Beta;\nuse {Alpha, Beta};\nfn main() {}\n";
        let line_start = offset(SOURCE, "use {Alpha, Beta};");
        let note = target(SOURCE, "{Alpha, Beta}");
        let rels = rust_relations(
            "src/lib.rs",
            SOURCE,
            std::slice::from_ref(&note),
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 2);
        let paths: Vec<&str> = rels.iter().map(|rel| rel.path.as_str()).collect();
        assert_eq!(paths, ["Alpha", "Beta"]);
        assert!(
            rels.windows(2)
                .all(|pair| pair[0].span[0] < pair[1].span[0])
        );
        let note_start = note.start - line_start;
        let note_end = note.end - line_start;
        assert!(
            rels.iter().all(|rel| {
                rel.span[0] as usize >= note_start && rel.span[1] as usize <= note_end
            })
        );
        for rel in &rels {
            let (target, _, _, _) = resolved(rel);
            assert_eq!(target.kind, ItemKind::Struct);
        }
    }

    #[test]
    fn same_file_module_path_resolves() {
        const SOURCE: &str = "mod inner {\n    pub fn helper() {}\n}\nuse inner::helper;\nfn main() {\n    helper();\n}\n";
        let line_start = offset(SOURCE, "use inner::helper;");
        let rels = rust_relations(
            "src/lib.rs",
            SOURCE,
            &[target(SOURCE, "inner::helper")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "inner::helper");
        let (target, item_name, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "helper");
        assert_eq!(target.kind, ItemKind::Function);
        assert_eq!(target.line, 2);
        assert_eq!(item_name, None);
        assert_eq!(item, None);
    }

    #[test]
    fn path_outside_the_shown_line_is_skipped() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "fn main() {");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert!(rels.is_empty(), "{rels:?}");
    }

    #[test]
    fn enum_associated_fn_and_const_resolve() {
        const SOURCE: &str = "enum Status {\n    Done,\n}\nimpl Status {\n    const CODE: u8 = 1;\n    fn parse() -> Self {\n        Self::Done\n    }\n}\nfn main() {\n    let _ = (Status::parse(), Status::CODE);\n}\n";
        let line_start = offset(SOURCE, "let _ = (Status::parse");
        let rels = rust_relations(
            "src/status.rs",
            SOURCE,
            &[
                target(SOURCE, "Status::parse"),
                target(SOURCE, "Status::CODE"),
            ],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 2);
        let (target, item_name, item, possible) = resolved(&rels[0]);
        assert_eq!(target.name, "Status");
        assert_eq!(target.kind, ItemKind::Enum);
        assert_eq!(item_name, Some("parse"));
        let parse = item.expect("enum associated function");
        assert_eq!(parse.kind, ItemKind::Function);
        assert_eq!(parse.owner.as_deref(), Some("impl Status"));
        assert_eq!(parse.line, 6);
        assert!(!possible);

        let (_, item_name, item, _) = resolved(&rels[1]);
        assert_eq!(item_name, Some("CODE"));
        let code = item.expect("enum associated const");
        assert_eq!(code.kind, ItemKind::Const);
        assert_eq!(code.owner.as_deref(), Some("impl Status"));
        assert_eq!(code.line, 5);
    }

    #[test]
    fn self_in_enum_impl_resolves_variant_and_fn() {
        const SOURCE: &str = "enum Status {\n    Done,\n}\nimpl Status {\n    fn done() -> Self {\n        Status::Done\n    }\n    fn parse() -> Self {\n        let _ = (Self::Done, Self::done());\n        Self\n    }\n}\n";
        let line_start = offset(SOURCE, "let _ = (Self::Done, Self::done());");
        let rels = rust_relations(
            "src/status.rs",
            SOURCE,
            &[target(SOURCE, "Self::Done"), target(SOURCE, "Self::done")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 2);
        let (target, item_name, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "Status");
        assert_eq!(target.kind, ItemKind::Enum);
        assert_eq!(item_name, Some("Done"));
        assert_eq!(item.expect("variant").kind, ItemKind::Variant);

        let (target, item_name, item, _) = resolved(&rels[1]);
        assert_eq!(target.name, "Status");
        assert_eq!(item_name, Some("done"));
        let done = item.expect("enum associated function");
        assert_eq!(done.kind, ItemKind::Function);
        assert_eq!(done.owner.as_deref(), Some("impl Status"));
    }

    #[test]
    fn turbofish_uses_parsed_type_and_keeps_written_path() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() -> Self {\n        Self\n    }\n}\nfn main() {\n    let _ = Palette::<u8>::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::<u8>::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::<u8>::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "Palette::<u8>::dark");
        let (target, item_name, item, possible) = resolved(&rels[0]);
        assert_eq!(target.name, "Palette");
        assert_eq!(target.kind, ItemKind::Struct);
        assert_eq!(item_name, Some("dark"));
        let dark = item.expect("turbofish associated function");
        assert_eq!(dark.kind, ItemKind::Function);
        assert_eq!(dark.owner.as_deref(), Some("impl Palette"));
        assert!(!possible);
    }

    #[test]
    fn qualified_type_path_is_not_same_file() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn fmt(&self) {}\n}\nfn main() {\n    let _ = <Palette as Display>::fmt;\n}\n";
        let line_start = offset(SOURCE, "let _ = <Palette as Display>::fmt;");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "<Palette as Display>::fmt")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "<Palette as Display>::fmt");
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn absolute_path_is_not_same_file() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    let _ = ::Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = ::Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "::Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "::Palette::dark");
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn absolute_std_path_is_external() {
        const SOURCE: &str = "fn main() {\n    let _ = ::std::mem::take(&mut v);\n}\n";
        let line_start = offset(SOURCE, "let _ = ::std::mem::take");
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &[target(SOURCE, "::std::mem::take")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "::std::mem::take");
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::External {
                crate_name: "std".into()
            }
        );
    }

    #[test]
    fn reference_impl_items_are_not_attributed_to_bare_type() {
        const SOURCE: &str = "struct MyList;\ntrait Marker {\n    fn go(&self);\n}\nimpl Marker for &MyList {\n    fn go(&self) {}\n}\nfn main() {\n    let _ = MyList::go();\n}\n";
        let line_start = offset(SOURCE, "let _ = MyList::go();");
        let rels = rust_relations(
            "src/list.rs",
            SOURCE,
            &[target(SOURCE, "MyList::go")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, item_name, item, possible) = resolved(&rels[0]);
        assert_eq!(target.name, "MyList");
        assert_eq!(target.kind, ItemKind::Struct);
        assert_eq!(item_name, Some("go"));
        assert_eq!(item, None);
        assert!(!possible);
    }

    #[test]
    fn value_impl_wins_over_reference_impl() {
        const SOURCE: &str = "struct MyList;\ntrait Marker {\n    fn go(&self);\n}\nimpl Marker for MyList {\n    fn go(&self) {}\n}\nimpl Marker for &MyList {\n    fn go(&self) {}\n}\nfn main() {\n    let _ = MyList::go();\n}\n";
        let line_start = offset(SOURCE, "let _ = MyList::go();");
        let rels = rust_relations(
            "src/list.rs",
            SOURCE,
            &[target(SOURCE, "MyList::go")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (_, item_name, item, possible) = resolved(&rels[0]);
        assert_eq!(item_name, Some("go"));
        let go = item.expect("value impl item");
        assert_eq!(go.owner.as_deref(), Some("impl Marker for MyList"));
        assert!(!possible);
    }

    #[test]
    fn pointer_impl_items_are_not_attributed_to_bare_type() {
        const SOURCE: &str = "struct MyList;\ntrait Marker {\n    fn p(&self);\n}\nimpl Marker for *const MyList {\n    fn p(&self) {}\n}\nfn main() {\n    let _ = MyList::p();\n}\n";
        let line_start = offset(SOURCE, "let _ = MyList::p();");
        let rels = rust_relations(
            "src/list.rs",
            SOURCE,
            &[target(SOURCE, "MyList::p")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (_, item_name, item, _) = resolved(&rels[0]);
        assert_eq!(item_name, Some("p"));
        assert_eq!(item, None);
    }

    #[test]
    fn blanket_impl_type_parameter_is_not_attributed() {
        const SOURCE: &str = "struct State;\ntrait Marker {\n    fn go(&self);\n}\nimpl<State> Marker for State {\n    fn go(&self) {}\n}\nfn main() {\n    let _ = State::go();\n}\n";
        let line_start = offset(SOURCE, "let _ = State::go();");
        let rels = rust_relations(
            "src/state.rs",
            SOURCE,
            &[target(SOURCE, "State::go")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, item_name, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "State");
        assert_eq!(item_name, Some("go"));
        assert_eq!(item, None);
    }

    #[test]
    fn self_in_reference_impl_is_not_bare_type() {
        const SOURCE: &str = "struct MyList;\ntrait Marker {\n    fn go(&self);\n}\nimpl Marker for &MyList {\n    fn go(&self) {\n        Self::go(&self);\n    }\n}\n";
        let line_start = offset(SOURCE, "Self::go(&self);");
        let rels = rust_relations(
            "src/list.rs",
            SOURCE,
            &[target(SOURCE, "Self::go")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn self_in_blanket_impl_is_not_type_parameter() {
        const SOURCE: &str = "struct State;\ntrait Marker {\n    fn go(&self);\n}\nimpl<State> Marker for State {\n    fn go(&self) {\n        Self::go(&self);\n    }\n}\n";
        let line_start = offset(SOURCE, "Self::go(&self);");
        let rels = rust_relations(
            "src/state.rs",
            SOURCE,
            &[target(SOURCE, "Self::go")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn empty_targets_do_no_ast_work() {
        reset_relation_parses();
        const SOURCE: &str = "struct Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert!(rels.is_empty());
        assert_eq!(relation_parse_count(), 0);
    }

    #[test]
    fn expired_deadline_does_no_ast_work_and_reports_partial() {
        reset_relation_parses();
        const SOURCE: &str = "fn main() {\n    let _ = std::mem::take(&mut v);\n}\n";
        let line_start = offset(SOURCE, "let _ = std::mem::take");
        let deadline = Instant::now() - Duration::from_millis(1);
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &[target(SOURCE, "std::mem::take")],
            line_start,
            &mut MapReader::empty(),
            deadline,
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "std::mem::take");
        assert_eq!(rels[0].span, [8, 22]);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::Partial { files_checked: 0 }
        );
        assert_eq!(relation_parse_count(), 0);
    }

    #[test]
    fn expired_partial_keeps_three_source_ordered_targets() {
        const SOURCE: &str = "fn main() {\n    A::a(); B::b(); C::c(); D::d();\n}\n";
        let line_start = offset(SOURCE, "A::a(); B::b(); C::c(); D::d();");
        let targets = vec![
            target(SOURCE, "D::d"),
            target(SOURCE, "B::b"),
            target(SOURCE, "A::a"),
            target(SOURCE, "C::c"),
        ];
        let deadline = Instant::now() - Duration::from_millis(1);
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &targets,
            line_start,
            &mut MapReader::empty(),
            deadline,
        );
        let paths: Vec<&str> = rels.iter().map(|rel| rel.path.as_str()).collect();
        assert_eq!(paths, ["A::a", "B::b", "C::c"]);
        assert!(
            rels.windows(2)
                .all(|pair| pair[0].span[0] < pair[1].span[0])
        );
        assert!(
            rels.iter()
                .all(|rel| rel.outcome == RelationOutcome::Partial { files_checked: 0 })
        );
    }

    #[test]
    fn partial_reports_reader_files_checked() {
        reset_relation_parses();
        const SOURCE: &str = "fn main() {\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let deadline = Instant::now() - Duration::from_millis(1);
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::with_reads(2),
            deadline,
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::Partial { files_checked: 2 }
        );
        assert_eq!(relation_parse_count(), 0);
    }

    #[test]
    fn out_of_line_target_is_not_a_valid_partial_range() {
        reset_relation_parses();
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "fn main() {");
        let deadline = Instant::now() - Duration::from_millis(1);
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            deadline,
        );
        assert!(rels.is_empty());
        assert_eq!(relation_parse_count(), 0);
    }

    #[test]
    fn function_local_type_shadows_outer() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    struct Palette;\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn function_local_use_shadows_outer() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    use other::Palette;\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn block_local_type_shadows_outer() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    {\n        struct Palette;\n        let _ = Palette::dark();\n    }\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn sibling_block_local_type_does_not_shadow() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    {\n        struct Palette;\n    }\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, _, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "Palette");
        assert_eq!(item.expect("outer impl item").kind, ItemKind::Function);
    }

    #[test]
    fn function_generic_shadows_outer_type() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn use_it<Palette>() {\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn function_generic_shadows_prelude() {
        const SOURCE: &str = "fn use_it<Result>() {\n    let _ = Result::ok();\n}\n";
        let line_start = offset(SOURCE, "let _ = Result::ok();");
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &[target(SOURCE, "Result::ok")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert!(!matches!(rels[0].outcome, RelationOutcome::External { .. }));
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn local_type_shadows_prelude() {
        const SOURCE: &str = "fn main() {\n    struct Result;\n    let _ = Result::ok();\n}\n";
        let line_start = offset(SOURCE, "let _ = Result::ok();");
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &[target(SOURCE, "Result::ok")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn unrelated_local_use_does_not_shadow() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    use other::Other;\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, _, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "Palette");
        assert_eq!(item.expect("outer impl item").kind, ItemKind::Function);
    }

    #[test]
    fn self_in_nested_fn_is_not_outer_impl() {
        const SOURCE: &str = "struct Card;\nimpl Card {\n    fn new() {}\n    fn outer() {\n        fn inner() {\n            Self::new();\n        }\n    }\n}\n";
        let line_start = offset(SOURCE, "Self::new();");
        let rels = rust_relations(
            "src/card.rs",
            SOURCE,
            &[target(SOURCE, "Self::new")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn self_in_closure_still_resolves() {
        const SOURCE: &str = "struct Card;\nimpl Card {\n    fn new() {}\n    fn outer() {\n        let f = || {\n            Self::new();\n        };\n    }\n}\n";
        let line_start = offset(SOURCE, "Self::new();");
        let rels = rust_relations(
            "src/card.rs",
            SOURCE,
            &[target(SOURCE, "Self::new")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, item_name, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "Card");
        assert_eq!(item_name, Some("new"));
        assert_eq!(item.expect("impl item").kind, ItemKind::Function);
    }

    #[test]
    fn self_in_trait_default_is_not_resolved() {
        const SOURCE: &str = "struct Card;\nimpl Card {\n    fn new() {}\n}\ntrait Maker {\n    fn make() -> Self {\n        Self::new()\n    }\n}\n";
        let line_start = offset(SOURCE, "Self::new()");
        let rels = rust_relations(
            "src/card.rs",
            SOURCE,
            &[target(SOURCE, "Self::new")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn self_in_local_impl_is_not_outer_type() {
        const SOURCE: &str = "struct Card;\nfn main() {\n    struct Card;\n    impl Card {\n        fn new() {}\n        fn use_it() {\n            Self::new();\n        }\n    }\n}\n";
        let line_start = offset(SOURCE, "Self::new();");
        let rels = rust_relations(
            "src/card.rs",
            SOURCE,
            &[target(SOURCE, "Self::new")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn nested_module_type_associated_fn_resolves() {
        const SOURCE: &str = "mod theme {\n    pub struct Palette;\n    impl Palette {\n        pub fn dark() {}\n    }\n}\nfn main() {\n    theme::Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "theme::Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "theme::Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, item_name, item, possible) = resolved(&rels[0]);
        assert_eq!(target.name, "Palette");
        assert_eq!(target.kind, ItemKind::Struct);
        assert_eq!(target.line, 2);
        assert_eq!(item_name, Some("dark"));
        let dark = item.expect("nested associated function");
        assert_eq!(dark.owner.as_deref(), Some("impl Palette"));
        assert!(!possible);
    }

    #[test]
    fn same_file_core_module_wins_over_external() {
        const SOURCE: &str = "mod core {\n    pub struct Engine;\n    impl Engine {\n        pub fn new() -> Self {\n            Self\n        }\n    }\n}\nfn main() {\n    let _ = core::Engine::new();\n}\n";
        let line_start = offset(SOURCE, "let _ = core::Engine::new();");
        let rels = rust_relations(
            "src/engine.rs",
            SOURCE,
            &[target(SOURCE, "core::Engine::new")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, item_name, item, possible) = resolved(&rels[0]);
        assert_eq!(target.name, "Engine");
        assert_eq!(target.kind, ItemKind::Struct);
        assert_eq!(target.line, 2);
        assert_eq!(item_name, Some("new"));
        let new = item.expect("local core associated function");
        assert_eq!(new.owner.as_deref(), Some("impl Engine"));
        assert!(!possible);
    }

    #[test]
    fn same_file_std_module_without_match_is_not_external() {
        const SOURCE: &str =
            "mod std {\n    pub struct Engine;\n}\nfn main() {\n    std::mem::take(&mut v);\n}\n";
        let line_start = offset(SOURCE, "std::mem::take");
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &[target(SOURCE, "std::mem::take")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert!(!matches!(rels[0].outcome, RelationOutcome::External { .. }));
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn same_file_alloc_module_wins_over_external() {
        const SOURCE: &str =
            "mod alloc {\n    pub fn helper() {}\n}\nfn main() {\n    alloc::helper();\n}\n";
        let line_start = offset(SOURCE, "alloc::helper();");
        let rels = rust_relations(
            "src/lib.rs",
            SOURCE,
            &[target(SOURCE, "alloc::helper")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, item_name, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "helper");
        assert_eq!(target.kind, ItemKind::Function);
        assert_eq!(target.line, 2);
        assert_eq!(item_name, None);
        assert_eq!(item, None);
    }

    #[test]
    fn block_use_resolves_its_own_target() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    use Palette;\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "use Palette;");
        let start = line_start + "use ".len();
        let note = start..start + "Palette".len();
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            std::slice::from_ref(&note),
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, item_name, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "Palette");
        assert_eq!(target.kind, ItemKind::Struct);
        assert_eq!(item_name, None);
        assert_eq!(item, None);
    }

    #[test]
    fn complex_qualified_path_keeps_written_spacing() {
        const SOURCE: &str =
            "fn main() {\n    let _ = (<Vec<u8> as Display>::fmt, <() as Default>::default);\n}\n";
        let line_start = offset(SOURCE, "let _ = (<Vec<u8> as Display>::fmt");
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &[
                target(SOURCE, "<Vec<u8> as Display>::fmt"),
                target(SOURCE, "<() as Default>::default"),
            ],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 2);
        assert_eq!(rels[0].path, "<Vec<u8> as Display>::fmt");
        assert_eq!(rels[1].path, "<() as Default>::default");
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn complex_turbofish_keeps_written_spacing() {
        const SOURCE: &str = "fn main() {\n    let _ = Palette::<for<'a> fn(&'a str)>::dark;\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::<for<'a> fn");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::<for<'a> fn(&'a str)>::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "Palette::<for<'a> fn(&'a str)>::dark");
    }

    #[test]
    fn complex_function_type_keeps_arrow_spacing() {
        const SOURCE: &str = "fn main() {\n    let _ = Palette::<fn() -> u8>::dark;\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::<fn() -> u8>::dark");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::<fn() -> u8>::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "Palette::<fn() -> u8>::dark");
    }

    #[test]
    fn simple_path_uses_canonical_join() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    let _ = Palette :: dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette :: dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette :: dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "Palette::dark");
    }

    #[test]
    fn expired_partial_quotes_trimmed_raw_target() {
        const SOURCE: &str = "fn main() {\n    let _ = <Vec<u8> as Display>::fmt;\n}\n";
        let line_start = offset(SOURCE, "let _ = <Vec<u8> as Display>::fmt");
        let deadline = Instant::now() - Duration::from_millis(1);
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &[target(SOURCE, "<Vec<u8> as Display>::fmt")],
            line_start,
            &mut MapReader::empty(),
            deadline,
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(rels[0].path, "<Vec<u8> as Display>::fmt");
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::Partial { files_checked: 0 }
        );
    }

    #[test]
    fn exhausted_reader_makes_modal_paths_partial() {
        const SOURCE: &str = "fn main() {\n    crate::Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "crate::Palette::dark();");
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &[target(SOURCE, "crate::Palette::dark")],
            line_start,
            &mut MapReader::with_exhausted(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::Partial { files_checked: 1 }
        );
    }

    #[test]
    fn exhausted_reader_makes_absolute_other_paths_partial() {
        const SOURCE: &str = "fn main() {\n    ::other::Foo::new();\n}\n";
        let line_start = offset(SOURCE, "::other::Foo::new();");
        let rels = rust_relations(
            "src/main.rs",
            SOURCE,
            &[target(SOURCE, "::other::Foo::new")],
            line_start,
            &mut MapReader::with_exhausted(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::Partial { files_checked: 1 }
        );
    }

    #[test]
    fn exhausted_reader_still_resolves_same_file() {
        const SOURCE: &str = "struct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    let _ = Palette::dark();\n}\n";
        let line_start = offset(SOURCE, "let _ = Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::with_exhausted(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, item_name, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "Palette");
        assert_eq!(item_name, Some("dark"));
        assert_eq!(item.expect("same-file item").kind, ItemKind::Function);
    }

    #[test]
    fn function_local_module_does_not_reuse_top_level_container() {
        const SOURCE: &str = "mod inner {\n    pub struct Palette;\n    impl Palette {\n        pub fn dark() {}\n    }\n}\nfn main() {\n    mod inner {\n        fn use_it() {\n            Palette::dark();\n        }\n    }\n}\n";
        let line_start = offset(SOURCE, "Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 1 }
        );
    }

    #[test]
    fn module_scope_module_still_resolves_inside() {
        const SOURCE: &str = "mod inner {\n    pub struct Palette;\n    impl Palette {\n        pub fn dark() {}\n    }\n    pub fn use_it() {\n        Palette::dark();\n    }\n}\n";
        let line_start = offset(SOURCE, "Palette::dark();");
        let rels = rust_relations(
            "src/theme.rs",
            SOURCE,
            &[target(SOURCE, "Palette::dark")],
            line_start,
            &mut MapReader::empty(),
            soon(),
        );
        assert_eq!(rels.len(), 1);
        let (target, item_name, item, _) = resolved(&rels[0]);
        assert_eq!(target.name, "Palette");
        assert_eq!(target.kind, ItemKind::Struct);
        assert_eq!(item_name, Some("dark"));
        assert_eq!(item.expect("module item").kind, ItemKind::Function);
    }

    #[test]
    fn mid_stage_partial_keeps_expanded_occurrences() {
        const SOURCE: &str = "struct Alpha;\nstruct Beta;\nuse {Alpha, Beta};\nfn main() {}\n";
        let line_start = offset(SOURCE, "use {Alpha, Beta};");
        let line_end = SOURCE[line_start..]
            .find('\n')
            .map_or(SOURCE.len(), |newline| line_start + newline);
        let note = target(SOURCE, "{Alpha, Beta}");
        let tree = match super::parse_rust(SOURCE, soon()) {
            super::ParseOutcome::Parsed(tree) => tree,
            _ => panic!("expected a parsed tree"),
        };
        let occurrences = super::collect_occurrences(
            tree.root_node(),
            SOURCE,
            std::slice::from_ref(&note),
            line_start,
            line_end,
        );
        assert_eq!(occurrences.len(), 2);
        let rels = super::partial_for_occurrences(occurrences, line_start, 1);
        assert_eq!(rels.len(), 2);
        let paths: Vec<&str> = rels.iter().map(|rel| rel.path.as_str()).collect();
        assert_eq!(paths, ["Alpha", "Beta"]);
        assert!(
            rels.windows(2)
                .all(|pair| pair[0].span[0] < pair[1].span[0])
        );
        assert!(rels.iter().all(|rel| {
            rel.span[0] as usize >= note.start - line_start
                && rel.span[1] as usize <= note.end - line_start
                && rel.outcome == RelationOutcome::Partial { files_checked: 1 }
        }));
    }

    #[test]
    fn parser_with_expired_deadline_cancels_before_parse() {
        assert!(matches!(
            super::parse_rust("struct A;", Instant::now() - Duration::from_millis(1)),
            super::ParseOutcome::Canceled
        ));
        assert!(matches!(
            super::parse_rust("struct A;", soon()),
            super::ParseOutcome::Parsed(_)
        ));
    }

    #[test]
    fn index_walk_cancels_when_deadline_is_gone() {
        const SOURCE: &str = "mod inner {\n    pub struct Palette;\n}\n";
        let tree = match super::parse_rust(SOURCE, soon()) {
            super::ParseOutcome::Parsed(tree) => tree,
            _ => panic!("expected a parsed tree"),
        };
        assert!(
            super::build_index(
                tree.root_node(),
                SOURCE,
                Instant::now() - Duration::from_millis(1)
            )
            .is_none()
        );
        assert!(super::build_index(tree.root_node(), SOURCE, soon()).is_some());
    }
}
