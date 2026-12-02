//! Path and `use` tree extraction for relation notes.

use tree_sitter::Node;

use crate::syntax::{is_comment_kind, node_text};

/// One path as written, with the absolute byte span of its written occurrence.
pub(super) struct WrittenPath {
    pub(super) text: String,
    pub(super) span: std::ops::Range<usize>,
    pub(super) segments: Vec<String>,
    /// A leading `::` roots the path outside the current module.
    pub(super) absolute: bool,
    /// A shape such as `<T as Trait>::item` this stage refuses to interpret.
    pub(super) unsupported: bool,
}

/// The parsed shape of a written path.
#[derive(Default)]
pub(super) struct PathShape {
    pub(super) segments: Vec<String>,
    pub(super) absolute: bool,
    pub(super) unsupported: bool,
    /// A turbofish, qualified type, function type, or other non-identifier syntax.
    pub(super) complex: bool,
}

/// Returns the exact node covering `range`, or `None` when the note span is not a node boundary.
pub(super) fn node_for_range<'a>(
    root: Node<'a>,
    range: &std::ops::Range<usize>,
) -> Option<Node<'a>> {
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
pub(super) fn paths_in_target(node: Node<'_>, src: &str) -> Vec<WrittenPath> {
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

pub(super) fn path_shape(node: Node<'_>, src: &str) -> PathShape {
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

pub(super) fn display_path(segments: &[String], absolute: bool) -> String {
    let joined = segments.join("::");
    if absolute {
        format!("::{joined}")
    } else {
        joined
    }
}

/// Keeps the trimmed written source for complex syntax; simple paths join their segments.
pub(super) fn written_path_text(node: Node<'_>, src: &str, shape: &PathShape) -> String {
    if shape.complex || shape.unsupported {
        node_text(node, src).trim().to_string()
    } else {
        display_path(&shape.segments, shape.absolute)
    }
}

/// One name a `use` tree binds, with the imported path it names.
#[derive(Clone)]
pub(super) struct UseBinding {
    pub(super) name: String,
    pub(super) segments: Vec<String>,
    pub(super) absolute: bool,
    pub(super) glob: bool,
}

pub(super) fn use_bindings(use_node: Node<'_>, src: &str) -> Vec<UseBinding> {
    let mut out = Vec::new();
    if let Some(argument) = use_node.child_by_field_name("argument") {
        bindings_in(argument, src, &[], false, &mut out);
    }
    out
}

fn bindings_in(
    node: Node<'_>,
    src: &str,
    prefix: &[String],
    absolute: bool,
    out: &mut Vec<UseBinding>,
) {
    match node.kind() {
        "use_as_clause" => {
            let (Some(path), Some(alias)) = (
                node.child_by_field_name("path"),
                node.child_by_field_name("alias"),
            ) else {
                return;
            };
            let shape = path_shape(path, src);
            let mut segments = prefix.to_vec();
            if path.kind() != "self" {
                segments.extend(shape.segments);
            }
            out.push(UseBinding {
                name: node_text(alias, src).to_string(),
                segments,
                absolute: absolute || shape.absolute,
                glob: false,
            });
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
                let mut cursor = list.walk();
                for child in list.named_children(&mut cursor) {
                    if !is_comment_kind(child.kind()) {
                        bindings_in(child, src, &next, absolute || shape.absolute, out);
                    }
                }
            }
        }
        "use_list" => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                if !is_comment_kind(child.kind()) {
                    bindings_in(child, src, prefix, absolute, out);
                }
            }
        }
        "use_wildcard" => {
            let mut segments = prefix.to_vec();
            let mut absolute = absolute;
            let mut cursor = node.walk();
            if let Some(path) = node.named_children(&mut cursor).next() {
                let shape = path_shape(path, src);
                if !shape.segments.is_empty() {
                    segments.extend(shape.segments);
                    absolute |= shape.absolute;
                }
            }
            out.push(UseBinding {
                name: String::new(),
                segments,
                absolute,
                glob: true,
            });
        }
        "self" => {
            if let Some(last) = prefix.last() {
                out.push(UseBinding {
                    name: last.clone(),
                    segments: prefix.to_vec(),
                    absolute,
                    glob: false,
                });
            }
        }
        "identifier" | "type_identifier" | "crate" | "super" => {
            let mut segments = prefix.to_vec();
            segments.push(node_text(node, src).to_string());
            let name = segments.last().cloned().unwrap_or_default();
            out.push(UseBinding {
                name,
                segments,
                absolute,
                glob: false,
            });
        }
        "scoped_identifier" | "scoped_type_identifier" => {
            let shape = path_shape(node, src);
            let Some(name) = shape.segments.last().cloned() else {
                return;
            };
            let mut segments = prefix.to_vec();
            segments.extend(shape.segments);
            out.push(UseBinding {
                name,
                segments,
                absolute: absolute || shape.absolute,
                glob: false,
            });
        }
        _ => {}
    }
}
