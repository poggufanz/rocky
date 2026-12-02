//! Resolves the paths a live syntax note points at.

mod index;
mod modules;
mod parse;
mod rust;
mod use_tree;

#[cfg(test)]
mod tests;

pub use rust::rust_relations;

/// Maximum relations reported for one live line, in source order.
pub const MAX_RELATIONS: usize = 3;
/// Maximum candidate definitions listed for one ambiguous path, in file order.
pub const MAX_CANDIDATES: usize = 3;
/// Maximum characters kept from a doc comment's first sentence.
pub const DOC_CHARS: usize = 160;

/// Reads repo-relative source files for cross-file relation resolution.
pub trait SourceReader {
    /// Reads a repo-relative `/`-separated file. `None` if missing, outside the root, too large,
    /// or over the reader's budget.
    fn read(&mut self, rel: &str) -> Option<String>;
    /// Completed (successful) reads. Missing or refused paths do not count.
    fn files_read(&self) -> u32;
    /// True once the file or byte budget is spent.
    fn exhausted(&self) -> bool;
}
