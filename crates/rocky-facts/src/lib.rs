pub mod analyze;
mod compare;
mod config;
mod explain;
mod glossary;
pub mod lang;
pub mod model;
pub mod relation;
pub mod snippet;
mod syntax;
mod text;

pub use analyze::analyze;
pub use explain::{DiffAnchorKey, DiffSyntax, SyntaxNote, SyntaxOccurrence, explain_diff_change};
pub use glossary::{PackLanguage, SyntaxConceptId, is_path_concept, pack_language_for};
pub use lang::lang_for_path;
pub use model::*;
pub use snippet::{SnippetLine, debug, snippet, snippets};
