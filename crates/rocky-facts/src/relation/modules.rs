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

/// A resolution result with the re-export budget remaining along the chosen path.
pub(super) struct Step {
    pub(super) target: Target,
    pub(super) reexports_left: u8,
}

impl Step {
    fn new(target: Target, reexports_left: u8) -> Self {
        Self {
            target,
            reexports_left,
        }
    }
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
        let step = self.walk_from_module(self.root_module(root), &file_module, 0, false, true);
        let membership = match step.target {
            Target::Module { module, .. } if module.file == FileId::Captured => Membership::Valid,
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
        reexports_left: u8,
        allow_dep: bool,
        reexports_at_start: bool,
    ) -> Step {
        if self.expired() {
            return Step::new(Target::Partial, reexports_left);
        }
        let Some(first) = segments.first() else {
            return Step::new(Target::Missing, reexports_left);
        };
        if absolute {
            if matches!(first.as_str(), "std" | "core" | "alloc") {
                return Step::new(Target::External(first.clone()), reexports_left);
            }
            return self
                .dependency_path(module.root, first, &segments[1..], reexports_left)
                .unwrap_or_else(|| Step::new(Target::Missing, reexports_left));
        }
        match first.as_str() {
            "crate" => {
                if module.root == FileId::Captured && self.crate_state != CrateState::Found {
                    return Step::new(Target::Missing, reexports_left);
                }
                let root = self.root_module(module.root);
                if segments.len() == 1 {
                    return Step::new(
                        Target::Module {
                            file: root.file,
                            decl: None,
                            possible: false,
                            module: root,
                        },
                        reexports_left,
                    );
                }
                self.walk_from_module(root, &segments[1..], reexports_left, false, true)
            }
            "self" => {
                if segments.len() == 1 {
                    return Step::new(
                        Target::Module {
                            module: module.clone(),
                            file: module.file,
                            decl: None,
                            possible: false,
                        },
                        reexports_left,
                    );
                }
                self.walk_from_module(module, &segments[1..], reexports_left, false, true)
            }
            "super" => {
                let levels = segments
                    .iter()
                    .take_while(|part| part.as_str() == "super")
                    .count();
                match self.ancestor(&module, levels) {
                    Ok(parent) => {
                        if segments.len() == levels {
                            return Step::new(
                                Target::Module {
                                    file: parent.file,
                                    decl: None,
                                    possible: false,
                                    module: parent,
                                },
                                reexports_left,
                            );
                        }
                        self.walk_from_module(
                            parent,
                            &segments[levels..],
                            reexports_left,
                            false,
                            true,
                        )
                    }
                    Err(failure) => Step::new(failure.into_target(), reexports_left),
                }
            }
            _ => self.walk_from_module(
                module,
                segments,
                reexports_left,
                allow_dep,
                reexports_at_start,
            ),
        }
    }

