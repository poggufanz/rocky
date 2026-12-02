//! Rust path resolution for live syntax notes.

use std::cell::OnceCell;
use std::ops::Range;
use std::time::Instant;

use rocky_proto::syntax::{ItemKind, RelatedItem, RelationOutcome, SyntaxRelation};
use tree_sitter::Node;

use super::index::{
    Assoc, Decl, Index, Scope, build_index, containing_use, declaration_list_binds, enclosing_impl,
    in_local_module, is_type_like, module_container, scope_of, type_parameters_include,
};
use super::parse::{ParseOutcome, parse_rust};
use super::use_tree::{WrittenPath, node_for_range, paths_in_target};
use super::{MAX_CANDIDATES, MAX_RELATIONS, SourceReader};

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
pub(super) fn partial_for_occurrences(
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
pub(super) fn collect_occurrences<'a>(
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
