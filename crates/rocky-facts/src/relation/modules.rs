//! Rust module tree and workspace crate resolution for relation targets.
//!
//! Files are read only through [`SourceReader`], only when a declared module or a path
//! dependency needs them. The edited file stays captured and is never read from the reader.

use std::collections::HashMap;
use std::time::Instant;

use rocky_proto::syntax::{ItemKind, sha256_hex};

use super::SourceReader;
use super::index::{Index, UseEntry, build_index, is_type_like};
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
        /// Reached through a glob import or glob re-export.
        possible: bool,
    },
    /// The path ended at a module declaration or at a module root (`self`, `super`, `crate`).
    Module {
        module: ModuleRef,
        file: FileId,
        decl: Option<usize>,
        possible: bool,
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
    /// No `Cargo.toml` above the edited file.
    None,
    /// A package exists, but the edited file's layout is outside the v1 rules.
    Unsupported,
    Partial,
}

/// Why a module lookup could not complete.
pub(super) enum StepFailure {
    Missing,
    Partial,
}

impl StepFailure {
    pub(super) fn into_target(self) -> Target {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Membership {
    Valid,
    Invalid,
    Partial,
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
    edited_membership: Option<Membership>,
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
            edited_membership: None,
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
                    // Reject an unsupported edited layout before loading a crate root.
                    let Some(file_module) = file_module_path(&dir, self.captured.rel) else {
                        return CrateState::Unsupported;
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
                    self.crate_file_module = Some(file_module);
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
        if self.expired() {
            return TextLoad::Partial;
        }
        TextLoad::Loaded(text)
    }

    /// The crate root module for absolute paths, without requiring a file module.
    pub(super) fn crate_anchor(&mut self) -> Result<ModuleRef, StepFailure> {
        match self.ensure_crate() {
            CrateState::Found => {
                Ok(self.root_module(self.crate_root.expect("found crate has a root")))
            }
            CrateState::Partial => Err(StepFailure::Partial),
            CrateState::Unknown => unreachable!("ensure_crate resolves Unknown"),
            CrateState::None | CrateState::Unsupported => Err(StepFailure::Missing),
        }
    }

    /// The edited file's module, after checking it is declared from the crate root once.
    pub(super) fn current_module(&mut self, container: &str) -> Result<ModuleRef, StepFailure> {
        let (file_module, root) = match self.ensure_crate() {
            CrateState::Found => {
                let file_module = self.crate_file_module.clone().ok_or(StepFailure::Missing)?;
                let root = self.crate_root.ok_or(StepFailure::Missing)?;
                match self.edited_membership(file_module.clone(), root) {
                    Membership::Valid => (file_module, root),
                    Membership::Invalid => return Err(StepFailure::Missing),
                    Membership::Partial => return Err(StepFailure::Partial),
                }
            }
            CrateState::Partial => return Err(StepFailure::Partial),
            CrateState::Unsupported => return Err(StepFailure::Missing),
            CrateState::None | CrateState::Unknown => (Vec::new(), FileId::Captured),
        };
        let mut path = file_module.clone();
        if !container.is_empty() {
            path.extend(container.split("::").map(str::to_string));
        }
        Ok(ModuleRef {
            file: FileId::Captured,
            root,
            file_module,
            container: container.to_string(),
            path,
        })
    }

    fn edited_membership(&mut self, file_module: Vec<String>, root: FileId) -> Membership {
        if file_module.is_empty() {
            self.edited_membership = Some(Membership::Valid);
            return Membership::Valid;
        }
        if let Some(membership) = self.edited_membership {
            return membership;
        }
        let mut budget = 0u8;
        let membership =
            match self.walk_from_module(self.root_module(root), &file_module, &mut budget, false) {
                Target::Module { module, .. } if module.file == FileId::Captured => {
                    Membership::Valid
                }
                Target::Partial => Membership::Partial,
                _ => Membership::Invalid,
            };
        self.edited_membership = Some(membership);
        membership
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
        reexports_left: &mut u8,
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
                .dependency_path(module.root, first, &segments[1..], reexports_left)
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
                        possible: false,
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
                        possible: false,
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
                                possible: false,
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
        reexports_left: &mut u8,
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
                            possible: false,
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
                        possible: false,
                    },
                    1 if is_type_like(meta.kind) => Target::Item {
                        file: module.file,
                        decl: idx,
                        item_name: Some(rest[0].clone()),
                        possible: false,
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

        if let Some(target) = self.reexport_target(
            &module,
            first,
            rest,
            reexports_left,
            self.module_allows_dep(&module),
        ) {
            return target;
        }
        if allow_dep
            && let Some(target) = self.dependency_path(module.root, first, rest, reexports_left)
        {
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

    /// True when `first` is a concrete binding in this module or a declared dependency.
    pub(super) fn first_segment_bound(
        &self,
        module: &ModuleRef,
        first: &str,
        allow_dep: bool,
    ) -> bool {
        if !self.decl_matches(module, first).is_empty() {
            return true;
        }
        allow_dep
            && self.crate_root == Some(module.root)
            && self
                .deps
                .as_ref()
                .is_some_and(|deps| deps.names.contains_key(first))
    }

    pub(super) fn find_in_module(
        &mut self,
        module: &ModuleRef,
        name: &str,
        reexports_left: &mut u8,
    ) -> Target {
        if self.expired() {
            return Target::Partial;
        }
        let mut matches = self.decl_matches(module, name);
        matches.sort_by_key(|&idx| self.view(module.file).index.decls[idx].order);
        match matches.len() {
            1 => {
                let idx = matches[0];
                let meta = self.decl_meta(module.file, idx);
                if meta.kind == ItemKind::Module {
                    match self.child_module(module, idx) {
                        Ok(child) => Target::Module {
                            file: module.file,
                            decl: Some(idx),
                            possible: false,
                            module: child,
                        },
                        Err(failure) => failure.into_target(),
                    }
                } else {
                    Target::Item {
                        file: module.file,
                        decl: idx,
                        item_name: None,
                        possible: false,
                    }
                }
            }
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
                let allow_dep = self.crate_root == Some(module.root);
                if let Some(target) =
                    self.reexport_target(module, name, &[], reexports_left, allow_dep)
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
        if target_path.is_empty() {
            return Ok(self.root_module(module.root));
        }
        if target_path.starts_with(&module.file_module) {
            let container = target_path[module.file_module.len()..].join("::");
            return Ok(module.same_file(container, target_path.to_vec()));
        }
        let mut budget = 0u8;
        match self.walk_from_module(
            self.root_module(module.root),
            target_path,
            &mut budget,
            false,
        ) {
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
        reexports_left: &mut u8,
        allow_dep: bool,
    ) -> Option<Target> {
        if *reexports_left == 0 {
            return None;
        }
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
        if !explicit.is_empty() {
            *reexports_left -= 1;
            let mut targets = Vec::new();
            for entry in explicit {
                let mut combined = entry.segments.clone();
                combined.extend_from_slice(rest);
                targets.push(self.resolve_written_path(
                    module.clone(),
                    &combined,
                    entry.absolute,
                    reexports_left,
                    allow_dep,
                ));
            }
            return Some(aggregate_targets(targets));
        }
        if globs.is_empty() {
            return None;
        }

        *reexports_left -= 1;
        let mut found = Vec::new();
        let mut external = Vec::new();
        let mut partial = false;
        let mut unexamined = false;
        for glob in globs {
            let base = self.resolve_written_path(
                module.clone(),
                &glob.segments,
                glob.absolute,
                reexports_left,
                allow_dep,
            );
            let Target::Module { module: base, .. } = base else {
                match base {
                    Target::Partial => partial = true,
                    Target::External(name) => external.push(name),
                    Target::Missing => unexamined = true,
                    _ => unexamined = true,
                }
                continue;
            };
            match self.find_in_module(&base, name, reexports_left) {
                Target::Item {
                    file,
                    decl,
                    item_name: None,
                    ..
                } => found.push(Target::Item {
                    file,
                    decl,
                    item_name: None,
                    possible: true,
                }),
                Target::Module {
                    module, file, decl, ..
                } => found.push(Target::Module {
                    module,
                    file,
                    decl,
                    possible: true,
                }),
                Target::Ambiguous(sites) => {
                    found.push(Target::Ambiguous(sites));
                }
                Target::Partial => partial = true,
                Target::External(name) => external.push(name),
                _ => {}
            }
        }
        if partial {
            return Some(Target::Partial);
        }
        if !found.is_empty() {
            if unexamined || !external.is_empty() {
                return Some(Target::Partial);
            }
            if found.len() > 1 {
                let sites: Vec<Site> = found.iter().filter_map(target_site).collect();
                let mut unique = sites.clone();
                unique.sort_by_key(|site| site_key(*site));
                unique.dedup();
                if unique.len() > 1 {
                    return Some(Target::Ambiguous(unique));
                }
                let target = found
                    .into_iter()
                    .find(|target| target_site(target) == unique.first().copied())
                    .unwrap_or(Target::Missing);
                return Some(self.apply_rest(target, rest, reexports_left));
            }
            return Some(self.apply_rest(found.remove(0), rest, reexports_left));
        }
        if unexamined {
            return Some(Target::Partial);
        }
        external.sort();
        external.dedup();
        match external.as_slice() {
            [name] => Some(Target::External(name.clone())),
            [] => None,
            _ => Some(Target::Missing),
        }
    }

    /// Applies any item suffix to a target found through a glob re-export.
    fn apply_rest(&mut self, target: Target, rest: &[String], reexports_left: &mut u8) -> Target {
        match target {
            Target::Item {
                file,
                decl,
                possible: _,
                ..
            } => {
                if rest.is_empty() {
                    return Target::Item {
                        file,
                        decl,
                        item_name: None,
                        possible: true,
                    };
                }
                if rest.len() == 1 {
                    let kind = self.view(file).index.decls[decl].kind;
                    if is_type_like(kind) {
                        return Target::Item {
                            file,
                            decl,
                            item_name: Some(rest[0].clone()),
                            possible: true,
                        };
                    }
                }
                Target::Missing
            }
            Target::Module {
                module,
                file,
                decl,
                possible: _,
            } => {
                if rest.is_empty() {
                    return Target::Module {
                        module,
                        file,
                        decl,
                        possible: true,
                    };
                }
                let allow_dep = self.crate_root == Some(module.root);
                match self.walk_from_module(module, rest, reexports_left, allow_dep) {
                    Target::Item {
                        file,
                        decl,
                        item_name,
                        ..
                    } => Target::Item {
                        file,
                        decl,
                        item_name,
                        possible: true,
                    },
                    Target::Module {
                        module, file, decl, ..
                    } => Target::Module {
                        module,
                        file,
                        decl,
                        possible: true,
                    },
                    other => other,
                }
            }
            Target::Ambiguous(sites) => Target::Ambiguous(sites),
            other => other,
        }
    }

    fn dependency_path(
        &mut self,
        root: FileId,
        first: &str,
        rest: &[String],
        reexports_left: &mut u8,
    ) -> Option<Target> {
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
                        let dep_module = self.root_module(file);
                        if rest.is_empty() {
                            Some(Target::Module {
                                module: dep_module,
                                file,
                                decl: None,
                                possible: false,
                            })
                        } else {
                            Some(self.walk_from_module(dep_module, rest, reexports_left, false))
                        }
                    }
                    Load::Missing => Some(Target::Missing),
                    Load::Partial => Some(Target::Partial),
                }
            }
            None => None,
        }
    }

    /// True when a module belongs to the edited crate, so its paths may name dependencies.
    pub(super) fn module_allows_dep(&self, module: &ModuleRef) -> bool {
        self.crate_state == CrateState::Found && self.crate_root == Some(module.root)
    }

    /// Walks exported segments from an already-resolved module.
    pub(super) fn walk_exported(
        &mut self,
        module: ModuleRef,
        segments: &[String],
        reexports_left: &mut u8,
        allow_dep: bool,
    ) -> Target {
        self.walk_from_module(module, segments, reexports_left, allow_dep)
    }

    /// Resolves module-scope imports that can gate an edited-file `impl` association.
    pub(super) fn edited_import_target(&mut self, container: &str, name: &str) -> Vec<Target> {
        let module = match self.current_module(container) {
            Ok(module) => module,
            Err(StepFailure::Partial) => return vec![Target::Partial],
            Err(StepFailure::Missing) => return Vec::new(),
        };
        let entries: Vec<UseEntry> = {
            let view = self.view(module.file);
            view.index
                .uses
                .iter()
                .filter(|entry| entry.container == container && (entry.glob || entry.name == name))
                .cloned()
                .collect()
        };
        entries
            .into_iter()
            .map(|entry| {
                let mut budget = 1u8;
                if entry.glob {
                    let base = self.resolve_written_path(
                        module.clone(),
                        &entry.segments,
                        entry.absolute,
                        &mut budget,
                        true,
                    );
                    match base {
                        Target::Module { module, .. } => {
                            self.find_in_module(&module, name, &mut budget)
                        }
                        other => other,
                    }
                } else {
                    self.resolve_written_path(
                        module.clone(),
                        &entry.segments,
                        entry.absolute,
                        &mut budget,
                        true,
                    )
                }
            })
            .collect()
    }
}

pub(super) fn target_site(target: &Target) -> Option<Site> {
    match target {
        Target::Item { file, decl, .. } => Some(Site {
            file: *file,
            decl: *decl,
        }),
        Target::Module {
            file,
            decl: Some(decl),
            ..
        } => Some(Site {
            file: *file,
            decl: *decl,
        }),
        _ => None,
    }
}

pub(super) fn site_key(site: Site) -> (u8, usize, usize) {
    let file = match site.file {
        FileId::Captured => (0, 0),
        FileId::Cached(idx) => (1, idx),
    };
    (file.0, file.1, site.decl)
}

fn aggregate_targets(targets: Vec<Target>) -> Target {
    let mut partial = false;
    let mut known = Vec::new();
    let mut external = Vec::new();
    for target in targets {
        match target {
            Target::Partial => partial = true,
            Target::External(name) => external.push(name),
            Target::Missing => {}
            other => known.push(other),
        }
    }
    if partial {
        return Target::Partial;
    }
    let mut sites: Vec<Site> = known.iter().filter_map(target_site).collect();
    sites.sort_by_key(|site| site_key(*site));
    sites.dedup();
    if sites.len() > 1 {
        return Target::Ambiguous(sites);
    }
    if !known.is_empty() {
        if !external.is_empty() {
            return Target::Partial;
        }
        return known.remove(0);
    }
    external.sort();
    external.dedup();
    match external.as_slice() {
        [name] => Target::External(name.clone()),
        _ => Target::Missing,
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
    if parts.is_empty() || (parts.len() >= 2 && parts.first() == Some(&"bin")) {
        return None;
    }
    Some(parts.into_iter().map(str::to_string).collect())
}
