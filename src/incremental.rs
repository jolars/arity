//! Salsa-backed incremental queries from source text through semantic analysis.
//!
//! Queries cache `rowan::GreenNode`s because red `SyntaxNode`s are neither
//! thread-safe nor valid salsa values. Consumers create their own red cursors.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use rowan::TextRange;
use salsa::{Durability, Setter};

use crate::parser::{
    Edit, ParseDiagnostic, ParseOptions, diff_edit, edits_produce, map_range_through_edit,
    map_range_through_edits, parse_with_options, reparse_edits_with_options, reparse_with_options,
};
use crate::project::graph::BodyClassLookups;
use crate::project::{
    ClassId, ClassIndex, DefKind, DescriptionFacts, FileClassFacts, FilePromiseSeeds, PackageInfo,
    PackageReferences, ReadBinding, ReadSite, SourceEdgeKey, TopLevelEvent,
    collect_top_level_events, collect_top_level_events_spanned, discover_packages,
    package_facts_for, project_classes, project_defs, project_graph, project_reads, relative_path,
    reverse_source_edges,
};
use crate::rindex::provider::IndexedProvider;
use crate::rindex::remote::RemoteExports;
use crate::semantic::{BindingKind, FileControlFlow, QualifiedRead, ScopeKind, SemanticModel};
use crate::syntax::{NodePtr, SyntaxNode};
use crate::text::LineIndex;

/// An opaque, process-local identity allocated once per tracked file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(pub u32);

// `debug` so aggregates holding the handle (e.g. `project::ProjectMember`) can
// derive `Debug`; without a database attached it prints just the handle.
#[salsa::input(debug)]
pub struct SourceFile {
    /// Stable identity allocated by [`FileSourceMap`].
    pub id: FileId,
    /// First-seen path spelling, or `None` for an in-memory document. Identity
    /// and source-target matching use normalized aliases of this path.
    #[returns(ref)]
    pub path: Option<PathBuf>,
    /// Document text shared with live buffers and [`PrevParse`].
    #[returns(ref)]
    pub text: Arc<str>,
    /// Package-wide default for directive-less roxygen blocks.
    pub roxygen_markdown: bool,
    /// Package, Git, or config root, discovered in the write phase. `None`
    /// falls back to the script's directory. Separate from text so a marker
    /// change never invalidates the parse.
    #[returns(ref)]
    pub execution_root: Option<PathBuf>,
    #[returns(ref)]
    pub s7_floor: Option<crate::config::CompatVersion>,
}

impl SourceFile {
    /// The default working directory when this file is an entry script.
    pub fn execution_directory(self, db: &dyn IncrementalDb) -> Option<&Path> {
        self.execution_root(db)
            .as_deref()
            .or_else(|| self.path(db).as_deref().and_then(Path::parent))
    }
}

/// Absolutize and lexically normalize a path without filesystem access.
pub(crate) fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolve a batch of `(old, new)` renames into a normalized `old -> new` map,
/// fanning a *directory* rename out into one entry per known path beneath it.
///
/// `known` is the set of paths a rename could plausibly be about — workspace
/// members plus the resolved targets of `source()` calls. Nothing here touches
/// the filesystem: `willRenameFiles` fires before the move and `didRenameFiles`
/// after it, so `old` exists on disk in one case and `new` in the other, and a
/// stat would answer differently depending on which side asked. Prefix matching
/// against `known` is stable for both.
///
/// A path is claimed by the *deepest* `old` that is a strict ancestor of it, so
/// a batch naming both `R` and `R/sub` puts `R/sub/a.R` under `R/sub`. A pair
/// that claimed at least one path is a proven directory and is dropped from the
/// result; one that claimed nothing is kept verbatim, which is what makes a
/// plain file rename (and a folder holding nothing we know about) fall through
/// unchanged. No-op renames are dropped.
pub(crate) fn expand_dir_renames<'a>(
    renames: &[(PathBuf, PathBuf)],
    known: impl IntoIterator<Item = &'a Path>,
) -> BTreeMap<PathBuf, PathBuf> {
    let pairs: Vec<(PathBuf, PathBuf)> = renames
        .iter()
        .map(|(old, new)| (normalize_path(old), normalize_path(new)))
        .filter(|(old, new)| old != new)
        .collect();
    if pairs.is_empty() {
        return BTreeMap::new();
    }

    let mut map = BTreeMap::new();
    let mut expanded = vec![false; pairs.len()];
    for path in known {
        let path = normalize_path(path);
        let claim = pairs
            .iter()
            .enumerate()
            .filter_map(|(i, (old, new))| {
                let rel = path.strip_prefix(old).ok()?;
                (rel.components().next().is_some()).then(|| (i, new.join(rel)))
            })
            .max_by_key(|(i, _)| pairs[*i].0.components().count());
        if let Some((i, target)) = claim {
            expanded[i] = true;
            map.insert(path, target);
        }
    }
    for (i, (old, new)) in pairs.into_iter().enumerate() {
        if !expanded[i] {
            map.insert(old, new);
        }
    }
    map
}

/// Render a source path with R's platform-independent `/` separator.
fn to_forward_slash(path: &Path) -> String {
    let s = path.to_string_lossy();
    if std::path::MAIN_SEPARATOR == '/' {
        s.into_owned()
    } else {
        s.replace(std::path::MAIN_SEPARATOR, "/")
    }
}

/// Maps normalized paths to inputs and allocates file identities.
#[derive(Default)]
struct FileSourceMap {
    by_path: HashMap<PathBuf, SourceFile>,
    next_id: u32,
    execution_roots: HashMap<PathBuf, Option<PathBuf>>,
}

impl FileSourceMap {
    fn alloc_id(&mut self) -> FileId {
        let id = FileId(self.next_id);
        self.next_id += 1;
        id
    }
}

/// The external package symbol knowledge, modeled as a salsa **singleton** input
/// at `Durability::HIGH`. Two layers vary at runtime — the locally harvested
/// index ([`IndexedProvider`], `data`) and the downloadable names-only CRAN
/// sidecar ([`RemoteExports`], `remote`); R's default-package lists and the
/// bundled CRAN exports are compile-time constants and stay out of salsa. Salsa
/// tracks each input field independently, so the two layers invalidate
/// separately even though they share one input. Because both are set at HIGH
/// durability, a keystroke (a LOW write to a [`SourceFile`]) skips revalidating
/// any query whose only changing dependency is this index: salsa's version
/// vector compares the HIGH revision in one integer compare and finds it unmoved.
/// Each payload is held behind an `Arc` so a swap is a cheap pointer write; input
/// fields are never compared for equality (salsa inputs do not backdate), so the
/// non-`Update` `HashMap`/`SmolStr` inside the payloads is fine here.
#[salsa::input(singleton)]
pub struct LibraryIndex {
    #[returns(ref)]
    pub data: Arc<IndexedProvider>,
    /// The downloadable names-only CRAN sidecar, populated lazily in the
    /// write-phase (empty when the feature is disabled or nothing fetched yet).
    #[returns(ref)]
    pub remote: Arc<RemoteExports>,
    /// The inputs are tracked from database creation. Until an index or sidecar
    /// is installed, lint callers can still supply their own symbol provider.
    #[default]
    installed: bool,
}

/// The explicit workspace file-set, modeled as a salsa **singleton** input at
/// `Durability::MEDIUM`. The [`Project`](crate::project::Project) snapshot is
/// *derived* from this (see
/// [`workspace_project`](crate::project::workspace_project)) rather than rebuilt
/// by a per-request disk walk: the member files are discovered once (the LSP
/// seed, the CLI's `collect_r_files`) and reused until the set actually changes.
///
/// MEDIUM durability sits between the HIGH [`LibraryIndex`] and the LOW per-file
/// [`SourceFile`] text. Like every salsa input it never backdates, so the setter
/// ([`set_workspace_members`](IncrementalDatabase::set_workspace_members)) must
/// skip the write when the member set is unchanged — otherwise re-seeding an
/// identical set on each lint would bump the revision needlessly. `members` may
/// include files that currently fail to parse; `workspace_project` filters those
/// out, so membership is stable across a parse error appearing and clearing.
#[salsa::input(singleton)]
pub struct Workspace {
    /// Every tracked file in the workspace, in any order (the setter sorts for a
    /// stable key). Pathless in-memory files are ignored by `workspace_project`.
    #[returns(ref)]
    pub members: Vec<SourceFile>,
    /// The workspace roots the members were discovered under.
    #[returns(ref)]
    pub roots: Vec<PathBuf>,
}

/// The disk-derived package metadata for the workspace's members, modeled as a
/// salsa **singleton** input at `Durability::MEDIUM` — the per-root NAMESPACE
/// texts, expected-source sets, and package-root markers that
/// [`workspace_project`](crate::project::workspace_project) used to read from
/// disk inside the tracked query (re-walking the filesystem on every keystroke).
/// Lifting them into an input makes that query pure: a keystroke re-run does only
/// in-memory work, and a future `didChangeWatchedFiles` watcher can invalidate a
/// real NAMESPACE/DESCRIPTION/`R/` change by refreshing this input.
///
/// Populated in the write-phase by
/// [`refresh_package_graph`](IncrementalDatabase::refresh_package_graph), which
/// runs [`discover_packages`](crate::project::discover_packages) (the sole disk
/// reader) over the current workspace members. Like every salsa input it never
/// backdates, so the setter skips the write when the metadata is unchanged.
#[salsa::input(singleton)]
pub struct PackageGraph {
    /// One entry per distinct package root among the members, sorted by root.
    #[returns(ref)]
    pub packages: Vec<PackageInfo>,
}

/// One package root's `DESCRIPTION`, as a tracked input holding the raw text.
///
/// Deliberately **not** a [`SourceFile`]: that input carries R-parse state
/// (`roxygen_markdown`) and every query over it assumes the R grammar. DCF is a
/// second, independent grammar, and keeping the two input families apart is the
/// same rule that keeps the two `SyntaxKind` enums apart.
///
/// The *text* lives here rather than the derived facts because that is what
/// buys the backdating: an edit to `Description:` prose bumps this input, and
/// [`description_facts`] then compares equal and backdates, so
/// [`workspace_project`](crate::project::workspace_project) is never
/// re-executed. Storing facts directly in [`PackageGraph`] would instead make
/// every prose keystroke a project-graph rebuild once stage 4 lands.
///
/// A missing or unreadable `DESCRIPTION` is `""` — a salsa input cannot be
/// un-created, and empty text derives all-default facts, which is exactly what
/// "no DESCRIPTION" should mean.
#[salsa::input]
pub struct DescriptionFile {
    /// The package root holding this `DESCRIPTION`. Set once, never mutated.
    #[returns(ref)]
    pub root: PathBuf,
    /// A shared handle, for the same reason as [`SourceFile::text`]: an open
    /// `DESCRIPTION` is authoritative in salsa, so its text arrives from the
    /// live buffer on every keystroke.
    #[returns(ref)]
    pub text: Arc<str>,
}

