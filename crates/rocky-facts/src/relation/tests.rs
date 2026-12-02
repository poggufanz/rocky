//! Relation engine tests.

use std::collections::HashMap;
use std::ops::Range;
use std::time::{Duration, Instant};

use rocky_proto::syntax::{ItemKind, RelatedItem, RelationOutcome, SyntaxRelation};

use crate::relation::SourceReader;

use crate::relation::index::build_index;
use crate::relation::parse::{
    ParseOutcome, parse_rust, relation_parse_count, reset_relation_parses,
};
use crate::relation::rust::{collect_occurrences, partial_for_occurrences, rust_relations};

struct MapReader {
    files: HashMap<String, String>,
    reads: u32,
    exhausted: bool,
    requests: Vec<String>,
    exhaust_on: Option<String>,
}

impl MapReader {
    fn empty() -> Self {
        Self {
            files: HashMap::new(),
            reads: 0,
            exhausted: false,
            requests: Vec::new(),
            exhaust_on: None,
        }
    }

    fn with_reads(reads: u32) -> Self {
        Self {
            files: HashMap::new(),
            reads,
            exhausted: false,
            requests: Vec::new(),
            exhaust_on: None,
        }
    }

    fn with_exhausted() -> Self {
        Self {
            files: HashMap::new(),
            reads: 0,
            exhausted: true,
            requests: Vec::new(),
            exhaust_on: None,
        }
    }

    fn with_files(files: &[(&str, &str)]) -> Self {
        Self {
            files: files
                .iter()
                .map(|(path, text)| ((*path).to_string(), (*text).to_string()))
                .collect(),
            reads: 0,
            exhausted: false,
            requests: Vec::new(),
            exhaust_on: None,
        }
    }

    fn exhausting_on(mut self, rel: &str) -> Self {
        self.exhaust_on = Some(rel.to_string());
        self
    }

    fn requested(&self, rel: &str) -> bool {
        self.requests.iter().any(|request| request == rel)
    }
}

impl SourceReader for MapReader {
    fn read(&mut self, rel: &str) -> Option<String> {
        self.requests.push(rel.to_string());
        if self.exhausted {
            return None;
        }
        if self.exhaust_on.as_deref() == Some(rel) {
            self.exhausted = true;
            return None;
        }
        let text = self.files.get(rel).cloned();
        if text.is_some() {
            self.reads += 1;
        }
        text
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

fn relations(
    file_rel: &str,
    source: &str,
    line_needle: &str,
    path_needle: &str,
    reader: &mut MapReader,
) -> Vec<SyntaxRelation> {
    let line_start = offset(source, line_needle);
    rust_relations(
        file_rel,
        source,
        &[target(source, path_needle)],
        line_start,
        reader,
        soon(),
    )
}

const CARGO: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
const THEME: &str =
    "pub struct Palette;\nimpl Palette {\n    pub fn dark() -> Self {\n        Self\n    }\n}\n";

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
        rels.iter()
            .all(|rel| { rel.span[0] as usize >= note_start && rel.span[1] as usize <= note_end })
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
    let tree = match parse_rust(SOURCE, soon()) {
        ParseOutcome::Parsed(tree) => tree,
        _ => panic!("expected a parsed tree"),
    };
    let occurrences = collect_occurrences(
        tree.root_node(),
        SOURCE,
        std::slice::from_ref(&note),
        line_start,
        line_end,
    );
    assert_eq!(occurrences.len(), 2);
    let rels = partial_for_occurrences(occurrences, line_start, 1);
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
        parse_rust("struct A;", Instant::now() - Duration::from_millis(1)),
        ParseOutcome::Canceled
    ));
    assert!(matches!(
        parse_rust("struct A;", soon()),
        ParseOutcome::Parsed(_)
    ));
}

#[test]
fn index_walk_cancels_when_deadline_is_gone() {
    const SOURCE: &str = "mod inner {\n    pub struct Palette;\n}\n";
    let tree = match parse_rust(SOURCE, soon()) {
        ParseOutcome::Parsed(tree) => tree,
        _ => panic!("expected a parsed tree"),
    };
    assert!(
        build_index(
            tree.root_node(),
            SOURCE,
            Instant::now() - Duration::from_millis(1)
        )
        .is_none()
    );
    assert!(build_index(tree.root_node(), SOURCE, soon()).is_some());
}

#[test]
fn aliased_import_resolves_to_original_definition() {
    const SOURCE: &str =
        "mod theme;\nuse crate::theme::Palette as P;\nfn main() {\n    let _ = P::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("crates/app/Cargo.toml", CARGO),
        ("crates/app/src/theme.rs", THEME),
        ("crates/app/src/main.rs", "pub struct Wrong;\n"),
    ]);
    let rels = relations(
        "crates/app/src/main.rs",
        SOURCE,
        "let _ = P::dark();",
        "P::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(rels[0].path, "P::dark");
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.kind, ItemKind::Struct);
    assert_eq!(target.file_rel, "crates/app/src/theme.rs");
    assert_eq!(target.line, 1);
    assert!(target.working_tree);
    assert_eq!(target.content_sha256.as_deref().map(str::len), Some(64));
    assert_eq!(
        target.content_sha256.as_deref(),
        Some(rocky_proto::syntax::sha256_hex(THEME.as_bytes()).as_str())
    );
    assert_eq!(item_name, Some("dark"));
    let item = item.expect("cross-file associated function");
    assert_eq!(item.name, "dark");
    assert_eq!(item.kind, ItemKind::Function);
    assert_eq!(item.owner.as_deref(), Some("impl Palette"));
    assert_eq!(item.file_rel, "crates/app/src/theme.rs");
    assert_eq!(item.line, 3);
    assert!(item.working_tree);
    assert_eq!(item.content_sha256, target.content_sha256);
    assert!(!possible);
    assert!(reader.requested("crates/app/src/theme.rs"));
    assert_eq!(
        reader
            .requests
            .iter()
            .filter(|request| *request == "crates/app/src/theme.rs")
            .count(),
        1
    );
    assert!(!reader.requested("crates/app/src/main.rs"));
}

