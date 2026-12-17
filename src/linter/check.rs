//! `arity lint` driver: walks input paths, parses, builds a semantic model,
//! runs the configured rules, filters suppressed findings, and reports.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use rowan::{TextRange, TextSize};

use crate::config::{ConfigOptions, LintConfig};
use crate::file_discovery::{
    ExcludeFilter, FileDiscoveryError, collect_lint_files, collect_r_files,
};
use crate::incremental::{
    Analysis, IncrementalDatabase, IncrementalDb, ParseDiagnosticData, SourceFile, control_flow,
    file_class_defs, file_exports, file_free_reads, file_qualified_reads,
    file_registered_roxygen_tags, file_roxygen_topics, lexical_file_exports,
    needs_runtime_method_model, package_references, parsed_tree_root, runtime_semantic_model,
    semantic_model, source_edges, top_level_events,
};
use crate::project::collate::PackageSourceInventory;
use crate::project::description::DescriptionFacts;
use crate::project::{
    PackageUsage, expected_r_sources, external_resolution, package_facts_for, package_root,
    package_root_of_dir, package_usage, package_usage_for, project_graph, project_roxygen_topics,
    roxygen_topics_for, visible_symbols, workspace_project,
};
use crate::rindex::provider::IndexedProvider;
use crate::semantic::SymbolProvider;

use super::diagnostic::{Diagnostic, Severity, ViolationData};
use super::rules::{
    FileContext, ResolvedRules, default_symbol_provider, run_dcf_rules, run_readme_rules,
    run_rules_with_cancellation,
};

/// Synthetic rule id carried by findings that originate from the parser's error
/// side channel rather than a lint rule. Shown as the `[code]` in CLI output and
/// as the LSP diagnostic code.
pub const SYNTAX_ERROR_RULE: &str = "syntax-error";

/// Map the parser's side-channel diagnostics into lint [`Diagnostic`]s so they
/// surface through the normal finding pipeline (CLI render + LSP publish).
///
/// Parse errors *block* the lint rules for a file (Tenet 3: parsing is the
/// parser's job, and rules need a clean tree) — but blocking the rules must not
/// swallow the error. Each parser diagnostic becomes a [`Severity::Error`]
/// finding under the [`SYNTAX_ERROR_RULE`] id, preserving the message and span.
pub fn syntax_error_diagnostics(diags: &[ParseDiagnosticData], path: &Path) -> Vec<Diagnostic> {
    diags
        .iter()
        .map(|d| Diagnostic {
            rule: SYNTAX_ERROR_RULE,
            severity: Severity::Error,
            path: path.to_path_buf(),
            range: TextRange::new(TextSize::new(d.start as u32), TextSize::new(d.end as u32)),
            message: ViolationData::new(SYNTAX_ERROR_RULE, d.message.clone()),
            fix: None,
        })
        .collect()
}