/// Every tracked `DESCRIPTION`, as a salsa **singleton** input at
/// `Durability::MEDIUM` — the handle set
/// [`workspace_project`](crate::project::workspace_project) reads so it can
/// resolve a package root's facts without touching the filesystem.
///
/// Refreshed in lockstep with [`PackageGraph`] by
/// [`refresh_package_graph`](IncrementalDatabase::refresh_package_graph), which
/// upserts each root's text *before* writing the graph — so the graph never
/// points at a handle carrying stale bytes.
#[salsa::input(singleton)]
pub struct Descriptions {
    /// One entry per package root with a tracked `DESCRIPTION`, sorted by root.
    #[returns(ref)]
    pub files: Vec<DescriptionFile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueryKind {
    ParsedDocument,
    LineIndex,
    SemanticModel,
    MethodEnvironments,
    DispatchContexts,
    RuntimeSemanticModel,
    ControlFlow,
    FileExports,
    FileFreeReads,
    FileQualifiedReads,
    FileUseOnlyReads,
    FileDefSites,
    FileClassDefs,
    FileRoxygenTopics,
    FilePromiseSeeds,
    SourceEdges,
    S7SourceGraph,
    SourceCalls,
    SourceProgram,
    TopLevelEvents,
    ReverseSourceEdges,
    WorkspaceProject,
    ProjectGraph,
    ProjectDefs,
    ProjectClasses,
    ProjectRoxygenTopics,
    ProjectPromises,
    ProjectDeprecations,
    ProjectReads,
    VisibleSymbols,
    LoadedNames,
    AttachedNames,
    ExternalResolution,
    DescriptionFacts,
    PackageReferences,
    PackageUsage,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct QueryLogEntry {
    pub kind: QueryKind,
    /// The per-file query subject, or `None` for project-level queries
    /// ([`QueryKind::ProjectGraph`]) that aren't keyed on a single file.
    pub file: Option<SourceFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseDiagnosticData {
    pub message: String,
    pub start: usize,
    pub end: usize,
}

/// A cached parse: the green tree plus parse diagnostics, computed once per
/// `(db, file)`.
///
/// The `GreenNode` is not `Eq`/`salsa::SalsaValue`, so [`parsed_document`] is
/// `no_eq, unsafe(non_salsa_values)`: salsa never compares parse outputs and
/// relies purely on input (text) change detection to invalidate. That is sound
/// because the tree is a pure function of the text.
#[derive(Debug, Clone)]
pub struct ParsedDocument {
    pub green: rowan::GreenNode,
    pub diagnostics: Vec<ParseDiagnosticData>,
}

/// The previous parse of a file, kept outside salsa to drive incremental
/// reparse. `parsed_document` recovers the edit from the old and new text and
/// splices the old green tree instead of re-parsing from scratch. This only ever
/// affects *how fast* `parsed_document` computes, never *what* it returns (a
/// successful reparse is byte-identical to a full parse — see
/// `crate::parser::reparse`), so it is sound to read/write from inside the
/// otherwise-pure tracked query.
#[derive(Debug, Clone)]
pub struct PrevParse {
    /// The same allocation the [`SourceFile`] input and the live buffer hold, so
    /// storing the base after each parse is a refcount bump.
    pub text: Arc<str>,
    pub green: rowan::GreenNode,
    pub diagnostics: Vec<ParseDiagnostic>,
    /// The roxygen markdown default this parse ran under. A reparse may only
    /// splice this tree when the flag still matches — under a flipped flag the
    /// old tree's roxygen interpretation is stale even where the text is
    /// untouched.
    pub roxygen_markdown: bool,
}

/// Whether two document handles carry the same text.
///
/// `Arc::ptr_eq` sits **in front of** the content compare, never in place of it.
/// The live buffer, the [`SourceFile`] input, and [`PrevParse`] share one
/// allocation until the next edit, so the common case — a re-lint of an unedited
/// buffer, a staleness guard on a read — settles without reading a byte. But an
/// edit mints a fresh allocation regardless of what it did to the text: typing a
/// character and deleting it again leaves *equal* text at a *different* address,
/// and a pointer test alone would call that a change and invalidate the world.
///
/// Written out rather than left to `Arc<str>`'s own `PartialEq`, whose pointer
/// short-circuit is an unspecified `std` optimization.
pub(crate) fn text_is(a: &Arc<str>, b: &Arc<str>) -> bool {
    Arc::ptr_eq(a, b) || a == b
}

#[salsa::db]
pub trait IncrementalDb: salsa::Database {
    fn record_query(&self, entry: QueryLogEntry);

    /// The cached previous parse for `file`, if any (the incremental-reparse
    /// base).
    fn reparse_prev(&self, file: SourceFile) -> Option<Arc<PrevParse>>;

    /// Store `prev` as the reparse base for `file`. `incremental` records
    /// whether this parse reused the previous tree, and `precise` whether it was
    /// the precise multi-edit path (for tests/metrics).
    fn reparse_store(&self, file: SourceFile, prev: PrevParse, incremental: bool, precise: bool);

    /// Stage the precise per-change `edits` for `file`'s next parse (Stage B),
    /// replacing any previously staged (unconsumed) sequence. Empty `edits`
    /// clears the slot.
    fn stage_edits(&self, file: SourceFile, edits: Vec<Edit>);

    /// Take and clear the edits staged for `file`, if any. Called once per parse
    /// by [`parsed_document`]; always clears so a stale sequence never lingers.
    fn take_pending_edits(&self, file: SourceFile) -> Option<Vec<Edit>>;
}

#[salsa::tracked(returns(ref), no_eq, unsafe(non_salsa_values))]
pub fn parsed_document(db: &dyn IncrementalDb, file: SourceFile) -> ParsedDocument {
    db.record_query(QueryLogEntry {
        kind: QueryKind::ParsedDocument,
        file: Some(file),
    });

    let text = file.text(db);
    let markdown = *file.roxygen_markdown(db);
    let options = ParseOptions::default().with_roxygen_markdown_default(markdown);

    // Take any precise per-change edits staged for this parse (Stage B), always
    // clearing them so a stale sequence never lingers past its target revision
    // (first parse, unchanged text, or a reparse miss).
    let pending = db.take_pending_edits(file);

    // Try an incremental reparse off the previous parse of this file — only
    // when that parse ran under the same markdown flag (a flipped flag makes
    // the old tree's roxygen interpretation stale even where the text is
    // untouched). Prefer the precise multi-edit path when staged edits
    // reconstruct `text` exactly; otherwise recover a single spanning
    // `diff_edit`. A miss (first parse, a flag flip, or an edit no strategy
    // handles) falls back to a full parse. Every path yields a result
    // identical to `parse_with_options(text, options)`.
    let reparsed = db
        .reparse_prev(file)
        .filter(|prev| !text_is(&prev.text, text) && prev.roxygen_markdown == markdown)
        .and_then(|prev| {
            let old_root = SyntaxNode::new_root(prev.green.clone());
            let precise = pending.as_deref().and_then(|edits| {
                reparse_edits_with_options(
                    &old_root,
                    &prev.text,
                    &prev.diagnostics,
                    edits,
                    text,
                    &options,
                )
            });
            let is_precise = precise.is_some();
            precise
                .or_else(|| {
                    let edit = diff_edit(&prev.text, text);
                    reparse_with_options(&old_root, &prev.text, &prev.diagnostics, &edit, &options)
                })
                .map(|r| (r, is_precise))
        });

    let incremental = reparsed.is_some();
    let precise = reparsed.as_ref().is_some_and(|(_, p)| *p);
    let (green, diagnostics): (rowan::GreenNode, Vec<ParseDiagnostic>) = match reparsed {
        Some((r, _)) => (r.green, r.diagnostics),
        None => {
            let parsed = parse_with_options(text, &options);
            (parsed.cst.green().to_owned(), parsed.diagnostics)
        }
    };

    db.reparse_store(
        file,
        PrevParse {
            text: text.clone(),
            green: green.clone(),
            diagnostics: diagnostics.clone(),
            roxygen_markdown: markdown,
        },
        incremental,
        precise,
    );

    let diagnostics = diagnostics
        .into_iter()
        .map(|diagnostic| ParseDiagnosticData {
            message: diagnostic.message,
            start: diagnostic.start,
            end: diagnostic.end,
        })
        .collect();

    ParsedDocument { green, diagnostics }
}

/// The parse diagnostics for `file` (empty when the file parses cleanly).
pub fn parse_diagnostics(db: &dyn IncrementalDb, file: SourceFile) -> &[ParseDiagnosticData] {
    &parsed_document(db, file).diagnostics
}

/// Materialize the cached parse for `file` as a fresh `SyntaxNode` cursor.
pub fn parsed_tree_root(db: &dyn IncrementalDb, file: SourceFile) -> SyntaxNode {
    SyntaxNode::new_root(parsed_document(db, file).green.clone())
}

/// The cached [`LineIndex`] for `file`: the newline + wide-char tables the LSP
/// uses to convert between byte offsets and encoded LSP positions. A pure
/// function of the file text (encoding-independent — the encoding is supplied at
/// each conversion), so an edit that leaves the line structure unchanged
/// backdates it (`LineIndex: Eq`), and cross-file consumers (go-to-definition
/// targets, call/type hierarchy) avoid rescanning a sibling file's whole text
/// per request.
#[salsa::tracked(returns(ref))]
pub fn line_index(db: &dyn IncrementalDb, file: SourceFile) -> LineIndex {
    db.record_query(QueryLogEntry {
        kind: QueryKind::LineIndex,
        file: Some(file),
    });
    LineIndex::new(file.text(db))
}

/// The per-file semantic model, built on the cached parse tree. Returned by
/// reference; salsa short-circuits downstream consumers when an edit leaves the
/// model unchanged (`SemanticModel: Eq`).
#[salsa::tracked(returns(ref))]
pub fn semantic_model(db: &dyn IncrementalDb, file: SourceFile) -> SemanticModel {
    db.record_query(QueryLogEntry {
        kind: QueryKind::SemanticModel,
        file: Some(file),
    });
    let root = parsed_tree_root(db, file);
    semantic_model_in(
        db,
        Some(file),
        file.path(db).as_deref(),
        &root,
        file.s7_floor(db).as_ref(),
    )
}

pub(crate) fn s7_version_for(
    db: &dyn IncrementalDb,
    path: Option<&Path>,
    configured_floor: Option<&crate::config::CompatVersion>,
) -> crate::semantic::s7::S7Version {
    use crate::semantic::s7::S7Version;

    configured_floor
        .or_else(|| {
            path.and_then(|path| package_facts_for(db, path))
                .and_then(|facts| facts.compat.s7.as_ref())
        })
        .map_or(S7Version::Release, S7Version::from_floor)
}

#[salsa::tracked(returns(ref))]
fn s7_scope_facts(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> (BTreeSet<String>, Vec<SourceEdgeKey>, bool) {
    let root = parsed_tree_root(db, file);
    let lexical = SemanticModel::build(&root);
    (
        crate::project::file_exports(&lexical),
        crate::project::source::collect_source_edges_in(
            &root,
            file.execution_directory(db),
            &lexical,
        )
        .iter()
        .map(|edge| edge.key())
        .collect(),
        crate::semantic::calls::has_dynamic_bindings(&lexical),
    )
}

#[salsa::tracked(returns(ref))]
fn s7_source_graph(db: &dyn IncrementalDb) -> crate::project::source_context::SourceGraph {
    db.record_query(QueryLogEntry {
        kind: QueryKind::S7SourceGraph,
        file: None,
    });
    crate::project::source_context::SourceGraph::build(
        crate::project::graph::workspace_project(db)
            .members
            .iter()
            .map(|member| {
                (
                    member.path.as_path(),
                    member.file.execution_directory(db),
                    s7_scope_facts(db, member.file).1.as_slice(),
                )
            }),
    )
}

fn semantic_model_in(
    db: &dyn IncrementalDb,
    file: Option<SourceFile>,
    path: Option<&Path>,
    root: &SyntaxNode,
    configured_floor: Option<&crate::config::CompatVersion>,
) -> SemanticModel {
    use crate::project::classes::{S7BindingContext, S7Version, s7_binding_sites};
    use crate::project::graph::workspace_project;
    use crate::project::source_context::SourceGraph;

    let version = s7_version_for(db, path, configured_floor);
    let mut lexical = SemanticModel::build(root);
    if version == S7Version::Release {
        return lexical;
    }
    lexical.s7_version = version;
    if !root
        .descendants()
        .any(|node| crate::semantic::s7::binding_parts(&node).is_some())
    {
        return lexical;
    }

    let package = path.and_then(|path| {
        PackageGraph::try_get(db)?
            .packages(db)
            .iter()
            .filter(|package| {
                path.parent()
                    .is_some_and(|parent| parent.starts_with(&package.root))
            })
            .max_by_key(|package| package.root.components().count())
    });
    let attached: Vec<_> = path
        .and_then(|path| package_facts_for(db, path))
        .into_iter()
        .flat_map(|facts| facts.in_field(crate::project::description::DependencyField::Depends))
        .map(|dependency| dependency.name.clone())
        .collect();
    let library = LibraryIndex::get(db);
    let project = workspace_project(db);
    let live_path = path.unwrap_or_else(|| Path::new("buffer.R"));
    let live_directory = file
        .and_then(|file| file.execution_directory(db))
        .or_else(|| live_path.parent());
    let sources: Vec<_> =
        crate::project::source::collect_source_edges_in(root, live_directory, &lexical)
            .iter()
            .map(|edge| edge.key())
            .collect();
    let overlay;
    let source_graph = if project
        .members
        .binary_search_by(|member| member.path.as_path().cmp(live_path))
        .ok()
        .is_some_and(|index| {
            let member = &project.members[index];
            member.file.execution_directory(db) == live_directory
                && s7_scope_facts(db, member.file).1 == sources
        }) {
        s7_source_graph(db)
    } else {
        overlay = SourceGraph::build(
            project
                .members
                .iter()
                .filter(|member| member.path != live_path)
                .map(|member| {
                    (
                        member.path.as_path(),
                        member.file.execution_directory(db),
                        s7_scope_facts(db, member.file).1.as_slice(),
                    )
                })
                .chain(std::iter::once((
                    live_path,
                    live_directory,
                    sources.as_slice(),
                ))),
        );
        &overlay
    };
    let sharing = source_graph.sourced_from(live_path);
    let mut opaque = sharing.incomplete || crate::semantic::calls::has_dynamic_bindings(&lexical);
    let mut shadowed = BTreeSet::new();
    for member in &project.members {
        if member.path != live_path
            && (sharing.paths.contains(&member.path)
                || package
                    .is_some_and(|package| member.package_root.as_ref() == Some(&package.root)))
        {
            let (exports, _, dynamic) = s7_scope_facts(db, member.file);
            shadowed.extend(
                exports
                    .iter()
                    .map(|name| crate::semantic::symbols::unbacktick(name).to_string()),
            );
            opaque |= dynamic;
        }
    }
    let sites = s7_binding_sites(
        &lexical,
        root,
        S7BindingContext {
            namespace: package.and_then(|package| package.namespace.as_deref()),
            attached: &attached,
            shadowed: &shadowed,
            opaque,
            indexed: library.data(db),
            remote: library.remote(db),
        },
    );
    if sites.is_empty() {
        lexical
    } else {
        crate::semantic::builder::build_with_s7(root, version, &sites)
    }
}

/// Environment availability is range-free and independent of method bodies.
#[salsa::tracked(returns(ref))]
pub fn method_environments(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> Vec<crate::project::classes::ClassMethodEnvironment> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::MethodEnvironments,
        file: Some(file),
    });
    let facts = file_class_defs(db, file);
    if facts.oop.method_implementations.is_empty() && facts.oop.callables.is_empty() {
        return Vec::new();
    }
    let path = file
        .path(db)
        .as_deref()
        .unwrap_or_else(|| Path::new("buffer.R"));
    let index = project_classes(db);
    if index.file(path).is_some() {
        return index.method_environments(path);
    }
    let root = parsed_tree_root(db, file);
    crate::project::graph::build_class_index(
        db,
        Some(crate::project::graph::LiveClassFile {
            path,
            facts,
            root: &root,
            model: semantic_model(db, file),
        }),
        BodyClassLookups::None,
    )
    .method_environments(path)
}

#[salsa::tracked(returns(ref))]
fn method_semantic_model(db: &dyn IncrementalDb, file: SourceFile) -> Option<SemanticModel> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::RuntimeSemanticModel,
        file: Some(file),
    });
    let environments = method_environments(db, file);
    let dispatch = dispatch_contexts(db, file);
    if environments.is_empty()
        && dispatch.methods.is_empty()
        && dispatch.generics.is_empty()
        && dispatch.registered_s3.is_empty()
        && dispatch.named.is_empty()
    {
        return None;
    }
    let lexical = semantic_model(db, file);
    let root = parsed_tree_root(db, file);
    let method_model =
        crate::project::classes::apply_method_environments(lexical, &root, environments);
    // Applying a method environment can change which bindings resolve at
    // registration sites. Reuse the lexical projection only for the lexical model.
    let method_sites = (method_model.is_none() && !dispatch.methods.is_empty()).then(|| {
        crate::project::classes::editor_class_facts(db, file)
            .method_implementations
            .as_slice()
    });
    crate::project::classes::apply_dispatch_contexts_with_sites(
        method_model.as_ref().unwrap_or(lexical),
        &root,
        dispatch,
        method_sites,
    )
    .or(method_model)
}

/// Dispatch availability and generated generic names contain no body ranges.
#[salsa::tracked(returns(ref))]
pub fn dispatch_contexts(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> crate::project::classes::DispatchContexts {
    db.record_query(QueryLogEntry {
        kind: QueryKind::DispatchContexts,
        file: Some(file),
    });
    let facts = file_class_defs(db, file);
    let path = file
        .path(db)
        .as_deref()
        .unwrap_or_else(|| Path::new("buffer.R"));
    let index = project_classes(db);
    if index.file(path).is_some() {
        return index.dispatch_contexts(path);
    }
    let root = parsed_tree_root(db, file);
    crate::project::graph::build_class_index(
        db,
        Some(crate::project::graph::LiveClassFile {
            path,
            facts,
            root: &root,
            model: semantic_model(db, file),
        }),
        BodyClassLookups::None,
    )
    .dispatch_contexts(path)
}

/// Runtime reads use method enclosures; declaration queries stay lexical to
/// preserve the dependency direction through `file_class_defs` and classes.
pub fn runtime_semantic_model(db: &dyn IncrementalDb, file: SourceFile) -> &SemanticModel {
    let lexical = semantic_model(db, file);
    if !needs_runtime_method_model(db, lexical) {
        return lexical;
    }
    method_semantic_model(db, file).as_ref().unwrap_or(lexical)
}

pub(crate) fn needs_runtime_method_model(db: &dyn IncrementalDb, lexical: &SemanticModel) -> bool {
    (!Workspace::get(db).members(db).is_empty()
        && lexical
            .scopes()
            .iter()
            .any(|scope| scope.kind == crate::semantic::ScopeKind::Function))
        || crate::project::classes::has_method_candidates(lexical)
}

/// The per-file control-flow graph (one region per function body plus the file
/// top-level), built on the cached parse tree. Returned by reference; salsa
/// backdates downstream consumers when an edit leaves the graph unchanged
/// (`FileControlFlow: Eq`), so an edit inside one function body does not
/// invalidate another's CFG-dependent work.
#[salsa::tracked(returns(ref))]
pub fn control_flow(db: &dyn IncrementalDb, file: SourceFile) -> FileControlFlow {
    db.record_query(QueryLogEntry {
        kind: QueryKind::ControlFlow,
        file: Some(file),
    });
    FileControlFlow::build(&parsed_tree_root(db, file))
}

/// The file's top-level exports (a [`crate::project::file_exports`] projection),
/// as a tracked query. This is the cross-file *firewall*: editing a function
/// body changes [`semantic_model`] but leaves this `BTreeSet` equal, so salsa
/// backdates and the project graph that depends on it is not rebuilt.
#[salsa::tracked(returns(ref))]
pub fn file_exports(db: &dyn IncrementalDb, file: SourceFile) -> Arc<BTreeSet<String>> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::FileExports,
        file: Some(file),
    });
    Arc::new(crate::project::file_exports(runtime_semantic_model(
        db, file,
    )))
}