#[test]
fn same_name_in_two_modules_follows_the_use() {
    const SOURCE: &str =
        "mod a;\nmod b;\nuse crate::b::Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/a.rs", THEME),
        ("src/b.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/b.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item.expect("b palette item").file_rel, "src/b.rs");
    assert!(!possible);
}

#[test]
fn two_glob_sources_list_candidates() {
    const SOURCE: &str = "mod a;\nmod b;\nuse crate::a::*;\nuse crate::b::*;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/a.rs", THEME),
        ("src/b.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let items = match &rels[0].outcome {
        RelationOutcome::Candidates { items } => items,
        other => panic!("expected candidates, got {other:?}"),
    };
    assert_eq!(items.len(), 2);
    let files: Vec<&str> = items.iter().map(|item| item.file_rel.as_str()).collect();
    assert_eq!(files, ["src/a.rs", "src/b.rs"]);
    assert!(items.iter().all(|item| item.name == "Palette"));
    assert!(items.iter().all(|item| item.kind == ItemKind::Struct));
    assert!(items.iter().all(|item| item.working_tree));
}

#[test]
fn glob_import_is_possible() {
    const SOURCE: &str =
        "mod theme;\nuse crate::theme::*;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", CARGO), ("src/theme.rs", THEME)]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item.expect("glob item").file_rel, "src/theme.rs");
    assert!(possible);
}

#[test]
fn external_crate_item() {
    const SOURCE: &str = "fn main() {\n    let _ = (serde::Deserialize, rstest::fixture);\n}\n";
    const MANIFEST: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = \"1\"\n\n[dev-dependencies]\nrstest = \"0.18\"\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", MANIFEST)]);
    let line_start = offset(SOURCE, "let _ = (serde::Deserialize");
    let rels = rust_relations(
        "src/main.rs",
        SOURCE,
        &[
            target(SOURCE, "serde::Deserialize"),
            target(SOURCE, "rstest::fixture"),
        ],
        line_start,
        &mut reader,
        soon(),
    );
    assert_eq!(rels.len(), 2);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::External {
            crate_name: "serde".into()
        }
    );
    assert_eq!(
        rels[1].outcome,
        RelationOutcome::External {
            crate_name: "rstest".into()
        }
    );
}

#[test]
fn type_item_in_another_workspace_crate() {
    const SOURCE: &str = "fn main() {\n    let _ = core_types::model::Card::new();\n}\n";
    const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ncore-types = { path = \"../core-types\" }\n";
    const MODEL: &str =
        "pub struct Card;\nimpl Card {\n    pub fn new() -> Self {\n        Self\n    }\n}\n";
    let mut reader = MapReader::with_files(&[
        ("crates/app/Cargo.toml", MANIFEST),
        ("crates/core-types/src/lib.rs", "pub mod model;\n"),
        ("crates/core-types/src/model.rs", MODEL),
    ]);
    let rels = relations(
        "crates/app/src/main.rs",
        SOURCE,
        "let _ = core_types::model::Card::new();",
        "core_types::model::Card::new",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Card");
    assert_eq!(target.kind, ItemKind::Struct);
    assert_eq!(target.file_rel, "crates/core-types/src/model.rs");
    assert!(target.working_tree);
    assert_eq!(item_name, Some("new"));
    let item = item.expect("workspace crate associated function");
    assert_eq!(item.name, "new");
    assert_eq!(item.file_rel, "crates/core-types/src/model.rs");
    assert_eq!(item.owner.as_deref(), Some("impl Card"));
    assert!(item.working_tree);
    assert!(!possible);
}

#[test]
fn mod_rs_layout_and_super_path() {
    const ROOT: &str = "pub mod ui;\nuse crate::ui::theme::Palette;\nfn main() {}\n";
    const UI: &str = "pub mod theme;\npub struct Shared;\nimpl Shared {\n    pub fn make() {}\n}\n";
    const THEME_MOD: &str = "pub struct Palette;\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/ui/mod.rs", UI),
        ("src/ui/theme/mod.rs", THEME_MOD),
    ]);
    let rels = relations(
        "src/lib.rs",
        ROOT,
        "use crate::ui::theme::Palette;",
        "crate::ui::theme::Palette",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/ui/theme/mod.rs");
    assert_eq!(target.line, 1);
    assert_eq!(item_name, None);
    assert_eq!(item, None);

    const THEME_SOURCE: &str =
        "pub struct Palette;\npub fn build() {\n    let _ = super::Shared::make();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/lib.rs", "pub mod ui;\n"),
        ("src/ui/mod.rs", UI),
    ]);
    let rels = relations(
        "src/ui/theme/mod.rs",
        THEME_SOURCE,
        "let _ = super::Shared::make();",
        "super::Shared::make",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Shared");
    assert_eq!(target.kind, ItemKind::Struct);
    assert_eq!(target.file_rel, "src/ui/mod.rs");
    assert_eq!(item_name, Some("make"));
    let item = item.expect("super module associated function");
    assert_eq!(item.file_rel, "src/ui/mod.rs");
    assert_eq!(item.owner.as_deref(), Some("impl Shared"));
    assert!(!possible);
}

#[test]
fn pub_use_followed_one_hop() {
    const SOURCE: &str = "mod prelude;\nmod theme;\nuse crate::prelude::Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/prelude.rs", "pub use crate::theme::Palette;\n"),
        ("src/theme.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item.expect("re-exported item").file_rel, "src/theme.rs");
    assert!(!possible);
}