/// The DCF parser reports on its own [`ParseDiagnostic`] type (the parser crate
/// stays salsa-free), structurally identical to the salsa-side one. Converting
/// here lets `DESCRIPTION` reuse [`syntax_error_diagnostics`] verbatim.
///
/// [`ParseDiagnostic`]: crate::parser::ParseDiagnostic
impl From<&crate::parser::ParseDiagnostic> for ParseDiagnosticData {
    fn from(value: &crate::parser::ParseDiagnostic) -> Self {
        Self {
            message: value.message.clone(),
            start: value.start,
            end: value.end,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LintStatus {
    Clean,
    Findings { count: usize },
    ParseDiagnostics { count: usize },
}

#[derive(Debug, Clone)]
pub struct LintFileReport {
    pub path: PathBuf,
    pub status: LintStatus,
    pub diagnostics: Vec<Diagnostic>,
    /// The analyzed buffer when this report has diagnostics, retained so
    /// callers can render snippets without reading a potentially changed file.
    pub source: Option<Arc<str>>,
}

#[derive(Debug, Clone)]
pub struct LintResult {
    pub checked_files: usize,
    pub total_findings: usize,
    pub reports: Vec<LintFileReport>,
    /// Files discovered but skipped because they could not be decoded as UTF-8.
    /// A non-UTF-8 source is skipped-and-warned (like the corpus harness does
    /// for unparseable files) rather than aborting the whole run.
    pub skipped: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LintError {
    MissingPaths,
    NoFiles,
    UnsupportedFilePath { path: PathBuf },
    WalkError { path: PathBuf, message: String },
    ReadError { path: PathBuf, source: String },
    UnknownRule { rule: String },
}

impl fmt::Display for LintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingPaths => {
                write!(
                    f,
                    "lint requires at least one input path (file or directory)"
                )
            }
            Self::NoFiles => write!(f, "no lintable files found under the provided input paths"),
            Self::UnsupportedFilePath { path } => write!(
                f,
                "input file {} is not lintable; lint supports .R files, DESCRIPTION, and package README.md files",
                path.display()
            ),
            Self::WalkError { path, message } => {
                write!(f, "failed while scanning {}: {message}", path.display())
            }
            Self::ReadError { path, source } => {
                write!(f, "failed to read {}: {source}", path.display())
            }
            Self::UnknownRule { rule } => write!(f, "unknown lint rule: `{rule}`"),
        }
    }
}

impl std::error::Error for LintError {}

impl From<FileDiscoveryError> for LintError {
    fn from(value: FileDiscoveryError) -> Self {
        match value {
            FileDiscoveryError::UnsupportedFilePath { path } => Self::UnsupportedFilePath { path },
            FileDiscoveryError::WalkError { path, message } => Self::WalkError { path, message },
        }
    }
}

pub fn check_paths(paths: &[PathBuf]) -> Result<LintResult, LintError> {
    check_paths_with_config(paths, &LintConfig::default())
}

pub fn check_paths_with_config(
    paths: &[PathBuf],
    config: &LintConfig,
) -> Result<LintResult, LintError> {
    check_paths_with_index(
        paths,
        config,
        &ExcludeFilter::none(),
        IndexedProvider::empty(),
    )
}

/// Like [`check_paths_with_config`] but with a caller-supplied harvested package
/// index, installed into salsa as the HIGH-durability [`LibraryIndex`] and used
/// by the [`external_resolution`] query. R's default packages and the bundled
/// CRAN lists are static and need not be supplied.
pub fn check_paths_with_index(
    paths: &[PathBuf],
    config: &LintConfig,
    exclude: &ExcludeFilter,
    indexed: IndexedProvider,
) -> Result<LintResult, LintError> {
    if paths.is_empty() {
        return Err(LintError::MissingPaths);
    }

    // Validate even when force-exclude leaves the input set empty.
    let (_, unknown) = ResolvedRules::resolve(config);
    if let Some(rule) = unknown.into_iter().next() {
        return Err(LintError::UnknownRule { rule });
    }
    let discovered = collect_lint_files(paths, exclude).map_err(LintError::from)?;
    if discovered.is_empty() && !exclude.force() {
        return Err(LintError::NoFiles);
    }
    let indexed = Arc::new(indexed);
    check_files_with_scope_configs(discovered, &|_| config, &|_| &indexed, |_| {
        Ok(config.compat.s7_version())
    })
}

/// Lint an already discovered file set with per-file settings while retaining
/// one shared project graph. Package sources loaded for scope discover their
/// S7 floor on disk. Discovery and config errors for lint targets are the
/// caller's job.
pub fn check_files_with_configs<'a>(
    discovered: crate::file_discovery::DiscoveredFiles,
    config_for: &(impl Fn(&Path) -> &'a LintConfig + Sync),
    index_for: &(impl Fn(&Path) -> &'a Arc<IndexedProvider> + Sync),
) -> Result<LintResult, LintError> {
    let options = ConfigOptions::default();
    check_files_with_scope_configs(discovered, config_for, index_for, |path| {
        Ok(path
            .parent()
            .and_then(|dir| configured_s7_floor(dir, &options)))
    })
}

/// Like [`check_files_with_configs`], with a resolver for files discovered
/// during package scope seeding.
pub fn check_files_with_scope_configs<'a>(
    discovered: crate::file_discovery::DiscoveredFiles,
    config_for: &(impl Fn(&Path) -> &'a LintConfig + Sync),
    index_for: &(impl Fn(&Path) -> &'a Arc<IndexedProvider> + Sync),
    scope_floor_for: impl FnMut(&Path) -> Result<Option<crate::config::CompatVersion>, LintError>,
) -> Result<LintResult, LintError> {
    let mut db = IncrementalDatabase::default();
    let result = check_files_in(&mut db, discovered, config_for, index_for, scope_floor_for)?;
    rayon::spawn(move || drop(db));
    Ok(result)
}

fn check_files_in<'a>(
    db: &mut IncrementalDatabase,
    discovered: crate::file_discovery::DiscoveredFiles,
    config_for: &(impl Fn(&Path) -> &'a LintConfig + Sync),
    index_for: &(impl Fn(&Path) -> &'a Arc<IndexedProvider> + Sync),
    mut scope_floor_for: impl FnMut(&Path) -> Result<Option<crate::config::CompatVersion>, LintError>,
) -> Result<LintResult, LintError> {
    let mut rule_cache = HashMap::new();
    let mut rules = HashMap::new();
    for path in discovered.paths() {
        let config = config_for(path);
        let key = std::ptr::from_ref(config) as usize;
        let resolved = match rule_cache.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => Arc::clone(entry.get()),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let (resolved, unknown) = ResolvedRules::resolve(config);
                if let Some(rule) = unknown.into_iter().next() {
                    return Err(LintError::UnknownRule { rule });
                }
                Arc::clone(entry.insert(Arc::new(resolved)))
            }
        };
        rules.insert(path.clone(), resolved);
    }
    let files = discovered.r;
    let descriptions = discovered.description;

    let mut tracked: HashMap<PathBuf, SourceFile> = HashMap::new();

    let mut skipped: Vec<PathBuf> = Vec::new();
    let mut readable: Vec<PathBuf> = Vec::with_capacity(files.len());
    let contents: Vec<io::Result<String>> = files.par_iter().map(fs::read_to_string).collect();
    for (path, content) in files.into_iter().zip(contents) {
        let content = match content {
            Ok(content) => content,
            Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                skipped.push(path);
                continue;
            }
            Err(err) => {
                return Err(LintError::ReadError {
                    path,
                    source: err.to_string(),
                });
            }
        };
        let file = db.upsert_file(&path, content);
        db.set_s7_floor(file, config_for(&path).compat.s7_version());
        tracked.insert(path.clone(), file);
        readable.push(path);
    }
    let files = readable;

    // `DESCRIPTION` buffers, under the same skip-or-fail policy. They are held
    // as text rather than pushed through `upsert_file`: a `SourceFile` carries
    // R-parse state and every query over one assumes the R grammar, which is
    // exactly why `DescriptionFile` is a separate input.
    let mut description_sources: Vec<(PathBuf, String)> = Vec::with_capacity(descriptions.len());
    for path in descriptions {
        match fs::read_to_string(&path) {
            Ok(content) => description_sources.push((path, content)),
            Err(err) if err.kind() == io::ErrorKind::InvalidData => skipped.push(path),
            Err(err) => {
                return Err(LintError::ReadError {
                    path,
                    source: err.to_string(),
                });
            }
        }
    }

    let mut scope_only: Vec<SourceFile> = Vec::new();
    let excluded = excluded_package_sources(&files);
    let excluded_contents: Vec<io::Result<String>> =
        excluded.par_iter().map(fs::read_to_string).collect();
    for (path, content) in excluded.into_iter().zip(excluded_contents) {
        if let Ok(content) = content {
            let file = db.upsert_file(&path, content);
            db.set_s7_floor(file, scope_floor_for(&path)?);
            scope_only.push(file);
        }
    }

    // Seed the explicit workspace file-set; `workspace_project` derives the
    // project snapshot from it, filtering to cleanly-parsing members and
    // reading each package's NAMESPACE — the same membership the inline build
    // produced, now keyed off the salsa `Workspace` input.
    let members: Vec<SourceFile> = tracked
        .values()
        .copied()
        .chain(scope_only.iter().copied())
        .collect();
    db.set_workspace_members(members, files.clone());

    let mut groups: HashMap<usize, (&Arc<IndexedProvider>, Vec<&PathBuf>)> = HashMap::new();
    for path in &files {
        let index = index_for(path);
        groups
            .entry(std::ptr::from_ref(index) as usize)
            .or_insert_with(|| (index, Vec::new()))
            .1
            .push(path);
    }
    // Warming file facts already resolves project classes against the library
    // index. Install a shared index now so pass 2 can reuse those memos.
    let shared_manifest = (groups.len() == 1)
        .then(|| db.set_library_index(Arc::clone(groups.values().next().unwrap().0)));

    let clean: Vec<_> = files
        .par_iter()
        .map(|path| tracked[path])
        .chain(scope_only.par_iter().copied())
        .map_with(db.clone(), |worker, file| {
            if !worker.parse_diagnostics(file).is_empty() {
                return None;
            }
            source_edges(worker, file);
            top_level_events(worker, file);
            Some((
                file,
                needs_runtime_method_model(worker, semantic_model(worker, file)),
            ))
        })
        .flatten()
        .collect();

    // The first runtime model that needs classes builds the shared index on
    // its worker. Finish the independent lexical queries before any worker can
    // enter that build, including for files that contribute only to scope.
    if clean.len() > 1
        && rayon::current_num_threads() > 1
        && clean.iter().any(|&(_, needs_classes)| needs_classes)
    {
        clean
            .par_iter()
            .for_each_with(db.clone(), |worker, &(file, _)| {
                file_class_defs(worker, file);
                lexical_file_exports(worker, file);
            });
    }

    let warm_usage = !description_sources.is_empty();
    clean
        .par_iter()
        .for_each_with(db.clone(), |worker, &(file, _)| {
            file_exports(worker, file);
            file_free_reads(worker, file);
            file_qualified_reads(worker, file);
            crate::incremental::file_use_only_reads(worker, file);
            file_roxygen_topics(worker, file);
            if warm_usage {
                package_references(worker, file);
            }
        });

    project_graph(db);
    project_roxygen_topics(db);
    if !description_sources.is_empty() {
        package_usage(db);
    }

    // The cross-file path resolves undefined symbols through `external_resolution`
    // (which uses the salsa library index), so the provider passed to the rules is
    // only the fallback for rules that read static base-R facts (`is_base`).
    let fallback = default_symbol_provider();

    let mut reports = Vec::new();
    // The library index is a salsa singleton. Analyze one index group at a
    // time, retaining the same workspace and graph across groups.
    for (index, files) in groups.into_values() {
        let manifest = shared_manifest.unwrap_or_else(|| db.set_library_index(Arc::clone(index)));
        let group_reports: Vec<LintFileReport> = files
            .into_par_iter()
            .map_with(db.clone(), |worker, path| {
                let worker = &*worker;
                let file = tracked[path];
                let parse_diagnostics = worker.parse_diagnostics(file);
                let (status, diagnostics) = if !parse_diagnostics.is_empty() {
                    // Parse errors block the rules but are still reported (not
                    // swallowed): surface the parser's side-channel diagnostics as
                    // findings.
                    (
                        LintStatus::ParseDiagnostics {
                            count: parse_diagnostics.len(),
                        },
                        syntax_error_diagnostics(parse_diagnostics, path),
                    )
                } else {
                    let visibility = visible_symbols(worker, file);
                    let file_scope = visibility.scope();
                    let resolution = external_resolution(worker, manifest, file);
                    let package = package_facts_for(worker, path);
                    let topics = roxygen_topics_for(worker, path);
                    let kept = lint_parsed_file(
                        worker,
                        file,
                        path,
                        &rules[path],
                        &fallback,
                        &FileContext {
                            project: Some(&file_scope),
                            deprecations: Some(crate::project::deprecation::project_deprecations(
                                worker,
                            )),
                            resolution: Some(resolution),
                            package,
                            topics,
                            registered_roxygen_tags: topics.map(|topics| &topics.registered_tags),
                        },
                    );
                    let status = if kept.is_empty() {
                        LintStatus::Clean
                    } else {
                        LintStatus::Findings { count: kept.len() }
                    };
                    (status, kept)
                };
                let source = (!diagnostics.is_empty()).then(|| file.text(worker).clone());
                LintFileReport {
                    path: path.clone(),
                    status,
                    diagnostics,
                    source,
                }
            })
            .collect();
        reports.extend(group_reports);
    }

    let description_count = description_sources.len();
    let description_reports: Vec<LintFileReport> = description_sources
        .into_par_iter()
        .map_with(db.clone(), |worker, (path, content)| {
            let worker = &*worker;
            let usage = package_usage_for(worker, &path);
            let sources = path.parent().and_then(PackageSourceInventory::read);
            let (status, diagnostics) =
                lint_description_source(&path, &content, &rules[&path], usage, sources.as_ref());
            let source = (!diagnostics.is_empty()).then(|| Arc::<str>::from(content));
            LintFileReport {
                path,
                status,
                diagnostics,
                source,
            }
        })
        .collect();
    reports.extend(description_reports);
    let mut readme_count = 0;
    for path in discovered.readme {
        let content = match fs::read_to_string(&path) {
            Ok(content) => content,
            Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                skipped.push(path);
                continue;
            }
            Err(err) => {
                return Err(LintError::ReadError {
                    path,
                    source: err.to_string(),
                });
            }
        };
        let diagnostics = run_readme_rules(&rules[&path], &path, &content);
        let status = if diagnostics.is_empty() {
            LintStatus::Clean
        } else {
            LintStatus::Findings {
                count: diagnostics.len(),
            }
        };
        let source = (!diagnostics.is_empty()).then(|| Arc::<str>::from(content));
        reports.push(LintFileReport {
            path,
            status,
            diagnostics,
            source,
        });
        readme_count += 1;
    }
    reports.sort_by(|a, b| a.path.cmp(&b.path));