/// Class resolution precedes runtime environments and needs only lexical names.
/// Keeping this projection separate prevents a dependency cycle through classes.
#[salsa::tracked(returns(ref))]
pub(crate) fn lexical_file_exports(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> Arc<BTreeSet<String>> {
    Arc::new(crate::project::file_exports(semantic_model(db, file)))
}

/// The names the file reads but does not bind locally
/// ([`crate::project::file_free_reads`]), as a tracked query. The mirror
/// firewall to [`file_exports`].
#[salsa::tracked(returns(ref))]
pub fn file_free_reads(db: &dyn IncrementalDb, file: SourceFile) -> Arc<BTreeSet<String>> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::FileFreeReads,
        file: Some(file),
    });
    Arc::new(crate::project::file_free_reads(runtime_semantic_model(
        db, file,
    )))
}

/// The package/member pairs the file reads via `pkg::name` / `pkg:::name`
/// ([`crate::project::file_qualified_reads`]), as a tracked query. A cross-file
/// *use* signal that, unlike [`file_free_reads`], never feeds name resolution.
#[salsa::tracked(returns(ref))]
pub fn file_qualified_reads(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> Arc<BTreeSet<QualifiedRead>> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::FileQualifiedReads,
        file: Some(file),
    });
    Arc::new(crate::project::file_qualified_reads(semantic_model(
        db, file,
    )))
}

/// Names read through runtime syntax such as interpolation or literal `get()`.
/// Range-free and used only to mark cross-file definitions live.
#[salsa::tracked(returns(ref))]
pub(crate) fn file_use_only_reads(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> Arc<BTreeSet<String>> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::FileUseOnlyReads,
        file: Some(file),
    });
    Arc::new(crate::project::exports::file_use_only_reads(
        runtime_semantic_model(db, file),
    ))
}

/// The file's top-level definitions tagged by [`DefKind`]
/// ([`crate::project::file_def_sites`]), as a tracked query. The name set mirrors
/// [`file_exports`]; the tag enables a symbol index. Range-free, so it backdates
/// across a body edit exactly like [`file_exports`] — a consumer recovers the
/// actual def span from the fresh [`semantic_model`] per request.
#[salsa::tracked(returns(ref))]
pub fn file_def_sites(db: &dyn IncrementalDb, file: SourceFile) -> BTreeMap<String, DefKind> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::FileDefSites,
        file: Some(file),
    });
    crate::project::file_def_sites(
        runtime_semantic_model(db, file),
        &parsed_tree_root(db, file),
    )
}

/// The file's OOP classes, generics, methods, members, and supertype edges
/// ([`crate::project::file_class_defs`]), as a tracked query. The range-free
/// projection contains declaration shapes, signatures, and recognizable S3
/// return classes, so unrelated body edits backdate. Consumers recover current
/// spans from the fresh parse tree per request via
/// [`crate::project::locate_class_def`] or `classes::oop_sites`.
#[salsa::tracked(returns(ref))]
pub fn file_class_defs(db: &dyn IncrementalDb, file: SourceFile) -> FileClassFacts {
    db.record_query(QueryLogEntry {
        kind: QueryKind::FileClassDefs,
        file: Some(file),
    });
    crate::project::classes::editor_class_facts(db, file)
        .facts
        .clone()
}

/// Current spans for object system navigation. Keep them separate from the range-free
/// class facts so moving a site does not invalidate the project class graph.
#[salsa::tracked(returns(ref))]
pub(crate) fn file_class_source(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> (FileClassFacts, crate::project::classes::ClassSourceSites) {
    crate::project::classes::class_source_sites(
        semantic_model(db, file),
        &parsed_tree_root(db, file),
    )
}

// Cache the first definition's focused projection for the current text and
// lexical semantics. A second position can amortize the whole-file projection.
#[salsa::tracked(returns(ref), no_eq, unsafe(non_salsa_values), lru = 16)]
fn file_class_name_source(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> OnceLock<(
    rowan::TextSize,
    Option<crate::project::classes::ClassSourceSites>,
)> {
    let _ = parsed_document(db, file);
    let _ = semantic_model(db, file);
    OnceLock::new()
}

/// Body-local callee origins, shared by repeated workspace reference requests.
#[salsa::tracked(returns(ref))]
pub(crate) fn file_body_class_lookups(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> Vec<crate::project::classes::FunctionRef> {
    crate::project::classes::class_lookups(
        semantic_model(db, file),
        &parsed_tree_root(db, file),
        true,
    )
}

// Rename confirms body callees across the workspace. Retain the overlay for
// repeated reads of a tracked file, with the same inputs as the live path.
#[salsa::tracked(returns(ref), lru = 4)]
fn class_index_for_rename(db: &dyn IncrementalDb, file: SourceFile, path: PathBuf) -> ClassIndex {
    let root = parsed_tree_root(db, file);
    crate::project::graph::build_class_index(
        db,
        Some(crate::project::graph::LiveClassFile {
            path: &path,
            facts: &file_class_source(db, file).0,
            root: &root,
            model: semantic_model(db, file),
        }),
        BodyClassLookups::Workspace,
    )
}

// Body callee confirmation is specific to a read file. Bound the number of
// retained graph overlays and keep body edits off the shared class query.
#[salsa::tracked(returns(ref), lru = 4)]
fn class_index_with_file_body(db: &dyn IncrementalDb, file: SourceFile) -> ClassIndex {
    crate::project::graph::build_class_index(db, None, BodyClassLookups::File(file))
}

#[salsa::tracked(returns(ref), lru = 4)]
fn outline_class_source(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> (FileClassFacts, crate::project::classes::ClassSourceSites) {
    crate::project::classes::class_source_sites(
        runtime_semantic_model(db, file),
        &parsed_tree_root(db, file),
    )
}

// Most outlines can borrow the workspace graph. Keep the uncommon live
// projection bounded, since each overlay owns a complete class graph.
#[salsa::tracked(returns(ref), lru = 4)]
fn outline_class_overlay(db: &dyn IncrementalDb, file: SourceFile) -> Option<ClassIndex> {
    let path = file.path(db).as_deref()?;
    let model = runtime_semantic_model(db, file);
    let root = parsed_tree_root(db, file);
    let (facts, _) = outline_class_source(db, file);
    let directory = file.execution_directory(db);
    if path.file_name().and_then(std::ffi::OsStr::to_str).is_some()
        && project_classes(db).file(path).is_some()
        && facts == file_class_defs(db, file)
        && crate::project::file_exports(model) == **lexical_file_exports(db, file)
        && crate::project::collect_source_edge_keys(&root, directory) == **source_edges(db, file)
        && crate::project::collect_top_level_events(&root, directory, model)
            == **top_level_events(db, file)
    {
        return None;
    }
    Some(crate::project::graph::build_class_index(
        db,
        Some(crate::project::graph::LiveClassFile {
            path,
            facts,
            root: &root,
            model,
        }),
        BodyClassLookups::None,
    ))
}

/// The range-free package binding reads in a file's `@eval` tags.
#[salsa::tracked(returns(ref))]
pub(crate) fn file_roxygen_eval_reads(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> Arc<crate::project::roxygen::RoxygenEvalReads> {
    Arc::new(crate::project::roxygen::file_roxygen_eval_reads(
        &parsed_tree_root(db, file),
    ))
}

/// The file's roxygen blocks grouped by the Rd topic they merge into
/// ([`crate::project::file_roxygen_topics`]), as a tracked query. Range-free
/// like [`file_class_defs`] — it turns on the documentation and the documented
/// functions' formals, not on any body — so it backdates across a body edit; a
/// rule that needs a span has the block in hand and reads it from the live tree.
#[salsa::tracked(returns(ref))]
pub fn file_roxygen_topics(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> BTreeMap<String, Vec<crate::project::TopicMember>> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::FileRoxygenTopics,
        file: Some(file),
    });
    crate::project::file_roxygen_topics(&parsed_tree_root(db, file))
}

/// Range-free names of the custom roxygen parsers registered in this file.
#[salsa::tracked(returns(ref))]
pub(crate) fn file_registered_roxygen_tags(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> BTreeSet<String> {
    if !parse_diagnostics(db, file).is_empty() {
        return BTreeSet::new();
    }
    crate::project::roxygen::registered_tags(&parsed_tree_root(db, file))
}

/// Package-local function formals and their promise-use evidence. Range-free:
/// unrelated body edits backdate, while a changed capture/forwarding contract
/// invalidates the package callers that rely on it.
#[salsa::tracked(returns(ref))]
pub fn file_promise_seeds(db: &dyn IncrementalDb, file: SourceFile) -> FilePromiseSeeds {
    db.record_query(QueryLogEntry {
        kind: QueryKind::FilePromiseSeeds,
        file: Some(file),
    });
    crate::project::file_promise_seeds(semantic_model(db, file), &parsed_tree_root(db, file))
}

/// The names of the packages attached via `library()`/`require()` in the file,
/// a projection of [`semantic_model`]'s loaded packages. A masking firewall for
/// [`external_resolution`](crate::project::external_resolution): editing a body
/// changes the model but leaves this set equal, so resolution backdates. A set
/// (not the source-ordered list) because resolution only asks whether a name
/// resolves to *some* attached package — load order affects only
/// Resolved-vs-Ambiguous, which the undefined-symbol gate does not distinguish.
#[salsa::tracked(returns(ref))]
pub fn loaded_names(db: &dyn IncrementalDb, file: SourceFile) -> BTreeSet<String> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::LoadedNames,
        file: Some(file),
    });
    let mut names: BTreeSet<String> = semantic_model(db, file)
        .loaded_packages()
        .iter()
        .map(|pkg| pkg.name.to_string())
        .collect();
    // Packages attached by the file's location (e.g. testthat for a
    // `tests/testthat/` file) count as loaded even without a `library()` call.
    if let Some(path) = file.path(db).as_deref() {
        for pkg in crate::semantic::symbols::implicit_attached_packages(path) {
            names.insert((*pkg).to_string());
        }
    }
    names
}

/// The packages an R file names ([`crate::project::file_package_references`]).
///
/// A backdating firewall like [`loaded_names`], and deliberately *not* that
/// query: `loaded_names` is top-level-only and models attachment, while this
/// asks the broader "does this file reach the package at all" — the question
/// the package-level dependency-usage fold above it is built from. Range-free
/// and `Eq`, so a body edit leaves it equal and the fold is not re-run.
#[salsa::tracked(returns(ref))]
pub fn package_references(db: &dyn IncrementalDb, file: SourceFile) -> PackageReferences {
    db.record_query(QueryLogEntry {
        kind: QueryKind::PackageReferences,
        file: Some(file),
    });
    crate::project::file_package_references(&parsed_tree_root(db, file), semantic_model(db, file))
}

/// The analysis facts a package's `DESCRIPTION` declares.
///
/// **The backdating firewall for `DESCRIPTION`.** [`DescriptionFile`] holds raw
/// text, so any edit bumps it; this projection is range-free and `Eq`, so an
/// edit that changes no fact (prose in `Description:`, a reflowed `Title:`, a
/// new `Authors@R`) compares equal and backdates — and
/// [`workspace_project`](crate::project::workspace_project) is not re-executed.
/// An edit that *does* change a fact propagates, which is the whole point.
///
/// Adding a range to [`DescriptionFacts`] would defeat this silently; a
/// consumer needing spans re-derives them from the CST instead.
#[salsa::tracked(returns(ref))]
pub fn description_facts(db: &dyn IncrementalDb, file: DescriptionFile) -> DescriptionFacts {
    db.record_query(QueryLogEntry {
        kind: QueryKind::DescriptionFacts,
        file: None,
    });
    DescriptionFacts::from_text(file.text(db))
}

/// The file's top-level `source()` edges, range-free
/// ([`crate::project::collect_source_edge_keys`]), as a tracked query. Resolves
/// relative targets against the assumed execution directory, refreshed only in
/// the write phase. Backdates when the edges are unchanged.
#[salsa::tracked(returns(ref))]
pub fn source_edges(db: &dyn IncrementalDb, file: SourceFile) -> Arc<Vec<SourceEdgeKey>> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::SourceEdges,
        file: Some(file),
    });
    let root = parsed_tree_root(db, file);
    let base_dir = file.execution_directory(db);
    Arc::new(
        crate::project::source::collect_source_edges_in(&root, base_dir, semantic_model(db, file))
            .into_iter()
            .map(|edge| edge.key())
            .collect(),
    )
}

/// Possible loading calls, including deferred bodies. This projection
/// selects programs for analysis without depending on unrelated body details.
#[salsa::tracked(returns(ref))]
pub fn source_calls(db: &dyn IncrementalDb, file: SourceFile) -> Arc<Vec<SourceEdgeKey>> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::SourceCalls,
        file: Some(file),
    });
    Arc::new(
        crate::project::source::loading_calls(
            &parsed_tree_root(db, file),
            semantic_model(db, file),
            crate::project::source::LoadingCallKind::Possible,
        )
        .map(|call| crate::project::source::source_edge(&call, file.execution_directory(db)).key())
        .collect(),
    )
}

/// Range-free source destinations, local effects, and ordered read occurrences.
#[salsa::tracked(returns(ref))]
pub fn source_program(
    db: &dyn IncrementalDb,
    file: SourceFile,
) -> Arc<crate::project::source_env::SourceProgram> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::SourceProgram,
        file: Some(file),
    });
    Arc::new(crate::project::source_env::collect_source_program(
        &parsed_tree_root(db, file),
        file.execution_directory(db),
        semantic_model(db, file),
    ))
}

/// The file's top-level execution sequence ([`collect_top_level_events`]): the
/// ordered `define`/`source-edge`/`read` events load-order resolution consumes.
/// Range-free — order is carried by `Vec` position — so it backdates across a
/// body edit exactly like [`source_edges`]: editing inside a function body
/// changes neither the order nor the names of the top-level events, so the
/// re-extracted value compares equal and the memo (and `project_graph` above it)
/// is reused.
#[salsa::tracked(returns(ref))]
pub fn top_level_events(db: &dyn IncrementalDb, file: SourceFile) -> Arc<Vec<TopLevelEvent>> {
    db.record_query(QueryLogEntry {
        kind: QueryKind::TopLevelEvents,
        file: Some(file),
    });
    let root = parsed_tree_root(db, file);
    let base_dir = file.execution_directory(db);
    Arc::new(collect_top_level_events(
        &root,
        base_dir,
        semantic_model(db, file),
    ))
}