#[test]
fn impl_outside_checked_files_leaves_item_unresolved() {
    const SOURCE: &str =
        "mod theme;\nuse crate::theme::Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", "pub struct Palette;\n"),
        ("src/impls.rs", "impl Palette {\n    pub fn dark() {}\n}\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item, None);
    assert!(!possible);
    assert!(!reader.requested("src/impls.rs"));
}

#[test]
fn dependency_path_outside_repo_is_not_read() {
    const SOURCE: &str = "fn main() {\n    let _ = escape::Thing;\n}\n";
    const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nescape = { path = \"../../../elsewhere\" }\n";
    let mut reader = MapReader::with_files(&[("crates/app/Cargo.toml", MANIFEST)]);
    let rels = relations(
        "crates/app/src/main.rs",
        SOURCE,
        "let _ = escape::Thing;",
        "escape::Thing",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::External {
            crate_name: "escape".into()
        }
    );
    assert!(
        !reader
            .requests
            .iter()
            .any(|request| request.contains("elsewhere") || request.contains(".."))
    );
}

#[test]
fn reader_exhausted_mid_walk_yields_partial() {
    const SOURCE: &str =
        "mod theme;\nuse crate::theme::Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", CARGO), ("src/theme.rs", THEME)])
        .exhausting_on("src/theme.rs");
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::Partial { files_checked: 2 }
    );
    assert!(reader.exhausted());
}

#[test]
fn undeclared_module_file_is_not_a_module() {
    const SOURCE: &str =
        "use crate::theme::Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", CARGO), ("src/theme.rs", THEME)]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 2 }
    );
    assert!(!reader.requested("src/theme.rs"));
}

#[test]
fn explicit_import_wins_over_prelude() {
    const SOURCE: &str =
        "mod theme;\nuse crate::theme::Vec;\nfn main() {\n    let _ = Vec::new_palette();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        (
            "src/theme.rs",
            "pub struct Vec;\nimpl Vec {\n    pub fn new_palette() {}\n}\n",
        ),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Vec::new_palette();",
        "Vec::new_palette",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Vec");
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("new_palette"));
    assert_eq!(item.expect("imported Vec item").file_rel, "src/theme.rs");
    assert!(!possible);
}

#[test]
fn impl_in_edited_file_resolves_cross_file_type() {
    const SOURCE: &str = "mod theme;\nuse crate::theme::Palette;\nimpl Palette {\n    fn extra() {}\n}\nfn main() {\n    let _ = Palette::extra();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", "pub struct Palette;\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::extra();",
        "Palette::extra",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("extra"));
    let item = item.expect("impl in the edited file");
    assert_eq!(item.name, "extra");
    assert_eq!(item.file_rel, "src/main.rs");
    assert_eq!(item.line, 4);
    assert_eq!(item.owner.as_deref(), Some("impl Palette"));
    assert!(!item.working_tree);
    assert!(!possible);
}

#[test]
fn same_named_type_from_another_module_is_not_associated() {
    const SOURCE: &str = "mod theme;\nmod other;\nuse crate::other::Palette;\nimpl Palette {\n    fn extra() {}\n}\nfn main() {\n    let _ = crate::theme::Palette::extra();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", "pub struct Palette;\n"),
        ("src/other.rs", "pub struct Palette;\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = crate::theme::Palette::extra();",
        "crate::theme::Palette::extra",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("extra"));
    assert_eq!(item, None);
    assert!(!possible);
}

#[test]
fn grouped_import_with_alias_resolves() {
    const SOURCE: &str = "mod theme;\nuse crate::theme::{Palette as P, Status};\nfn main() {\n    let _ = P::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        (
            "src/theme.rs",
            "pub struct Palette;\nimpl Palette {\n    pub fn dark() {}\n}\npub struct Status;\n",
        ),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = P::dark();",
        "P::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item.expect("grouped alias item").file_rel, "src/theme.rs");
}

#[test]
fn self_import_from_submodule() {
    const SOURCE: &str = "pub mod theme;\nuse self::theme::Palette;\nfn build() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/lib.rs", "pub mod ui;\n"),
        ("src/ui/theme.rs", THEME),
    ]);
    let rels = relations(
        "src/ui/mod.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/ui/theme.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item.expect("self import item").file_rel, "src/ui/theme.rs");
}

#[test]
fn exhausted_glob_is_partial() {
    const SOURCE: &str =
        "mod theme;\nuse crate::theme::*;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", CARGO), ("src/theme.rs", THEME)])
        .exhausting_on("src/theme.rs");
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::Partial { files_checked: 2 }
    );
}

#[test]
fn dependency_absolute_or_drive_paths_are_external() {
    const SOURCE: &str = "fn main() {\n    let _ = (abs::A, drive::B);\n}\n";
    const MANIFEST: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nabs = { path = \"/opt/lib\" }\ndrive = { path = \"C:/lib\" }\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", MANIFEST)]);
    let line_start = offset(SOURCE, "let _ = (abs::A");
    let rels = rust_relations(
        "src/main.rs",
        SOURCE,
        &[target(SOURCE, "abs::A"), target(SOURCE, "drive::B")],
        line_start,
        &mut reader,
        soon(),
    );
    assert_eq!(rels.len(), 2);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::External {
            crate_name: "abs".into()
        }
    );
    assert_eq!(
        rels[1].outcome,
        RelationOutcome::External {
            crate_name: "drive".into()
        }
    );
    assert!(
        !reader
            .requests
            .iter()
            .any(|request| request.contains("opt") || request.contains(':'))
    );
}

#[test]
fn path_attribute_module_is_not_followed() {
    const SOURCE: &str = "#[path = \"other.rs\"]\nmod theme;\nuse crate::theme::Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", CARGO), ("src/other.rs", THEME)]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 2 }
    );
    assert!(!reader.requested("src/other.rs"));
    assert!(!reader.requested("src/theme.rs"));
}

