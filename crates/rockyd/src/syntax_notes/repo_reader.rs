//! Bounded working-tree source reads for live relation resolution.
//!
//! The relation engine reads the files a Rust path points at through [`SourceReader`]. This
//! reader is the only place that touches the working tree for that: it canonicalizes the repo
//! root once, refuses every path that is not a plain relative file inside it, and stops at a
//! fixed file and byte budget so one live note can never scan a repository.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use rocky_facts::model::MAX_BYTES;
use rocky_facts::relation::SourceReader;

/// Working-tree files one relation phase may read.
pub(crate) const RELATION_MAX_FILES: u32 = 16;
/// Working-tree source bytes one relation phase may read.
pub(crate) const RELATION_MAX_BYTES: usize = 2 * 1024 * 1024;

/// Reads repo-relative source files from one working tree, inside fixed budgets.
pub(crate) struct RepoReader {
    root: PathBuf,
    files: u32,
    bytes: usize,
    exhausted: bool,
}

impl RepoReader {
    /// Canonicalizes `root`, refusing a root that is not a readable directory.
    pub(crate) fn new(root: &Path) -> Option<RepoReader> {
        let root = fs::canonicalize(root).ok()?;
        if !root.is_dir() {
            return None;
        }
        Some(RepoReader {
            root,
            files: 0,
            bytes: 0,
            exhausted: false,
        })
    }

    /// Reads one relative path only when it stays a plain file inside the canonical root.
    ///
    /// Absolute paths, drive prefixes, `..` components, symlinks that leave the root, and
    /// non-files are refused before any byte is read. A refusal is not a read, so it spends no
    /// budget; a read that would pass either budget marks the reader exhausted, so a caller can
    /// report that coverage stopped instead of claiming the declaration is missing. An exact
    /// budget is not exhausted: a later refused or missing path still proves a miss.
    fn read_file(&mut self, rel: &str) -> Option<String> {
        if self.exhausted {
            return None;
        }
        if !plain_relative(rel) {
            return None;
        }
        let path = fs::canonicalize(self.root.join(rel)).ok()?;
        if path == self.root || !path.starts_with(&self.root) {
            return None;
        }
        let metadata = fs::metadata(&path).ok()?;
        if !metadata.is_file() {
            return None;
        }
        let len = metadata.len();
        if len > MAX_BYTES as u64 {
            return None;
        }
        if self.files >= RELATION_MAX_FILES || self.bytes >= RELATION_MAX_BYTES {
            self.exhausted = true;
            return None;
        }
        let remaining = RELATION_MAX_BYTES - self.bytes;
        if len > remaining as u64 {
            self.exhausted = true;
            return None;
        }
        let file = fs::File::open(&path).ok()?;
        let mut data = Vec::with_capacity(len as usize);
        file.take(len + 1).read_to_end(&mut data).ok()?;
        if data.len() as u64 != len {
            // The file changed while it was being read; a partial read proves nothing.
            return None;
        }
        let text = String::from_utf8(data).ok()?;
        self.files += 1;
        self.bytes += text.len();
        Some(text)
    }
}

/// Whether `rel` is a plain repo-relative path: no root, no drive or UNC prefix, no parent.
fn plain_relative(rel: &str) -> bool {
    let bytes = rel.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    if rel.starts_with('/') || rel.starts_with('\\') {
        return false;
    }
    let path = Path::new(rel);
    path.is_relative()
        && path
            .components()
            .all(|component| !matches!(component, std::path::Component::ParentDir))
}

impl SourceReader for RepoReader {
    fn read(&mut self, rel: &str) -> Option<String> {
        self.read_file(rel)
    }

    fn files_read(&self) -> u32 {
        self.files
    }