    let total_findings = reports
        .iter()
        .map(|r| match r.status {
            LintStatus::Findings { count } => count,
            _ => 0,
        })
        .sum();

    let checked_files = tracked.len() + description_count + readme_count;
    Ok(LintResult {
        checked_files,
        total_findings,
        reports,
        skipped,
    })
}

/// The R sources each analyzed package loads that the exclude filter dropped
/// from `lint_files` — the scope-only members [`check_paths_with_index`] adds so
/// generated wrappers still populate the package namespace.
///
/// For every package root represented in `lint_files`, this is the package's
/// expected `R/` source set (see [`expected_r_sources`]) minus the files already
/// being linted. Generated files (`cpp11.R`, `RcppExports.R`, …) are the usual
/// residents: excluded from linting, but their bindings are real package API.
fn excluded_package_sources(lint_files: &[PathBuf]) -> Vec<PathBuf> {
    let linted: HashSet<&PathBuf> = lint_files.iter().collect();
    // Dedup by parent directory first, as [`discover_packages`] does: the root
    // walk depends only on the parent, so one walk per directory answers for
    // every file in it.
    let roots: BTreeSet<PathBuf> = lint_files
        .iter()
        .filter_map(|p| p.parent())
        .collect::<BTreeSet<&Path>>()
        .into_iter()
        .filter_map(package_root_of_dir)
        .collect();
    let mut extra = Vec::new();
    for root in roots {
        let r_dir = root.join("R");
        for name in expected_r_sources(&root) {
            let path = r_dir.join(name);
            if !linted.contains(&path) && path.is_file() {
                extra.push(path);
            }
        }
    }
    extra
}

