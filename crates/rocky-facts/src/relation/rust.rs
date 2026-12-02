//! Rust path resolution for live syntax notes.

use std::cell::OnceCell;
use std::ops::Range;
use std::time::Instant;

use rocky_proto::syntax::{ItemKind, RelatedItem, RelationOutcome, SyntaxRelation};
use tree_sitter::Node;

use super::index::{
    Assoc, Decl, Index, Scope, binds_type_name, build_index, containing_use, enclosing_impl,
    in_local_module, is_type_like, item_kind, module_container, scope_of, type_parameters_include,
};
use super::modules::{Captured, FileId, Site, StepFailure, Target, Tree, site_key, target_site};
use super::parse::{ParseOutcome, parse_rust};
use super::use_tree::{UseBinding, WrittenPath, node_for_range, paths_in_target, use_bindings};
use super::{MAX_CANDIDATES, MAX_RELATIONS, SourceReader};
use crate::syntax::node_text;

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
    let mut resolver = Resolver {
        tree: Tree::new(
            reader,
            deadline,
            Captured {
                rel: &file_rel,
                index: &index,
            },
        ),
        index: &index,
        src: source,
        file_rel: &file_rel,
        content_sha256: &content_sha256,
        deadline,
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
    tree: Tree<'a>,
    index: &'a Index,
    src: &'a str,
    file_rel: &'a str,
    content_sha256: &'a OnceCell<String>,
    deadline: Instant,
}