#[test]
fn inline_module_child_uses_module_directory() {
    const SOURCE: &str = "pub mod outer {\n    pub mod theme;\n}\nuse crate::outer::theme::Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", CARGO), ("src/outer/theme.rs", THEME)]);
    let rels = relations(
        "src/lib.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/outer/theme.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(
        item.expect("inline module item").file_rel,
        "src/outer/theme.rs"
    );
    assert!(!possible);
}

#[test]
fn super_import_from_nested_module() {
    const SOURCE: &str =
        "pub struct Local;\nuse super::Palette;\nfn build() {\n    let _ = Palette::dark();\n}\n";
    const UI: &str =
        "pub mod theme;\npub struct Palette;\nimpl Palette {\n    pub fn dark() {}\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/lib.rs", "pub mod ui;\n"),
        ("src/ui/mod.rs", UI),
    ]);
    let rels = relations(
        "src/ui/theme/mod.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/ui/mod.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item.expect("super import item").file_rel, "src/ui/mod.rs");
    assert!(!possible);
}

#[test]
fn super_from_direct_child_reaches_crate_root() {
    const SOURCE: &str =
        "pub struct Palette;\nfn build() {\n    let _ = super::Shared::make();\n}\n";
    const LIB: &str =
        "pub mod theme;\npub struct Shared;\nimpl Shared {\n    pub fn make() {}\n}\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", CARGO), ("src/lib.rs", LIB)]);
    let rels = relations(
        "src/theme.rs",
        SOURCE,
        "let _ = super::Shared::make();",
        "super::Shared::make",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Shared");
    assert_eq!(target.file_rel, "src/lib.rs");
    assert_eq!(item_name, Some("make"));
    assert_eq!(item.expect("root item").file_rel, "src/lib.rs");
    assert!(!possible);
}

#[test]
fn module_glob_does_not_override_same_file_item() {
    const SOURCE: &str = "mod theme;\nuse crate::theme::*;\nstruct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", CARGO), ("src/theme.rs", THEME)]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/main.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item.expect("same-file item").file_rel, "src/main.rs");
    assert!(!possible);
}

#[test]
fn module_glob_does_not_override_declared_module() {
    const SOURCE: &str = "mod theme;\nmod other;\nuse crate::other::*;\nfn main() {\n    let _ = theme::Palette::dark();\n}\n";
    const OTHER: &str = "pub mod theme;\n";
    const OTHER_THEME: &str = "pub struct Palette;\nimpl Palette {\n    pub fn light() {}\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", THEME),
        ("src/other.rs", OTHER),
        ("src/other/theme.rs", OTHER_THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = theme::Palette::dark();",
        "theme::Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item.expect("declared module item").file_rel, "src/theme.rs");
    assert!(!possible);
    assert!(!reader.requested("src/other/theme.rs"));
}

#[test]
fn external_glob_does_not_hide_known_bindings() {
    const MANIFEST: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = \"1\"\ncore-types = { path = \"core-types\" }\n";
    const SAME_FILE: &str = "use serde::*;\nstruct Palette;\nimpl Palette {\n    fn dark() {}\n}\nfn main() {\n    let _ = Palette::dark();\n}\n";
    const WORKSPACE: &str =
        "use serde::*;\nfn main() {\n    let _ = core_types::model::Card::new();\n}\n";
    const PRELUDE: &str = "use serde::*;\nfn main() {\n    let _ = Vec::new();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", MANIFEST),
        ("core-types/src/lib.rs", "pub mod model;\n"),
        (
            "core-types/src/model.rs",
            "pub struct Card;\nimpl Card {\n    pub fn new() -> Self {\n        Self\n    }\n}\n",
        ),
    ]);

    let rels = relations(
        "src/main.rs",
        SAME_FILE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    let (target, _, item, _) = resolved(&rels[0]);
    assert_eq!(target.file_rel, "src/main.rs");
    assert_eq!(item.expect("same-file item").file_rel, "src/main.rs");

    let rels = relations(
        "src/main.rs",
        WORKSPACE,
        "let _ = core_types::model::Card::new();",
        "core_types::model::Card::new",
        &mut reader,
    );
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.name, "Card");
    assert_eq!(target.file_rel, "core-types/src/model.rs");
    assert_eq!(item_name, Some("new"));
    assert_eq!(
        item.expect("workspace item").file_rel,
        "core-types/src/model.rs"
    );

    let rels = relations(
        "src/main.rs",
        PRELUDE,
        "let _ = Vec::new();",
        "Vec::new",
        &mut reader,
    );
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::External {
            crate_name: "std".into()
        }
    );
}

#[test]
fn unexamined_glob_does_not_hide_prelude() {
    const SOURCE: &str =
        "enum MyEnum { A }\nuse MyEnum::*;\nfn main() {\n    let _ = Vec::new();\n}\n";
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Vec::new();",
        "Vec::new",
        &mut MapReader::empty(),
    );
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::External {
            crate_name: "std".into()
        }
    );
}

#[test]
fn multiple_external_globs_do_not_choose_one() {
    const MANIFEST: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = \"1\"\nrand = \"0.8\"\n";
    const SOURCE: &str = "use serde::*;\nuse rand::*;\nfn main() {\n    let _ = Thing::x();\n}\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", MANIFEST)]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Thing::x();",
        "Thing::x",
        &mut reader,
    );
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 2 }
    );
}

#[test]
fn duplicate_explicit_imports_list_candidates() {
    const SOURCE: &str = "mod a;\nmod b;\n#[cfg(windows)]\nuse crate::a::Palette;\n#[cfg(unix)]\nuse crate::b::Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/a.rs", THEME),
        ("src/b.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let items = match &rels[0].outcome {
        RelationOutcome::Candidates { items } => items,
        other => panic!("expected candidates, got {other:?}"),
    };
    assert_eq!(items.len(), 2);
    let files: Vec<&str> = items.iter().map(|item| item.file_rel.as_str()).collect();
    assert_eq!(files, ["src/a.rs", "src/b.rs"]);
}