/// Run the resolved rules against a cleanly-parsed file, using the cached parse
/// tree and semantic model. Callers must have already confirmed the file parses
/// without diagnostics.
///
/// The rule driver handles suppression filtering (see [`super::rules::run_rules`]).
fn lint_parsed_file(
    db: &dyn IncrementalDb,
    file: SourceFile,
    path: &Path,
    rules: &ResolvedRules,
    provider: &dyn SymbolProvider,
    context: &FileContext<'_>,
) -> Vec<Diagnostic> {
    let root_node = parsed_tree_root(db, file);
    let model = runtime_semantic_model(db, file);
    let cfg = control_flow(db, file);
    // The rule walk holds borrowed query results but makes no tracked calls of
    // its own. Check for a pending write to release the LSP snapshot promptly.
    let mut diagnostics = run_rules_with_cancellation(
        rules,
        path,
        &root_node,
        model,
        cfg,
        provider,
        context,
        &|| {
            db.unwind_if_revision_cancelled();
        },
    );
    for d in &mut diagnostics {
        d.path = path.to_path_buf();
    }
    diagnostics
}

/// Lint a file already tracked in `db`, reusing its cached parse and model.
/// When the file has parse diagnostics, the lint rules can't run (they need a
/// clean tree); instead of dropping them, those parser diagnostics are surfaced
/// as [`SYNTAX_ERROR_RULE`] findings so callers still report the error.
pub fn check_tracked_file(
    db: &IncrementalDatabase,
    file: SourceFile,
    path: &Path,
    config: &LintConfig,
    provider: &dyn SymbolProvider,
) -> Result<Vec<Diagnostic>, LintError> {
    let (rules, unknown) = ResolvedRules::resolve(config);
    if let Some(rule) = unknown.into_iter().next() {
        return Err(LintError::UnknownRule { rule });
    }
    let parse_diagnostics = db.parse_diagnostics(file);
    if !parse_diagnostics.is_empty() {
        return Ok(syntax_error_diagnostics(parse_diagnostics, path));
    }
    let registered_roxygen_tags = package_root(path)
        .filter(|root| path.parent() == Some(root.join("R").as_path()))
        .map(|_| file_registered_roxygen_tags(db, file));
    Ok(lint_parsed_file(
        db,
        file,
        path,
        &rules,
        provider,
        &FileContext {
            registered_roxygen_tags,
            ..FileContext::default()
        },
    ))
}