    fn exhausted(&self) -> bool {
        self.exhausted
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn repo() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn reads_inside_root() {
        let dir = repo();
        fs::create_dir_all(dir.path().join("src")).unwrap();
        fs::write(dir.path().join("src/a.rs"), "fn a() {}\n").unwrap();

        let mut reader = RepoReader::new(dir.path()).expect("the root exists");

        assert_eq!(reader.read("src/a.rs").as_deref(), Some("fn a() {}\n"));
        assert_eq!(reader.files_read(), 1);
        assert!(!reader.exhausted());
    }

    #[test]
    fn refuses_parent_absolute_and_drive_paths() {
        let dir = repo();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a.rs"), "fn a() {}\n").unwrap();
        fs::write(dir.path().join("outside.rs"), "fn outside() {}\n").unwrap();

        let mut reader = RepoReader::new(&root).expect("the root exists");

        let absolute = root.join("src/a.rs");
        assert!(
            reader.read(&absolute.to_string_lossy()).is_none(),
            "an absolute path is refused"
        );
        assert!(
            reader.read("../outside.rs").is_none(),
            "a parent path is refused"
        );
        assert!(
            reader.read("src/../../outside.rs").is_none(),
            "a nested parent path is refused"
        );
        assert!(
            reader.read("C:/Windows/win.ini").is_none(),
            "a drive-absolute path is refused"
        );
        assert!(
            reader.read("c:escape.rs").is_none(),
            "a drive-relative path is refused"
        );
        assert_eq!(reader.files_read(), 0, "a refused path is not a read");
        assert!(!reader.exhausted());

        #[cfg(unix)]
        {
            // A colon is a filename character on Unix, so this proves the prefix rule itself.
            fs::write(root.join("C:escape.rs"), "fn escape() {}\n").unwrap();
            assert!(
                reader.read("C:escape.rs").is_none(),
                "a drive prefix is refused even when the name exists"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlink_escaping_root() {
        use std::os::unix::fs::symlink;

        let dir = repo();
        let root = dir.path().join("root");
        fs::create_dir_all(&root).unwrap();
        fs::write(dir.path().join("outside.rs"), "fn outside() {}\n").unwrap();
        symlink(dir.path().join("outside.rs"), root.join("link.rs")).unwrap();

        let mut reader = RepoReader::new(&root).expect("the root exists");

        assert!(
            reader.read("link.rs").is_none(),
            "a symlink escape is refused"
        );
        assert_eq!(reader.files_read(), 0);
    }

    #[test]
    fn exact_file_budget_is_not_exhausted_until_the_next_read() {
        let dir = repo();
        for index in 0..RELATION_MAX_FILES + 1 {
            fs::write(dir.path().join(format!("src{index}.rs")), "fn a() {}\n").unwrap();
        }

        let mut reader = RepoReader::new(dir.path()).expect("the root exists");
        for index in 0..RELATION_MAX_FILES {
            assert!(
                reader.read(&format!("src{index}.rs")).is_some(),
                "file {index} is inside the budget"
            );
        }
        assert_eq!(reader.files_read(), RELATION_MAX_FILES);
        assert!(
            !reader.exhausted(),
            "an exact file budget is not spent until a read passes it"
        );

        assert!(
            reader.read("../outside.rs").is_none(),
            "an outside path is still refused"
        );
        assert!(
            !reader.exhausted(),
            "a refused path at the boundary is not exhaustion"
        );
        assert!(
            reader.read("missing.rs").is_none(),
            "a missing path is still refused"
        );
        assert!(
            !reader.exhausted(),
            "a missing file at the boundary is not exhaustion"
        );

        assert!(
            reader
                .read(&format!("src{RELATION_MAX_FILES}.rs"))
                .is_none(),
            "the 17th valid read passes the file budget"
        );
        assert!(
            reader.exhausted(),
            "the budget is spent only when a read passes it"
        );
        assert_eq!(reader.files_read(), RELATION_MAX_FILES);
    }

    #[test]
    fn exact_byte_budget_is_not_exhausted_until_the_next_read() {
        // Two files of exactly MAX_BYTES fill RELATION_MAX_BYTES without passing it.
        let dir = repo();
        for name in ["a.rs", "b.rs"] {
            fs::write(dir.path().join(name), vec![b'x'; MAX_BYTES]).unwrap();
        }
        fs::write(dir.path().join("c.rs"), "fn c() {}\n").unwrap();

        let mut reader = RepoReader::new(dir.path()).expect("the root exists");

        assert!(reader.read("a.rs").is_some());
        assert!(reader.read("b.rs").is_some());
        assert_eq!(reader.files_read(), 2);
        assert!(
            !reader.exhausted(),
            "an exact byte budget is not spent until a read passes it"
        );
        assert!(
            reader.read("c.rs").is_none(),
            "the next valid read passes the byte budget"
        );
        assert!(
            reader.exhausted(),
            "the budget is spent only when a read passes it"
        );
        assert_eq!(reader.files_read(), 2);
    }

    #[test]
    fn stops_at_file_budget() {
        let dir = repo();
        for index in 0..RELATION_MAX_FILES + 1 {
            fs::write(dir.path().join(format!("src{index}.rs")), "fn a() {}\n").unwrap();
        }

        let mut reader = RepoReader::new(dir.path()).expect("the root exists");

        for index in 0..RELATION_MAX_FILES {
            assert!(
                reader.read(&format!("src{index}.rs")).is_some(),
                "file {index} is inside the budget"
            );
        }
        assert_eq!(reader.files_read(), RELATION_MAX_FILES);
        assert!(
            reader
                .read(&format!("src{RELATION_MAX_FILES}.rs"))
                .is_none(),
            "the file past the budget is refused"
        );
        assert!(reader.exhausted(), "the file budget is spent");
        assert_eq!(reader.files_read(), RELATION_MAX_FILES);
    }

    #[test]
    fn stops_at_byte_budget() {
        // Two 700 kB files fit; the third would pass the 2 MiB byte budget.
        const CHUNK: usize = 700_000;
        let dir = repo();
        for name in ["a.rs", "b.rs", "c.rs"] {
            fs::write(dir.path().join(name), vec![b'x'; CHUNK]).unwrap();
        }

        let mut reader = RepoReader::new(dir.path()).expect("the root exists");

        assert!(reader.read("a.rs").is_some());
        assert!(reader.read("b.rs").is_some());
        assert_eq!(reader.files_read(), 2);
        assert!(!reader.exhausted());
        assert!(
            reader.read("c.rs").is_none(),
            "a file that would pass the byte budget is refused"
        );
        assert!(reader.exhausted(), "the byte budget is spent");
        assert_eq!(reader.files_read(), 2);
        assert!(
            reader.read("a.rs").is_none(),
            "an exhausted reader reads nothing"
        );
    }

    #[test]
    fn refuses_oversized_files() {
        let dir = repo();
        fs::write(dir.path().join("big.rs"), vec![b'x'; MAX_BYTES + 1]).unwrap();

        let mut reader = RepoReader::new(dir.path()).expect("the root exists");

        assert!(reader.read("big.rs").is_none());
        assert_eq!(reader.files_read(), 0);
        assert!(!reader.exhausted(), "a refused file spends no budget");
    }
}