#[salsa::db]
pub struct IncrementalDatabase {
    storage: salsa::Storage<Self>,
    query_log: Arc<Mutex<Vec<QueryLogEntry>>>,
    /// Whether executed queries are recorded into
    /// [`query_log`](Self::query_log). Off until the first
    /// [`clear_query_log`](Self::clear_query_log) opens an observation window,
    /// so the long-running language server (which never reads the log) does not
    /// accumulate an entry per executed query for the whole session. Shared
    /// across clones.
    query_log_enabled: Arc<std::sync::atomic::AtomicBool>,
    /// Normalized-path → input index plus the [`FileId`] allocator, so repeated
    /// edits to the same path (under any equivalent spelling) reuse the same
    /// `SourceFile` input — and thus its cached queries — instead of creating a
    /// fresh one each time. Seeds the cross-file project graph (Phase B).
    source_map: Arc<Mutex<FileSourceMap>>,
    /// Previous parse per file, the base for incremental reparse in
    /// [`parsed_document`]. Outside salsa: a pure performance hint that never
    /// changes query *outputs* (see [`PrevParse`]). Shared across clones.
    reparse_cache: Arc<Mutex<HashMap<SourceFile, Arc<PrevParse>>>>,
    /// Precise per-change edits staged for a file's *next* parse, threaded from
    /// the LSP `didChange` (Stage B). Consumed and cleared by [`parsed_document`],
    /// which prefers them over the whole-text [`diff_edit`]. Outside salsa, a pure
    /// perf hint like [`reparse_cache`](Self::reparse_cache): a
    /// [`reparse_edits`] result is byte-identical to a full parse (the
    /// `== target` guard rejects any stale/misaligned sequence), so this never
    /// changes query outputs. Shared across clones.
    pending_edits: Arc<Mutex<HashMap<SourceFile, Vec<Edit>>>>,
    /// Count of parses that reused the previous tree (incremental reparse hits),
    /// for tests and metrics. Shared across clones.
    reparse_hits: Arc<AtomicU64>,
    /// Subset of `reparse_hits` served by the precise multi-edit path
    /// ([`reparse_edits`]) rather than the whole-text [`diff_edit`]. For tests and
    /// metrics. Shared across clones.
    precise_reparse_hits: Arc<AtomicU64>,
    /// Per-directory memo for the package-wide roxygen markdown default,
    /// consulted when [`upsert_file`](Self::upsert_file) creates an input.
    /// Dropped (and re-derived) wholesale by
    /// [`refresh_roxygen_markdown`](Self::refresh_roxygen_markdown) on
    /// `DESCRIPTION` events. Outside salsa: a disk-read memo, never a query
    /// output. Shared across clones.
    markdown_resolver: Arc<Mutex<crate::project::description::MarkdownDefaultResolver>>,
    /// Package root → its [`DescriptionFile`] input, so re-reading the same
    /// root reuses one input (and its cached facts) instead of minting a
    /// duplicate. The DCF counterpart of [`source_map`](Self::source_map).
    /// Shared across clones.
    description_map: Arc<Mutex<HashMap<PathBuf, DescriptionFile>>>,
}

impl Default for IncrementalDatabase {
    fn default() -> Self {
        let db = Self {
            storage: salsa::Storage::new(None),
            query_log: Arc::new(Mutex::new(Vec::new())),
            query_log_enabled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            source_map: Arc::new(Mutex::new(FileSourceMap::default())),
            reparse_cache: Arc::new(Mutex::new(HashMap::new())),
            pending_edits: Arc::new(Mutex::new(HashMap::new())),
            reparse_hits: Arc::new(AtomicU64::new(0)),
            precise_reparse_hits: Arc::new(AtomicU64::new(0)),
            markdown_resolver: Arc::new(Mutex::new(
                crate::project::description::MarkdownDefaultResolver::new(),
            )),
            description_map: Arc::new(Mutex::new(HashMap::new())),
        };
        // A query that sees an empty index must invalidate on the first harvest.
        // Looking up a missing singleton would record no salsa dependency.
        let _ = LibraryIndex::builder(
            Arc::new(IndexedProvider::empty()),
            Arc::new(RemoteExports::new()),
        )
        .durability(Durability::HIGH)
        .new(&db);
        // Record dependencies even when the first workspace or package
        // metadata has yet to arrive.
        let _ = Descriptions::builder(Vec::new())
            .durability(Durability::MEDIUM)
            .new(&db);
        let _ = Workspace::builder(Vec::new(), Vec::new())
            .durability(Durability::MEDIUM)
            .new(&db);
        let _ = PackageGraph::builder(Vec::new())
            .durability(Durability::MEDIUM)
            .new(&db);
        db
    }
}

/// Cloning yields a second handle onto the *same* salsa storage (a cheap
/// `Arc`-bump of the shared `Zalsa`, plus the shared path→input map and query
/// log). This is how the language server runs read-only queries off the lint
/// thread: the owner mints a short-lived clone, hands it to a worker, and the
/// clone is dropped promptly. Salsa is single-writer — a clone outstanding when
/// the owner performs a write blocks that write until the clone drops (and trips
/// `salsa::Cancelled` in any read still in flight), so clones must never be held
/// across a write or parked long-term.
impl Clone for IncrementalDatabase {
    fn clone(&self) -> Self {
        Self {
            storage: self.storage.clone(),
            query_log: Arc::clone(&self.query_log),
            query_log_enabled: Arc::clone(&self.query_log_enabled),
            source_map: Arc::clone(&self.source_map),
            reparse_cache: Arc::clone(&self.reparse_cache),
            pending_edits: Arc::clone(&self.pending_edits),
            reparse_hits: Arc::clone(&self.reparse_hits),
            precise_reparse_hits: Arc::clone(&self.precise_reparse_hits),
            markdown_resolver: Arc::clone(&self.markdown_resolver),
            description_map: Arc::clone(&self.description_map),
        }
    }
}

impl std::fmt::Debug for IncrementalDatabase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IncrementalDatabase")
            .finish_non_exhaustive()
    }
}

impl IncrementalDatabase {
    /// Track an in-memory document with no on-disk path. It gets a fresh
    /// [`FileId`] and a `None` path, so it never aliases another file and never
    /// participates in path-based cross-file resolution. Used by tests and
    /// one-shot single-file checks; the LSP/CLI use
    /// [`upsert_file`](Self::upsert_file) with the real path.
    pub fn add_file(&self, text: impl Into<Arc<str>>) -> SourceFile {
        let id = self
            .source_map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .alloc_id();
        SourceFile::new(self, id, None, text.into(), false, None, None)
    }

    pub fn set_file_text(&mut self, file: SourceFile, text: impl Into<Arc<str>>) {
        file.set_text(self).to(text.into());
    }

    pub fn set_s7_floor(&mut self, file: SourceFile, floor: Option<crate::config::CompatVersion>) {
        if file.s7_floor(self) != &floor {
            file.set_s7_floor(self).to(floor);
        }
    }

    /// Set `file`'s package-wide roxygen markdown default, **skipped when
    /// unchanged** (a salsa input always bumps its revision on a `set_*`, and
    /// this is re-derived wholesale on `DESCRIPTION` events). Returns whether
    /// the flag actually changed.
    pub fn set_roxygen_markdown(&mut self, file: SourceFile, markdown: bool) -> bool {
        if *file.roxygen_markdown(self) == markdown {
            return false;
        }
        file.set_roxygen_markdown(self).to(markdown);
        true
    }

    /// Re-resolve the roxygen markdown default for every path-tracked file
    /// from disk (dropping the per-directory memo first) and update the
    /// changed inputs. Called on `DESCRIPTION`/`man/roxygen/meta.R` watcher
    /// events; an unchanged resolution writes nothing, so the common case (a
    /// `DESCRIPTION` edit that leaves the Markdown default unchanged) invalidates no parse.
    /// Returns whether any file's flag changed.
    pub fn refresh_roxygen_markdown(&mut self) -> bool {
        *self
            .markdown_resolver
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            crate::project::description::MarkdownDefaultResolver::new();
        let tracked: Vec<SourceFile> = self
            .source_map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_path
            .values()
            .copied()
            .collect();
        let mut changed = false;
        for file in tracked {
            let Some(path) = file.path(self).clone() else {
                continue;
            };
            let markdown = self
                .markdown_resolver
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .resolve(&path);
            changed |= self.set_roxygen_markdown(file, markdown);
        }
        changed
    }

    fn install_library_index(&mut self) -> LibraryIndex {
        let index = LibraryIndex::get(self);
        if !*index.installed(self) {
            index.set_installed(self).to(true);
        }
        index
    }

    /// Install (or replace) the harvested package index in the [`LibraryIndex`]
    /// singleton's `data` field, at `Durability::HIGH`. The sole writer (CLI
    /// setup, the LSP lint thread) calls this; never a read snapshot. Leaves the
    /// `remote` sidecar field untouched. Returns the singleton input handle.
    pub fn set_library_index(&mut self, indexed: impl Into<Arc<IndexedProvider>>) -> LibraryIndex {
        let index = self.install_library_index();
        index
            .set_data(self)
            .with_durability(Durability::HIGH)
            .to(indexed.into());
        index
    }

    /// Install (or replace) the downloadable names-only CRAN sidecar in the
    /// [`LibraryIndex`] singleton's `remote` field, at `Durability::HIGH`. Leaves
    /// the harvested `data` field untouched. The sole writer (the LSP lint
    /// thread) calls this; never a read snapshot.
    pub fn set_remote_exports(&mut self, remote: RemoteExports) -> LibraryIndex {
        let index = self.install_library_index();
        index
            .set_remote(self)
            .with_durability(Durability::HIGH)
            .to(Arc::new(remote));
        index
    }

    /// The [`LibraryIndex`] singleton, if one has been installed. Read-only.
    pub fn library_index(&self) -> Option<LibraryIndex> {
        let index = LibraryIndex::get(self);
        index.installed(self).then_some(index)
    }

    /// Install (or update) the explicit workspace file-set as the [`Workspace`]
    /// singleton, at `Durability::MEDIUM`. `members` are sorted by [`FileId`] for
    /// a stable key; the write is **skipped when the set is unchanged**, because a
    /// salsa input always bumps its revision on a `set_*` and re-seeding an
    /// identical membership on each lint would needlessly invalidate
    /// [`workspace_project`](crate::project::workspace_project). The sole writer
    /// (CLI setup, the LSP lint thread) calls this; never a read snapshot.
    pub fn set_workspace_members(
        &mut self,
        mut members: Vec<SourceFile>,
        roots: Vec<PathBuf>,
    ) -> Workspace {
        members.sort_by_key(|file| file.id(self));
        members.dedup();
        let mut changed = true;
        let ws = match Workspace::try_get(self) {
            Some(ws) => {
                changed = false;
                if ws.members(self) != &members {
                    ws.set_members(self)
                        .with_durability(Durability::MEDIUM)
                        .to(members);
                    changed = true;
                }
                if ws.roots(self) != &roots {
                    ws.set_roots(self)
                        .with_durability(Durability::MEDIUM)
                        .to(roots);
                    changed = true;
                }
                ws
            }
            None => {
                let ws = Workspace::new(self, members.clone(), roots.clone());
                // Creation lands at default durability; re-set at MEDIUM so the
                // first edit after seeding also skips revalidating the file-set.
                ws.set_members(self)
                    .with_durability(Durability::MEDIUM)
                    .to(members);
                ws.set_roots(self)
                    .with_durability(Durability::MEDIUM)
                    .to(roots);
                ws
            }
        };
        // Keep the disk-derived package metadata in lockstep with membership, so
        // `workspace_project` always sees a `PackageGraph` consistent with the
        // members it derives from (no stale-root window). Skipped when nothing
        // changed: the graph already matches this membership, and re-running
        // discovery would also clobber metadata a test seeded through
        // [`set_package_metadata`](Self::set_package_metadata) for synthetic
        // roots that exist only in salsa.
        if changed {
            self.refresh_package_graph();
        }
        ws
    }

    /// Re-read the workspace members' package metadata (NAMESPACE texts,
    /// expected-source sets, package roots) from disk and install it as the
    /// [`PackageGraph`] singleton, at `Durability::MEDIUM`. The **sole disk
    /// reader** behind `workspace_project`: [`set_workspace_members`] calls it on
    /// every membership change, and a future `didChangeWatchedFiles` watcher calls
    /// it directly to pick up a NAMESPACE/DESCRIPTION/`R/` edit without touching
    /// membership. The write is **skipped when the metadata is unchanged**, since
    /// a salsa input always bumps its revision on a `set_*`; the return value
    /// reports whether anything was actually written, so a caller can skip a
    /// re-lint that would find nothing new.
    pub fn refresh_package_graph(&mut self) -> bool {
        let member_paths: Vec<PathBuf> = Workspace::try_get(self)
            .map(|ws| {
                ws.members(self)
                    .iter()
                    .filter_map(|file| file.path(self).clone())
                    .collect()
            })
            .unwrap_or_default();
        let packages = discover_packages(&member_paths);
        // Upsert the DESCRIPTION texts **before** writing the graph: the graph's
        // `PackageInfo`s name roots that `workspace_project` resolves to these
        // handles, so writing it first would open a window where it points at
        // stale bytes.
        let mut wrote = self.refresh_execution_directories();
        wrote |= self.refresh_descriptions(packages.iter().map(|p| p.root.clone()));
        match PackageGraph::try_get(self) {
            Some(graph) => {
                if graph.packages(self) != &packages {
                    graph
                        .set_packages(self)
                        .with_durability(Durability::MEDIUM)
                        .to(packages);
                    wrote = true;
                }
            }
            None => {
                let graph = PackageGraph::new(self, packages.clone());
                // Creation lands at default durability; re-set at MEDIUM so the
                // first edit after seeding also skips revalidating the metadata.
                graph
                    .set_packages(self)
                    .with_durability(Durability::MEDIUM)
                    .to(packages);
                wrote = true;
            }
        }
        wrote
    }

    /// Re-discover script working directories after root markers change. Skip
    /// equal inputs so a config content edit does not rebuild the source graph.
    pub fn refresh_execution_directories(&mut self) -> bool {
        let files: Vec<SourceFile> = self
            .source_map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_path
            .values()
            .copied()
            .collect();
        let mut directories = HashMap::new();
        let mut changed = false;
        for file in files {
            let Some(path) = file.path(self).as_deref() else {
                continue;
            };
            let path = normalize_path(path);
            let parent = path.parent().unwrap_or(&path).to_path_buf();
            let directory = directories
                .entry(parent)
                .or_insert_with(|| crate::project::source_context::discover_execution_root(&path));
            if file.execution_root(self) != &*directory {
                file.set_execution_root(self)
                    .with_durability(Durability::MEDIUM)
                    .to(directory.clone());
                changed = true;
            }
        }
        self.source_map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .execution_roots = directories;
        changed
    }