/// The write-phase output of cross-file linting: everything [`analyze_prepared`]
/// needs, all derivable with read-only `&db` access afterward. Produced by
/// [`prepare_document_in_project`].
///
/// Splitting the lint into a write-phase ([`prepare_document_in_project`], needs
/// `&mut db`) and a read-phase ([`analyze_prepared`], `&db` only) lets the LSP
/// run the expensive read-phase off its lint thread on a short-lived db clone,
/// where it can be canceled by a fresher edit (see `src/lsp.rs`).
pub struct PreparedProject {
    active: SourceFile,
    /// The resolved rule set, shared (not rebuilt) across lints. The LSP lint
    /// worker caches one `Arc` per lint config and hands a clone to each
    /// keystroke's prepare; the read-phase borrows through it.
    rules: Arc<ResolvedRules>,
}

/// Write-phase of cross-file linting (needs `&mut db`). Discovers the enclosing
/// project — the R package root, else the file's directory — loads its sibling
/// files into `db` (cached across calls, so unchanged siblings aren't re-parsed),
/// and reads the relevant `NAMESPACE` files. `active` must already be tracked in
/// `db` carrying the live editor buffer.
///
/// Returns `None` when the active file has parse diagnostics (the caller
/// publishes no findings, as the old early-return did). The `rules` are resolved
/// by the caller (so the LSP can cache them across keystrokes) and shared into
/// the returned [`PreparedProject`]. All `db` *writes* (`upsert_file`) happen
/// here; the `PreparedProject` is then consumed by the read-only
/// [`analyze_prepared`].
pub fn prepare_document_in_project(
    db: &mut IncrementalDatabase,
    _path: &Path,
    active: SourceFile,
    rules: Arc<ResolvedRules>,
) -> Option<PreparedProject> {
    if !db.parse_diagnostics(active).is_empty() {
        return None;
    }

    // Force the project snapshot on the write phase so the read phase starts
    // from a warm (and, on a body edit, backdated) memo. The read phase runs on
    // a snapshot of this very storage — the next write blocks until the
    // snapshot drops — so it sees exactly this state and carries no copy.
    workspace_project(&*db);

    Some(PreparedProject { active, rules })
}

/// Fold the project enclosing `path` — its R package root, else its directory —
/// plus `active` into the salsa [`Workspace`](crate::incremental::Workspace)
/// file-set, so [`prepare_document_in_project`] can derive membership from it.
///
/// Walks disk once to discover siblings and unions them into the existing
/// file-set; the conditional setter
/// ([`set_workspace_members`](IncrementalDatabase::set_workspace_members)) makes
/// a repeat call with an unchanged set a no-op. The walk itself is not free
/// though — it lists the tree and re-reads every sibling — so callers that
/// visit document after document go through [`ensure_workspace_for`] instead.
pub fn seed_workspace_for(
    db: &mut IncrementalDatabase,
    path: &Path,
    active: SourceFile,
    exclude: &ExcludeFilter,
) {
    seed_workspace_for_with_config(db, path, active, exclude, &ConfigOptions::default());
}