    fn walk_from_module(
        &mut self,
        module: ModuleRef,
        segments: &[String],
        reexports_left: u8,
        allow_dep: bool,
        reexports_at_start: bool,
    ) -> Step {
        if segments.is_empty() {
            return Step::new(Target::Missing, reexports_left);
        }
        if self.expired() {
            return Step::new(Target::Partial, reexports_left);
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
                        Err(failure) => {
                            return Step::new(failure.into_target(), reexports_left);
                        }
                    };
                    if rest.is_empty() {
                        return Step::new(
                            Target::Module {
                                file: module.file,
                                decl: Some(idx),
                                possible: false,
                                module: child,
                            },
                            reexports_left,
                        );
                    }
                    return self.walk_from_module(child, rest, reexports_left, false, true);
                }
                return match rest.len() {
                    0 => Step::new(
                        Target::Item {
                            file: module.file,
                            decl: idx,
                            item_name: None,
                            possible: false,
                        },
                        reexports_left,
                    ),
                    1 if is_type_like(meta.kind) => Step::new(
                        Target::Item {
                            file: module.file,
                            decl: idx,
                            item_name: Some(rest[0].clone()),
                            possible: false,
                        },
                        reexports_left,
                    ),
                    _ => Step::new(Target::Missing, reexports_left),
                };
            }
            _ => {
                return Step::new(
                    Target::Ambiguous(
                        matches
                            .into_iter()
                            .map(|decl| Site {
                                file: module.file,
                                decl,
                            })
                            .collect(),
                    ),
                    reexports_left,
                );
            }
        }

        if reexports_at_start
            && let Some(step) = self.reexport_target(
                &module,
                first,
                rest,
                reexports_left,
                self.module_allows_dep(&module),
            )
        {
            return step;
        }
        if allow_dep
            && let Some(step) = self.dependency_path(module.root, first, rest, reexports_left)
        {
            return step;
        }
        Step::new(Target::Missing, reexports_left)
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

    /// Resolves a name inside an already-resolved module.
    pub(super) fn find_in_module(
        &mut self,
        module: &ModuleRef,
        name: &str,
        reexports_left: u8,
    ) -> Step {
        if self.expired() {
            return Step::new(Target::Partial, reexports_left);
        }
        let mut matches = self.decl_matches(module, name);
        matches.sort_by_key(|&idx| self.view(module.file).index.decls[idx].order);
        match matches.len() {
            1 => {
                let idx = matches[0];
                let meta = self.decl_meta(module.file, idx);
                if meta.kind == ItemKind::Module {
                    match self.child_module(module, idx) {
                        Ok(child) => Step::new(
                            Target::Module {
                                file: module.file,
                                decl: Some(idx),
                                possible: false,
                                module: child,
                            },
                            reexports_left,
                        ),
                        Err(failure) => Step::new(failure.into_target(), reexports_left),
                    }
                } else {
                    Step::new(
                        Target::Item {
                            file: module.file,
                            decl: idx,
                            item_name: None,
                            possible: false,
                        },
                        reexports_left,
                    )
                }
            }
            _ if matches.len() > 1 => Step::new(
                Target::Ambiguous(
                    matches
                        .into_iter()
                        .map(|decl| Site {
                            file: module.file,
                            decl,
                        })
                        .collect(),
                ),
                reexports_left,
            ),
            _ => {
                let allow_dep = self.crate_root == Some(module.root);
                if let Some(step) =
                    self.reexport_target(module, name, &[], reexports_left, allow_dep)
                {
                    return step;
                }
                Step::new(Target::Missing, reexports_left)
            }
        }
    }

    /// True when a module belongs to the edited crate, so a fresh public-use target may name
    /// a dependency at its leading segment.
    fn module_allows_dep(&self, module: &ModuleRef) -> bool {
        self.crate_state == CrateState::Found && self.crate_root == Some(module.root)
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
        match self
            .walk_from_module(self.root_module(module.root), target_path, 0, false, true)
            .target
        {
            Target::Module { module, .. } => Ok(module),
            Target::Partial => Err(StepFailure::Partial),
            _ => Err(StepFailure::Missing),
        }
    }

    /// Follows one public re-export, sharing the hop budget with the chosen continuation.
    ///
    /// A mismatch returns `None` without consuming a hop, so an unrelated `pub use` glob
    /// cannot starve a later dependency lookup.
    fn reexport_target(
        &mut self,
        module: &ModuleRef,
        name: &str,
        rest: &[String],
        reexports_left: u8,
        allow_dep: bool,
    ) -> Option<Step> {
        let inner_hops = reexports_left.checked_sub(1)?;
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
            let mut targets = Vec::new();
            for entry in explicit {
                let mut combined = entry.segments.clone();
                combined.extend_from_slice(rest);
                let step = self.resolve_written_path(
                    module.clone(),
                    &combined,
                    entry.absolute,
                    inner_hops,
                    allow_dep,
                    true,
                );
                targets.push(step.target);
            }
            return Some(Step::new(aggregate_targets(targets), inner_hops));
        }
        if globs.is_empty() {
            return None;
        }

        let mut targets = Vec::new();
        let mut known_failure = false;
        for glob in globs {
            // The glob re-export itself is the one hop; its base gets the remaining budget.
            let base = self.resolve_written_path(
                module.clone(),
                &glob.segments,
                glob.absolute,
                inner_hops,
                allow_dep,
                true,
            );
            let base_hops = base.reexports_left;
            let Target::Module { module: base, .. } = base.target else {
                if matches!(base.target, Target::Partial) {
                    targets.push(Target::Partial);
                }
                continue;
            };
            match self.find_in_module(&base, name, base_hops) {
                Step {
                    target:
                        Target::Item {
                            file,
                            decl,
                            item_name,
                            ..
                        },
                    reexports_left,
                } => {
                    let kind = self.view(file).index.decls[decl].kind;
                    if !rest.is_empty() && item_name.is_none() && !is_type_like(kind) {
                        continue;
                    }
                    let found = Target::Item {
                        file,
                        decl,
                        item_name,
                        possible: false,
                    };
                    let applied = self.apply_rest(found, rest, reexports_left);
                    match applied.target {
                        Target::Missing => known_failure = true,
                        other => targets.push(other),
                    }
                }
                Step {
                    target:
                        Target::Module {
                            module, file, decl, ..
                        },
                    reexports_left,
                } => {
                    let found = Target::Module {
                        module,
                        file,
                        decl,
                        possible: false,
                    };
                    let applied = self.apply_rest(found, rest, reexports_left);
                    match applied.target {
                        Target::Missing => known_failure = true,
                        other => targets.push(other),
                    }
                }
                Step {
                    target: Target::Ambiguous(sites),
                    ..
                } => targets.push(Target::Ambiguous(sites)),
                Step {
                    target: Target::External(name),
                    ..
                } => targets.push(Target::External(name)),
                Step {
                    target: Target::Partial,
                    ..
                } => targets.push(Target::Partial),
                _ => {}
            }
        }
        if targets.is_empty() {
            if known_failure {
                return Some(Step::new(Target::Missing, inner_hops));
            }
            return None;
        }
        Some(Step::new(aggregate_targets(targets), inner_hops))
    }

    /// Applies any item suffix to a target found through a glob re-export.
    ///
    /// The suffix continues inside a module, so a dependency can never start there.
    fn apply_rest(&mut self, target: Target, rest: &[String], reexports_left: u8) -> Step {
        match target {
            Target::Item {
                file,
                decl,
                item_name,
                ..
            } => {
                if rest.is_empty() {
                    return Step::new(
                        Target::Item {
                            file,
                            decl,
                            item_name,
                            possible: true,
                        },
                        reexports_left,
                    );
                }
                // An already-selected variant or associated item cannot take a second suffix.
                if item_name.is_some() {
                    return Step::new(Target::Missing, reexports_left);
                }
                if rest.len() == 1 {
                    let kind = self.view(file).index.decls[decl].kind;
                    if is_type_like(kind) {
                        return Step::new(
                            Target::Item {
                                file,
                                decl,
                                item_name: Some(rest[0].clone()),
                                possible: true,
                            },
                            reexports_left,
                        );
                    }
                }
                Step::new(Target::Missing, reexports_left)
            }
            Target::Module {
                module, file, decl, ..
            } => {
                if rest.is_empty() {
                    return Step::new(
                        Target::Module {
                            module,
                            file,
                            decl,
                            possible: true,
                        },
                        reexports_left,
                    );
                }
                let step = self.walk_from_module(module, rest, reexports_left, false, true);
                let possible = match step.target {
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
                };
                Step::new(possible, step.reexports_left)
            }
            Target::Ambiguous(sites) => Step::new(Target::Ambiguous(sites), reexports_left),
            other => Step::new(other, reexports_left),
        }
    }

    fn dependency_path(
        &mut self,
        root: FileId,
        first: &str,
        rest: &[String],
        reexports_left: u8,
    ) -> Option<Step> {
        if self.crate_state != CrateState::Found || Some(root) != self.crate_root {
            return None;
        }
        let deps = self.deps.as_ref()?;
        match deps.names.get(first) {
            Some(Dep::External | Dep::Outside) => Some(Step::new(
                Target::External(first.to_string()),
                reexports_left,
            )),
            Some(Dep::InRepo { root: dep_root }) => {
                let dep_root = dep_root.clone();
                match self.load(&dep_root) {
                    Load::Loaded(file) => {
                        let dep_module = self.root_module(file);
                        if rest.is_empty() {
                            Some(Step::new(
                                Target::Module {
                                    module: dep_module,
                                    file,
                                    decl: None,
                                    possible: false,
                                },
                                reexports_left,
                            ))
                        } else {
                            Some(self.walk_from_module(
                                dep_module,
                                rest,
                                reexports_left,
                                false,
                                true,
                            ))
                        }
                    }
                    Load::Missing => Some(Step::new(Target::Missing, reexports_left)),
                    Load::Partial => Some(Step::new(Target::Partial, reexports_left)),
                }
            }
            None => None,
        }
    }

    /// Resolves explicit module-scope imports that can gate an edited-file `impl` association.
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
                .filter(|entry| entry.container == container && !entry.glob && entry.name == name)
                .cloned()
                .collect()
        };
        entries
            .into_iter()
            .map(|entry| {
                self.resolve_written_path(
                    module.clone(),
                    &entry.segments,
                    entry.absolute,
                    1,
                    true,
                    false,
                )
                .target
            })
            .collect()
    }

    /// Walks exported segments from an already-resolved module.
    pub(super) fn walk_exported(
        &mut self,
        module: ModuleRef,
        segments: &[String],
        reexports_left: u8,
        allow_dep: bool,
    ) -> Step {
        self.walk_from_module(module, segments, reexports_left, allow_dep, true)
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

/// Targets that share one definition site. Differing item suffixes refuse the result.
struct SiteGroup {
    site: Site,
    item_name: Option<String>,
    possible: bool,
    target: Target,
}

/// One aggregation rule for targets from globs, re-exports, and duplicate bindings.
///
/// Nested candidate lists are flattened into their actual sites. A competing unrepresentable
/// target (module root or external crate) refuses the result instead of selecting the first
/// proven hit. Same-site targets with different item suffixes also refuse. `possible` is the
/// conjunction across the group, so an exact binding wins over a glob-re-exported one.
/// `Partial` wins because it means real coverage was stopped.
pub(super) fn aggregate_targets(targets: impl IntoIterator<Item = Target>) -> Target {
    let mut partial = false;
    let mut sites = Vec::new();
    let mut externals = Vec::new();
    let mut singles = Vec::new();
    let mut root_targets = Vec::new();
    let mut roots = 0usize;
    for target in targets {
        match &target {
            Target::Partial => partial = true,
            Target::Missing => {}
            Target::Ambiguous(list) => sites.extend_from_slice(list),
            Target::Item { file, decl, .. } => sites.push(Site {
                file: *file,
                decl: *decl,
            }),
            Target::Module {
                file,
                decl: Some(decl),
                ..
            } => sites.push(Site {
                file: *file,
                decl: *decl,
            }),
            Target::Module { decl: None, .. } => roots += 1,
            Target::External(name) => externals.push(name.clone()),
        }
        let is_root = matches!(&target, Target::Module { decl: None, .. });
        let has_site = target_site(&target).is_some();
        if is_root {
            root_targets.push(target);
        } else if has_site {
            singles.push(target);
        }
    }
    if partial {
        return Target::Partial;
    }
    sites.sort_by_key(|site| site_key(*site));
    sites.dedup();
    externals.sort();
    externals.dedup();

    let mut groups: Vec<SiteGroup> = Vec::new();
    for target in singles {
        let Some(site) = target_site(&target) else {
            continue;
        };
        let (item_name, possible) = match &target {
            Target::Item {
                item_name,
                possible,
                ..
            } => (item_name.clone(), *possible),
            Target::Module { possible, .. } => (None, *possible),
            _ => continue,
        };
        if let Some(group) = groups.iter_mut().find(|group| group.site == site) {
            if group.item_name != item_name {
                return Target::Missing;
            }
            group.possible &= possible;
        } else {
            groups.push(SiteGroup {
                site,
                item_name,
                possible,
                target,
            });
        }
    }
    groups.sort_by_key(|group| site_key(group.site));

    if sites.len() > 1 {
        if roots > 0 || !externals.is_empty() {
            return Target::Missing;
        }
        return Target::Ambiguous(sites);
    }
    if sites.len() == 1 {
        if roots > 0 || !externals.is_empty() {
            return Target::Missing;
        }
        let Some(group) = groups.into_iter().next() else {
            return Target::Missing;
        };
        return match group.target {
            Target::Item { file, decl, .. } => Target::Item {
                file,
                decl,
                item_name: group.item_name,
                possible: group.possible,
            },
            Target::Module {
                module, file, decl, ..
            } => Target::Module {
                module,
                file,
                decl,
                possible: group.possible,
            },
            other => other,
        };
    }
    if roots > 0 {
        if roots == 1 && externals.is_empty() {
            return root_targets.into_iter().next().unwrap_or(Target::Missing);
        }
        return Target::Missing;
    }
    match externals.len() {
        0 => Target::Missing,
        1 => Target::External(externals.remove(0)),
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