    /// Re-read each root's `DESCRIPTION` from disk into its [`DescriptionFile`]
    /// input, and install the handle set as the [`Descriptions`] singleton at
    /// `Durability::MEDIUM`.
    ///
    /// Each text write is **skipped when unchanged** — a salsa input always
    /// bumps its revision — so a `didChangeWatchedFiles` event for a
    /// touched-but-unedited `DESCRIPTION` invalidates nothing at all.
    pub fn refresh_descriptions(&mut self, roots: impl IntoIterator<Item = PathBuf>) -> bool {
        let mut wrote = false;
        let mut files: Vec<DescriptionFile> = roots
            .into_iter()
            .map(|root| {
                let text = std::fs::read_to_string(root.join("DESCRIPTION")).unwrap_or_default();
                let (file, changed) = self.upsert_description(&root, text);
                wrote |= changed;
                file
            })
            .collect();
        files.sort_by(|a, b| a.root(self).cmp(b.root(self)));
        files.dedup();

        match Descriptions::try_get(self) {
            Some(set) => {
                if set.files(self) != &files {
                    set.set_files(self)
                        .with_durability(Durability::MEDIUM)
                        .to(files);
                    wrote = true;
                }
            }
            None => {
                let set = Descriptions::new(self, files.clone());
                // Creation lands at default durability; re-set at MEDIUM so the
                // first edit after seeding also skips revalidating the set.
                set.set_files(self)
                    .with_durability(Durability::MEDIUM)
                    .to(files);
                wrote = true;
            }
        }
        wrote
    }

    /// Install the workspace's package metadata directly, bypassing disk
    /// discovery — how a test seeds a synthetic package root that exists only
    /// in salsa. Production callers use
    /// [`refresh_package_graph`](Self::refresh_package_graph), the disk reader.
    ///
    /// Ordering contract: call this *after*
    /// [`set_workspace_members`](Self::set_workspace_members). A membership
    /// *change* re-runs disk discovery, which finds nothing at a synthetic
    /// root and would replace this metadata with an empty graph. (A re-seed of
    /// an unchanged membership skips discovery and leaves it intact.) This
    /// also bypasses [`refresh_descriptions`](Self::refresh_descriptions), so
    /// a test needing `DescriptionFacts` seeds them separately via
    /// [`upsert_description`](Self::upsert_description).
    pub fn set_package_metadata(&mut self, packages: Vec<PackageInfo>) {
        let graph = match PackageGraph::try_get(self) {
            Some(graph) => graph,
            None => PackageGraph::new(self, Vec::new()),
        };
        graph
            .set_packages(self)
            .with_durability(Durability::MEDIUM)
            .to(packages);
    }

    /// Re-read one root's `DESCRIPTION` from disk. Returns whether the tracked
    /// text actually changed — the caller's cue to re-lint, so a touched but
    /// unedited file costs nothing.
    ///
    /// Only valid for a root already tracked (see
    /// [`lookup_description`](Self::lookup_description)); a *new* `DESCRIPTION`
    /// reshapes package roots and needs the full
    /// [`refresh_package_graph`](Self::refresh_package_graph).
    pub fn refresh_description(&mut self, root: &Path) -> bool {
        let text = std::fs::read_to_string(root.join("DESCRIPTION")).unwrap_or_default();
        self.upsert_description(root, text).1
    }

    /// Insert or update the [`DescriptionFile`] input for `root`, reusing the
    /// existing input so its cached [`description_facts`] survive. Skips the
    /// write when the text is unchanged.
    pub fn upsert_description(
        &mut self,
        root: &Path,
        text: impl Into<Arc<str>>,
    ) -> (DescriptionFile, bool) {
        let text = text.into();
        let existing = self
            .description_map
            .lock()
            .expect("description map mutex poisoned")
            .get(root)
            .copied();
        match existing {
            Some(file) => {
                if text_is(file.text(self), &text) {
                    return (file, false);
                }
                file.set_text(self)
                    .with_durability(Durability::MEDIUM)
                    .to(text);
                (file, true)
            }
            None => {
                let file = DescriptionFile::new(self, root.to_path_buf(), text.clone());
                // Creation lands at default durability; re-set at MEDIUM so an
                // R-file keystroke (a LOW write) skips revalidating the facts.
                file.set_text(self)
                    .with_durability(Durability::MEDIUM)
                    .to(text);
                self.description_map
                    .lock()
                    .expect("description map mutex poisoned")
                    .insert(root.to_path_buf(), file);
                (file, true)
            }
        }
    }

    /// The tracked `DESCRIPTION` for `root`, if one has been seeded. Read-only,
    /// so it is safe on a shared clone.
    pub fn lookup_description(&self, root: &Path) -> Option<DescriptionFile> {
        self.description_map
            .lock()
            .expect("description map mutex poisoned")
            .get(root)
            .copied()
    }

    /// The [`Workspace`] singleton, if one has been seeded. Read-only.
    pub fn workspace(&self) -> Option<Workspace> {
        Workspace::try_get(self).filter(|workspace| {
            !workspace.members(self).is_empty() || !workspace.roots(self).is_empty()
        })
    }

    /// The harvested package index payload, if installed. A cheap `Arc` clone.
    pub fn library_data(&self) -> Option<Arc<IndexedProvider>> {
        self.library_index().map(|index| index.data(self).clone())
    }

    /// The downloadable names-only CRAN sidecar payload, if installed. A cheap
    /// `Arc` clone (empty when nothing has been fetched).
    pub fn remote_exports(&self) -> Option<Arc<RemoteExports>> {
        self.library_index().map(|index| index.remote(self).clone())
    }

    /// Insert or update the input for `path`, reusing the existing `SourceFile`
    /// when one is already tracked. The hot path for editor buffers: a keystroke
    /// updates the text of an existing input so unchanged downstream queries stay
    /// cached.
    pub fn upsert_file(&mut self, path: &Path, text: impl Into<Arc<str>>) -> SourceFile {
        let key = normalize_path(path);
        let text = text.into();
        let existing = self
            .source_map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_path
            .get(&key)
            .copied();
        match existing {
            Some(file) => {
                // Skip the write when the text is unchanged: setting an input
                // unconditionally bumps the revision and would re-run every
                // downstream query (a sibling file re-read on each keystroke).
                if !text_is(file.text(self), &text) {
                    file.set_text(self).to(text);
                }
                file
            }
            None => {
                let id = self
                    .source_map
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .alloc_id();
                // Resolve the package-wide roxygen markdown default once, at
                // creation (memoized per directory); keystrokes never re-resolve
                // it, and `DESCRIPTION` watcher events refresh it wholesale via
                // [`refresh_roxygen_markdown`](Self::refresh_roxygen_markdown).
                let markdown = self
                    .markdown_resolver
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .resolve(path);
                // Preserve the caller's spelling; the source graph matches
                // targets through normalized aliases of its member paths.
                let directory = {
                    let mut map = self
                        .source_map
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    map.execution_roots
                        .entry(key.parent().unwrap_or(&key).to_path_buf())
                        .or_insert_with(|| {
                            crate::project::source_context::discover_execution_root(&key)
                        })
                        .clone()
                };
                let file = SourceFile::new(
                    self,
                    id,
                    Some(path.to_path_buf()),
                    text,
                    markdown,
                    directory,
                    None,
                );
                self.source_map
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .by_path
                    .insert(key, file);
                file
            }
        }
    }

    /// The `SourceFile` input currently tracked for `path`, if any. Read-only:
    /// unlike [`upsert_file`](Self::upsert_file) it never inserts, so it is safe
    /// to call on a shared clone (the language server's read path uses it to find
    /// the cached parse for the buffer under the cursor).
    pub fn lookup_file(&self, path: &Path) -> Option<SourceFile> {
        self.source_map
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .by_path
            .get(&normalize_path(path))
            .copied()
    }

    /// The text currently tracked for `file`.
    pub fn file_text(&self, file: SourceFile) -> &str {
        file.text(self)
    }

    /// The path `file` is tracked under, or `None` for an in-memory document.
    pub fn file_path(&self, file: SourceFile) -> Option<&Path> {
        file.path(self).as_deref()
    }

    /// Parse diagnostics for `file` (empty when it parses cleanly).
    pub fn parse_diagnostics(&self, file: SourceFile) -> &[ParseDiagnosticData] {
        parse_diagnostics(self, file)
    }

    /// A fresh `SyntaxNode` over the cached parse tree.
    pub fn parsed_tree(&self, file: SourceFile) -> SyntaxNode {
        parsed_tree_root(self, file)
    }

    /// The cached [`LineIndex`] for `file`.
    pub fn line_index(&self, file: SourceFile) -> &LineIndex {
        line_index(self, file)
    }

    /// The cached per-file semantic model.
    pub fn semantic_model(&self, file: SourceFile) -> &SemanticModel {
        semantic_model(self, file)
    }

    pub fn runtime_semantic_model(&self, file: SourceFile) -> &SemanticModel {
        runtime_semantic_model(self, file)
    }

    /// The cached per-file control-flow graph.
    pub fn control_flow(&self, file: SourceFile) -> &FileControlFlow {
        control_flow(self, file)
    }

