//! Rust module tree and workspace crate resolution for relation targets.
//!
//! Files are read only through [`SourceReader`], only when a declared module or a path
//! dependency needs them. The edited file stays captured and is never read from the reader.

use std::collections::HashMap;
use std::time::Instant;

use rocky_proto::syntax::{ItemKind, sha256_hex};

use super::SourceReader;
use super::index::{Index, UseEntry, build_index};
use super::parse::{ParseOutcome, parse_rust};

/// The edited file, captured before the edit and never re-read.
pub(super) struct Captured<'a> {
    pub(super) rel: &'a str,
    pub(super) index: &'a Index,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FileId {
    Captured,
    Cached(usize),
}

pub(super) struct FileView<'a> {
    pub(super) rel: &'a str,
    pub(super) index: &'a Index,
    pub(super) sha: Option<&'a str>,
    pub(super) working_tree: bool,
}

struct CodeFile {
    rel: String,
    sha: String,
    index: Index,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Load {
    Loaded(FileId),
    Missing,
    Partial,
}

/// One point in the declared module tree.
#[derive(Clone, Debug)]
pub(super) struct ModuleRef {
    pub(super) file: FileId,
    /// Crate root file this module belongs to.
    pub(super) root: FileId,
    /// Module path of `file` itself, from that crate's root.
    pub(super) file_module: Vec<String>,
    /// Inline module container inside `file` (empty for the file module itself).
    pub(super) container: String,
    /// Full module path from the crate root, including inline modules.
    pub(super) path: Vec<String>,
}

impl ModuleRef {
    fn same_file(&self, container: String, path: Vec<String>) -> Self {
        Self {
            file: self.file,
            root: self.root,
            file_module: self.file_module.clone(),
            container,
            path,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Site {
    pub(super) file: FileId,
    pub(super) decl: usize,
}

pub(super) enum Target {
    Item {
        file: FileId,
        decl: usize,
        item_name: Option<String>,
    },
    /// The path ended at a module declaration or at a module root (`self`, `super`, `crate`).
    Module {
        module: ModuleRef,
        file: FileId,
        decl: Option<usize>,
    },
    Ambiguous(Vec<Site>),
    External(String),
    Missing,
    Partial,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CrateState {
    Unknown,
    Found,
    None,
    Partial,
}

/// Why a module step could not name a module.
enum StepFailure {
    Missing,
    Partial,
}

impl StepFailure {
    fn into_target(self) -> Target {
        match self {
            StepFailure::Missing => Target::Missing,
            StepFailure::Partial => Target::Partial,
        }
    }
}

#[derive(Clone)]
enum Dep {
    External,
    InRepo { root: String },
    Outside,
}

#[derive(Default)]
struct Deps {
    names: HashMap<String, Dep>,
}

/// The nearest package manifest's dependency table, keyed by the name used in code.
struct Manifest {
    deps: Deps,
}

pub(super) struct Tree<'a> {
    reader: &'a mut dyn SourceReader,
    deadline: Instant,
    captured: Captured<'a>,
    cached: Vec<CodeFile>,
    cache: HashMap<String, Load>,
    crate_state: CrateState,
    crate_root: Option<FileId>,
    crate_file_module: Option<Vec<String>>,
    deps: Option<Deps>,
}

impl<'a> Tree<'a> {
    pub(super) fn new(
        reader: &'a mut dyn SourceReader,
        deadline: Instant,
        captured: Captured<'a>,
    ) -> Self {
        Self {
            reader,
            deadline,
            captured,
            cached: Vec::new(),
            cache: HashMap::new(),
            crate_state: CrateState::Unknown,
            crate_root: None,
            crate_file_module: None,
            deps: None,
        }
    }

    pub(super) fn files_read(&self) -> u32 {
        self.reader.files_read()
    }

    pub(super) fn exhausted(&self) -> bool {
        self.reader.exhausted()
    }

    fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub(super) fn view(&self, file: FileId) -> FileView<'_> {
        match file {
            FileId::Captured => FileView {
                rel: self.captured.rel,
                index: self.captured.index,
                sha: None,
                working_tree: false,
            },
            FileId::Cached(idx) => {
                let file = &self.cached[idx];
                FileView {
                    rel: &file.rel,
                    index: &file.index,
                    sha: Some(&file.sha),
                    working_tree: true,
                }
            }
        }
    }

    /// Reads a Rust source once. The captured file always wins over the reader.
    pub(super) fn load(&mut self, rel: &str) -> Load {
        if rel == self.captured.rel {
            return Load::Loaded(FileId::Captured);
        }
        if let Some(load) = self.cache.get(rel) {
            return *load;
        }
        if self.expired() {
            return Load::Partial;
        }
        let Some(text) = self.reader.read(rel) else {
            let load = if self.reader.exhausted() {
                Load::Partial
            } else {
                Load::Missing
            };
            self.cache.insert(rel.to_string(), load);
            return load;
        };
        if self.expired() {
            self.cache.insert(rel.to_string(), Load::Partial);
            return Load::Partial;
        }
        let parsed = match parse_rust(&text, self.deadline) {
            ParseOutcome::Parsed(tree) => build_index(tree.root_node(), &text, self.deadline),
            ParseOutcome::Canceled | ParseOutcome::Failed => None,
        };
        let Some(index) = parsed else {
            // Unparseable or cut-short source cannot prove an absent declaration.
            self.cache.insert(rel.to_string(), Load::Partial);
            return Load::Partial;
        };
        let sha = sha256_hex(text.as_bytes());
        let id = self.cached.len();
        self.cached.push(CodeFile {
            rel: rel.to_string(),
            sha,
            index,
        });
        let load = Load::Loaded(FileId::Cached(id));
        self.cache.insert(rel.to_string(), load);
        load
    }

    /// Resolves the nearest `Cargo.toml`, its crate root, and its dependency table once.
    pub(super) fn ensure_crate(&mut self) -> CrateState {
        if self.crate_state != CrateState::Unknown {
            return self.crate_state;
        }
        self.crate_state = self.find_crate();
        self.crate_state
    }

    fn find_crate(&mut self) -> CrateState {
        let mut dir = parent_dir(self.captured.rel).to_string();
        loop {
            let manifest_rel = join_rel(&dir, "Cargo.toml");
            match self.read_text(&manifest_rel) {
                TextLoad::Loaded(text) => {
                    let Some(manifest) = parse_manifest(&dir, &text) else {
                        return CrateState::None;
                    };
                    let lib_rel = join_rel(&dir, "src/lib.rs");
                    let main_rel = join_rel(&dir, "src/main.rs");
                    let root = if self.captured.rel == lib_rel || self.captured.rel == main_rel {
                        Some(Load::Loaded(FileId::Captured))
                    } else {
                        let lib = self.load(&lib_rel);
                        if lib == Load::Missing {
                            Some(self.load(&main_rel))
                        } else {
                            Some(lib)
                        }
                    };
                    let Some(root) = root else {
                        return CrateState::None;
                    };
                    let root = match root {
                        Load::Loaded(root) => root,
                        Load::Missing => return CrateState::None,
                        Load::Partial => return CrateState::Partial,
                    };
                    self.crate_root = Some(root);
                    self.crate_file_module = file_module_path(&dir, self.captured.rel);
                    self.deps = Some(manifest.deps);
                    return CrateState::Found;
                }
                TextLoad::Missing => {
                    if dir.is_empty() {
                        return CrateState::None;
                    }
                    dir = parent_dir(&dir).to_string();
                }
                TextLoad::Partial => return CrateState::Partial,
            }
        }
    }

    fn read_text(&mut self, rel: &str) -> TextLoad {
        if self.expired() {
            return TextLoad::Partial;
        }
        let Some(text) = self.reader.read(rel) else {
            return if self.reader.exhausted() {
                TextLoad::Partial
            } else {
                TextLoad::Missing
            };
        };
        TextLoad::Loaded(text)
    }

    pub(super) fn current_module(&self, container: &str) -> Option<ModuleRef> {
        let (file_module, root) = match self.crate_state {
            CrateState::Found => (self.crate_file_module.clone()?, self.crate_root?),
            _ => (Vec::new(), FileId::Captured),
        };
        let mut path = file_module.clone();
        if !container.is_empty() {
            path.extend(container.split("::").map(str::to_string));
        }
        Some(ModuleRef {
            file: FileId::Captured,
            root,
            file_module,
            container: container.to_string(),
            path,
        })
    }

    fn root_module(&self, root: FileId) -> ModuleRef {
        ModuleRef {
            file: root,
            root,
            file_module: Vec::new(),
            container: String::new(),
            path: Vec::new(),
        }
    }

    /// Resolves a written path from `module`, following the first segment's bindings.
    pub(super) fn resolve_written_path(
        &mut self,
        module: ModuleRef,
        segments: &[String],
        absolute: bool,
        reexports_left: u8,
        allow_dep: bool,
    ) -> Target {
        if self.expired() {
            return Target::Partial;
        }
        let Some(first) = segments.first() else {
            return Target::Missing;
        };
        if absolute {
            if matches!(first.as_str(), "std" | "core" | "alloc") {
                return Target::External(first.clone());
            }
            return self
                .dependency_path(module.root, first, &segments[1..])
                .unwrap_or(Target::Missing);
        }
        match first.as_str() {
            "crate" => {
                if module.root == FileId::Captured && self.crate_state != CrateState::Found {
                    return Target::Missing;
                }
                let root = self.root_module(module.root);
                if segments.len() == 1 {
                    return Target::Module {
                        file: root.file,
                        decl: None,
                        module: root,
                    };
                }
                self.walk_from_module(root, &segments[1..], reexports_left, false)
            }
            "self" => {
                if segments.len() == 1 {
                    return Target::Module {
                        module: module.clone(),
                        file: module.file,
                        decl: None,
                    };
                }
                self.walk_from_module(module, &segments[1..], reexports_left, false)
            }
            "super" => {
                let levels = segments
                    .iter()
                    .take_while(|part| part.as_str() == "super")
                    .count();
                match self.ancestor(&module, levels) {
                    Ok(parent) => {
                        if segments.len() == levels {
                            return Target::Module {
                                file: parent.file,
                                decl: None,
                                module: parent,
                            };
                        }
                        self.walk_from_module(parent, &segments[levels..], reexports_left, false)
                    }
                    Err(failure) => failure.into_target(),
                }
            }
            _ => self.walk_from_module(module, segments, reexports_left, allow_dep),
        }
    }

    fn walk_from_module(
        &mut self,
        module: ModuleRef,
        segments: &[String],
        reexports_left: u8,
        allow_dep: bool,
    ) -> Target {
        if segments.is_empty() {
            return Target::Missing;
        }
        if self.expired() {
            return Target::Partial;
        }
        let first = segments[0].as_str();
        let rest = &segments[1..];

        let mut matches = self.decl_matches(&module, first);
        matches.sort_by_key(|&idx| self.view(module.file).index.decls[idx].order);
        match matches.len() {
            0 => {}
            1 => {
                let idx = matches[0];
                let meta = self.decl_meta(module.file, idx);
                if meta.kind == ItemKind::Module {
                    let child = match self.child_module(&module, idx) {
                        Ok(child) => child,
                        Err(failure) => return failure.into_target(),
                    };
                    if rest.is_empty() {
                        return Target::Module {
                            file: module.file,
                            decl: Some(idx),
                            module: child,
                        };
                    }
                    return self.walk_from_module(child, rest, reexports_left, false);
                }
                return match rest.len() {
                    0 => Target::Item {
                        file: module.file,
                        decl: idx,
                        item_name: None,
                    },
                    1 => Target::Item {
                        file: module.file,
                        decl: idx,
                        item_name: Some(rest[0].clone()),
                    },
                    _ => Target::Missing,
                };
            }
            _ => {
                return Target::Ambiguous(
                    matches
                        .into_iter()
                        .map(|decl| Site {
                            file: module.file,
                            decl,
                        })
                        .collect(),
                );
            }
        }

        if reexports_left > 0
            && let Some(target) = self.reexport_target(&module, first, rest, allow_dep)
        {
            return target;
        }
        if allow_dep && let Some(target) = self.dependency_path(module.root, first, rest) {
            return target;
        }
        Target::Missing
    }

    fn decl_matches(&self, module: &ModuleRef, name: &str) -> Vec<usize> {
        let view = self.view(module.file);
        view.index
            .decls
            .iter()
            .enumerate()
            .filter(|(_, decl)| decl.name == name && decl.container == module.container)
            .map(|(idx, _)| idx)
            .collect()
    }

    pub(super) fn find_in_module(
        &mut self,
        module: &ModuleRef,
        name: &str,
        reexports_left: u8,
    ) -> Target {
        let mut matches = self.decl_matches(module, name);
        matches.sort_by_key(|&idx| self.view(module.file).index.decls[idx].order);
        match matches.len() {
            1 => Target::Item {
                file: module.file,
                decl: matches[0],
                item_name: None,
            },
            _ if matches.len() > 1 => Target::Ambiguous(
                matches
                    .into_iter()
                    .map(|decl| Site {
                        file: module.file,
                        decl,
                    })
                    .collect(),
            ),
            _ => {
                if reexports_left > 0
                    && let Some(target) = self.reexport_target(module, name, &[], false)
                {
                    return target;
                }
                Target::Missing
            }
        }
    }

    fn decl_meta(&self, file: FileId, idx: usize) -> DeclMeta {
        let decl = &self.view(file).index.decls[idx];
        DeclMeta {
            name: decl.name.clone(),
            kind: decl.kind,
            inline_module: decl.inline_module,
            path_attribute: decl.path_attribute,
        }
    }

    fn child_module(&mut self, module: &ModuleRef, decl: usize) -> Result<ModuleRef, StepFailure> {
        let (meta, rel) = {
            let view = self.view(module.file);
            let decl = &view.index.decls[decl];
            (
                DeclMeta {
                    name: decl.name.clone(),
                    kind: decl.kind,
                    inline_module: decl.inline_module,
                    path_attribute: decl.path_attribute,
                },
                view.rel.to_string(),
            )
        };
        if meta.path_attribute {
            // The file mapping for `#[path]` is outside the v1 rules.
            return Err(StepFailure::Missing);
        }
        if meta.inline_module {
            let container = join_container(&module.container, &meta.name);
            let mut path = module.path.clone();
            path.push(meta.name);
            return Ok(module.same_file(container, path));
        }
        if module.root == FileId::Captured && self.crate_state != CrateState::Found {
            // Without a crate anchor, file existence alone cannot prove a module binding.
            return Err(StepFailure::Missing);
        }
        let mut base = module_base_dir(&rel);
        if !module.container.is_empty() {
            for part in module.container.split("::") {
                base = join_rel(&base, part);
            }
        }
        let mut result = StepFailure::Missing;
        for candidate in [
            join_rel(&base, &format!("{}.rs", meta.name)),
            join_rel(&base, &format!("{}/mod.rs", meta.name)),
        ] {
            match self.load(&candidate) {
                Load::Loaded(file) => {
                    let mut path = module.path.clone();
                    path.push(meta.name);
                    return Ok(ModuleRef {
                        file,
                        root: module.root,
                        file_module: path.clone(),
                        container: String::new(),
                        path,
                    });
                }
                Load::Missing => {}
                Load::Partial => {
                    result = StepFailure::Partial;
                    break;
                }
            }
        }
        Err(result)
    }

    fn ancestor(&mut self, module: &ModuleRef, levels: usize) -> Result<ModuleRef, StepFailure> {
        if levels > module.path.len() {
            return Err(StepFailure::Missing);
        }
        let target_path = &module.path[..module.path.len() - levels];
        if target_path.starts_with(&module.file_module) {
            let container = target_path[module.file_module.len()..].join("::");
            return Ok(module.same_file(container, target_path.to_vec()));
        }
        match self.walk_from_module(self.root_module(module.root), target_path, 0, false) {
            Target::Module { module, .. } => Ok(module),
            Target::Partial => Err(StepFailure::Partial),
            _ => Err(StepFailure::Missing),
        }
    }

    fn reexport_target(
        &mut self,
        module: &ModuleRef,
        name: &str,
        rest: &[String],
        allow_dep: bool,
    ) -> Option<Target> {
        let (explicit, globs) = {
            let view = self.view(module.file);
            let matching: Vec<UseEntry> = view
                .index
                .uses
                .iter()
                .filter(|entry| entry.public && entry.container == module.container)
                .cloned()
                .collect();
            (
                matching
                    .iter()
                    .filter(|entry| !entry.glob && entry.name == name)
                    .cloned()
                    .collect::<Vec<_>>(),
                matching
                    .into_iter()
                    .filter(|entry| entry.glob)
                    .collect::<Vec<_>>(),
            )
        };
        if explicit.len() > 1 {
            // Duplicate re-exports of one name are not modelled as candidates.
            return Some(Target::Missing);
        }
        if let Some(entry) = explicit.first() {
            let mut combined = entry.segments.clone();
            combined.extend_from_slice(rest);
            return Some(self.resolve_written_path(
                module.clone(),
                &combined,
                entry.absolute,
                0,
                allow_dep,
            ));
        }
        if globs.is_empty() {
            return None;
        }

        let mut found = Vec::new();
        let mut external = None;
        let mut partial = false;
        for glob in globs {
            let base = self.resolve_written_path(
                module.clone(),
                &glob.segments,
                glob.absolute,
                0,
                allow_dep,
            );
            let Target::Module { module: base, .. } = base else {
                match base {
                    Target::Partial => partial = true,
                    Target::External(name) => external = Some(name),
                    _ => {}
                }
                continue;
            };
            match self.find_in_module(&base, name, 0) {
                Target::Item {
                    file,
                    decl,
                    item_name: None,
                } => found.push(Site { file, decl }),
                Target::Ambiguous(sites) => found.extend(sites),
                Target::Partial => partial = true,
                Target::External(name) => external = Some(name),
                _ => {}
            }
        }
        if partial {
            return Some(Target::Partial);
        }
        if !found.is_empty() {
            found.sort_by_key(|site| {
                let view = self.view(site.file);
                (view.rel.to_string(), view.index.decls[site.decl].order)
            });
            found.dedup();
            if found.len() > 1 {
                return Some(Target::Ambiguous(found));
            }
            let site = found[0];
            return Some(match rest.len() {
                0 => Target::Item {
                    file: site.file,
                    decl: site.decl,
                    item_name: None,
                },
                1 => Target::Item {
                    file: site.file,
                    decl: site.decl,
                    item_name: Some(rest[0].clone()),
                },
                _ => Target::Missing,
            });
        }
        if let Some(external) = external {
            return Some(Target::External(external));
        }
        // The glob was fully examined and does not bind the name.
        None
    }

    fn dependency_path(&mut self, root: FileId, first: &str, rest: &[String]) -> Option<Target> {
        if self.crate_state != CrateState::Found || Some(root) != self.crate_root {
            return None;
        }
        let deps = self.deps.as_ref()?;
        match deps.names.get(first) {
            Some(Dep::External | Dep::Outside) => Some(Target::External(first.to_string())),
            Some(Dep::InRepo { root: dep_root }) => {
                let dep_root = dep_root.clone();
                match self.load(&dep_root) {
                    Load::Loaded(file) => {
                        Some(self.walk_from_module(self.root_module(file), rest, 1, false))
                    }
                    Load::Missing => Some(Target::Missing),
                    Load::Partial => Some(Target::Partial),
                }
            }
            None => None,
        }
    }

    /// Resolves a module-scope import binding in the edited file to a target site.
    pub(super) fn edited_import_target(
        &mut self,
        container: &str,
        name: &str,
        reexports_left: u8,
    ) -> Vec<Target> {
        let entries: Vec<UseEntry> = {
            let Some(module) = self.current_module(container) else {
                return Vec::new();
            };
            let view = self.view(module.file);
            view.index
                .uses
                .iter()
                .filter(|entry| entry.container == container && entry.name == name)
                .cloned()
                .collect()
        };
        let Some(module) = self.current_module(container) else {
            return Vec::new();
        };
        entries
            .into_iter()
            .map(|entry| {
                if entry.glob {
                    let base = self.resolve_written_path(
                        module.clone(),
                        &entry.segments,
                        entry.absolute,
                        reexports_left,
                        true,
                    );
                    match base {
                        Target::Module { module, .. } => self.find_in_module(&module, name, 0),
                        other => other,
                    }
                } else {
                    self.resolve_written_path(
                        module.clone(),
                        &entry.segments,
                        entry.absolute,
                        reexports_left,
                        true,
                    )
                }
            })
            .collect()
    }
}

struct DeclMeta {
    name: String,
    kind: ItemKind,
    inline_module: bool,
    path_attribute: bool,
}

enum TextLoad {
    Loaded(String),
    Missing,
    Partial,
}

fn parse_manifest(dir: &str, text: &str) -> Option<Manifest> {
    let value = toml::from_str::<toml::Value>(text).ok()?;
    // A virtual workspace manifest is not a package for the file under it.
    value.get("package")?;
    let mut deps = Deps::default();
    for table in ["dependencies", "dev-dependencies"] {
        let Some(entries) = value.get(table).and_then(toml::Value::as_table) else {
            continue;
        };
        for (name, entry) in entries {
            let dep = match entry.get("path").and_then(toml::Value::as_str) {
                Some(path) => match normalize_path(dir, path) {
                    Some(root) => Dep::InRepo {
                        root: join_rel(&root, "src/lib.rs"),
                    },
                    None => Dep::Outside,
                },
                None => Dep::External,
            };
            deps.names.insert(name.replace('-', "_"), dep);
        }
    }
    Some(Manifest { deps })
}

/// Normalizes a dependency path against its manifest directory.
///
/// Absolute and drive-prefixed paths, and paths that climb above the repo root, are refused.
fn normalize_path(base: &str, path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let bytes = path.as_bytes();
    if path.starts_with('/') {
        return None;
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return None;
    }
    let mut parts: Vec<&str> = if base.is_empty() {
        Vec::new()
    } else {
        base.split('/').filter(|part| !part.is_empty()).collect()
    };
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

fn parent_dir(rel: &str) -> &str {
    rel.rfind('/').map_or("", |slash| &rel[..slash])
}

fn join_rel(base: &str, child: &str) -> String {
    if base.is_empty() {
        child.to_string()
    } else {
        format!("{base}/{child}")
    }
}

fn join_container(container: &str, name: &str) -> String {
    if container.is_empty() {
        name.to_string()
    } else {
        format!("{container}::{name}")
    }
}

fn is_crate_root_rel(rel: &str) -> bool {
    rel == "src/lib.rs"
        || rel == "src/main.rs"
        || rel.ends_with("/src/lib.rs")
        || rel.ends_with("/src/main.rs")
}

/// Directory holding the child modules of `rel`.
fn module_base_dir(rel: &str) -> String {
    if is_crate_root_rel(rel) || rel == "mod.rs" || rel.ends_with("/mod.rs") {
        return parent_dir(rel).to_string();
    }
    rel.strip_suffix(".rs")
        .map_or_else(|| parent_dir(rel).to_string(), str::to_string)
}

/// Module path of `rel` under `<crate>/src`, if the file is in the supported layout.
fn file_module_path(dir: &str, rel: &str) -> Option<Vec<String>> {
    let src = join_rel(dir, "src");
    let rest = rel.strip_prefix(&format!("{src}/"))?;
    if rest == "lib.rs" || rest == "main.rs" {
        return Some(Vec::new());
    }
    let stem = rest.strip_suffix(".rs")?;
    let mut parts: Vec<&str> = stem.split('/').filter(|part| !part.is_empty()).collect();
    if parts.last() == Some(&"mod") {
        parts.pop();
    }
    if parts.is_empty() || parts.first() == Some(&"bin") {
        return None;
    }
    Some(parts.into_iter().map(str::to_string).collect())
}