fn seed_workspace_for_with_config(
    db: &mut IncrementalDatabase,
    path: &Path,
    active: SourceFile,
    exclude: &ExcludeFilter,
    config: &ConfigOptions,
) {
    let mut by_directory = HashMap::new();
    seed_workspace_for_with_floors(db, path, active, exclude, |path| {
        let directory = path.parent()?;
        by_directory
            .entry(directory.to_path_buf())
            .or_insert_with(|| configured_s7_floor(directory, config))
            .clone()
    });
}

#[doc(hidden)]
pub fn seed_workspace_for_with_floors(
    db: &mut IncrementalDatabase,
    path: &Path,
    active: SourceFile,
    exclude: &ExcludeFilter,
    mut floor_for: impl FnMut(&Path) -> Option<crate::config::CompatVersion>,
) {
    let (mut files, mut roots) = match db.workspace() {
        Some(ws) => (ws.members(&*db).to_vec(), ws.roots(&*db).to_vec()),
        None => (Vec::new(), Vec::new()),
    };
    files.push(active);

    let search_dir =
        package_root(path).or_else(|| path.parent().filter(|p| p.is_dir()).map(Path::to_path_buf));
    if let Some(dir) = search_dir {
        let mut siblings = Vec::new();
        for sibling in scope_members(std::slice::from_ref(&dir), exclude) {
            if sibling == path {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&sibling) {
                let file = db.upsert_file(&sibling, text);
                db.set_s7_floor(file, floor_for(&sibling));
                siblings.push(file);
            }
        }
        files.extend(siblings);
        if !roots.contains(&dir) {
            roots.push(dir);
        }
    }
    db.set_workspace_members(files, roots);
}

/// Resolve the configured floor once per directory for disk-seeded files.
/// Semantic queries apply the DESCRIPTION fallback using tracked facts.
pub(crate) fn seed_s7_floors_from_config(
    db: &mut IncrementalDatabase,
    files: &[SourceFile],
    config: &ConfigOptions,
) {
    let mut by_directory = HashMap::new();
    for &file in files {
        let Some(directory) = db.file_path(file).and_then(Path::parent) else {
            continue;
        };
        let floor = by_directory
            .entry(directory.to_path_buf())
            .or_insert_with(|| configured_s7_floor(directory, config));
        db.set_s7_floor(file, floor.clone());
    }
}

fn configured_s7_floor(
    directory: &Path,
    config: &ConfigOptions,
) -> Option<crate::config::CompatVersion> {
    config
        .resolve(directory)
        .ok()
        .and_then(|(config, _)| config.compat.s7_version())
}

/// [`seed_workspace_for`], skipped when `active` is already a workspace member.
///
/// The seed is per *project*, not per document: once one file's scope has been
/// folded in, every sibling in it is already a member and a second walk finds
/// nothing new. Repeating it costs a directory listing plus a re-read of every
/// sibling, which over a whole package is quadratic in the file count — the
/// shape `arity lint --fix` and the LSP's per-keystroke lint both have.
/// Resolving the exclude config is itself an ancestor walk and a TOML parse, so
/// it happens only on the branch that actually seeds.
///
/// Refreshing the file-set after a *disk* change is therefore the caller's job:
/// the LSP re-seeds from watched-file events, and the CLI's fix loop writes its
/// results back through the same database.
pub fn ensure_workspace_for(db: &mut IncrementalDatabase, path: &Path, active: SourceFile) {
    ensure_workspace_for_with_config(db, path, active, &ConfigOptions::default());
}

pub(crate) fn ensure_workspace_for_with_config(
    db: &mut IncrementalDatabase,
    path: &Path,
    active: SourceFile,
    config: &ConfigOptions,
) {
    let already_member = db
        .workspace()
        .is_some_and(|ws| ws.members(&*db).contains(&active));
    if already_member {
        return;
    }
    let exclude = resolve_exclude_at(path.parent().unwrap_or(path), config);
    seed_workspace_for_with_config(db, path, active, &exclude, config);
}

/// Resolve the [`ExcludeFilter`] governing files under `anchor` with the
/// invocation's config options. Falls back to an exclude-nothing filter when
/// config resolution or pattern compilation fails,
/// so seeding never hard-errors on a malformed workspace config. Used by the
/// single-document seed paths (the LSP and [`check_document_in_project`]).
fn resolve_exclude_at(anchor: &Path, options: &ConfigOptions) -> ExcludeFilter {
    match options.resolve(anchor) {
        Ok((config, source)) => config
            .exclude_filter(&source, anchor, &[])
            .unwrap_or_else(|_| ExcludeFilter::none()),
        Err(_) => ExcludeFilter::none(),
    }
}

/// Discover the R files under `dirs` that belong in the workspace *scope*: every
/// file `exclude` keeps, plus the generated package sources it drops (so their
/// wrappers still populate the package namespace). Mirrors the scope-only
/// handling in [`check_paths_with_index`] — without the re-add, excluding
/// `cpp11.R`/`RcppExports.R` would make every caller a false `undefined-symbol`.
pub fn scope_members(dirs: &[PathBuf], exclude: &ExcludeFilter) -> Vec<PathBuf> {
    let mut files = collect_r_files(dirs, exclude).unwrap_or_default();
    files.extend(excluded_package_sources(&files));
    files.sort();
    files.dedup();
    files
}