impl Resolver<'_> {
    fn resolve(&mut self, written: &WrittenPath, occurrence: Node<'_>) -> RelationOutcome {
        // An expired analysis reports the path, but never claims certainty, std paths included.
        if Instant::now() >= self.deadline {
            return self.partial();
        }
        let Some(first) = written.segments.first() else {
            return self.not_found();
        };
        // A shape this stage cannot interpret is never a same-file match.
        if written.unsupported {
            return self.not_found();
        }
        if written.absolute {
            return self.absolute_outcome(&written.segments);
        }
        // A module declared inside a function is not indexed, so no relative lookup may reuse a
        // same-named module-level container.
        if in_local_module(occurrence) {
            return self.not_found();
        }
        if first == "Self" {
            return self
                .resolve_self(&written.segments, occurrence)
                .unwrap_or_else(|| self.not_found());
        }
        let container = module_container(occurrence, self.src);
        if self.generic_shadowed(occurrence, first) {
            return self.not_found();
        }
        if is_modal(first) {
            return self.modal_outcome(&written.segments, &container);
        }

        // Block-local items and explicit imports shadow outer names. Glob imports are handled
        // after concrete repository and prelude bindings, so they cannot override them.
        match self.explicit_lexical(occurrence, &container, &written.segments) {
            Lexical::Shadow => return self.not_found(),
            Lexical::Outcome(outcome) => return *outcome,
            Lexical::Continue => {}
        }
        if let Some(outcome) = self.resolve_in_file(&written.segments, &container) {
            return outcome;
        }
        if let Some(outcome) = self.current_module_outcome(&container, &written.segments) {
            return outcome;
        }

        // Repository glob hits are repository bindings and come before the prelude. External
        // glob candidates are only a fallback after the prelude, and never override it.
        let globs = self.glob_phase(occurrence, &container, &written.segments);
        if globs.as_ref().is_some_and(|phase| phase.partial) {
            return self.partial();
        }
        if globs.as_ref().is_some_and(|phase| !phase.hits.is_empty()) {
            let phase = globs.expect("checked above");
            if phase.unexamined || !phase.external.is_empty() {
                return self.partial();
            }
            let sites = unique_sites(&phase.hits);
            if sites.len() > 1 {
                return RelationOutcome::Candidates {
                    items: self.candidate_sites(&sites),
                };
            }
            return self
                .outcome_from_target(phase.hits.into_iter().next().expect("non-empty hits"));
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
        if PRELUDE.contains(&first.as_str()) {
            if self.declares_anywhere(first) {
                return self.miss();
            }
            return RelationOutcome::External {
                crate_name: "std".to_string(),
            };
        }

        if let Some(phase) = globs {
            if phase.unexamined {
                return self.miss();
            }
            if let [name] = phase.external.as_slice() {
                return RelationOutcome::External {
                    crate_name: name.clone(),
                };
            }
        }
        self.miss()
    }

    fn absolute_outcome(&mut self, segments: &[String]) -> RelationOutcome {
        let first = &segments[0];
        if matches!(first.as_str(), "std" | "core" | "alloc") {
            return RelationOutcome::External {
                crate_name: first.clone(),
            };
        }
        match self.tree.crate_anchor() {
            Ok(root) => {
                let mut budget = 1u8;
                let target =
                    self.tree
                        .resolve_written_path(root, segments, true, &mut budget, false);
                self.outcome_from_target(target)
            }
            Err(StepFailure::Partial) => self.partial(),
            Err(StepFailure::Missing) => self.miss(),
        }
    }

    fn modal_outcome(&mut self, segments: &[String], container: &str) -> RelationOutcome {
        match self.tree.current_module(container) {
            Ok(module) => {
                let mut budget = 1u8;
                let target =
                    self.tree
                        .resolve_written_path(module, segments, false, &mut budget, false);
                self.outcome_from_target(target)
            }
            Err(StepFailure::Partial) => self.partial(),
            Err(StepFailure::Missing) => self.miss(),
        }
    }

    fn current_module_outcome(
        &mut self,
        container: &str,
        segments: &[String],
    ) -> Option<RelationOutcome> {
        let module = match self.tree.current_module(container) {
            Ok(module) => module,
            Err(StepFailure::Partial) => return Some(self.partial()),
            Err(StepFailure::Missing) => return None,
        };
        let first = segments[0].as_str();
        let mut budget = 1u8;
        let target =
            self.tree
                .resolve_written_path(module.clone(), segments, false, &mut budget, true);
        match target {
            Target::Missing => {
                if self.tree.first_segment_bound(&module, first, true) {
                    Some(self.miss())
                } else {
                    None
                }
            }
            Target::Partial => Some(self.partial()),
            other => Some(self.outcome_from_target(other)),
        }
    }

    fn explicit_lexical(
        &mut self,
        occurrence: Node<'_>,
        container: &str,
        segments: &[String],
    ) -> Lexical {
        let name = &segments[0];
        let rest = &segments[1..];
        let own_use = containing_use(occurrence);
        for frame in lexical_frames(occurrence) {
            if frame.kind() == "block" && self.block_declares(frame, name) {
                return Lexical::Shadow;
            }
            let mut explicit = Vec::new();
            let mut cursor = frame.walk();
            for child in frame.named_children(&mut cursor) {
                if child.kind() != "use_declaration" || own_use == Some(child.start_byte()) {
                    continue;
                }
                for binding in use_bindings(child, self.src) {
                    if !binding.glob && binding.name == *name {
                        explicit.push(binding);
                    }
                }
            }
            match explicit.len() {
                0 => {}
                1 => {
                    let target = self.binding_target(container, &explicit[0], rest);
                    return Lexical::Outcome(Box::new(self.outcome_from_target(target)));
                }
                _ => {
                    let outcome = self.explicit_multi_outcome(container, &explicit, rest);
                    return Lexical::Outcome(Box::new(outcome));
                }
            }
        }
        Lexical::Continue
    }

    fn binding_target(&mut self, container: &str, binding: &UseBinding, rest: &[String]) -> Target {
        let module = match self.tree.current_module(container) {
            Ok(module) => module,
            Err(StepFailure::Partial) => return Target::Partial,
            Err(StepFailure::Missing) => return Target::Missing,
        };
        let mut segments = binding.segments.clone();
        segments.extend_from_slice(rest);
        let mut budget = 1u8;
        self.tree
            .resolve_written_path(module, &segments, binding.absolute, &mut budget, true)
    }

    fn explicit_multi_outcome(
        &mut self,
        container: &str,
        bindings: &[UseBinding],
        rest: &[String],
    ) -> RelationOutcome {
        let mut known = Vec::new();
        let mut external = Vec::new();
        let mut partial = false;
        for binding in bindings {
            match self.binding_target(container, binding, rest) {
                Target::Partial => partial = true,
                Target::External(name) => external.push(name),
                Target::Missing => {}
                other => known.push(other),
            }
        }
        if partial {
            return self.partial();
        }
        let sites = unique_sites(&known);
        if sites.len() > 1 {
            return RelationOutcome::Candidates {
                items: self.candidate_sites(&sites),
            };
        }
        if !known.is_empty() {
            if !external.is_empty() {
                return self.partial();
            }
            return self.outcome_from_target(known.remove(0));
        }
        external.sort();
        external.dedup();
        match external.as_slice() {
            [name] => RelationOutcome::External {
                crate_name: name.clone(),
            },
            _ => self.miss(),
        }
    }

    fn visible_globs(&self, occurrence: Node<'_>) -> Vec<UseBinding> {
        let own_use = containing_use(occurrence);
        let mut globs = Vec::new();
        for frame in lexical_frames(occurrence) {
            let mut cursor = frame.walk();
            for child in frame.named_children(&mut cursor) {
                if child.kind() != "use_declaration" || own_use == Some(child.start_byte()) {
                    continue;
                }
                for binding in use_bindings(child, self.src) {
                    if binding.glob {
                        globs.push(binding);
                    }
                }
            }
        }
        globs
    }

    /// Collects every visible glob source's contribution for one written path.
    fn glob_phase(
        &mut self,
        occurrence: Node<'_>,
        container: &str,
        segments: &[String],
    ) -> Option<GlobPhase> {
        let globs = self.visible_globs(occurrence);
        if globs.is_empty() {
            return None;
        }
        let module = match self.tree.current_module(container) {
            Ok(module) => module,
            Err(StepFailure::Partial) => {
                return Some(GlobPhase {
                    hits: Vec::new(),
                    external: Vec::new(),
                    partial: true,
                    unexamined: false,
                });
            }
            Err(StepFailure::Missing) => return None,
        };
        let name = &segments[0];
        let rest = &segments[1..];
        let mut hits = Vec::new();
        let mut external = Vec::new();
        let mut partial = false;
        let mut unexamined = false;
        for glob in globs {
            let mut budget = 1u8;
            let base = self.tree.resolve_written_path(
                module.clone(),
                &glob.segments,
                glob.absolute,
                &mut budget,
                true,
            );
            let base = match base {
                Target::Module { module, .. } => module,
                Target::Partial => {
                    partial = true;
                    continue;
                }
                Target::External(name) => {
                    external.push(name);
                    continue;
                }
                _ => {
                    unexamined = true;
                    continue;
                }
            };
            let found = self.tree.find_in_module(&base, name, &mut budget);
            match found {
                Target::Item { .. } | Target::Module { .. } => {
                    match self.apply_glob_rest(found, rest, &mut budget) {
                        Target::Missing => {}
                        Target::Partial => partial = true,
                        Target::External(name) => external.push(name),
                        other => hits.push(other),
                    }
                }
                Target::Ambiguous(sites) => {
                    if rest.len() <= 1 {
                        hits.push(Target::Ambiguous(sites));
                    }
                }
                Target::External(name) => external.push(name),
                Target::Partial => partial = true,
                Target::Missing => {}
            }
        }
        external.sort();
        external.dedup();
        Some(GlobPhase {
            hits,
            external,
            partial,
            unexamined,
        })
    }

    /// Applies an item suffix to a glob target and keeps it `possible`.
    fn apply_glob_rest(
        &mut self,
        target: Target,
        rest: &[String],
        reexports_left: &mut u8,
    ) -> Target {
        match target {
            Target::Item { file, decl, .. } => {
                if rest.is_empty() {
                    return Target::Item {
                        file,
                        decl,
                        item_name: None,
                        possible: true,
                    };
                }
                if rest.len() == 1 {
                    let kind = self.tree.view(file).index.decls[decl].kind;
                    if is_type_like(kind) {
                        return Target::Item {
                            file,
                            decl,
                            item_name: Some(rest[0].clone()),
                            possible: true,
                        };
                    }
                }
                Target::Missing
            }
            Target::Module {
                module, file, decl, ..
            } => {
                if rest.is_empty() {
                    return Target::Module {
                        module,
                        file,
                        decl,
                        possible: true,
                    };
                }
                let allow_dep = self.tree.module_allows_dep(&module);
                match self
                    .tree
                    .walk_exported(module, rest, reexports_left, allow_dep)
                {
                    Target::Item {
                        file,
                        decl,
                        item_name,
                        ..
                    } => Target::Item {
                        file,
                        decl,
                        item_name,
                        possible: true,
                    },
                    Target::Module {
                        module, file, decl, ..
                    } => Target::Module {
                        module,
                        file,
                        decl,
                        possible: true,
                    },
                    other => other,
                }
            }
            Target::Ambiguous(sites) => Target::Ambiguous(sites),
            other => other,
        }
    }

    fn outcome_from_target(&mut self, target: Target) -> RelationOutcome {
        match target {
            Target::Item {
                file,
                decl,
                item_name,
                possible,
            } => self.resolved_site(file, decl, item_name, possible),
            Target::Module {
                file,
                decl: Some(decl),
                possible,
                ..
            } => self.resolved_site(file, decl, None, possible),
            Target::Module { decl: None, .. } => self.miss(),
            Target::Ambiguous(sites) => RelationOutcome::Candidates {
                items: self.candidate_sites(&sites),
            },
            Target::External(crate_name) => RelationOutcome::External { crate_name },
            Target::Missing => self.miss(),
            Target::Partial => self.partial(),
        }
    }

    fn resolved_site(
        &mut self,
        file: FileId,
        decl: usize,
        item_name: Option<String>,
        possible: bool,
    ) -> RelationOutcome {
        let target = self.decl_related(file, decl);
        let item = match item_name.as_deref() {
            None => None,
            Some(name) => match self.associated_for(file, decl, name) {
                Association::Items(items) => {
                    let items: Vec<RelatedItem> = items.into_iter().map(|(_, item)| item).collect();
                    match items.len() {
                        0 => None,
                        1 => Some(items[0].clone()),
                        _ => return RelationOutcome::Candidates { items },
                    }
                }
                Association::Partial => return self.partial(),
            },
        };
        RelationOutcome::Resolved {
            target,
            item_name,
            item,
            possible,
        }
    }

    fn associated_for(&mut self, file: FileId, decl: usize, name: &str) -> Association {
        let (type_name, kind, container) = {
            let target = &self.tree.view(file).index.decls[decl];
            (target.name.clone(), target.kind, target.container.clone())
        };
        let mut matched: Vec<(usize, RelatedItem)> = Vec::new();
        {
            let view = self.tree.view(file);
            let target = &view.index.decls[decl];
            if matches!(kind, ItemKind::Enum | ItemKind::Trait) {
                for member in &target.members {
                    if member.name == name {
                        matched.push((
                            member.order,
                            related_assoc(&view, member, None, self.file_sha(file)),
                        ));
                    }
                }
            }
            if matches!(kind, ItemKind::Enum | ItemKind::Struct | ItemKind::Union) {
                for implementation in &view.index.impls {
                    if implementation.type_name == type_name
                        && implementation.container == container
                    {
                        for item in &implementation.items {
                            if item.name == name {
                                matched.push((
                                    item.order,
                                    related_assoc(
                                        &view,
                                        item,
                                        Some(&implementation.owner),
                                        self.file_sha(file),
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
        }
        if matched.is_empty()
            && file != FileId::Captured
            && matches!(kind, ItemKind::Enum | ItemKind::Struct | ItemKind::Union)
        {
            match self.edited_associated(&type_name, name, Site { file, decl }) {
                Association::Items(items) => matched = items,
                Association::Partial => return Association::Partial,
            }
        }
        matched.sort_by_key(|(order, _)| *order);
        matched.truncate(MAX_CANDIDATES);
        Association::Items(matched)
    }

    /// Searches `impl` blocks in the edited file for a type imported from `target`.
    fn edited_associated(&mut self, type_name: &str, item_name: &str, target: Site) -> Association {
        let pairs: Vec<(usize, usize, String)> = self
            .index
            .impls
            .iter()
            .enumerate()
            .filter(|(_, implementation)| implementation.type_name == type_name)
            .flat_map(|(impl_idx, implementation)| {
                let container = implementation.container.clone();
                implementation
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| item.name == item_name)
                    .map(move |(item_idx, _)| (impl_idx, item_idx, container.clone()))
            })
            .collect();
        let mut gates: Vec<(String, Gate)> = Vec::new();
        let mut out = Vec::new();
        for (impl_idx, item_idx, container) in pairs {
            let gate = gates
                .iter()
                .find(|(known, _)| known == &container)
                .map(|(_, gate)| *gate);
            let gate = match gate {
                Some(gate) => gate,
                None => {
                    let gate = self.edited_import_gate(&container, type_name, target);
                    gates.push((container.clone(), gate));
                    gate
                }
            };
            match gate {
                Gate::Match => {}
                Gate::NoMatch | Gate::Ambiguous => continue,
                Gate::Partial => return Association::Partial,
            }
            let implementation = &self.index.impls[impl_idx];
            let item = &implementation.items[item_idx];
            let related = RelatedItem {
                name: item.name.clone(),
                kind: item.kind,
                owner: Some(implementation.owner.clone()),
                file_rel: self.file_rel.to_string(),
                line: item.line,
                doc: item.doc.clone(),
                working_tree: false,
                content_sha256: Some(self.content_sha256().to_string()),
            };
            out.push((item.order, related));
        }
        Association::Items(out)
    }

    /// Requires exactly one import binding in `container` to resolve to the target site.
    fn edited_import_gate(&mut self, container: &str, name: &str, target: Site) -> Gate {
        let targets = self.tree.edited_import_target(container, name);
        let mut matches = 0usize;
        for candidate in targets {
            match candidate {
                Target::Partial => return Gate::Partial,
                Target::Ambiguous(_) => return Gate::Ambiguous,
                Target::Item { file, decl, .. }
                | Target::Module {
                    file,
                    decl: Some(decl),
                    ..
                } if file == target.file && decl == target.decl => {
                    matches += 1;
                }
                _ => {}
            }
        }
        match matches {
            0 => Gate::NoMatch,
            1 => Gate::Match,
            _ => Gate::Ambiguous,
        }
    }

    fn candidate_sites(&mut self, sites: &[Site]) -> Vec<RelatedItem> {
        let mut sorted = sites.to_vec();
        sorted.sort_by_key(|site| {
            let view = self.tree.view(site.file);
            (view.rel.to_string(), view.index.decls[site.decl].order)
        });
        sorted.dedup();
        sorted
            .into_iter()
            .take(MAX_CANDIDATES)
            .map(|site| self.decl_related(site.file, site.decl))
            .collect()
    }

    fn decl_related(&self, file: FileId, decl: usize) -> RelatedItem {
        let view = self.tree.view(file);
        let decl = &view.index.decls[decl];
        RelatedItem {
            name: decl.name.clone(),
            kind: decl.kind,
            owner: None,
            file_rel: view.rel.to_string(),
            line: decl.line,
            doc: decl.doc.clone(),
            working_tree: view.working_tree,
            content_sha256: Some(self.file_sha(file)),
        }
    }

    fn file_sha(&self, file: FileId) -> String {
        match file {
            FileId::Captured => self.content_sha256().to_string(),
            FileId::Cached(_) => self.tree.view(file).sha.unwrap_or_default().to_string(),
        }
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

    fn block_declares(&self, block: Node<'_>, name: &str) -> bool {
        let mut cursor = block.walk();
        for child in block.named_children(&mut cursor) {
            if let Some(kind) = item_kind(child.kind())
                && binds_type_name(kind)
                && child
                    .child_by_field_name("name")
                    .is_some_and(|node| node_text(node, self.src) == name)
            {
                return true;
            }
        }
        false
    }

    /// True when one of an enclosing item's declared type parameters binds `name`.
    fn generic_shadowed(&self, occurrence: Node<'_>, name: &str) -> bool {
        let mut current = occurrence.parent();
        while let Some(parent) = current {
            if matches!(
                parent.kind(),
                "function_item"
                    | "function_signature_item"
                    | "impl_item"
                    | "trait_item"
                    | "struct_item"
                    | "enum_item"
                    | "union_item"
                    | "type_item"
            ) && type_parameters_include(parent, name, self.src)
            {
                return true;
            }
            current = parent.parent();
        }
        false
    }

    fn partial(&self) -> RelationOutcome {
        RelationOutcome::Partial {
            files_checked: self.files_checked(),
        }
    }

    fn files_checked(&self) -> u32 {
        // The edited file is examined in place and is not one of the reader's files.
        self.tree.files_read().saturating_add(1)
    }

    fn miss(&self) -> RelationOutcome {
        let files_checked = self.files_checked();
        if self.tree.exhausted() {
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

enum Lexical {
    Shadow,
    Outcome(Box<RelationOutcome>),
    Continue,
}

enum Association {
    Items(Vec<(usize, RelatedItem)>),
    Partial,
}

struct GlobPhase {
    hits: Vec<Target>,
    external: Vec<String>,
    partial: bool,
    unexamined: bool,
}

#[derive(Clone, Copy)]
enum Gate {
    Match,
    NoMatch,
    Ambiguous,
    Partial,
}

fn lexical_frames(occurrence: Node<'_>) -> Vec<Node<'_>> {
    let mut frames = Vec::new();
    let mut current = occurrence.parent();
    while let Some(parent) = current {
        match parent.kind() {
            "block" => frames.push(parent),
            "declaration_list"
                if parent
                    .parent()
                    .is_some_and(|owner| owner.kind() == "mod_item") =>
            {
                frames.push(parent);
                break;
            }
            "source_file" => {
                frames.push(parent);
                break;
            }
            _ => {}
        }
        current = parent.parent();
    }
    frames
}

fn unique_sites(targets: &[Target]) -> Vec<Site> {
    let mut sites: Vec<Site> = targets.iter().filter_map(target_site).collect();
    sites.sort_by_key(|site| site_key(*site));
    sites.dedup();
    sites
}

fn related_assoc(
    view: &super::modules::FileView<'_>,
    item: &Assoc,
    owner: Option<&str>,
    sha: String,
) -> RelatedItem {
    RelatedItem {
        name: item.name.clone(),
        kind: item.kind,
        owner: owner.map(str::to_string),
        file_rel: view.rel.to_string(),
        line: item.line,
        doc: item.doc.clone(),
        working_tree: view.working_tree,
        content_sha256: Some(sha),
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
