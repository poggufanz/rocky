//! Bounded Rust parsing used by the relation engine.

use std::ops::ControlFlow;
use std::time::Instant;

use tree_sitter::{ParseOptions, ParseState, Parser, Point};

pub(super) enum ParseOutcome {
    Parsed(tree_sitter::Tree),
    Canceled,
    Failed,
}

pub(super) fn parse_rust(source: &str, deadline: Instant) -> ParseOutcome {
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
pub(super) fn reset_relation_parses() {
    RELATION_PARSES.with(|count| count.set(0));
}

#[cfg(test)]
pub(super) fn relation_parse_count() -> usize {
    RELATION_PARSES.with(|count| count.get())
}