/// The workspace scope of a *single* `root`: the R files [`scope_members`] finds
/// under it, judged by that root's own exclude config ([`resolve_exclude_at`]).
///
/// Per-root by construction, and it has to stay that way: exclude patterns are
/// rooted at the directory holding the `arity.toml` discovered upward from the
/// anchor (or at the anchor itself when there is none), so two roots cannot share
/// one filter — folding them into a single `scope_members(all_roots, one_filter)`
/// call would apply one root's patterns to the other's tree.
///
/// The single source of truth for "what the seed would have found under this
/// root", shared by the bulk workspace seed and the incremental membership
/// checks, so the two can't drift.
pub(crate) fn scope_members_at(root: &Path, config: &ConfigOptions) -> Vec<PathBuf> {
    let exclude = resolve_exclude_at(root, config);
    let dirs = [root.to_path_buf()];
    scope_members(&dirs, &exclude)
}

/// Read-phase of cross-file linting (`&db` only — no disk, no writes). Builds the
/// per-file facts from cached models/trees, assembles the project scope, and
/// lints the active file against it. Safe to run on a db clone; salsa aborts it
/// with [`salsa::Cancelled`] at a tracked query or rule checkpoint if a write races.
pub fn analyze_prepared(
    analysis: &Analysis,
    prepared: &PreparedProject,
    provider: &dyn SymbolProvider,
) -> Vec<Diagnostic> {
    let db = analysis.as_db();
    let active_path = analysis
        .file_path(prepared.active)
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let visibility = visible_symbols(db, prepared.active);
    let file_scope = visibility.scope();
    // Resolve undefined symbols through the salsa library index when one is
    // installed (HIGH-durability, so it survives keystrokes); else fall back to
    // the threaded `provider`. The query memoizes and backdates across body edits.
    let resolution = analysis
        .library_index()
        .map(|manifest| external_resolution(db, manifest, prepared.active));
    let topics = roxygen_topics_for(db, &active_path);
    lint_parsed_file(
        db,
        prepared.active,
        &active_path,
        &prepared.rules,
        provider,
        &FileContext {
            project: Some(&file_scope),
            deprecations: Some(crate::project::deprecation::project_deprecations(db)),
            resolution,
            package: package_facts_for(db, &active_path),
            topics,
            registered_roxygen_tags: topics.map(|topics| &topics.registered_tags),
        },
    )
}

/// Lint `path` (already tracked in `db` as `active`, carrying the live editor
/// buffer) with cross-file resolution. Thin wrapper over the write-phase
/// ([`prepare_document_in_project`]) and read-phase ([`analyze_prepared`]); used
/// by the CLI and tests. The LSP drives the two phases separately so the
/// read-phase can run cancellably off its lint thread.
pub fn check_document_in_project(
    db: &mut IncrementalDatabase,
    path: &Path,
    active: SourceFile,
    config: &LintConfig,
    provider: &dyn SymbolProvider,
) -> Result<Vec<Diagnostic>, LintError> {
    let (rules, unknown) = ResolvedRules::resolve(config);
    if let Some(rule) = unknown.into_iter().next() {
        return Err(LintError::UnknownRule { rule });
    }
    ensure_workspace_for(db, path, active);
    db.set_s7_floor(active, config.compat.s7_version());
    match prepare_document_in_project(db, path, active, Arc::new(rules)) {
        Some(prepared) => {
            let analysis = db.snapshot();
            Ok(analyze_prepared(&analysis, &prepared, provider))
        }
        None => Ok(Vec::new()),
    }
}

/// Convenience: lint a single in-memory document by path + text (used by quick
/// fixes and tests). Builds a one-shot database; the LSP's hot lint path uses
/// [`check_tracked_file`] against its persistent database instead.
pub fn check_document(
    path: &Path,
    content: &str,
    config: &LintConfig,
) -> Result<Vec<Diagnostic>, LintError> {
    check_document_with_provider(path, content, config, &default_symbol_provider())
}

/// Read-phase of cross-file `DESCRIPTION` linting (`&db` only — no disk, no
/// writes), the DCF twin of [`analyze_prepared`].
///
/// The language server's counterpart to pass 3 of [`check_paths_with_index`]:
/// same project graph, same [`PackageUsage`], so `unused-dependency` says the
/// same thing in the editor as it does on the CLI. Safe on a db clone; salsa
/// aborts it with [`salsa::Cancelled`] if a write races.
///
/// The buffer is passed in rather than read back out of the db because the
/// editor's unsaved text is the authority — the tracked input may lag it by a
/// keystroke.
pub fn check_description_in_project(
    analysis: &Analysis,
    path: &Path,
    content: &str,
    rules: &ResolvedRules,
) -> Vec<Diagnostic> {
    let db = analysis.as_db();
    let usage = package_usage_for(db, path);
    let sources = path.parent().and_then(PackageSourceInventory::read);
    lint_description_source(path, content, rules, usage, sources.as_ref()).1
}