    /// Start (or restart) a query-log observation window: clear the log and
    /// enable recording. Recording is off until the first call, so a caller
    /// that never observes the log (the language server) pays no memory for it.
    pub fn clear_query_log(&self) {
        self.query_log_enabled.store(true, Ordering::Relaxed);
        self.query_log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    pub fn query_log(&self) -> Vec<QueryLogEntry> {
        self.query_log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Number of parses served by an incremental reparse (reused the previous
    /// tree) since construction. For tests and metrics.
    pub fn reparse_hits(&self) -> u64 {
        self.reparse_hits.load(Ordering::Relaxed)
    }

    /// Subset of [`reparse_hits`](Self::reparse_hits) served by the precise
    /// multi-edit path (threaded LSP edits) rather than the whole-text
    /// [`diff_edit`]. For tests and metrics.
    pub fn precise_reparse_hits(&self) -> u64 {
        self.precise_reparse_hits.load(Ordering::Relaxed)
    }

    /// Stage the precise per-change `edits` for `file`'s next parse (Stage B).
    /// The lint thread calls this after a text-changing `upsert_file`, just
    /// before the parse those edits describe is forced.
    pub fn stage_edits(&self, file: SourceFile, edits: Vec<Edit>) {
        IncrementalDb::stage_edits(self, file, edits);
    }

    /// Mint a read-only [`Analysis`] snapshot: a short-lived db clone wrapped so
    /// callers can only *read*. Drop it promptly --- an outstanding clone blocks
    /// the next write (salsa is single-writer; see the [`Clone`] impl).
    pub fn snapshot(&self) -> Analysis {
        Analysis(self.clone())
    }
}

/// A read-only handle onto the incremental database, à la rust-analyzer's
/// `Analysis` (vs. its writer `AnalysisHost`). Wraps a short-lived clone of the
/// lint thread's [`IncrementalDatabase`] and exposes *only* read queries, so a
/// read job cannot call `upsert_file` / salsa setters --- the single-writer
/// invariant is encoded in the type system rather than left to convention.
///
/// Handed to the language server's read jobs and the cross-file read-phase
/// ([`analyze_prepared`](crate::linter::check::analyze_prepared)); the
/// `&mut`-capable [`IncrementalDatabase`] stays private to the lint worker.
/// The scope-aware resolution of a cross-file binding: the workspace partition a
/// top-level name actually belongs to, as opposed to the global name-keyed view
/// of [`Analysis::workspace_def_sites`]/[`Analysis::workspace_read_sites`].
///
/// Produced by [`Analysis::cross_file_binding`] for a `(def_file, name)` pair.
/// Span-free (paths only); consumers recover spans per file via
/// [`Analysis::def_range_in`]/[`Analysis::read_ranges_in`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CrossFileBinding {
    /// Member files whose top-level definition of the name aliases `def_file`'s
    /// — `def_file` itself plus the files sharing its flat-namespace component
    /// (package siblings, or `source()`-connected scripts) that also define it.
    pub cohort: Vec<PathBuf>,
    /// Member files that can see `def_file`, free-read the name, and do not
    /// shadow it with their own top-level definition — the reads that bind to
    /// `def_file`'s definition.
    pub readers: Vec<PathBuf>,
    /// The name is defined by more than one file in `def_file`'s component
    /// (`cohort.len() > 1`). In R's flat per-component namespace these are
    /// aliases of one slot (a redefinition). References over-reports the whole
    /// cohort on this; rename is sound as a rename-all *unless* the picture is
    /// incomplete (see `cohort_incomplete`).
    pub conflict: bool,
    /// A multi-def cohort whose package picture is *incomplete* — an unanalyzed
    /// or dropped (parse-error) `R/*.[RrSsQq]` member could define or read the
    /// name, so renaming the visible aliases would half-rewrite the flat
    /// namespace. A sound rename refuses; references still over-reports.
    pub cohort_incomplete: bool,
    /// A dynamic `source()` whose reachable scope includes a free-reader of the
    /// name. The dynamic edge could load `def_file` (or a competing def) at
    /// runtime, so that reader's read of the name might bind to — or be diverted
    /// from — this definition, a site we cannot rewrite or skip soundly. Scoped
    /// to *this name*: a dynamic source no file reading the name can reach is
    /// irrelevant and does not block the rename. A sound rename refuses.
    pub dynamic_source_risk: bool,
    /// Source environment or member reads that the bare-name rename cannot
    /// rewrite completely. A sound rename refuses.
    pub source_environment_risk: bool,
}

pub struct Analysis(IncrementalDatabase);

impl Analysis {
    pub(crate) fn pending_write_cancelled(&self) -> bool {
        salsa::Cancelled::catch(std::panic::AssertUnwindSafe(|| {
            salsa::Database::unwind_if_revision_cancelled(&self.0);
        }))
        .is_err_and(|reason| matches!(reason, salsa::Cancelled::PendingWrite))
    }

    pub(crate) fn semantic_model_in(&self, path: &Path, root: &SyntaxNode) -> SemanticModel {
        let file = self.lookup_file(path);
        let floor = file.and_then(|file| file.s7_floor(&self.0).as_ref());
        semantic_model_in(&self.0, file, Some(path), root, floor)
    }

    pub(crate) fn semantic_model_in_with_floor(
        &self,
        path: &Path,
        root: &SyntaxNode,
        floor: Option<&crate::config::CompatVersion>,
    ) -> SemanticModel {
        semantic_model_in(&self.0, self.lookup_file(path), Some(path), root, floor)
    }
    /// Borrow the cached lexical model when the live inputs match those of
    /// the tracked query, including the path used to resolve package context.
    pub(crate) fn tracked_semantic_model_for_tree(
        &self,
        path: &Path,
        root: &SyntaxNode,
        floor: Option<&crate::config::CompatVersion>,
    ) -> Option<&SemanticModel> {
        let file = self.lookup_file(path)?;
        if self.file_path(file) != Some(path) || file.s7_floor(&self.0).as_ref() != floor {
            return None;
        }
        let tracked = &*parsed_document(&self.0, file).green;
        let live = root.green();
        (std::ptr::eq(live, tracked) || live == tracked).then(|| self.semantic_model(file))
    }

    /// The `SourceFile` input currently tracked for `path`, if any.
    pub fn lookup_file(&self, path: &Path) -> Option<SourceFile> {
        self.0.lookup_file(path)
    }

    /// The text currently tracked for `file`.
    pub fn file_text(&self, file: SourceFile) -> &str {
        self.0.file_text(file)
    }

    pub(crate) fn file_text_arc(&self, file: SourceFile) -> Arc<str> {
        Arc::clone(file.text(&self.0))
    }

    /// Whether `file`'s tracked text is exactly `text` — the staleness gate the
    /// read path opens with, deciding whether the cached parse still describes
    /// the buffer under the cursor.
    ///
    /// Takes the buffer's shared handle rather than a `&str` so the common case
    /// (the lint thread upserted this very allocation) answers by pointer. See
    /// [`text_is`] for why the content compare stays behind it.
    pub fn file_text_is(&self, file: SourceFile, text: &Arc<str>) -> bool {
        text_is(file.text(&self.0), text)
    }

    /// The package-wide roxygen markdown default tracked for `file`.
    pub fn roxygen_markdown(&self, file: SourceFile) -> bool {
        *file.roxygen_markdown(&self.0)
    }

    /// The path `file` is tracked under, or `None` for an in-memory document.
    pub fn file_path(&self, file: SourceFile) -> Option<&Path> {
        self.0.file_path(file)
    }

    /// Parse diagnostics for `file` (empty when it parses cleanly).
    pub fn parse_diagnostics(&self, file: SourceFile) -> &[ParseDiagnosticData] {
        self.0.parse_diagnostics(file)
    }

    /// A fresh `SyntaxNode` over the cached parse tree.
    pub fn parsed_tree(&self, file: SourceFile) -> SyntaxNode {
        self.0.parsed_tree(file)
    }

    /// The cached [`LineIndex`] for `file` (newline + wide-char tables).
    pub fn line_index(&self, file: SourceFile) -> &LineIndex {
        self.0.line_index(file)
    }

    /// The cached per-file semantic model.
    pub fn semantic_model(&self, file: SourceFile) -> &SemanticModel {
        self.0.semantic_model(file)
    }

    pub fn runtime_semantic_model(&self, file: SourceFile) -> &SemanticModel {
        self.0.runtime_semantic_model(file)
    }

    /// The cached per-file control-flow graph.
    pub fn control_flow(&self, file: SourceFile) -> &FileControlFlow {
        self.0.control_flow(file)
    }

    /// The definition span of the top-level binding named `name` in `file`, read
    /// from the *fresh* semantic model so the range always indexes the current
    /// text (never a stale memo). Mirrors the def-site filter of
    /// [`crate::project::file_def_sites`] — this is how a consumer recovers the
    /// actual span the range-free
    /// [`project_defs`](crate::project::project_defs) aggregate omits. Returns the
    /// first matching top-level binding.
    pub fn def_range_in(&self, file: SourceFile, name: &str) -> Option<TextRange> {
        let model = self.0.semantic_model(file);
        model
            .bindings()
            .iter()
            .find(|binding| {
                matches!(binding.kind, BindingKind::Local | BindingKind::Implicit)
                    && model.scope(binding.scope).kind == ScopeKind::File
                    && binding.name.as_str() == name
            })
            .map(|binding| binding.def_range)
    }

    /// The top-level definition sites for `name` across the workspace, as
    /// `(member path, def span)`. Empty when no workspace is seeded or `name`
    /// matches no top-level binding. The first consumer of
    /// [`project_defs`](crate::project::project_defs): it supplies the
    /// range-free `(path, kind)` set, and each span is recovered per site via
    /// [`def_range_in`](Self::def_range_in) so it indexes that file's *current*
    /// text. Backs cross-file go-to-definition. A pure read — the caller wraps
    /// it in [`salsa::Cancelled::catch`] (as hover wraps its read).
    pub fn workspace_def_sites(&self, name: &str) -> Vec<(PathBuf, TextRange)> {
        if self.0.workspace().is_none() {
            return Vec::new();
        }
        let index = project_defs(&self.0);
        let Some(sites) = index.by_name.get(name) else {
            return Vec::new();
        };
        sites
            .iter()
            .filter_map(|(path, _kind)| {
                let file = self.0.lookup_file(path)?;
                Some((path.clone(), self.def_range_in(file, name)?))
            })
            .collect()
    }

    /// Every top-level workspace definition whose name satisfies `matches`, as
    /// `(name, kind, member path, def span)`. The fuzzy, all-names generalization
    /// of [`workspace_def_sites`](Self::workspace_def_sites): it scans the whole
    /// [`project_defs`](crate::project::project_defs) index rather than a single
    /// key, then recovers each span per site via
    /// [`def_range_in`](Self::def_range_in) so it indexes that file's *current*
    /// text. Empty when no workspace is seeded. Backs `workspace/symbol`. A pure
    /// read — the caller wraps it in [`salsa::Cancelled::catch`].
    ///
    /// Names are filtered *before* the per-site span recovery so a short or empty
    /// query never forces a semantic-model read for every symbol in the workspace.
    pub fn workspace_symbols(
        &self,
        matches: impl Fn(&str) -> bool,
    ) -> Vec<(String, DefKind, PathBuf, TextRange)> {
        if self.0.workspace().is_none() {
            return Vec::new();
        }
        let index = project_defs(&self.0);
        index
            .by_name
            .iter()
            .filter(|(name, _)| matches(name))
            .flat_map(|(name, sites)| sites.iter().map(move |site| (name, site)))
            .filter_map(|(name, (path, kind))| {
                let file = self.0.lookup_file(path)?;
                Some((
                    name.clone(),
                    *kind,
                    path.clone(),
                    self.def_range_in(file, name)?,
                ))
            })
            .collect()
    }

    /// The shared, identity-based class graph for this snapshot.
    pub(crate) fn namespace_sources(&self) -> &[(PathBuf, String)] {
        &crate::project::graph::workspace_project(&self.0).namespaces
    }

    pub fn class_index(&self) -> ClassIndex {
        self.class_index_ref().clone()
    }

    pub(crate) fn class_index_ref(&self) -> &ClassIndex {
        project_classes(&self.0)
    }

    pub(crate) fn workspace_object_symbols(
        &self,
    ) -> &BTreeMap<PathBuf, Arc<crate::lsp::WorkspaceObjectFile>> {
        crate::lsp::workspace_object_symbols(&self.0)
    }

    pub(crate) fn tracked_class_source(
        &self,
        path: &Path,
        root: &SyntaxNode,
        model: &SemanticModel,
        name_offset: Option<rowan::TextSize>,
    ) -> Option<(&FileClassFacts, &crate::project::classes::ClassSourceSites)> {
        let file = self.lookup_file(path)?;
        let tracked = &*parsed_document(&self.0, file).green;
        if !std::ptr::eq(root.green(), tracked) && root.green() != tracked {
            return None;
        }
        let lexical = semantic_model(&self.0, file);
        if model.s7_version != lexical.s7_version {
            return None;
        }
        if let Some(offset) = name_offset {
            let (first, sites) = file_class_name_source(&self.0, file).get_or_init(|| {
                let sites =
                    crate::project::classes::class_source_sites_for_name(lexical, root, offset)
                        .map(|(_, sites)| sites);
                (offset, sites)
            });
            if offset == *first {
                return Some((file_class_defs(&self.0, file), sites.as_ref()?));
            }
        }
        Some((
            file_class_defs(&self.0, file),
            &file_class_source(&self.0, file).1,
        ))
    }

    pub(crate) fn tracked_outline_source(
        &self,
        path: &Path,
        root: &SyntaxNode,
        model: &SemanticModel,
    ) -> Option<(
        SourceFile,
        &(FileClassFacts, crate::project::classes::ClassSourceSites),
    )> {
        let file = self.lookup_file(path)?;
        let tracked = &*parsed_document(&self.0, file).green;
        if (std::ptr::eq(root.green(), tracked) || root.green() == tracked)
            && std::ptr::eq(model, runtime_semantic_model(&self.0, file))
        {
            Some((file, outline_class_source(&self.0, file)))
        } else {
            None
        }
    }

    pub(crate) fn outline_class_index(&self, file: SourceFile) -> &ClassIndex {
        outline_class_overlay(&self.0, file)
            .as_ref()
            .unwrap_or_else(|| self.class_index_ref())
    }

    /// Only reuse the projection for the exact tracked model and tree. An editor
    /// buffer can be ahead of the database or resolve a different S7 floor.
    fn tracked_class_read_file(
        &self,
        path: &Path,
        root: &SyntaxNode,
        model: &SemanticModel,
    ) -> Option<SourceFile> {
        let file = self.lookup_file(path)?;
        let tracked = &*parsed_document(&self.0, file).green;
        (std::ptr::eq(model, semantic_model(&self.0, file))
            && (std::ptr::eq(root.green(), tracked) || root.green() == tracked))
            .then_some(file)
    }

    pub(crate) fn tracked_editor_class_facts(
        &self,
        path: &Path,
        root: &SyntaxNode,
        model: &SemanticModel,
    ) -> Option<Arc<crate::project::classes::Extracted>> {
        let file = self.tracked_class_read_file(path, root, model)?;
        Some(crate::project::classes::editor_class_facts(&self.0, file).clone())
    }

    pub(crate) fn tracked_hover_class_source(
        &self,
        path: &Path,
        root: &SyntaxNode,
        model: &SemanticModel,
    ) -> Option<&(FileClassFacts, crate::project::classes::ClassSourceSites)> {
        let file = self.tracked_class_read_file(path, root, model)?;
        Some(file_class_source(&self.0, file))
    }

    /// Borrow the tracked graph when its file projection describes this read.
    /// A stale buffer or a different compatibility context needs a live overlay.
    pub(crate) fn class_index_for_presentation(
        &self,
        path: &Path,
        facts: &FileClassFacts,
        root: &SyntaxNode,
        model: &SemanticModel,
    ) -> Cow<'_, ClassIndex> {
        if let Some(file) = self.lookup_file(path)
            && {
                let tracked = &*parsed_document(&self.0, file).green;
                std::ptr::eq(root.green(), tracked) || root.green() == tracked
            }
            && model.s7_version == semantic_model(&self.0, file).s7_version
            && file_class_defs(&self.0, file) == facts
        {
            let index = project_classes(&self.0);
            if index.file(path).is_some() {
                let live;
                let body = if std::ptr::eq(model, semantic_model(&self.0, file)) {
                    file_body_class_lookups(&self.0, file)
                } else {
                    live = crate::project::classes::class_lookups(model, root, true);
                    &live
                };
                if body
                    .iter()
                    .all(|reference| facts.oop.class_lookups.contains(reference))
                {
                    return Cow::Borrowed(index);
                }
                if body == file_body_class_lookups(&self.0, file) {
                    return Cow::Borrowed(class_index_with_file_body(&self.0, file));
                }
            }
        }
        Cow::Owned(self.class_index_in(path, facts, root, model))
    }

    /// Reuse the workspace class graph when the live overlay would contribute
    /// the same facts, exports, and execution events as the tracked file.
    pub(crate) fn class_index_for_signature(
        &self,
        path: &Path,
        root: &SyntaxNode,
        model: &SemanticModel,
    ) -> Cow<'_, ClassIndex> {
        if let Some(file) = self.lookup_file(path)
            && file.path(&self.0).as_deref() == Some(path)
            && path.file_name().and_then(std::ffi::OsStr::to_str).is_some()
            && {
                let tracked = &*parsed_document(&self.0, file).green;
                std::ptr::eq(root.green(), tracked) || root.green() == tracked
            }
            && model == semantic_model(&self.0, file)
            // Live overlays use the default lexical model for source edges.
            // The tracked projection can also see S7 compatibility bindings.
            && crate::project::collect_source_edge_keys(root, file.execution_directory(&self.0))
                == **source_edges(&self.0, file)
        {
            let index = self.class_index_ref();
            if index.file(path).is_some() {
                let facts = file_class_defs(&self.0, file);
                let body = file_body_class_lookups(&self.0, file);
                return Cow::Borrowed(
                    if body
                        .iter()
                        .all(|reference| facts.oop.class_lookups.contains(reference))
                    {
                        index
                    } else {
                        class_index_with_file_body(&self.0, file)
                    },
                );
            }
        }

        let facts = crate::project::file_class_defs(model, root);
        Cow::Owned(self.class_index_in(path, &facts, root, model))
    }

    /// Resolve a live buffer through the same project class model as tracked reads.
    pub fn class_index_in(
        &self,
        path: &Path,
        facts: &FileClassFacts,
        root: &SyntaxNode,
        model: &SemanticModel,
    ) -> ClassIndex {
        self.class_index_with_body_lookups(path, facts, root, model, false)
    }

    pub(crate) fn class_index_with_body_lookups(
        &self,
        path: &Path,
        facts: &FileClassFacts,
        root: &SyntaxNode,
        model: &SemanticModel,
        confirm_workspace_bodies: bool,
    ) -> ClassIndex {
        crate::project::graph::build_class_index(
            &self.0,
            Some(crate::project::graph::LiveClassFile {
                path,
                facts,
                root,
                model,
            }),
            if confirm_workspace_bodies {
                BodyClassLookups::Workspace
            } else {
                BodyClassLookups::None
            },
        )
    }

    pub(crate) fn class_index_for_rename(&self, file: SourceFile, path: &Path) -> &ClassIndex {
        class_index_for_rename(&self.0, file, path.to_path_buf())
    }

    pub(crate) fn class_source_sites(
        &self,
        file: SourceFile,
    ) -> &crate::project::classes::ClassSourceSites {
        &file_class_source(&self.0, file).1
    }

    pub fn class_supertypes(&self, id: &ClassId) -> Vec<ClassId> {
        project_classes(&self.0)
            .supertypes
            .get(id)
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }

    pub fn class_subtypes(&self, id: &ClassId) -> Vec<ClassId> {
        project_classes(&self.0)
            .subtypes
            .get(id)
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }

    /// The free-read sites of `name` in `file`, read from the *fresh* semantic
    /// model so each span indexes the current text. A "free read" is an identifier
    /// occurrence that binds to no local binding — the same predicate
    /// [`crate::project::file_free_reads`] uses, so a name in that (range-free) set
    /// is exactly one this recovers spans for. The read-site mirror of
    /// [`def_range_in`](Self::def_range_in).
    pub fn read_ranges_in(&self, file: SourceFile, name: &str) -> Vec<TextRange> {
        let model = self.0.runtime_semantic_model(file);
        model
            .idents()
            .iter()
            .filter(|ident| ident.name.as_str() == name && model.may_read_externally(ident))
            .map(|ident| ident.range)
            .collect()
    }

    /// The cross-file read sites of `name` across the workspace, as `(member path,
    /// read span)`. Empty when no workspace is seeded or no member free-reads
    /// `name`. The read-site mirror of [`workspace_def_sites`](Self::workspace_def_sites)
    /// and the first consumer of [`project_reads`](crate::project::project_reads):
    /// it supplies the range-free set of reading files, and each span is recovered
    /// per file via [`read_ranges_in`](Self::read_ranges_in) against its current
    /// text. Backs cross-file find-references. A pure read — the caller wraps it in
    /// [`salsa::Cancelled::catch`].
    pub fn workspace_read_sites(&self, name: &str) -> Vec<(PathBuf, TextRange)> {
        if self.0.workspace().is_none() {
            return Vec::new();
        }
        let index = project_reads(&self.0);
        let Some(paths) = index.by_name.get(name) else {
            return Vec::new();
        };
        paths
            .iter()
            .filter_map(|path| {
                let file = self.0.lookup_file(path)?;
                Some((path.clone(), file))
            })
            .flat_map(|(path, file)| {
                self.read_ranges_in(file, name)
                    .into_iter()
                    .map(move |range| (path.clone(), range))
            })
            .collect()
    }

