//! Same-file resolution for Rust paths written on one live syntax note line.

use std::collections::HashMap;
use std::ops::Range;
use std::time::Instant;

use rocky_proto::syntax::{ItemKind, RelatedItem, RelationOutcome, SyntaxRelation};
use tree_sitter::{Node, Parser};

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
    let Some(tree) = parse_rust(source) else {
        return Vec::new();
    };
    let root = tree.root_node();
    let index = build_index(root, source);
    let file_rel = file_rel.replace('\\', "/");
    let content_sha256 = rocky_proto::syntax::sha256_hex(source.as_bytes());
    let line_end = source[line_start..]
        .find('\n')
        .map_or(source.len(), |newline| line_start + newline);
    let resolver = Resolver {
        index: &index,
        src: source,
        file_rel: &file_rel,
        content_sha256: &content_sha256,
        deadline,
        reader,
    };

    let mut sorted: Vec<Range<usize>> = targets.to_vec();
    sorted.sort_by_key(|target| target.start);

    let mut relations = Vec::new();
    let mut seen: Vec<(usize, usize)> = Vec::new();
    for target in sorted {
        if relations.len() >= MAX_RELATIONS {
            break;
        }
        if target.start >= target.end {
            continue;
        }
        let Some(node) = node_for_range(root, &target) else {
            continue;
        };
        for written in paths_in_target(node, source) {
            if relations.len() >= MAX_RELATIONS {
                break;
            }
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
            let span = [
                (written.span.start - line_start) as u32,
                (written.span.end - line_start) as u32,
            ];
            let outcome = resolver.resolve(&written, node);
            relations.push(SyntaxRelation {
                path: written.text,
                span,
                outcome,
            });
        }
    }
    relations
}

fn parse_rust(source: &str) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_rust::LANGUAGE.into())
        .ok()?;
    parser.parse(source, None)
}

/// One path as written, with the absolute byte span of its written occurrence.
struct WrittenPath {
    text: String,
    span: Range<usize>,
    segments: Vec<String>,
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
        let segments = path_segments(node, src);
        if segments.is_empty() {
            return Vec::new();
        }
        return vec![WrittenPath {
            text: segments.join("::"),
            span: node.byte_range(),
            segments,
        }];
    }
    let mut out = Vec::new();
    expand_use(node, src, &[], &mut out);
    out
}

fn path_segments(node: Node<'_>, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    collect_segments(node, src, &mut out);
    out
}

fn collect_segments(node: Node<'_>, src: &str, out: &mut Vec<String>) {
    match node.kind() {
        "scoped_identifier" | "scoped_type_identifier" => {
            if let Some(path) = node.child_by_field_name("path") {
                collect_segments(path, src, out);
            }
            if let Some(name) = node.child_by_field_name("name") {
                out.push(node_text(name, src).to_string());
            }
        }
        "generic_type" => {
            if let Some(ty) = node.child_by_field_name("type") {
                collect_segments(ty, src, out);
            }
        }
        "generic_function" => {
            if let Some(function) = node.child_by_field_name("function") {
                collect_segments(function, src, out);
            }
        }
        "identifier" | "type_identifier" | "field_identifier" | "crate" | "super" | "self"
        | "metavariable" => out.push(node_text(node, src).to_string()),
        _ => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if !is_comment_kind(child.kind()) {
                    collect_segments(child, src, out);
                }
            }
        }
    }
}

fn expand_use(node: Node<'_>, src: &str, prefix: &[String], out: &mut Vec<WrittenPath>) {
    match node.kind() {
        "use_as_clause" => {
            if let Some(path) = node.child_by_field_name("path") {
                expand_use(path, src, prefix, out);
            }
        }
        "scoped_use_list" => {
            let Some(path) = node.child_by_field_name("path") else {
                return;
            };
            let segments = path_segments(path, src);
            if segments.is_empty() {
                return;
            }
            let mut next = prefix.to_vec();
            next.extend(segments);
            if let Some(list) = node.child_by_field_name("list") {
                expand_use_list(list, src, &next, out);
            }
        }
        "use_list" => expand_use_list(node, src, prefix, out),
        "use_wildcard" => {}
        "self" if !prefix.is_empty() => out.push(WrittenPath {
            text: prefix.join("::"),
            span: node.byte_range(),
            segments: prefix.to_vec(),
        }),
        "identifier" | "type_identifier" | "crate" | "super" | "self" => {
            let mut segments = prefix.to_vec();
            segments.push(node_text(node, src).to_string());
            out.push(WrittenPath {
                text: segments.join("::"),
                span: node.byte_range(),
                segments,
            });
        }
        "scoped_identifier" | "scoped_type_identifier" => {
            let mut segments = prefix.to_vec();
            segments.extend(path_segments(node, src));
            if !segments.is_empty() {
                out.push(WrittenPath {
                    text: segments.join("::"),
                    span: node.byte_range(),
                    segments,
                });
            }
        }
        _ => {}
    }
}

fn expand_use_list(list: Node<'_>, src: &str, prefix: &[String], out: &mut Vec<WrittenPath>) {
    let mut cursor = list.walk();
    for child in list.named_children(&mut cursor) {
        if is_comment_kind(child.kind()) {
            continue;
        }
        expand_use(child, src, prefix, out);
    }
}