/// Lint one `DESCRIPTION` buffer: parse it as DCF, and either report the
/// parser's diagnostics or run the configured [`DcfRule`]s over the document.
///
/// **Parse diagnostics block the rules**, exactly as they do for R
/// (`.claude/rules/linter.md`): a `DESCRIPTION` that `read.dcf` would reject is
/// a fix-this-first state, and `LintStatus` must not mean different things for
/// different file types. The whole policy lives in this one function, so
/// reporting-without-blocking would be a one-line change here rather than a
/// scattered one.
///
/// [`DcfRule`]: super::rules::DcfRule
pub(crate) fn lint_description_source(
    path: &Path,
    content: &str,
    rules: &ResolvedRules,
    usage: Option<&PackageUsage>,
    sources: Option<&PackageSourceInventory>,
) -> (LintStatus, Vec<Diagnostic>) {
    let parsed = crate::dcf::parse(content);
    if !parsed.diagnostics.is_empty() {
        let data: Vec<ParseDiagnosticData> = parsed.diagnostics.iter().map(Into::into).collect();
        return (
            LintStatus::ParseDiagnostics { count: data.len() },
            syntax_error_diagnostics(&data, path),
        );
    }

    let document = parsed.document();
    let facts = DescriptionFacts::from_document(&document);
    let mut diagnostics =
        run_dcf_rules(rules, path, &parsed.cst, &document, &facts, usage, sources);
    for d in &mut diagnostics {
        d.path = path.to_path_buf();
    }
    let status = if diagnostics.is_empty() {
        LintStatus::Clean
    } else {
        LintStatus::Findings {
            count: diagnostics.len(),
        }
    };
    (status, diagnostics)
}

/// Lint a single in-memory `DESCRIPTION` by path + text — the DCF twin of
/// [`check_document`], used by the docs generator and tests.
///
/// No database: a document's facts come from the document itself, and no
/// cross-file question is answerable from one buffer anyway.
pub fn check_description_document(
    path: &Path,
    content: &str,
    config: &LintConfig,
) -> Result<Vec<Diagnostic>, LintError> {
    let (rules, unknown) = ResolvedRules::resolve(config);
    if let Some(rule) = unknown.into_iter().next() {
        return Err(LintError::UnknownRule { rule });
    }
    Ok(lint_description_source(path, content, &rules, None, None).1)
}

/// Lint the contents of a package README with the resolved configuration.
pub(crate) fn check_readme_document(
    path: &Path,
    content: &str,
    config: &LintConfig,
) -> Result<Vec<Diagnostic>, LintError> {
    let (rules, unknown) = ResolvedRules::resolve(config);
    if let Some(rule) = unknown.into_iter().next() {
        return Err(LintError::UnknownRule { rule });
    }
    Ok(run_readme_rules(&rules, path, content))
}

/// Like [`check_document`] but with a caller-supplied symbol provider.
pub fn check_document_with_provider(
    path: &Path,
    content: &str,
    config: &LintConfig,
    provider: &dyn SymbolProvider,
) -> Result<Vec<Diagnostic>, LintError> {
    let mut db = IncrementalDatabase::default();
    let file = db.upsert_file(path, content.to_string());
    db.set_s7_floor(file, config.compat.s7_version());
    if let Some(package) = package_root(path) {
        db.refresh_descriptions([package]);
        db.set_package_metadata(crate::project::discover_packages(&[path.to_path_buf()]));
    }
    // `add_file` tracks the buffer pathless; the lint path still knows the real
    // location, so resolve the package-wide roxygen markdown default from it.
    db.set_roxygen_markdown(
        file,
        crate::project::description::roxygen_markdown_default_for_file(path),
    );
    check_tracked_file(&db, file, path, config, provider)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_discovery::DiscoveredFiles;
    use crate::incremental::QueryKind;

    #[test]
    fn batch_prepares_lexical_class_facts_before_building_the_shared_index() {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(2)
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let class = dir.path().join("class.R");
        let consumer = dir.path().join("consumer.R");
        fs::write(
            &class,
            "A <- R6::R6Class(public = list(read = function() self))\n",
        )
        .unwrap();
        fs::write(&consumer, "A$new()\n").unwrap();
        let discovered = DiscoveredFiles {
            r: vec![class, consumer],
            description: Vec::new(),
            readme: Vec::new(),
        };
        let config = LintConfig::default();
        let index = Arc::new(IndexedProvider::empty());
        let mut db = IncrementalDatabase::default();
        db.clear_query_log();

        let result = pool
            .install(|| {
                check_files_in(&mut db, discovered, &|_| &config, &|_| &index, |_| Ok(None))
            })
            .unwrap();

        assert_eq!(result.checked_files, 2);
        let events = db.query_log();
        let first_class_build = events
            .iter()
            .position(|event| event.kind == QueryKind::ProjectClasses)
            .unwrap();
        assert_eq!(
            events[..first_class_build]
                .iter()
                .filter(|event| event.kind == QueryKind::FileClassDefs)
                .count(),
            2
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == QueryKind::ProjectClasses)
                .count(),
            1
        );
    }
}
