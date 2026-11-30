use std::collections::{HashMap, HashSet};
use std::ops::Range;

use tree_sitter::{Node, Tree};

use crate::model::MAX_BYTES;
use crate::syntax::{
    first_non_comment_named_child, is_comment_kind, node_text, parse_tree, walk_leaves,
};
use crate::{Lang, SyntaxConceptId, syntax_glossary};

/// A glossary entry attached to a half-open UTF-8 byte range in the new line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxNote {
    pub concept: SyntaxConceptId,
    pub token_span: (usize, usize),
    pub symbol: Option<String>,
    pub title: &'static str,
    pub summary: &'static str,
    pub best_practice: &'static str,
}

#[derive(Clone, Copy)]
struct Candidate<'a> {
    concept: SyntaxConceptId,
    span: (usize, usize),
    detail: &'a str,
}

impl<'a> Candidate<'a> {
    fn key(self) -> (SyntaxConceptId, &'a str) {
        (self.concept, self.detail)
    }

    fn note(self) -> SyntaxNote {
        let entry = syntax_glossary(self.concept);
        SyntaxNote {
            concept: self.concept,
            token_span: self.span,
            symbol: (self.concept == SyntaxConceptId::OptionalProperty).then(|| self.detail.into()),
            title: entry.title,
            summary: entry.summary,
            best_practice: entry.best_practice,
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

    let mut added = collect(lang, new_line);
    if let Some(old_line) = old_line.filter(|_| !added.is_empty()) {
        remove_unchanged(old_line, new_line, collect(lang, old_line), &mut added);
    }
    let mut seen = HashSet::new();
    added
        .into_iter()
        .filter(|note| seen.insert(note.concept))
        .take(3)
        .map(Candidate::note)
        .collect()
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
    // Match unchanged edges first so a duplicate in inserted text gets the note.
    let mut previous: HashSet<_> = before.iter().map(|c| (c.span, c.key())).collect();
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
        !previous.remove(&(span, c.key()))
    });

    let mut counts = HashMap::new();
    for (_, key) in previous {
        *counts.entry(key).or_insert(0) += 1;
    }
    after.retain(|c| match counts.get_mut(&c.key()) {
        Some(count) if *count > 0 => {
            *count -= 1;
            false
        }
        _ => true,
    });
}

fn token<'tree>(node: Node<'tree>, kind: &str) -> Option<Node<'tree>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .find(|child| child.kind() == kind && !child.is_missing())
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

fn classify_rust(
    node: Node<'_>,
    src: &str,
    mut emit: impl FnMut(SyntaxConceptId, Range<usize>, Option<Range<usize>>),
) {
    use SyntaxConceptId::*;

    let mut mark = |concept, node: Node<'_>| emit(concept, node.byte_range(), None);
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

fn collect_nodes<'a>(
    lang: Lang,
    tree: &Tree,
    src: &str,
    line: &'a str,
    prefix: usize,
) -> (Vec<Candidate<'a>>, bool) {
    let root = tree.root_node();
    let mut cursor = root.walk();
    let mut stack = vec![root];
    let mut found = Vec::new();
    let mut last_end = 0;
    let mut unterminated = false;
    let recovering = root.has_error() && prefix == 0;
    while let Some(node) = stack.pop() {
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
            unterminated = true;
            break;
        }
        if !opaque {
            let emit = |concept, span: Range<usize>, detail: Option<Range<usize>>| {
                if span.start < prefix || span.is_empty() {
                    return;
                }
                let span = (span.start - prefix, span.end - prefix);
                if line.get(span.0..span.1).is_some() {
                    let detail = detail
                        .filter(|range| range.start >= prefix)
                        .and_then(|range| line.get(range.start - prefix..range.end - prefix))
                        .unwrap_or("");
                    found.push(Candidate {
                        concept,
                        span,
                        detail,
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
                stack.extend(node.children(&mut cursor));
                stack[start..].reverse();
                continue;
            }
        }
        last_end = node.end_byte();
    }
    found.sort_by_key(|c| c.span);
    found.dedup_by(|a, b| a.span == b.span && a.key() == b.key());
    (found, unterminated)
}

fn collect(lang: Lang, line: &str) -> Vec<Candidate<'_>> {
    let Some(tree) = parse_tree(lang, line) else {
        return Vec::new();
    };
    let (direct, unterminated) = collect_nodes(lang, &tree, line, line, 0);
    if unterminated || !tree.root_node().has_error() {
        return direct;
    }

    let trimmed = line.trim();
    let ts = matches!(lang, Lang::Typescript | Lang::Tsx);
    let rust = lang == Lang::Rust;
    // Prefer the original parse. Try narrow fragment contexts only after a syntax error,
    // and only accept a context that parses cleanly with its synthetic scaffolding.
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
        (!rust && trimmed.starts_with("?."), "__rocky_value", "\n;"),
        (ts && trimmed.starts_with("as "), "__rocky_value ", "\n;"),
        (
            ts && trimmed.starts_with(['|', '&']),
            "type __Rocky = ",
            "\n;",
        ),
        (ts, "type __Rocky = {\n", "\n};"),
        (
            !rust && has_brace && trimmed.starts_with("async "),
            "class __Rocky {\n",
            "\n}\n}",
        ),
        (rust, "struct __Rocky {\n", "\n}"),
    ];
    for (enabled, prefix, suffix) in fragments {
        if enabled {
            let source = format!("{prefix}{line}{suffix}");
            if let Some(tree) = parse_tree(lang, &source)
                && !tree.root_node().has_error()
            {
                return collect_nodes(lang, &tree, &source, line, prefix.len()).0;
            }
        }
    }
    direct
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
                &[(Arc, "Arc"), (Mutex, "Mutex"), (Cow, "Cow")],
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
                &[(Arc, "Arc"), (Mutex, "Mutex")],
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
            &[],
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