#[test]
fn function_local_module_does_not_resolve_self() {
    const SOURCE: &str = "mod m {\n    pub struct Foo;\n    impl Foo {\n        pub fn new() {}\n    }\n}\nfn main() {\n    mod m {\n        fn f() {\n            self::Foo::new();\n        }\n    }\n}\n";
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "self::Foo::new();",
        "self::Foo::new",
        &mut MapReader::empty(),
    );
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 1 }
    );
}

#[test]
fn glob_reexport_is_possible() {
    const SOURCE: &str = "mod prelude;\nmod theme;\nuse crate::prelude::Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/prelude.rs", "pub use crate::theme::*;\n"),
        ("src/theme.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item.expect("glob re-export item").file_rel, "src/theme.rs");
    assert!(possible);
}

#[test]
fn two_hop_public_use_is_not_followed() {
    const SOURCE: &str = "mod a;\nmod b;\nmod c;\nuse crate::a::re;\nfn main() {\n    let _ = re::Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/a.rs", "pub use crate::b as re;\n"),
        ("src/b.rs", "pub use crate::c::Palette;\n"),
        ("src/c.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = re::Palette::dark();",
        "re::Palette::dark",
        &mut reader,
    );
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 4 }
    );
}

#[test]
fn dependency_glob_import_is_possible() {
    const SOURCE: &str = "use core_types::*;\nfn main() {\n    let _ = model::Card::new();\n}\n";
    const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ncore-types = { path = \"../core-types\" }\n";
    let mut reader = MapReader::with_files(&[
        ("crates/app/Cargo.toml", MANIFEST),
        ("crates/core-types/src/lib.rs", "pub mod model;\n"),
        (
            "crates/core-types/src/model.rs",
            "pub struct Card;\nimpl Card {\n    pub fn new() -> Self {\n        Self\n    }\n}\n",
        ),
    ]);
    let rels = relations(
        "crates/app/src/main.rs",
        SOURCE,
        "let _ = model::Card::new();",
        "model::Card::new",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Card");
    assert_eq!(target.file_rel, "crates/core-types/src/model.rs");
    assert_eq!(item_name, Some("new"));
    assert_eq!(
        item.expect("dependency glob item").file_rel,
        "crates/core-types/src/model.rs"
    );
    assert!(possible);
}

#[test]
fn glob_imported_module_is_walked() {
    const SOURCE: &str =
        "mod a;\nuse crate::a::*;\nfn main() {\n    let _ = theme::Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/a.rs", "pub mod theme;\n"),
        ("src/a/theme.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = theme::Palette::dark();",
        "theme::Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Palette");
    assert_eq!(target.file_rel, "src/a/theme.rs");
    assert_eq!(item_name, Some("dark"));
    assert_eq!(item.expect("glob module item").file_rel, "src/a/theme.rs");
    assert!(possible);
}

#[test]
fn function_suffix_is_not_associated() {
    const SOURCE: &str =
        "mod util;\nuse crate::util::helper;\nfn main() {\n    let _ = helper::Nope;\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/util.rs", "pub fn helper() {}\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = helper::Nope;",
        "helper::Nope",
        &mut reader,
    );
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 3 }
    );
}

#[test]
fn pub_use_dependency_in_submodule_resolves() {
    const SOURCE: &str = "mod ui;\nfn main() {\n    let _ = crate::ui::Card::new();\n}\n";
    const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ncore-types = { path = \"core-types\" }\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", MANIFEST),
        ("src/ui/mod.rs", "pub use core_types::model::Card;\n"),
        ("core-types/src/lib.rs", "pub mod model;\n"),
        (
            "core-types/src/model.rs",
            "pub struct Card;\nimpl Card {\n    pub fn new() -> Self {\n        Self\n    }\n}\n",
        ),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = crate::ui::Card::new();",
        "crate::ui::Card::new",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Card");
    assert_eq!(target.file_rel, "core-types/src/model.rs");
    assert_eq!(item_name, Some("new"));
    assert_eq!(
        item.expect("dependency re-export item").file_rel,
        "core-types/src/model.rs"
    );
    assert!(!possible);
}

#[test]
fn path_attribute_after_comment_and_spaces_is_not_followed() {
    const SOURCE: &str = "#[ path = \"other.rs\" ]\n// keep the gap\nmod theme;\nuse crate::theme::Palette;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", THEME),
        ("src/other.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 2 }
    );
    assert!(!reader.requested("src/theme.rs"));
    assert!(!reader.requested("src/other.rs"));
}

#[test]
fn undeclared_edited_file_does_not_resolve_super() {
    const SOURCE: &str = "pub struct Local;\nfn build() {\n    let _ = super::Shared::make();\n}\n";
    const UI: &str = "pub struct Shared;\nimpl Shared {\n    pub fn make() {}\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/lib.rs", "pub mod ui;\n"),
        ("src/ui/mod.rs", UI),
    ]);
    let rels = relations(
        "src/ui/ghost.rs",
        SOURCE,
        "let _ = super::Shared::make();",
        "super::Shared::make",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 4 }
    );
    assert!(!reader.requested("src/ui/ghost.rs"));
}

#[test]
fn undeclared_edited_file_does_not_read_self_child() {
    const SOURCE: &str = "mod child;\nfn build() {\n    let _ = self::child::Thing::new();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/lib.rs", "pub mod ui;\n"),
        ("src/ui/mod.rs", "pub struct Local;\n"),
        (
            "src/ui/ghost/child.rs",
            "pub struct Thing;\nimpl Thing {\n    pub fn new() {}\n}\n",
        ),
    ]);
    let rels = relations(
        "src/ui/ghost/mod.rs",
        SOURCE,
        "let _ = self::child::Thing::new();",
        "self::child::Thing::new",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert!(!matches!(rels[0].outcome, RelationOutcome::Resolved { .. }));
    assert!(!reader.requested("src/ui/ghost/child.rs"));
}