/// Resolves one written path, stopping at the first conclusive step.
struct Resolver<'a> {
    index: &'a Index,
    src: &'a str,
    file_rel: &'a str,
    content_sha256: &'a str,
    deadline: Instant,
    reader: &'a dyn SourceReader,
}

impl Resolver<'_> {
    fn resolve(&self, written: &WrittenPath, occurrence: Node<'_>) -> RelationOutcome {
        let Some(first) = written.segments.first() else {
            return self.miss();
        };
        // The standard crates are conclusive without reading another file.
        if matches!(first.as_str(), "std" | "core" | "alloc") {
            return RelationOutcome::External {
                crate_name: first.clone(),
            };
        }
        // An expired analysis still reports the path, but never claims certainty.
        if Instant::now() >= self.deadline {
            return RelationOutcome::Partial {
                files_checked: self.files_checked(),
            };
        }

        let container = module_container(occurrence, self.src);
        if first == "Self" {
            if let Some(outcome) = self.resolve_self(&written.segments, occurrence, &container) {
                return outcome;
            }
        } else if !is_modal(first)
            && let Some(outcome) = self.resolve_in_file(&written.segments, &container)
        {
            return outcome;
        }

        // Unqualified prelude names are std types unless the file declares the name itself.
        // Task 3 inserts explicit imports ahead of this fallback.
        if PRELUDE.contains(&first.as_str())
            && !self
                .index
                .decls
                .iter()
                .any(|decl| decl.name.as_str() == first.as_str())
        {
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
        let target_container = match (container.is_empty(), prefix.is_empty()) {
            (true, true) => String::new(),
            (true, false) => prefix,
            (false, true) => container.to_string(),
            (false, false) => format!("{container}::{prefix}"),
        };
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

        // `Type::item` where the type is declared in this file.
        if segments.len() != 2 {
            return None;
        }
        let mut types: Vec<&Decl> = self
            .index
            .decls
            .iter()
            .filter(|decl| {
                decl.name.as_str() == segments[0].as_str()
                    && decl.container == container
                    && is_type_like(decl.kind)
            })
            .collect();
        types.sort_by_key(|decl| decl.order);
        match types.len() {
            0 => None,
            1 => Some(self.resolved_type(types[0], &segments[1])),
            _ => Some(RelationOutcome::Candidates {
                items: self.candidate_items(&types),
            }),
        }
    }

    fn resolve_self(
        &self,
        segments: &[String],
        occurrence: Node<'_>,
        container: &str,
    ) -> Option<RelationOutcome> {
        let type_name = impl_type_name(enclosing_impl(occurrence)?, self.src)?;
        let mut types: Vec<&Decl> = self
            .index
            .decls
            .iter()
            .filter(|decl| {
                decl.name == type_name && decl.container == container && is_type_like(decl.kind)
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
        let mut out = Vec::new();
        match target.kind {
            ItemKind::Enum | ItemKind::Trait => {
                for member in &target.members {
                    if member.name == name {
                        out.push(self.assoc_item(member, None));
                    }
                }
            }
            ItemKind::Struct | ItemKind::Union => {
                for implementation in &self.index.impls {
                    if implementation.type_name == target.name
                        && implementation.container == target.container
                    {
                        for item in &implementation.items {
                            if item.name == name {
                                out.push(self.assoc_item(item, Some(&implementation.owner)));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        out.truncate(MAX_CANDIDATES);
        out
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
            content_sha256: Some(self.content_sha256.to_string()),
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
            content_sha256: Some(self.content_sha256.to_string()),
        }
    }

    fn candidate_items(&self, decls: &[&Decl]) -> Vec<RelatedItem> {
        decls
            .iter()
            .take(MAX_CANDIDATES)
            .map(|decl| self.decl_item(decl))
            .collect()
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

fn build_index(root: Node<'_>, src: &str) -> Index {
    let mut index = Index::default();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let kind = node.kind();
        if is_comment_kind(kind) {
            continue;
        }
        match kind {
            "impl_item" => {
                if matches!(scope_of(node), Scope::Module)
                    && let Some(type_name) = impl_type_name(node, src)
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
                    && let Some((name, line, _, doc)) = decl_parts(node, src)
                {
                    index.decls[decl_idx].members.push(Assoc {
                        name,
                        kind: ItemKind::Variant,
                        line,
                        doc,
                    });
                }
            }
            _ => {}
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
    index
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

fn enclosing_impl(node: Node<'_>) -> Option<Node<'_>> {
    let mut current = node.parent();
    while let Some(parent) = current {
        if parent.kind() == "impl_item" {
            return Some(parent);
        }
        current = parent.parent();
    }
    None
}

fn impl_type_name(node: Node<'_>, src: &str) -> Option<String> {
    let mut ty = node.child_by_field_name("type")?;
    while matches!(
        ty.kind(),
        "generic_type" | "reference_type" | "pointer_type"
    ) {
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

    use super::rust_relations;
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
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::Partial { files_checked: 1 }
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
}
