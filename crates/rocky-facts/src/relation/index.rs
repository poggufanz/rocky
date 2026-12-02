//! Declaration, `impl`, and scope indexing for the relation engine.

use std::collections::HashMap;
use std::time::Instant;

use rocky_proto::syntax::ItemKind;
use tree_sitter::Node;

use super::use_tree::use_bindings;
use crate::syntax::{is_comment_kind, node_text};

/// At most 80 characters of an `impl` header are kept as an item's owner.
const OWNER_CHARS: usize = 80;

pub(super) fn is_type_like(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Struct | ItemKind::Enum | ItemKind::Union | ItemKind::Trait | ItemKind::TypeAlias
    )
}

pub(super) fn binds_type_name(kind: ItemKind) -> bool {
    is_type_like(kind) || kind == ItemKind::Module
}

pub(super) fn containing_use(node: Node<'_>) -> Option<usize> {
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

/// True when one of an item's declared type parameters binds `name`.
pub(super) fn type_parameters_include(node: Node<'_>, name: &str, src: &str) -> bool {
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

pub(super) struct Decl {
    pub(super) name: String,
    pub(super) kind: ItemKind,
    pub(super) line: u32,
    pub(super) order: usize,
    pub(super) container: String,
    pub(super) doc: Option<String>,
    /// Enum variants and trait items, in file order.
    pub(super) members: Vec<Assoc>,
    /// True for a `mod name { ... }` declaration with an inline body.
    pub(super) inline_module: bool,
    /// True when the declaration carries a `#[path]` attribute this stage does not follow.
    pub(super) path_attribute: bool,
}

pub(super) struct Assoc {
    pub(super) name: String,
    pub(super) kind: ItemKind,
    pub(super) line: u32,
    pub(super) order: usize,
    pub(super) doc: Option<String>,
}

pub(super) struct Impl {
    pub(super) type_name: String,
    pub(super) container: String,
    pub(super) owner: String,
    pub(super) items: Vec<Assoc>,
}

#[derive(Clone)]
pub(super) struct UseEntry {
    pub(super) name: String,
    pub(super) container: String,
    pub(super) segments: Vec<String>,
    pub(super) absolute: bool,
    pub(super) glob: bool,
    pub(super) public: bool,
}

#[derive(Default)]
pub(super) struct Index {
    pub(super) decls: Vec<Decl>,
    pub(super) impls: Vec<Impl>,
    pub(super) uses: Vec<UseEntry>,
    pub(super) trait_by_start: HashMap<usize, usize>,
    pub(super) enum_by_start: HashMap<usize, usize>,
    pub(super) impl_by_start: HashMap<usize, usize>,
}

pub(super) fn build_index(root: Node<'_>, src: &str, deadline: Instant) -> Option<Index> {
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
            "use_declaration" => index_use(&mut index, node, src),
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
                inline_module: kind == "mod_item" && node.child_by_field_name("body").is_some(),
                path_attribute: kind == "mod_item" && has_path_attribute(node, src),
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

/// True for a `mod` declaration that carries a `#[path]` attribute.
fn has_path_attribute(node: Node<'_>, src: &str) -> bool {
    let mut current = node.prev_named_sibling();
    while let Some(previous) = current {
        if is_comment_kind(previous.kind()) {
            current = previous.prev_named_sibling();
            continue;
        }
        if previous.kind() != "attribute_item" {
            break;
        }
        if is_path_attribute_text(node_text(previous, src)) {
            return true;
        }
        current = previous.prev_named_sibling();
    }
    false
}

/// True for `#[path = "..."]`, including inner whitespace such as `#[ path = "..." ]`.
fn is_path_attribute_text(text: &str) -> bool {
    let Some(inner) = text
        .trim()
        .strip_prefix("#[")
        .and_then(|rest| rest.strip_suffix(']'))
    else {
        return false;
    };
    inner.trim().strip_prefix("path").is_some_and(|rest| {
        rest.is_empty() || rest.starts_with(|ch: char| ch.is_whitespace() || ch == '=' || ch == '(')
    })
}

pub(super) fn is_public_use(node: Node<'_>, src: &str) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).any(|child| {
        child.kind() == "visibility_modifier"
            && node_text(child, src).trim_start().starts_with("pub")
    })
}

fn index_use(index: &mut Index, node: Node<'_>, src: &str) {
    let public = is_public_use(node, src);
    let container = module_container(node, src);
    for binding in use_bindings(node, src) {
        index.uses.push(UseEntry {
            name: binding.name,
            container: container.clone(),
            segments: binding.segments,
            absolute: binding.absolute,
            glob: binding.glob,
            public,
        });
    }
}

pub(super) fn item_kind(node_kind: &str) -> Option<ItemKind> {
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

pub(super) enum Scope {
    Module,
    Impl(usize),
    Trait(usize),
    Enum(usize),
    Blocked,
}

pub(super) fn scope_of(node: Node<'_>) -> Scope {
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

pub(super) fn module_container(node: Node<'_>, src: &str) -> String {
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
pub(super) fn in_local_module(node: Node<'_>) -> bool {
    let mut current = node.parent();
    while let Some(parent) = current {
        if parent.kind() == "mod_item" && !matches!(scope_of(parent), Scope::Module) {
            return true;
        }
        current = parent.parent();
    }
    false
}

pub(super) fn enclosing_impl(node: Node<'_>) -> Option<Node<'_>> {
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

pub(super) fn impl_type_name(node: Node<'_>, src: &str) -> Option<String> {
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
    Some(cap_chars(&first_sentence(&joined), super::DOC_CHARS))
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