#[test]
fn unsupported_layout_does_not_load_crate_root() {
    const SOURCE: &str = "fn main() {\n    let _ = crate::Palette;\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/lib.rs", "pub struct Palette;\n"),
    ]);
    let rels = relations(
        "tests/it.rs",
        SOURCE,
        "let _ = crate::Palette;",
        "crate::Palette",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 2 }
    );
    assert!(!reader.requested("src/lib.rs"));
}

#[test]
fn crate_manifest_exhaustion_yields_partial() {
    const SOURCE: &str = "fn main() {\n    let _ = Vec::new();\n}\n";
    let mut reader = MapReader::with_files(&[]).exhausting_on("Cargo.toml");
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Vec::new();",
        "Vec::new",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::Partial { files_checked: 1 }
    );
}

#[test]
fn ambiguous_impl_imports_fail_closed() {
    const SOURCE: &str = "mod theme;\nmod prelude;\nuse crate::theme::Palette;\nuse crate::prelude::Palette;\nimpl Palette {\n    fn extra() {}\n}\nfn main() {\n    let _ = crate::theme::Palette::extra();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", "pub struct Palette;\n"),
        ("src/prelude.rs", "pub use crate::theme::Palette;\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = crate::theme::Palette::extra();",
        "crate::theme::Palette::extra",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("extra"));
    assert_eq!(item, None);
}

#[test]
fn impl_import_exhaustion_yields_partial() {
    const SOURCE: &str = "mod prelude;\nmod theme;\nuse crate::prelude::Palette;\nimpl Palette {\n    fn extra() {}\n}\nfn main() {\n    let _ = crate::theme::Palette::extra();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", "pub struct Palette;\n"),
        ("src/prelude.rs", "pub use crate::theme::Palette;\n"),
    ])
    .exhausting_on("src/prelude.rs");
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = crate::theme::Palette::extra();",
        "crate::theme::Palette::extra",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::Partial { files_checked: 3 }
    );
}

#[test]
fn glob_hit_with_exhausted_source_is_partial() {
    const SOURCE: &str = "mod a;\nmod b;\nuse crate::a::*;\nuse crate::b::*;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/a.rs", THEME),
        ("src/b.rs", THEME),
    ])
    .exhausting_on("src/b.rs");
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::Partial { files_checked: 3 }
    );
}

#[test]
fn unexamined_external_glob_is_not_external() {
    const MANIFEST: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = \"1\"\n";
    const PRIVATE: &str = "use serde::*;\nfn main() {\n    let _ = Thing::x();\n}\n";
    const PUBLIC: &str = "pub use serde::*;\nfn main() {\n    let _ = Thing::x();\n}\n";
    let mut reader = MapReader::with_files(&[("Cargo.toml", MANIFEST)]);
    for source in [PRIVATE, PUBLIC] {
        let rels = relations(
            "src/main.rs",
            source,
            "let _ = Thing::x();",
            "Thing::x",
            &mut reader,
        );
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::NotFound { files_checked: 2 }
        );
        reader = MapReader::with_files(&[("Cargo.toml", MANIFEST)]);
    }
}

#[test]
fn public_glob_does_not_hide_known_bindings() {
    const MANIFEST: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = \"1\"\ncore-types = { path = \"core-types\" }\n";
    const WORKSPACE: &str =
        "pub use serde::*;\nfn main() {\n    let _ = core_types::model::Card::new();\n}\n";
    const PRELUDE_SERDE: &str = "pub use serde::*;\nfn main() {\n    let _ = Vec::new();\n}\n";
    const PRELUDE_ENUM: &str = "pub use MyEnum::*;\nfn main() {\n    let _ = Vec::new();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", MANIFEST),
        ("core-types/src/lib.rs", "pub mod model;\n"),
        (
            "core-types/src/model.rs",
            "pub struct Card;\nimpl Card {\n    pub fn new() -> Self {\n        Self\n    }\n}\n",
        ),
    ]);

    let rels = relations(
        "src/main.rs",
        WORKSPACE,
        "let _ = core_types::model::Card::new();",
        "core_types::model::Card::new",
        &mut reader,
    );
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.name, "Card");
    assert_eq!(target.file_rel, "core-types/src/model.rs");
    assert_eq!(item_name, Some("new"));
    assert_eq!(
        item.expect("workspace item").file_rel,
        "core-types/src/model.rs"
    );

    for source in [PRELUDE_SERDE, PRELUDE_ENUM] {
        let rels = relations(
            "src/main.rs",
            source,
            "let _ = Vec::new();",
            "Vec::new",
            &mut reader,
        );
        assert_eq!(
            rels[0].outcome,
            RelationOutcome::External {
                crate_name: "std".into()
            }
        );
    }
}

#[test]
fn public_glob_sources_list_candidates() {
    const SOURCE: &str = "mod a;\nmod b;\npub use crate::a::*;\nuse crate::b::*;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/a.rs", THEME),
        ("src/b.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let items = match &rels[0].outcome {
        RelationOutcome::Candidates { items } => items,
        other => panic!("expected candidates, got {other:?}"),
    };
    assert_eq!(items.len(), 2);
    let files: Vec<&str> = items.iter().map(|item| item.file_rel.as_str()).collect();
    assert_eq!(files, ["src/a.rs", "src/b.rs"]);
}