    /// Resolve the cross-file binding for the top-level `name` defined in
    /// `def_file`, scoped to the visibility component instead of the global
    /// name-keyed [`workspace_def_sites`](Self::workspace_def_sites)/
    /// [`workspace_read_sites`](Self::workspace_read_sites) view.
    ///
    /// The cohort is `def_file` plus the files in its component
    /// ([`ProjectScope::sees`](crate::project::ProjectScope::sees), in either
    /// direction) that also define `name`; the readers are the files that can
    /// see `def_file` ([`ProjectScope::seen_by`](crate::project::ProjectScope::seen_by)),
    /// free-read `name`, and don't shadow it with their own top-level
    /// definition. Span-free: spans are recovered per site downstream. A pure
    /// read — the caller wraps it in [`salsa::Cancelled::catch`]. Empty when no
    /// workspace is seeded.
    pub fn cross_file_binding(&self, def_file: &Path, name: &str) -> CrossFileBinding {
        if self.0.workspace().is_none() {
            return CrossFileBinding::default();
        }
        let graph = project_graph(&self.0);
        let defs = project_defs(&self.0);
        let reads = project_reads(&self.0);

        let def_paths: BTreeSet<PathBuf> = defs
            .by_name
            .get(name)
            .map(|sites| sites.iter().map(|(path, _kind)| path.clone()).collect())
            .unwrap_or_default();

        // Cohort: the defining files that share def_file's flat namespace slot —
        // def_file plus its package siblings that also define the name. A
        // `source()`-connected file that defines the same name is a *shadow*
        // (visible but order-resolved), not an alias, so it stays out; and a
        // disjoint script defining the same name is unrelated.
        let siblings = graph.package_siblings(def_file);
        let cohort: Vec<PathBuf> = def_paths
            .iter()
            .filter(|d| d.as_path() == def_file || siblings.contains(d.as_path()))
            .cloned()
            .collect();
        let conflict = cohort.len() > 1;
        debug_assert!(
            cohort.len() <= 1
                || cohort.iter().all(|d| d.as_path() == def_file
                    || graph.package_siblings(def_file).contains(d.as_path())),
            "multi-def cohort must be pure package siblings of def_file"
        );
        // Aliases of one flat slot rename together safely *iff* the package's
        // member set is complete; otherwise an unanalyzed sibling could hide a
        // def/read and the rename-all would be partial.
        let cohort_incomplete = conflict && !graph.package_complete(def_file);

        // Readers: files that can see def_file, free-read the name, and don't
        // shadow it with their own top-level definition (those are cohort defs,
        // not external readers).
        let seen_by = graph.seen_by(def_file);
        let readers: Vec<PathBuf> = reads
            .by_name
            .get(name)
            .map(|paths| {
                paths
                    .iter()
                    .filter(|r| seen_by.contains(r.as_path()) && !def_paths.contains(r.as_path()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        // A dynamic `source()` in file `d` injects a hidden `d -> ?` edge. The
        // files whose scope it could silently change are `d` plus everyone who
        // already sees `d` (they transitively gain `d`'s unknown new visibility):
        // `d`'s blast radius `{d} ∪ seen_by(d)`. It only threatens *this* rename
        // if some free-reader of the name sits in that radius — then its read
        // could bind to (or be diverted from) the renamed def at runtime. With no
        // name-reader in reach there is nothing to miss or misrewrite, so a
        // dynamic source elsewhere is irrelevant and must not block the rename.
        let rev = reverse_source_edges(&self.0);
        let dynamic_source_risk = !rev.dynamic_sources.is_empty()
            && reads.by_name.get(name).is_some_and(|name_readers| {
                name_readers.iter().any(|r| {
                    rev.dynamic_sources
                        .iter()
                        .any(|d| r == d || graph.seen_by(d).contains(r.as_path()))
                })
            });

        CrossFileBinding {
            cohort,
            readers,
            conflict,
            cohort_incomplete,
            dynamic_source_risk,
            source_environment_risk: graph.source_environment_rename_risk(def_file, name),
        }
    }

    /// The free-read spans of `name` in reader file `reader` that should be
    /// co-renamed when renaming the binding owned by `cohort` — the order-aware
    /// refinement that lets rename rewrite the reads that bind to the cohort and
    /// *skip* the ones that don't, instead of refusing the whole rename. `None`
    /// means the rename must refuse: the reader has a read whose binding can't be
    /// decided (two static closure definers; the dynamic-source case is already
    /// refused project-wide by [`CrossFileBinding::dynamic_source_risk`]).
    ///
    /// Fast path: when every top-level read already binds to the cohort
    /// ([`ReadBinding::Resolved`] into it) or there are none
    /// ([`ReadBinding::NoTopLevelRead`] — only function-body reads, which run
    /// against the final scope), all free reads rename and no span walk is
    /// needed. Otherwise replay the reader's spanned top-level sequence
    /// ([`ProjectScope::top_level_read_provenance`](crate::project::ProjectScope::top_level_read_provenance))
    /// and drop the top-level reads that bind elsewhere ([`ReadSite::Bound`] to a
    /// non-cohort file) or to nothing ([`ReadSite::Unbound`], e.g. a read before
    /// the injecting `source()`).
    ///
    /// Function-body reads aren't in the sequence — they run at call time against
    /// the reader's *final* post-execution scope, so they all share one binding,
    /// resolved once via
    /// [`ProjectScope::final_scope_binding`](crate::project::ProjectScope::final_scope_binding).
    /// They're co-renamed unless that final scope is a non-cohort shadow (the
    /// reader sources the cohort def and *then* a later same-name def): a
    /// [`ReadSite::Bound`] elsewhere drops them, while [`ReadSite::Unbound`] keeps
    /// them (the package-sibling flat-namespace case — the def is the cohort), and
    /// [`ReadSite::Unknown`] refuses the whole rename like a top-level `Unknown`.
    ///
    /// Reads inside a `source()` call's *own arguments* are likewise absent from
    /// the sequence (the edge is the event), so they too are kept as-is — a
    /// pre-existing modeling gap shared with `top_level_read_binding`, orthogonal
    /// to the load-order refinement here and not narrowed by it. A pure read; the
    /// caller wraps it in [`salsa::Cancelled::catch`].
    pub fn reader_rename_ranges(
        &self,
        reader: &Path,
        name: &str,
        cohort: &[PathBuf],
    ) -> Option<Vec<TextRange>> {
        let file = self.lookup_file(reader)?;
        let all_reads = self.read_ranges_in(file, name);
        let model = self.runtime_semantic_model(file);
        if all_reads
            .iter()
            .any(|range| model.blocks_source_navigation(*range))
        {
            return None;
        }
        let without_column_ambiguity = |ranges: Vec<TextRange>| {
            ranges
                .iter()
                .all(|range| !model.may_be_data_column(*range))
                .then_some(ranges)
        };
        if self.0.workspace().is_none() {
            return without_column_ambiguity(all_reads);
        }
        let graph = project_graph(&self.0);

        // Function-body reads all bind to the reader's final post-execution
        // scope. Resolve it once: an undecidable binding refuses the whole rename
        // (like a top-level `Unknown`); a non-cohort shadow means those reads
        // must be dropped, not co-renamed.
        let final_site = graph.final_scope_binding(reader, name);
        if matches!(final_site, ReadSite::Unknown) {
            return None;
        }
        let skip_body = matches!(&final_site, ReadSite::Bound(def) if !cohort.contains(def));

        // Fast path: body reads bind to the cohort and no top-level read is
        // position-gated against it, so every free read of the name binds to it.
        if !skip_body {
            match graph.top_level_read_binding(reader, name) {
                ReadBinding::NoTopLevelRead => return without_column_ambiguity(all_reads),
                ReadBinding::Resolved(def) if cohort.contains(&def) => {
                    return without_column_ambiguity(all_reads);
                }
                _ => {}
            }
        }

        // Slow path: resolve each top-level read separately. Build the reader's
        // spanned sequence off its fresh tree+model so the spans index current
        // text; the replay reuses the graph's range-free closure data.
        let root = self.parsed_tree(file);
        let model = self.semantic_model(file);
        let base_dir = file.execution_directory(&self.0);
        let spanned = collect_top_level_events_spanned(&root, base_dir, model);
        let provenance = graph.top_level_read_provenance(reader, name, &spanned);

        // A top-level read that binds elsewhere or to nothing must not be
        // co-renamed; an undecidable one forces the whole rename to refuse.
        let mut skip: Vec<TextRange> = Vec::new();
        let mut top_level_ranges: Vec<TextRange> = Vec::new();
        for (range, site) in provenance {
            top_level_ranges.push(range);
            match site {
                ReadSite::Bound(def) if cohort.contains(&def) => {}
                ReadSite::Bound(_) | ReadSite::Unbound => skip.push(range),
                ReadSite::Unknown => return None,
            }
        }
        // Body reads (every free read that isn't a classified top-level read)
        // bind to the non-cohort final scope, so drop them too.
        if skip_body {
            for range in &all_reads {
                if !top_level_ranges.contains(range) {
                    skip.push(*range);
                }
            }
        }
        without_column_ambiguity(
            all_reads
                .into_iter()
                .filter(|range| !skip.contains(range))
                .collect(),
        )
    }

    /// The member files that define top-level `name` and are visible from
    /// `from_file` (its [`sees`](crate::project::ProjectScope::sees) set). Used to
    /// resolve a bare free read to the definition it binds to: exactly one
    /// visible def is an unambiguous resolution; zero or more than one is not. A
    /// pure read — the caller wraps it in [`salsa::Cancelled::catch`].
    pub fn visible_def_files(&self, from_file: &Path, name: &str) -> Vec<PathBuf> {
        if self.0.workspace().is_none() {
            return Vec::new();
        }
        let graph = project_graph(&self.0);
        let defs = project_defs(&self.0);
        let seen = graph.sees(from_file);
        defs.by_name
            .get(name)
            .map(|sites| {
                sites
                    .iter()
                    .map(|(path, _kind)| path.clone())
                    .filter(|path| seen.contains(path.as_path()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Edits that rewrite `source("old")` literals when files are renamed/moved
    /// (`workspace/willRenameFiles`). Each `(old, new)` pair is a file *or*
    /// directory rename; the result is `(sourcer path, literal token range, new
    /// quoted literal)` triples, range-bearing so the LSP layer can position
    /// them (it stays free of `lsp_types`, mirroring
    /// [`cross_file_rename_edits`](crate::lsp)).
    ///
    /// A directory rename is fanned out by [`expand_dir_renames`] over the paths
    /// we know about: workspace members, plus the resolved targets in the reverse
    /// `source()` graph ([`reverse_source_edges`]) — the latter because a sourced
    /// file need not be a member (it may sit outside the roots or be excluded)
    /// and still has to remap. The rev map's keys are un-normalized, so both
    /// sides are normalized ([`normalize_path`]) before matching.
    ///
    /// Two sets of candidates are considered: files that *depend on* something
    /// renamed, and the renamed files themselves — a file that moves must rebase
    /// its own literals even when its targets stayed put. For each, literals are
    /// resolved against each possible execution directory and respelled against
    /// that directory after the move. An edit is emitted only when
    /// the literal as written would no longer resolve to the right file from the
    /// new location, so a folder rename that moves sourcer and target together
    /// produces nothing rather than flooding the client with no-op edits.
    ///
    /// Edits are keyed to the sourcer's *old* path because the client applies the
    /// returned `WorkspaceEdit` before performing the move. A dynamic
    /// `source(var)` is never in the forward `sourced_by` map and yields no
    /// literal edge, so it is left untouched. A pure read — the caller wraps it in
    /// [`salsa::Cancelled::catch`].
    pub fn source_rename_edits(
        &self,
        renames: &[(PathBuf, PathBuf)],
    ) -> Vec<(PathBuf, TextRange, String)> {
        let Some(ws) = self.0.workspace() else {
            return Vec::new();
        };

        let rev = reverse_source_edges(&self.0);
        // Raw workspace members, not `workspace_project`'s: that query drops
        // files with parse errors, but a broken file is still a legitimate
        // `source()` target whose remapping a healthy sourcer needs.
        let members: Vec<PathBuf> = ws
            .members(&self.0)
            .iter()
            .filter_map(|&f| self.0.file_path(f).map(Path::to_path_buf))
            .collect();
        let rev_targets: Vec<(PathBuf, &BTreeSet<PathBuf>)> = rev
            .sourced_by
            .iter()
            .map(|(key, members)| (normalize_path(key), members))
            .collect();

        let known = members
            .iter()
            .map(PathBuf::as_path)
            .chain(rev_targets.iter().map(|(key, _)| key.as_path()));
        let map = expand_dir_renames(renames, known);
        if map.is_empty() {
            return Vec::new();
        }
        let sources = crate::project::source_context::SourceGraph::build(
            ws.members(&self.0).iter().filter_map(|&file| {
                Some((
                    file.path(&self.0).as_deref()?,
                    file.execution_directory(&self.0),
                    source_calls(&self.0, file).as_slice(),
                ))
            }),
        );
        let directory_map = expand_dir_renames(
            renames,
            members
                .iter()
                .flat_map(|path| sources.directories(path).flatten()),
        );

        // Candidates: dependents of anything renamed, plus the renamed files
        // themselves (they rebase their own literals).
        let mut sourcers: BTreeSet<PathBuf> = BTreeSet::new();
        for (key, dependents) in &rev_targets {
            if map.contains_key(key) {
                sourcers.extend(dependents.iter().cloned());
            }
        }
        sourcers.extend(
            members
                .into_iter()
                .filter(|m| map.contains_key(&normalize_path(m))),
        );

        let mut edits = Vec::new();
        for sourcer in sourcers {
            let Some(file) = self.lookup_file(&sourcer) else {
                continue;
            };
            let root = self.parsed_tree(file);
            let norm_sourcer = normalize_path(&sourcer);
            let sourcer_new = map.get(&norm_sourcer).unwrap_or(&norm_sourcer);
            let mut replacements: BTreeMap<(u32, u32), Option<String>> = BTreeMap::new();
            for base_old in sources.directories(&sourcer) {
                let base_new = if file.execution_root(&self.0).is_none()
                    && base_old == sourcer.parent()
                    && !rev.sourced_by.contains_key(&sourcer)
                {
                    // A standalone loose script's fallback follows its move.
                    // Inherited directories remain attached to their caller.
                    sourcer_new.parent()
                } else {
                    base_old.map(|directory| {
                        directory_map
                            .get(directory)
                            .map_or(directory, PathBuf::as_path)
                    })
                };
                for edge in crate::project::source::collect_source_literal_edges_in(
                    &root,
                    base_old,
                    semantic_model(&self.0, file),
                ) {
                    let edge_norm = normalize_path(&edge.target);
                    let target_new = map.get(&edge_norm).unwrap_or(&edge_norm);
                    let resolved_from_new = if edge.was_relative {
                        base_new.map(|directory| normalize_path(&directory.join(&edge.spelling)))
                    } else {
                        Some(normalize_path(Path::new(&edge.spelling)))
                    };
                    let spelling = if resolved_from_new.as_ref() == Some(target_new) {
                        edge.spelling.clone()
                    } else if edge.was_relative {
                        base_new
                            .and_then(|directory| relative_path(directory, target_new))
                            .map(|relative| to_forward_slash(&relative))
                            .unwrap_or_else(|| to_forward_slash(target_new))
                    } else {
                        to_forward_slash(target_new)
                    };
                    // Every possible execution must agree on the new literal.
                    // An unchanged execution also participates in that check.
                    let quote = edge.quote as char;
                    let replacement = (!spelling.as_bytes().contains(&edge.quote))
                        .then(|| format!("{quote}{spelling}{quote}"));
                    replacements
                        .entry((
                            edge.literal_range.start().into(),
                            edge.literal_range.end().into(),
                        ))
                        .and_modify(|existing| {
                            if *existing != replacement {
                                *existing = None;
                            }
                        })
                        .or_insert(replacement);
                }
            }
            for ((start, end), replacement) in replacements {
                let range = TextRange::new(start.into(), end.into());
                if let Some(replacement) = replacement
                    && file.text(&self.0)[usize::from(range.start())..usize::from(range.end())]
                        != replacement
                {
                    edits.push((sourcer.clone(), range, replacement));
                }
            }
        }
        edits
    }

    /// Re-resolve a [`NodePtr`] taken against `taken_at_text` to a node in
    /// `file`'s *current* parse tree.
    ///
    /// When the snapshot's text still equals `taken_at_text` the handle resolves
    /// directly. Otherwise the stored range is mapped forward before resolving
    /// against the new tree — the same `file_text != text` staleness signal hover
    /// uses, here turned into an offset fix-up rather than a bail-out. Two ways to
    /// map it:
    ///
    /// - **Precise.** When `edits` carries the per-change sequence transforming
    ///   `taken_at_text` into the current text (in application order), and an
    ///   [`edits_produce`] check confirms it reconstructs that text exactly, the
    ///   range folds through it with [`map_range_through_edits`]. Disjoint edits
    ///   stay disjoint, so a node sitting *between* two of them survives.
    /// - **Fallback.** Otherwise a single spanning [`diff_edit`] is recovered
    ///   from the two whole texts and applied with [`map_range_through_edit`]. A
    ///   stale, empty, or misaligned `edits` slice degrades to exactly this.
    ///
    /// Returns `None` (caller falls back to position/name re-resolution) when the
    /// node was edited or the mapped range no longer names a node of that kind. A
    /// pure read: the caller wraps it in [`salsa::Cancelled::catch`], as hover
    /// wraps `hover_from_node`.
    pub fn resolve_ptr(
        &self,
        file: SourceFile,
        ptr: NodePtr,
        taken_at_text: &str,
        edits: Option<&[Edit]>,
    ) -> Option<SyntaxNode> {
        let root = self.parsed_tree(file);
        let current = self.file_text(file);
        if current == taken_at_text {
            return ptr.try_to_node(&root);
        }
        let mapped = match edits {
            Some(edits) if !edits.is_empty() && edits_produce(taken_at_text, edits, current) => {
                map_range_through_edits(ptr.text_range(), edits)?
            }
            _ => {
                let edit = diff_edit(taken_at_text, current);
                map_range_through_edit(ptr.text_range(), &edit)?
            }
        };
        ptr.with_range(mapped).try_to_node(&root)
    }

    /// The installed [`LibraryIndex`] singleton handle, if any. The read-phase
    /// uses it to key the [`external_resolution`](crate::project::external_resolution)
    /// query.
    pub fn library_index(&self) -> Option<LibraryIndex> {
        self.0.library_index()
    }

    /// The harvested package index payload, if installed. Hover reads the rich
    /// per-symbol data from this snapshot rather than carrying a separate `Arc`,
    /// so it sees exactly the index the lint thread last set.
    pub fn library_data(&self) -> Option<Arc<IndexedProvider>> {
        self.0
            .library_index()
            .map(|index| index.data(&self.0).clone())
    }

    /// The downloadable names-only CRAN sidecar payload, if installed. Completion
    /// reads it from this snapshot to offer candidates for uninstalled packages,
    /// so it sees exactly the sidecar the lint thread last set.
    pub fn remote_exports(&self) -> Option<Arc<RemoteExports>> {
        self.0
            .library_index()
            .map(|index| index.remote(&self.0).clone())
    }

    /// Borrow the underlying db as the salsa query trait, for read-phase free
    /// functions (`visible_symbols`, `external_resolution`). A shared borrow
    /// can't mutate, so this preserves the read-only guarantee; crate-private
    /// so read jobs go through the methods above and never reach the trait.
    pub(crate) fn as_db(&self) -> &dyn IncrementalDb {
        &self.0
    }
}

#[salsa::db]
impl salsa::Database for IncrementalDatabase {}

#[salsa::db]
impl IncrementalDb for IncrementalDatabase {
    fn record_query(&self, entry: QueryLogEntry) {
        if !self.query_log_enabled.load(Ordering::Relaxed) {
            return;
        }
        self.query_log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(entry);
    }

    fn reparse_prev(&self, file: SourceFile) -> Option<Arc<PrevParse>> {
        self.reparse_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&file)
            .cloned()
    }

    fn reparse_store(&self, file: SourceFile, prev: PrevParse, incremental: bool, precise: bool) {
        if incremental {
            self.reparse_hits.fetch_add(1, Ordering::Relaxed);
        }
        if precise {
            self.precise_reparse_hits.fetch_add(1, Ordering::Relaxed);
        }
        self.reparse_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(file, Arc::new(prev));
    }

    fn stage_edits(&self, file: SourceFile, edits: Vec<Edit>) {
        let mut pending = self
            .pending_edits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if edits.is_empty() {
            pending.remove(&file);
        } else {
            pending.insert(file, edits);
        }
    }

    fn take_pending_edits(&self, file: SourceFile) -> Option<Vec<Edit>> {
        self.pending_edits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outline_class_graph_matches_live_overlay_after_edits() {
        let mut db = IncrementalDatabase::default();
        let path = normalize_path(Path::new("classes.R"));
        let file = db.upsert_file(&path, "");
        db.set_workspace_members(vec![file], vec![path.parent().unwrap().into()]);
        for text in [
            "C <- R6::R6Class('C', public = list(f = function() 1))\n",
            "# Move the outline\nC <- R6::R6Class('C', public = list(f = function() 2))\n",
            "C <- R6::R6Class('C')\nincomplete(",
        ] {
            db.set_file_text(file, text);
            let snapshot = db.snapshot();
            let root = snapshot.parsed_tree(file);
            let model = snapshot.runtime_semantic_model(file);
            let (_, (facts, _)) = snapshot
                .tracked_outline_source(&path, &root, model)
                .unwrap();
            let index = snapshot.outline_class_index(file);
            assert_eq!(index, &snapshot.class_index_in(&path, facts, &root, model));
            assert_eq!(
                std::ptr::eq(index, snapshot.class_index_ref()),
                snapshot.class_index_ref().file(&path).is_some()
            );
        }
    }

    #[test]
    fn presentation_borrows_tracked_class_graphs_for_current_buffers() {
        let mut db = IncrementalDatabase::default();
        let path = normalize_path(Path::new("classes.R"));
        let file = db.upsert_file(&path, "ordinary <- function(x) x$column\n");
        db.set_workspace_members(vec![file], vec![path.parent().unwrap().into()]);
        for source in [
            "ordinary <- function(x) x$column\n",
            "construct <- function() methods::new('environment')\n",
        ] {
            db.set_file_text(file, source);
            let snapshot = db.snapshot();
            let root = snapshot.parsed_tree(file);
            let model = snapshot.semantic_model(file);
            let facts = crate::project::file_class_defs(model, &root);
            let index = snapshot.class_index_for_presentation(&path, &facts, &root, model);
            let Cow::Borrowed(index) = index else {
                panic!("expected the tracked graph");
            };
            if let Some(reference) =
                crate::project::classes::class_lookups(model, &root, true).first()
            {
                assert_eq!(index.callee_identity(&path, reference).unwrap().name, "new");
            } else {
                assert!(std::ptr::eq(index, project_classes(&snapshot.0)));
            }

            let edited = crate::parser::parse("C <- R6::R6Class('C')").cst;
            let model = SemanticModel::build(&edited);
            let facts = crate::project::file_class_defs(&model, &edited);
            let live = snapshot.class_index_for_presentation(&path, &facts, &edited, &model);
            assert!(matches!(live, Cow::Owned(_)));
            assert_eq!(live.declarations.len(), 1);
        }
    }

    #[test]
    fn editor_class_facts_reuse_only_matching_tracked_inputs() {
        let mut db = IncrementalDatabase::default();
        let path = normalize_path(Path::new("classes.R"));
        let file = db.upsert_file(&path, "C <- R6::R6Class('C')");
        let previous;
        {
            let snapshot = db.snapshot();
            let root = snapshot.parsed_tree(file);
            let model = snapshot.semantic_model(file);
            previous = snapshot
                .tracked_editor_class_facts(&path, &root, model)
                .unwrap();
            let repeat = snapshot
                .tracked_editor_class_facts(&path, &root, model)
                .unwrap();
            assert!(Arc::ptr_eq(&previous, &repeat));
            let edited = crate::parser::parse("D <- R6::R6Class('D')").cst;
            assert!(
                snapshot
                    .tracked_editor_class_facts(&path, &edited, model)
                    .is_none()
            );
            let live_model = SemanticModel::build(&root);
            assert!(
                snapshot
                    .tracked_editor_class_facts(&path, &root, &live_model)
                    .is_none()
            );
        }
        db.set_file_text(file, "D <- R6::R6Class('D')");
        let snapshot = db.snapshot();
        let current = snapshot
            .tracked_editor_class_facts(
                &path,
                &snapshot.parsed_tree(file),
                snapshot.semantic_model(file),
            )
            .unwrap();
        assert!(!Arc::ptr_eq(&previous, &current));
    }

    #[test]
    fn db_recovers_from_a_poisoned_mutex() {
        // The lint thread catches panics to stay alive (see `lsp::lint_thread`).
        // If a panic unwinds while one of the db's internal mutexes is held, the
        // mutex is poisoned; the *next* request must not re-panic on lock, or one
        // bad request would brick every later one. Poison the source-map mutex,
        // then assert normal db operations still work.
        let mut db = IncrementalDatabase::default();
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = db.source_map.lock().expect("first lock is clean");
            panic!("poison the guard while it is held");
        }));
        assert!(unwound.is_err(), "the panic must have unwound");
        assert!(db.source_map.is_poisoned(), "mutex is now poisoned");

        // Despite the poison, upsert/lookup must still work (no re-panic).
        let path = Path::new("poison.R");
        let file = db.upsert_file(path, "x <- 1\n".to_string());
        assert_eq!(db.file_text(file), "x <- 1\n");
        assert!(db.lookup_file(path) == Some(file), "lookup after poison");
    }

    #[test]
    fn query_log_records_nothing_until_observation_starts() {
        // The language server runs for days and never reads the query log; if
        // every executed query were recorded unconditionally the log would grow
        // without bound for the whole session (issue #116). Recording starts
        // only at `clear_query_log`, the "begin observing" call every test
        // makes before asserting on the log.
        let db = IncrementalDatabase::default();
        let file = db.add_file("x <- 1\n");
        let _ = parsed_document(&db, file);
        assert!(
            db.query_log().is_empty(),
            "no observation window is open, so nothing may be recorded"
        );

        db.clear_query_log();
        let _ = semantic_model(&db, file);
        assert!(
            !db.query_log().is_empty(),
            "after clear_query_log, executed queries are recorded"
        );
    }

    // --- expand_dir_renames ---------------------------------------------

    /// An absolute root, so the fixtures don't depend on the current directory.
    fn root(rest: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!(r"C:\ws\{rest}"))
        } else {
            PathBuf::from(format!("/ws/{rest}"))
        }
    }

    #[test]
    fn expand_dir_renames_maps_files_under_a_renamed_folder() {
        let known = [root("R/a.R"), root("R/b.R"), root("main.R")];
        let map = expand_dir_renames(
            &[(root("R"), root("src"))],
            known.iter().map(PathBuf::as_path),
        );
        assert_eq!(map.get(&root("R/a.R")), Some(&root("src/a.R")));
        assert_eq!(map.get(&root("R/b.R")), Some(&root("src/b.R")));
        assert!(!map.contains_key(&root("main.R")), "a sibling is untouched");
    }

    #[test]
    fn expand_dir_renames_drops_a_folder_pair_it_expanded() {
        let known = [root("R/a.R")];
        let map = expand_dir_renames(
            &[(root("R"), root("src"))],
            known.iter().map(PathBuf::as_path),
        );
        assert!(
            !map.contains_key(&root("R")),
            "the folder pair itself is meaningless once fanned out"
        );
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn expand_dir_renames_keeps_a_folder_pair_with_nothing_beneath_it() {
        let known = [root("main.R")];
        let map = expand_dir_renames(
            &[(root("data"), root("data2"))],
            known.iter().map(PathBuf::as_path),
        );
        assert_eq!(map.get(&root("data")), Some(&root("data2")));
    }

    #[test]
    fn expand_dir_renames_keeps_a_plain_file_rename() {
        // An exact match is not a strict ancestor, so it falls through verbatim.
        let known = [root("a.R")];
        let map = expand_dir_renames(
            &[(root("a.R"), root("b.R"))],
            known.iter().map(PathBuf::as_path),
        );
        assert_eq!(map.get(&root("a.R")), Some(&root("b.R")));
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn expand_dir_renames_prefers_the_deepest_prefix() {
        let known = [root("R/sub/a.R"), root("R/b.R")];
        let map = expand_dir_renames(
            &[(root("R"), root("src")), (root("R/sub"), root("other"))],
            known.iter().map(PathBuf::as_path),
        );
        assert_eq!(map.get(&root("R/sub/a.R")), Some(&root("other/a.R")));
        assert_eq!(map.get(&root("R/b.R")), Some(&root("src/b.R")));
    }

    #[test]
    fn expand_dir_renames_does_not_match_a_sibling_sharing_a_name_prefix() {
        // Component-wise prefixing: `R2/` must not be claimed by `R/`.
        let known = [root("R2/a.R")];
        let map = expand_dir_renames(
            &[(root("R"), root("src"))],
            known.iter().map(PathBuf::as_path),
        );
        assert!(!map.contains_key(&root("R2/a.R")));
        assert_eq!(map.get(&root("R")), Some(&root("src")));
    }

    #[test]
    fn expand_dir_renames_ignores_a_noop() {
        let known = [root("R/a.R")];
        let map = expand_dir_renames(
            &[(root("R"), root("R"))],
            known.iter().map(PathBuf::as_path),
        );
        assert!(
            map.is_empty(),
            "renaming a folder to itself changes nothing"
        );
    }

    #[test]
    fn expand_dir_renames_normalizes_a_trailing_slash() {
        // A client may hand us `file:///ws/R/`; components ignore the trailing
        // separator, so prefix matching still works.
        let known = [root("R/a.R")];
        let map = expand_dir_renames(
            &[(root("R/"), root("src/"))],
            known.iter().map(PathBuf::as_path),
        );
        assert_eq!(map.get(&root("R/a.R")), Some(&root("src/a.R")));
    }
}