#[test]
fn unmatched_public_glob_does_not_spend_dependency_hop() {
    const SOURCE: &str = "mod other;\npub use crate::other::*;\nfn main() {\n    let _ = core_types::Reexported::new();\n}\n";
    const MANIFEST: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ncore-types = { path = \"core-types\" }\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", MANIFEST),
        ("src/other.rs", "pub struct Other;\n"),
        (
            "core-types/src/lib.rs",
            "pub mod model;\npub use crate::model::Card as Reexported;\n",
        ),
        (
            "core-types/src/model.rs",
            "pub struct Card;\nimpl Card {\n    pub fn new() -> Self {\n        Self\n    }\n}\n",
        ),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = core_types::Reexported::new();",
        "core_types::Reexported::new",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.name, "Card");
    assert_eq!(target.file_rel, "core-types/src/model.rs");
    assert_eq!(item_name, Some("new"));
    assert_eq!(
        item.expect("dependency item").file_rel,
        "core-types/src/model.rs"
    );
}

#[test]
fn two_hop_public_glob_chain_is_not_followed() {
    const SOURCE: &str = "mod a;\nmod b;\npub use crate::a::*;\nfn main() {\n    let _ = theme::Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/a.rs", "pub use crate::b::*;\n"),
        ("src/b.rs", "pub mod theme;\n"),
        ("src/b/theme.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = theme::Palette::dark();",
        "theme::Palette::dark",
        &mut reader,
    );
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 3 }
    );
    assert!(!reader.requested("src/b.rs"));
    assert!(!reader.requested("src/b/theme.rs"));
}

#[test]
fn nested_ambiguous_glob_sites_are_preserved() {
    const SOURCE: &str = "mod a;\nmod b;\nuse crate::a::*;\nuse crate::b::*;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    const TWO: &str = "pub struct Palette;\npub struct Palette;\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/a.rs", TWO),
        ("src/b.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let items = match &rels[0].outcome {
        RelationOutcome::Candidates { items } => items,
        other => panic!("expected candidates, got {other:?}"),
    };
    assert_eq!(items.len(), 3);
    let files: Vec<&str> = items.iter().map(|item| item.file_rel.as_str()).collect();
    assert_eq!(files, ["src/a.rs", "src/a.rs", "src/b.rs"]);
}

#[test]
fn known_glob_site_with_named_external_competition_fails_closed() {
    const SOURCE: &str = "mod theme;\nmod prelude;\nuse crate::theme::*;\nuse crate::prelude::*;\nfn main() {\n    let _ = Palette::dark();\n}\n";
    const MANIFEST: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = \"1\"\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", MANIFEST),
        ("src/theme.rs", THEME),
        ("src/prelude.rs", "pub use serde::Palette;\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Palette::dark();",
        "Palette::dark",
        &mut reader,
    );
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 4 }
    );
}

#[test]
fn submodule_suffix_does_not_use_dependency() {
    const SOURCE: &str =
        "mod a;\nuse crate::a::*;\nfn main() {\n    let _ = theme::serde::Deserialize;\n}\n";
    const MANIFEST: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nserde = \"1\"\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", MANIFEST),
        ("src/a.rs", "pub mod theme;\n"),
        ("src/a/theme.rs", "pub struct Local;\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = theme::serde::Deserialize;",
        "theme::serde::Deserialize",
        &mut reader,
    );
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 4 }
    );
}

#[test]
fn local_type_shadowing_cross_file_type_is_not_associated() {
    const SOURCE: &str = "mod theme;\nuse crate::theme::Palette;\nstruct Palette;\nimpl Palette {\n    fn extra() {}\n}\nfn main() {\n    let _ = crate::theme::Palette::extra();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", "pub struct Palette;\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = crate::theme::Palette::extra();",
        "crate::theme::Palette::extra",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("extra"));
    assert_eq!(item, None);
}

#[test]
fn conflicting_different_type_impl_imports_fail_closed() {
    const SOURCE: &str = "mod theme;\nmod other;\n#[cfg(windows)]\nuse crate::theme::Palette;\n#[cfg(unix)]\nuse crate::other::Palette;\nimpl Palette {\n    fn extra() {}\n}\nfn main() {\n    let _ = crate::theme::Palette::extra();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", "pub struct Palette;\n"),
        ("src/other.rs", "pub struct Palette;\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = crate::theme::Palette::extra();",
        "crate::theme::Palette::extra",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("extra"));
    assert_eq!(item, None);
}

#[test]
fn glob_impl_import_is_not_attached() {
    const SOURCE: &str = "mod theme;\nuse crate::theme::*;\nimpl Palette {\n    fn extra() {}\n}\nfn main() {\n    let _ = crate::theme::Palette::extra();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", "pub struct Palette;\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = crate::theme::Palette::extra();",
        "crate::theme::Palette::extra",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("extra"));
    assert_eq!(item, None);
}

#[test]
fn ambiguous_import_before_partial_still_partial() {
    const SOURCE: &str = "mod dup;\nmod prelude;\nmod theme;\nuse crate::dup::Palette;\nuse crate::prelude::Palette;\nimpl Palette {\n    fn extra() {}\n}\nfn main() {\n    let _ = crate::theme::Palette::extra();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", "pub struct Palette;\n"),
        ("src/dup.rs", "pub struct Palette;\npub struct Palette;\n"),
        ("src/prelude.rs", "pub use crate::theme::Palette;\n"),
    ])
    .exhausting_on("src/prelude.rs");
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = crate::theme::Palette::extra();",
        "crate::theme::Palette::extra",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::Partial { files_checked: 4 }
    );
}

#[test]
fn glob_imported_variant_keeps_item_name() {
    const SOURCE: &str =
        "mod color;\nmod prelude;\nuse crate::prelude::*;\nfn main() {\n    let _ = Red;\n}\n";
    const COLOR: &str = "pub enum Color {\n    Red,\n    Blue,\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/color.rs", COLOR),
        ("src/prelude.rs", "pub use crate::color::Color::Red;\n"),
    ]);
    let rels = relations("src/main.rs", SOURCE, "let _ = Red;", "Red", &mut reader);
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Color");
    assert_eq!(target.kind, ItemKind::Enum);
    assert_eq!(target.file_rel, "src/color.rs");
    assert_eq!(item_name, Some("Red"));
    let item = item.expect("variant");
    assert_eq!(item.name, "Red");
    assert_eq!(item.kind, ItemKind::Variant);
    assert!(possible);
}

#[test]
fn glob_imported_variant_does_not_accept_second_suffix() {
    const SOURCE: &str = "mod color;\nmod prelude;\nuse crate::prelude::*;\nfn main() {\n    let _ = Red::Blue;\n}\n";
    const COLOR: &str = "pub enum Color {\n    Red,\n    Blue,\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/color.rs", COLOR),
        ("src/prelude.rs", "pub use crate::color::Color::Red;\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Red::Blue;",
        "Red::Blue",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 4 }
    );
}

#[test]
fn same_site_conflicting_item_names_refuse() {
    const COLOR: &str = "pub enum Color {\n    Red,\n    Blue,\n}\n";
    const RED_BLUE: &str = "mod color;\n#[cfg(windows)]\nuse crate::color::Color::Red as Accent;\n#[cfg(unix)]\nuse crate::color::Color::Blue as Accent;\nfn main() {\n    let _ = Accent;\n}\n";
    const COLOR_RED: &str = "mod color;\n#[cfg(windows)]\nuse crate::color::Color as Accent;\n#[cfg(unix)]\nuse crate::color::Color::Red as Accent;\nfn main() {\n    let _ = Accent;\n}\n";
    for source in [RED_BLUE, COLOR_RED] {
        let mut reader = MapReader::with_files(&[("Cargo.toml", CARGO), ("src/color.rs", COLOR)]);
        let line_start = offset(source, "let _ = Accent;");
        let start = line_start + "let _ = ".len();
        let note = start..start + "Accent".len();
        let rels = rust_relations(
            "src/main.rs",
            source,
            std::slice::from_ref(&note),
            line_start,
            &mut reader,
            soon(),
        );
        assert!(
            matches!(rels[0].outcome, RelationOutcome::NotFound { .. }),
            "{:?}",
            rels[0].outcome
        );
    }
}

#[test]
fn same_site_exact_and_possible_is_exact() {
    const SOURCE: &str = "mod color;\nmod prelude;\nuse crate::prelude::Color;\nuse crate::color::Color;\nfn main() {\n    let _ = Color;\n}\n";
    const COLOR: &str = "pub enum Color {\n    Red,\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/color.rs", COLOR),
        ("src/prelude.rs", "pub use crate::color::*;\n"),
    ]);
    let line_start = offset(SOURCE, "let _ = Color;");
    let start = line_start + "let _ = ".len();
    let note = start..start + "Color".len();
    let rels = rust_relations(
        "src/main.rs",
        SOURCE,
        std::slice::from_ref(&note),
        line_start,
        &mut reader,
        soon(),
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, possible) = resolved(&rels[0]);
    assert_eq!(target.name, "Color");
    assert_eq!(target.file_rel, "src/color.rs");
    assert_eq!(item_name, None);
    assert_eq!(item, None);
    assert!(!possible);
}

#[test]
fn impl_import_through_glob_reexport_is_not_attached() {
    const SOURCE: &str = "mod prelude;\nmod theme;\nuse crate::prelude::Palette;\nimpl Palette {\n    fn extra() {}\n}\nfn main() {\n    let _ = crate::theme::Palette::extra();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/theme.rs", "pub struct Palette;\n"),
        ("src/prelude.rs", "pub use crate::theme::*;\n"),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = crate::theme::Palette::extra();",
        "crate::theme::Palette::extra",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.file_rel, "src/theme.rs");
    assert_eq!(item_name, Some("extra"));
    assert_eq!(item, None);
}

#[test]
fn unrelated_public_glob_does_not_preempt_dependency_import() {
    const SOURCE: &str = "mod other;\npub use crate::other::*;\nuse core_types::model::Card;\nfn main() {\n    let _ = Card::new();\n}\n";
    const MANIFEST: &str = "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\ncore-types = { path = \"core-types\" }\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", MANIFEST),
        ("src/other.rs", "pub struct Other;\n"),
        ("core-types/src/lib.rs", "pub mod model;\n"),
        (
            "core-types/src/model.rs",
            "pub struct Card;\nimpl Card {\n    pub fn new() -> Self {\n        Self\n    }\n}\n",
        ),
    ])
    .exhausting_on("src/other.rs");
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = Card::new();",
        "Card::new",
        &mut reader,
    );
    assert_eq!(rels.len(), 1);
    let (target, item_name, item, _) = resolved(&rels[0]);
    assert_eq!(target.name, "Card");
    assert_eq!(target.file_rel, "core-types/src/model.rs");
    assert_eq!(item_name, Some("new"));
    assert_eq!(
        item.expect("dependency item").file_rel,
        "core-types/src/model.rs"
    );
}

#[test]
fn two_hop_private_glob_chain_is_not_followed() {
    const SOURCE: &str = "mod a;\nmod b;\nmod c;\nuse crate::a::*;\nfn main() {\n    let _ = theme::Palette::dark();\n}\n";
    let mut reader = MapReader::with_files(&[
        ("Cargo.toml", CARGO),
        ("src/a.rs", "pub use crate::b::*;\n"),
        ("src/b.rs", "pub use crate::c::*;\n"),
        ("src/c.rs", "pub mod theme;\n"),
        ("src/c/theme.rs", THEME),
    ]);
    let rels = relations(
        "src/main.rs",
        SOURCE,
        "let _ = theme::Palette::dark();",
        "theme::Palette::dark",
        &mut reader,
    );
    assert_eq!(
        rels[0].outcome,
        RelationOutcome::NotFound { files_checked: 4 }
    );
    assert!(!reader.requested("src/c.rs"));
    assert!(!reader.requested("src/c/theme.rs"));
}
