use std::collections::BTreeSet;

use super::*;
use crate::semantic::LoadedPackage;

/// A lint request handed to the dedicated lint thread.
pub(crate) struct LintRequest {
    pub(crate) uri: Uri,
    pub(crate) path: PathBuf,
    pub(crate) buffer: Arc<TextBuffer>,
    /// Precise per-change edits transforming the *previously sent* buffer into
    /// `text` (Stage B), in application order. Threaded to `parsed_document` for
    /// a precise multi-edit reparse; empty means "no hint, use `diff_edit`". The
    /// coalescing in [`LintWorker::enqueue`] concatenates these across superseded
    /// requests so none are lost.
    pub(crate) edits: Vec<Edit>,
    pub(crate) version: i32,
    /// Which grammar `buffer` is in, decided at `didOpen`. Picks the pipeline in
    /// [`LintWorker::start`]; the two share the queue, the in-flight slot, and
    /// the coalescing, but nothing below them.
    pub(crate) kind: DocumentKind,
    pub(crate) lint_config: LintConfig,
    pub(crate) index_config: IndexConfig,
}

pub(crate) enum LintMsg {
    // Boxed: `LintRequest` is much larger than the other variant, so boxing keeps
    // the enum (and every channel slot) small.
    Request(Box<LintRequest>),
    /// A closed DESCRIPTION must lose its queued buffer before disk facts are
    /// restored, or a pending fan-out lint can reinstall the unsaved text.
    CloseDescription {
        uri: Uri,
        path: PathBuf,
    },
    /// Seed the explicit workspace file-set when workspace folders are added.
    /// Handled on the lint thread, the sole db writer.
    SeedWorkspace {
        roots: Vec<PathBuf>,
    },
    /// Files were renamed on disk (`workspace/didRenameFiles`). Refresh the db's
    /// membership so cross-file analysis tracks the new paths. Handled on the lint
    /// thread, the sole db writer.
    RenameFiles {
        renames: Vec<(PathBuf, PathBuf)>,
    },
    /// On-disk files changed outside the editor (`workspace/didChangeWatchedFiles`):
    /// `.R` create/delete/change and `DESCRIPTION`/`NAMESPACE` edits. Refreshes db
    /// membership and package metadata so cross-file analysis tracks the new state.
    /// Handled on the lint thread, the sole db writer. (`arity.toml` changes are
    /// handled on the main loop, which owns the config cache.)
    WatchedFiles {
        batch: WatchedFilesBatch,
    },
    /// Config or Git root markers changed. The main loop refreshes config and
    /// schedules the re-lint after this write has refreshed script directories.
    RefreshExecutionDirectories,
}

/// Spawn the dedicated lint thread that owns the persistent salsa database.
pub(crate) fn spawn_lint_thread(
    lint_rx: Receiver<LintMsg>,
    read_rx: Receiver<ReadJob>,
    out_tx: Sender<Outbound>,
    read_spawner: Spawner,
    position_encoding: PositionEncoding,
    workspace_roots: Vec<PathBuf>,
    config_options: ConfigOptions,
) -> JoinHandle<()> {
    let (build_tx, build_rx) = crossbeam_channel::unbounded::<IndexedProvider>();
    let (remote_tx, remote_rx) = crossbeam_channel::unbounded::<RemoteExports>();
    let (done_tx, done_rx) = crossbeam_channel::unbounded::<AnalyzeDone>();
    std::thread::Builder::new()
        .name("arity-lint".to_string())
        .spawn(move || {
            // The single-thread index pool isolates the one unbounded-duration
            // job (background package harvesting) from the read pool, so a long
            // build can never starve a latency-sensitive read. Owned by the
            // worker, so its thread lives exactly as long as the lint thread.
            let mut worker = LintWorker {
                db: IncrementalDatabase::default(),
                config_options,
                index_install: None,
                index_attempts: HashSet::new(),
                remote_install: None,
                remote_attempts: HashSet::new(),
                out_tx,
                build_tx,
                remote_tx,
                done_tx,
                inflight: None,
                pending: HashMap::new(),
                read_spawner,
                index_pool: TaskPool::new("arity-index", 1),
                resolved_rules: None,
                deprecations: HashMap::new(),
                position_encoding,
            };
            // Reads use a separate channel and could otherwise overtake a
            // queued seed, making the first workspace symbol search empty.
            if !workspace_roots.is_empty() {
                guard("initial workspace seed", || {
                    worker.seed_workspace(workspace_roots)
                });
            }
            worker.run(&lint_rx, &read_rx, &build_rx, &remote_rx, &done_rx);
        })
        .expect("spawn lint thread")
}

/// Signal from a finished read-phase ([`LintWorker::spawn_analyze`]) back to the
/// lint thread: the analyze for `uri`@`version` has completed (or unwound on
/// cancellation) and dropped its db clone, so the in-flight slot is free.
pub(crate) struct AnalyzeDone {
    deprecations: Option<Arc<crate::project::deprecation::Deprecations>>,
    uri: Uri,
    version: i32,
    index: Option<IndexRequest>,
}

/// Reuse the lint's semantic snapshot for package discovery. The writer owns
/// harvest and fetch attempts and receives only the package lists.
struct IndexRequest {
    anchor: PathBuf,
    cache_root: PathBuf,
    config: IndexConfig,
    declared: Vec<SmolStr>,
    referenced: Vec<SmolStr>,
    attached: Vec<LoadedPackage>,
}

impl IndexRequest {
    fn with_references(mut self, model: &SemanticModel) -> Self {
        self.referenced = model.referenced_packages().to_vec();
        self.attached = model.loaded_packages().to_vec();
        self
    }
}

/// The single in-flight read-phase analyze, if any.
pub(crate) struct InflightAnalyze {
    uri: Uri,
    version: i32,
}

/// What [`LintWorker::try_dispatch`] should do given the in-flight analyze and
/// the pending queue. Pure decision (see [`decide`]) so it can be unit-tested.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DispatchAction {
    /// Idle with nothing queued, or busy with no newer edit for the in-flight
    /// URI: leave the in-flight analyze running and wait for its `done`.
    Wait,
    /// The slot is free; start a fresh analyze for this URI.
    Start(Uri),
    /// A strictly-newer edit for the *in-flight* URI arrived; cancel the running
    /// analyze and start this URI. Only ever the in-flight URI — a different
    /// pending URI must never cancel the in-flight one (it would drop that
    /// file's diagnostics under `RelintAll`).
    SupersedeAndStart(Uri),
}

/// Decide the next dispatch action. `inflight` is the running analyze's
/// `(uri, version)`, if any; `pending` maps each queued URI to its latest
/// version. Cancel only on a strictly-newer edit of the *same* URI.
pub(crate) fn decide(inflight: Option<(&Uri, i32)>, pending: &HashMap<Uri, i32>) -> DispatchAction {
    match inflight {
        None => match pending.keys().next() {
            Some(uri) => DispatchAction::Start(uri.clone()),
            None => DispatchAction::Wait,
        },
        Some((uri, version)) => {
            if pending.get(uri).is_some_and(|&v| v > version) {
                DispatchAction::SupersedeAndStart(uri.clone())
            } else {
                DispatchAction::Wait
            }
        }
    }
}

/// Run `f` on the lint thread, catching any panic so a single malformed request
/// can't take down the sole salsa-db writer and, with it, the whole server. This
/// mirrors the read pool's per-job `catch_unwind` (see [`task_pool`]); the lint
/// thread and main loop were the two places a panic still meant process death.
/// Returns `true` if `f` ran to completion, `false` if it panicked (logged). The
/// db's internal mutexes recover from poisoning (see `IncrementalDatabase`), so a
/// panic mid-write leaves the db usable for the next request rather than bricked.
/// Also used by the main loop (`server::main_loop`) to isolate request handlers.
pub(crate) fn guard(label: &str, f: impl FnOnce()) -> bool {
    match std::panic::catch_unwind(AssertUnwindSafe(f)) {
        Ok(()) => true,
        Err(panic) => {
            let msg = panic
                .downcast_ref::<&'static str>()
                .copied()
                .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("<non-string panic payload>");
            log::error!("lint thread caught panic in {label}: {msg}");
            false
        }
    }
}

/// The identity of the harvested provider currently installed in the salsa
/// [`LibraryIndex`]: which cache root it was read from — `None` when no root
/// resolved and an *empty* provider was installed so analysis still takes the
/// salsa resolution path — and the `meta.json` stamp observed at load. Compared
/// on every lint, so a different workspace folder's cache root, a `cache-dir`
/// config edit, or an external `arity index` run each swap a fresh provider in.
#[derive(PartialEq, Eq)]
struct InstalledIndex {
    root: Option<PathBuf>,
    meta_stamp: Option<(std::time::SystemTime, u64)>,
}

pub(crate) struct LintWorker {
    db: IncrementalDatabase,
    config_options: ConfigOptions,
    /// What the salsa [`LibraryIndex`] singleton's harvested provider was
    /// loaded from. The singleton holds exactly one provider, so this is one
    /// installed identity, not a set of roots ever seen: a set could never
    /// converge back after two roots alternate (a multi-folder workspace with
    /// distinct `cache-dir`s), leaving the earlier root's documents resolving
    /// against the wrong cache. `None` until the first lint.
    index_install: Option<InstalledIndex>,
    /// Packages a background harvest has already been scheduled for this session
    /// — never retried, so a not-installed package doesn't loop.
    index_attempts: HashSet<SmolStr>,
    /// The cache root whose remote-sidecar disk cache is currently warmed into
    /// the salsa [`LibraryIndex`]'s `remote` field. One installed identity for
    /// one slot, like [`index_install`](Self::index_install).
    remote_install: Option<PathBuf>,
    /// Packages a remote-sidecar fetch has already been attempted for this session
    /// — never retried, so a package absent from the sidecar doesn't loop.
    remote_attempts: HashSet<SmolStr>,
    out_tx: Sender<Outbound>,
    /// A finished background harvest sends its freshly-loaded index here; the
    /// lint thread (sole writer) installs it into salsa at HIGH durability.
    build_tx: Sender<IndexedProvider>,
    /// A finished sidecar fetch sends its freshly-fetched names-only batch here;
    /// the lint thread (sole writer) merges and reinstalls it at HIGH durability.
    remote_tx: Sender<RemoteExports>,
    /// Read-phase workers signal completion here so the lint thread can free the
    /// in-flight slot and dispatch the next pending lint.
    done_tx: Sender<AnalyzeDone>,
    /// The single in-flight read-phase analyze, if any. At most one runs at a
    /// time: the write-phase needs exclusive `&mut db`, and salsa cancellation is
    /// global, so a second concurrent analyze couldn't be canceled selectively.
    inflight: Option<InflightAnalyze>,
    /// Coalesced lint queue: the latest pending request per URI. Persists across
    /// `select!` iterations (it used to be a per-iteration local).
    pending: HashMap<Uri, LintRequest>,
    /// Submit-side handle onto the read pool, shared with the main loop. Used for
    /// read jobs (formatting, hover) and the analyze read-phase.
    read_spawner: Spawner,
    /// Single-thread pool that isolates background package indexing — the one
    /// unbounded-duration job — from the read pool.
    index_pool: TaskPool,
    /// Compare only results using the same library cache. Alternating between
    /// roots with different attached exports must never cause a relint loop.
    deprecations: HashMap<Option<PathBuf>, Arc<crate::project::deprecation::Deprecations>>,
    /// The resolved rule set, cached across keystrokes and rebuilt only when the
    /// lint config changes. Resolving instantiates the rule registry and derives
    /// the dispatch table + severity map ([`ResolvedRules`]); doing it once per
    /// config keeps that off the per-keystroke path. Shared into each
    /// [`prepare_document_in_project`](crate::linter::check::prepare_document_in_project)
    /// as an `Arc`. `None` until the first lint; the tuple's first element is the
    /// config it was resolved for.
    resolved_rules: Option<(LintConfig, Arc<ResolvedRules>)>,
    /// The session's negotiated position encoding, used when rendering
    /// diagnostics and passed to each read job so its LSP positions match.
    position_encoding: PositionEncoding,
}

impl LintWorker {
    fn run(
        &mut self,
        lint_rx: &Receiver<LintMsg>,
        read_rx: &Receiver<ReadJob>,
        build_rx: &Receiver<IndexedProvider>,
        remote_rx: &Receiver<RemoteExports>,
        done_rx: &Receiver<AnalyzeDone>,
    ) {
        loop {
            select! {
                recv(lint_rx) -> msg => {
                    let Ok(msg) = msg else { break };
                    // Coalesce: keep only the latest version per URI, so a fast
                    // typist's stale edits are dropped before they're ever linted.
                    // A `SeedWorkspace` is applied inline (it's the db writer).
                    // Guarded: a panic in one request must not kill the thread.
                    guard("lint message", || {
                        self.handle_lint_msg(msg);
                        while let Ok(m) = lint_rx.try_recv() {
                            self.handle_lint_msg(m);
                        }
                        self.try_dispatch();
                    });
                }
                recv(done_rx) -> done => {
                    let Ok(done) = done else { continue };
                    guard("analyze done", || {
                        // Free the slot only if this `done` is for the *current*
                        // in-flight analyze — a late `done` from a superseded one
                        // (different version) must not clear the new analyze.
                        if matches!(&self.inflight, Some(f) if f.uri == done.uri && f.version == done.version) {
                            self.inflight = None;
                            if let Some(current) = done.deprecations {
                                let root = self.index_install.as_ref().and_then(|index| index.root.clone());
                                if let Some(old) = self.deprecations.insert(root, Arc::clone(&current))
                                    && !Arc::ptr_eq(&old, &current) && old != current
                                {
                                    let _ = self.out_tx.send(Outbound::RelintAll);
                                }
                            }
                            if let Some(index) = done.index {
                                self.update_package_index(&index);
                            }
                        }
                        self.try_dispatch();
                    });
                }
                recv(read_rx) -> job => {
                    let Ok(mut job) = job else { continue };
                    // Mint a short-lived read-only snapshot and run the job off the
                    // lint thread. The clone is dropped inside `run_read`, so the
                    // next write isn't blocked once the read finishes (or a racing
                    // write trips `salsa::Cancelled`, handled by the fallback).
                    guard("read job dispatch", || {
                        // Capture the DESCRIPTION floor before the snapshot can be
                        // canceled so the standalone fallback gets the same floor.
                        if let ReadJob::Completion { path, s7_floor, .. }
                        | ReadJob::SignatureHelp { path, s7_floor, .. }
                        | ReadJob::Definition { path, s7_floor, .. }
                        | ReadJob::Implementation { path, s7_floor, .. }
                        | ReadJob::DocumentSymbol { path, s7_floor, .. } = &mut job
                            && s7_floor.is_none()
                        {
                            *s7_floor = crate::project::package_facts_for(&self.db, path)
                                .and_then(|facts| facts.compat.s7.clone());
                        }
                        let snapshot = self.db.snapshot();
                        let encoding = self.position_encoding;
                        self.read_spawner
                            .spawn(move || run_read(snapshot, encoding, job));
                    });
                }
                recv(build_rx) -> built => {
                    let Ok(indexed) = built else { continue };
                    guard("index install", || {
                        // Sole writer installs the freshly-harvested index at HIGH
                        // durability, then re-lints every open document against it.
                        self.db.set_library_index(indexed);
                        let _ = self.out_tx.send(Outbound::RelintAll);
                    });
                }
                recv(remote_rx) -> fetched => {
                    let Ok(fetched) = fetched else { continue };
                    guard("sidecar install", || {
                        // Merge the freshly-fetched names into the live sidecar and
                        // reinstall it (HIGH durability), then re-lint every document.
                        let mut merged = self
                            .db
                            .remote_exports()
                            .map(|a| (*a).clone())
                            .unwrap_or_default();
                        merged.merge_from(fetched);
                        self.db.set_remote_exports(merged);
                        let _ = self.out_tx.send(Outbound::RelintAll);
                    });
                }
            }
        }
    }

    /// Dispatch a lint-channel message: queue a request, or apply a workspace
    /// seed inline (the lint thread is the sole db writer).
    fn handle_lint_msg(&mut self, msg: LintMsg) {
        match msg {
            LintMsg::Request(req) => self.enqueue(*req),
            LintMsg::CloseDescription { uri, path } => {
                self.pending.remove(&uri);
                self.on_watched_files(WatchedFilesBatch {
                    meta_changed: vec![(path, WatchedKind::Description)],
                    ..Default::default()
                });
            }
            LintMsg::SeedWorkspace { roots } => self.seed_workspace(roots),
            LintMsg::RenameFiles { renames } => self.rename_files(renames),
            LintMsg::WatchedFiles { batch } => self.on_watched_files(batch),
            LintMsg::RefreshExecutionDirectories => {
                self.db.refresh_execution_directories();
                self.refresh_s7_floors();
            }
        }
    }

    /// Walk the workspace roots once and install the discovered `.R` files as the
    /// explicit [`Workspace`](crate::incremental::Workspace) file-set, unioned with
    /// anything already tracked. Pre-warms cross-file membership so later edits
    /// don't re-walk (see [`seed_workspace_for`](crate::linter::check::seed_workspace_for)).
    fn seed_workspace(&mut self, roots: Vec<PathBuf>) {
        let mut files: Vec<SourceFile> = self
            .db
            .workspace()
            .map(|ws| ws.members(&self.db).to_vec())
            .unwrap_or_default();
        for root in &roots {
            for path in crate::linter::check::scope_members_at(root, &self.config_options) {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    files.push(self.db.upsert_file(&path, text));
                }
            }
        }
        self.db.set_workspace_members(files, roots);
        self.refresh_s7_floors();
    }

    fn refresh_s7_floors(&mut self) {
        let Some(workspace) = self.db.workspace() else {
            return;
        };
        let files = workspace.members(&self.db).clone();
        crate::linter::check::seed_s7_floors_from_config(
            &mut self.db,
            &files,
            &self.config_options,
        );
    }

    /// Refresh db membership after a `workspace/didRenameFiles`, then re-lint
    /// every open document so `source()` edges re-resolve against the new graph.
    /// The db mutation is [`apply_file_renames`].
    fn rename_files(&mut self, renames: Vec<(PathBuf, PathBuf)>) {
        if apply_file_renames(&mut self.db, &renames, &self.config_options) {
            self.refresh_s7_floors();
            let _ = self.out_tx.send(Outbound::RelintAll);
        }
    }

    /// Apply a `workspace/didChangeWatchedFiles` batch to the db, then re-lint if
    /// anything changed. `.R` content changes to tracked-but-unopened files refresh
    /// their text; `.R` create/delete adjusts membership (which cascades a package
    /// graph refresh); a bare `NAMESPACE` edit, or a `DESCRIPTION` event that moves
    /// package-ness, refreshes the graph on its own, while an edit to a tracked
    /// root's `DESCRIPTION` re-reads only that file. See [`WatchedFilesBatch`].
    fn on_watched_files(&mut self, batch: WatchedFilesBatch) {
        let mut relint = false;

        // Content changed on disk for a member that isn't open in the editor (open
        // buffers are authoritative and were filtered out by the classifier).
        for path in &batch.r_changed {
            if let Ok(text) = std::fs::read_to_string(path) {
                self.db.upsert_file(path, text);
                relint = true;
            }
        }

        // Create/delete reshapes membership; that already refreshes the package
        // graph (see `set_workspace_members`), so a bare metadata edit only needs a
        // standalone refresh when membership didn't move.
        let member_changed = if batch.r_created.is_empty() && batch.r_deleted.is_empty() {
            false
        } else {
            apply_r_membership(
                &mut self.db,
                &batch.r_created,
                &batch.r_deleted,
                &self.config_options,
            )
        };
        relint |= member_changed;
        if member_changed {
            self.refresh_s7_floors();
        }

        if !member_changed {
            // Refresh only what actually moved. A `NAMESPACE` change reshapes
            // the package graph, and so does a `DESCRIPTION` whose arrival or
            // departure changes which directories are packages
            // ([`description_edit_is_local`]). An edit to a known root's
            // `DESCRIPTION` needs nothing but its own text re-read.
            let mut refresh_graph = false;
            for (path, kind) in &batch.meta_changed {
                match kind {
                    WatchedKind::Namespace => refresh_graph = true,
                    WatchedKind::Description => match path.parent() {
                        Some(root)
                            if description_edit_is_local(
                                path,
                                self.db.lookup_description(root).is_some(),
                            ) =>
                        {
                            let root = root.to_path_buf();
                            relint |= self.db.refresh_description(&root);
                        }
                        _ => refresh_graph = true,
                    },
                    _ => {}
                }
            }
            if refresh_graph {
                relint |= self.db.refresh_package_graph();
            }
        }

        // A `DESCRIPTION` (or `man/roxygen/meta.R`) edit may flip the
        // package-wide roxygen markdown default; re-resolve it for every
        // tracked file. Unchanged resolutions write nothing, so the common
        // case invalidates no parse. A `NAMESPACE` change cannot flip it.
        if batch.touches_roxygen_options() {
            relint |= self.db.refresh_roxygen_markdown();
        }

        if relint {
            let _ = self.out_tx.send(Outbound::RelintAll);
        }
    }

    /// Keep the latest request at the highest document version per URI. A config
    /// reload can change lint settings without changing the document version.
    /// Superseding a pending request **prepends** its unconsumed edits to `req`'s, so
    /// the precise Stage-B edit sequence spanning the last-parsed buffer to `req`
    /// stays intact across coalescing (an incomplete sequence merely fails the
    /// `reparse_edits` guard and falls back to `diff_edit`, never miscomputes).
    fn enqueue(&mut self, mut req: LintRequest) {
        match self.pending.remove(&req.uri) {
            Some(existing) if existing.version > req.version => {
                // Out-of-order stale request: keep the newer pending one as-is.
                self.pending.insert(req.uri.clone(), existing);
            }
            Some(mut existing) => {
                existing.edits.append(&mut req.edits);
                req.edits = existing.edits;
                self.pending.insert(req.uri.clone(), req);
            }
            None => {
                self.pending.insert(req.uri.clone(), req);
            }
        }
    }

    /// Start lints until the slot is occupied or the queue is exhausted (see
    /// [`decide`]). Cancels the in-flight analyze only when superseded by a newer
    /// edit of the *same* URI. Loops because a [`start`](Self::start) that hits a
    /// parse error spawns no worker (and thus no `done`), so the next pending URI
    /// must be picked up here rather than stalling until the next event — this is
    /// what keeps a multi-URI `RelintAll` draining.
    fn try_dispatch(&mut self) {
        loop {
            let versions: HashMap<Uri, i32> = self
                .pending
                .iter()
                .map(|(uri, req)| (uri.clone(), req.version))
                .collect();
            let inflight = self.inflight.as_ref().map(|f| (&f.uri, f.version));
            let uri = match decide(inflight, &versions) {
                DispatchAction::Wait => return,
                DispatchAction::Start(uri) => uri,
                DispatchAction::SupersedeAndStart(uri) => {
                    self.db.trigger_cancellation();
                    self.inflight = None;
                    uri
                }
            };
            let Some(req) = self.pending.remove(&uri) else {
                return;
            };
            // A spawned worker occupies the slot; stop. Otherwise (parse error /
            // bad config) the slot is still free, so loop to the next pending URI.
            if self.start(req) {
                return;
            }
        }
    }

    /// Resolve the rule set for `config`, reusing the cached `Arc` when the config
    /// is unchanged (the common keystroke case). On the first lint or a config
    /// change it re-resolves and re-caches; an unknown rule ID surfaces as `Err`
    /// and is *not* cached, so a corrected config on the next lint re-resolves.
    fn resolved_rules(&mut self, config: &LintConfig) -> Result<Arc<ResolvedRules>, LintError> {
        if let Some((cfg, rules)) = &self.resolved_rules
            && cfg == config
        {
            return Ok(Arc::clone(rules));
        }
        let (rules, unknown) = ResolvedRules::resolve(config);
        if let Some(rule) = unknown.into_iter().next() {
            return Err(LintError::UnknownRule { rule });
        }
        let rules = Arc::new(rules);
        self.resolved_rules = Some((config.clone(), Arc::clone(&rules)));
        Ok(rules)
    }

    /// Run one lint: the write-phase (`&mut db`, on this thread) then the
    /// read-phase analyze on the read pool holding a db clone. Returning to
    /// `select!` right after spawning keeps reads responsive (problem 2) and lets
    /// a fresher edit cancel the analyze (problem 1).
    ///
    /// Returns `true` if a worker was spawned (the in-flight slot is now busy),
    /// `false` if the buffer couldn't be linted (no worker, slot still free).
    fn start(&mut self, req: LintRequest) -> bool {
        match req.kind {
            DocumentKind::R => self.start_r(req),
            DocumentKind::Description => self.start_description(req),
            DocumentKind::Rd => false,
        }
    }

    /// The R pipeline: parse + model + cross-file rules over a `SourceFile`.
    fn start_r(&mut self, mut req: LintRequest) -> bool {
        let anchor = req
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));

        // Resolved once per request and threaded to every consumer below, so
        // the env lookup isn't repeated four times on the keystroke path.
        let cache_root = resolve_cache_root(None, req.index_config.cache_dir.as_deref()).ok();
        self.ensure_index(cache_root.as_deref());
        self.ensure_remote(cache_root.as_deref(), &req.index_config);

        let is_package_source = anchor.file_name().is_some_and(|name| name == "R");
        let previous_tags = if is_package_source {
            self.db
                .lookup_file(&req.path)
                .map(|file| {
                    crate::incremental::file_registered_roxygen_tags(&self.db, file).clone()
                })
                .unwrap_or_default()
        } else {
            Default::default()
        };
        let active = self.db.upsert_file(&req.path, req.buffer.text_arc());
        self.db
            .set_s7_floor(active, req.lint_config.compat.s7_version());
        self.db.stage_edits(active, std::mem::take(&mut req.edits));
        // Ensure the active file's project is in the workspace file-set. Lazy:
        // only walks disk when the file isn't already a member (the initialize
        // seed covers the common case), so discovery leaves the keystroke path.
        crate::linter::check::ensure_workspace_for_with_config(
            &mut self.db,
            &req.path,
            active,
            &self.config_options,
        );
        // A registration change can change diagnostics in other R buffers.
        if is_package_source
            && crate::incremental::file_registered_roxygen_tags(&self.db, active) != &previous_tags
        {
            let _ = self.out_tx.send(Outbound::RelintAll);
        }

        // Resolve the rule set (cached across keystrokes; rebuilt only on a config
        // change). An unknown-rule config error clears stale diagnostics and runs
        // no worker, leaving the slot free.
        let rules = match self.resolved_rules(&req.lint_config) {
            Ok(rules) => rules,
            Err(_) => {
                self.publish_empty(&req);
                return false;
            }
        };
        let prepared = match crate::linter::check::prepare_document_in_project(
            &mut self.db,
            &req.path,
            active,
            rules,
        ) {
            Some(prepared) => prepared,
            // Parse errors (None): the rules can't run, but the parser's
            // diagnostics are still published so the editor shows the error.
            None => {
                let findings = crate::linter::syntax_error_diagnostics(
                    self.db.parse_diagnostics(active),
                    &req.path,
                );
                let buffer = Arc::clone(&req.buffer);
                return self.spawn_analyze(&req, buffer, None, move |_| findings);
            }
        };

        let index = self
            .index_request(&req, anchor, cache_root)
            .map(|request| (active, request));

        // The snapshot carries the salsa library index, so `analyze_prepared`
        // resolves undefined symbols through it; this provider is only the
        // fallback for rules that read static base-R facts (`is_base`).
        let fallback = CompositeProvider::base_only();
        let buffer = Arc::clone(&req.buffer);
        self.spawn_analyze(&req, buffer, index, move |analysis| {
            crate::linter::check::analyze_prepared(analysis, &prepared, &fallback)
        })
    }

    /// The `DESCRIPTION` pipeline: DCF parse + the packaging rules.
    ///
    /// Gated on the file sitting at its own package root, which mirrors the
    /// CLI's *walk* policy rather than its explicit-path one. The CLI lints any
    /// `DESCRIPTION` a user names, but an editor sends every file a user so much
    /// as glances at — a grep hit, a git diff, a testthat fixture package — and
    /// answering those with a screenful of missing-field findings is noise about
    /// a file whose author was never addressing us.
    fn start_description(&mut self, req: LintRequest) -> bool {
        // An `untitled:` buffer has no root and so no package to be part of.
        // `send_lint` synthesizes a bare `DESCRIPTION` for it, whose parent is
        // the empty path.
        let Some(root) = req.path.parent().filter(|p| !p.as_os_str().is_empty()) else {
            self.publish_empty(&req);
            return false;
        };
        if !crate::file_discovery::is_own_package_root(root) {
            self.publish_empty(&req);
            return false;
        }
        let root = root.to_path_buf();

        if self.db.lookup_description(&root).is_none() {
            self.seed_workspace(vec![root.clone()]);
        }

        let before = self
            .db
            .lookup_description(&root)
            .map(|file| crate::incremental::description_facts(&self.db, file).clone());
        let (file, _) = self.db.upsert_description(&root, req.buffer.text_arc());
        let after = crate::incremental::description_facts(&self.db, file);
        if before.as_ref() != Some(after) {
            // A `Roxygen` field change can flip the package-wide markdown
            // default, which every roxygen block in `R/` is parsed against.
            self.db.refresh_roxygen_markdown();
            let _ = self.out_tx.send(Outbound::RelintAll);
        }

        let cache_root = resolve_cache_root(None, req.index_config.cache_dir.as_deref()).ok();
        self.ensure_index(cache_root.as_deref());
        self.ensure_remote(cache_root.as_deref(), &req.index_config);
        // A `DESCRIPTION` names exactly the packages its author is entitled to
        // use, so opening one warms the harvest for them — no R source needed.
        if let Some(index) = self.index_request(&req, root, cache_root) {
            self.update_package_index(&index);
        }

        let rules = match self.resolved_rules(&req.lint_config) {
            Ok(rules) => rules,
            Err(_) => {
                self.publish_empty(&req);
                return false;
            }
        };

        let buffer = Arc::clone(&req.buffer);
        let path = req.path.clone();
        let content = req.buffer.text_arc();
        self.spawn_analyze(&req, buffer, None, move |analysis| {
            crate::linter::check::check_description_in_project(analysis, &path, &content, &rules)
        })
    }

    /// Occupy the in-flight slot and run `analyze` on the read pool against a db
    /// clone, publishing its findings for `req` and freeing the slot once that
    /// clone has dropped.
    ///
    /// The read-phase shape is the same for both grammars, so this is the one
    /// place it lives — including the drop-before-`done` ordering, which is not
    /// optional (see below). A superseding edit (or any write) trips
    /// `salsa::Cancelled`, caught here so a canceled analyze publishes nothing;
    /// the main loop's version gate is the backstop.
    ///
    /// Returns `true`: a worker was spawned, so the in-flight slot is now busy.
    fn spawn_analyze(
        &mut self,
        req: &LintRequest,
        buffer: Arc<TextBuffer>,
        discover_index: Option<(SourceFile, IndexRequest)>,
        analyze: impl FnOnce(&Analysis) -> Vec<Diagnostic> + Send + 'static,
    ) -> bool {
        let is_r = matches!(req.kind, DocumentKind::R);
        let snapshot = self.db.snapshot();
        let out_tx = self.out_tx.clone();
        let done_tx = self.done_tx.clone();
        let uri = req.uri.clone();
        let version = req.version;
        self.inflight = Some(InflightAnalyze {
            uri: uri.clone(),
            version,
        });

        let encoding = self.position_encoding;
        self.read_spawner.spawn(move || {
            let mut index = None;
            let mut deprecations = None;
            let result = salsa::Cancelled::catch(AssertUnwindSafe(|| {
                index = discover_index
                    .map(|(file, request)| request.with_references(snapshot.semantic_model(file)));
                let findings = analyze(&snapshot);
                if is_r {
                    deprecations = Some(Arc::clone(
                        crate::project::deprecation::project_deprecations(snapshot.as_db()),
                    ));
                }
                findings
            }));
            if let Ok(diagnostics) = result {
                let line_index = buffer.line_index();
                let diags: Vec<LspDiagnostic> = diagnostics
                    .iter()
                    .map(|d| to_lsp_diagnostic(d, line_index, encoding))
                    .collect();
                let _ = out_tx.send(Outbound::Diagnostics {
                    uri: uri.clone(),
                    version,
                    diags,
                    findings: Arc::new(diagnostics),
                });
            }
            drop(snapshot);
            let _ = done_tx.send(AnalyzeDone {
                deprecations,
                uri,
                version,
                index,
            });
        });
        true
    }

    /// Publish empty diagnostics for `req` (clears any stale findings) without
    /// running a worker. Used when the buffer can't be linted (bad config),
    /// mirroring the old early-return that always sent diagnostics.
    fn publish_empty(&self, req: &LintRequest) {
        let _ = self.out_tx.send(Outbound::Diagnostics {
            uri: req.uri.clone(),
            version: req.version,
            diags: Vec::new(),
            findings: Arc::new(Vec::new()),
        });
    }

    /// Keep the salsa [`LibraryIndex`] loaded from `cache_root`, reloading when
    /// the root or its `meta.json` stamp differs from what is installed. The
    /// stamp check (one stat per lint) is what makes an external `arity index`
    /// run — or a cache wipe — visible mid-session; without it nothing would
    /// ever re-read `meta.json`. A *lazy* load: construction reads `meta.json`
    /// only, and each package's membership and rich data are read on first use,
    /// so a long-lived session costs memory proportional to the packages
    /// actually asked about, not to everything ever harvested (issue #116).
    /// Runs on the lint thread (sole writer); the HIGH-durability set means
    /// keystrokes between reloads don't revalidate the library subgraph.
    ///
    /// When no cache root resolves, an *empty* provider is installed (matching
    /// the CLI): the singleton must exist so analysis takes the salsa
    /// resolution path, which alone folds the enclosing package's `Depends`
    /// attaches; the standalone fallback does not.
    fn ensure_index(&mut self, cache_root: Option<&Path>) {
        let current = InstalledIndex {
            root: cache_root.map(Path::to_path_buf),
            meta_stamp: cache_root.and_then(|r| Cache::new(r.to_path_buf()).meta_stamp()),
        };
        if self.index_install.as_ref() == Some(&current) {
            return;
        }
        let indexed = match &current.root {
            Some(root) => IndexedProvider::from_cache_lazy(&Cache::new(root.clone())),
            None => IndexedProvider::empty(),
        };
        // Readable packages, not `meta.json`'s claim: an orphaned meta whose
        // files are gone offers nothing worth refreshing hints over. Settling
        // the first readable package fills one membership; an orphaned meta
        // costs one failed open per named package, once per (re)load.
        let loaded_any = indexed.packages().any(|p| indexed.has_package(p));
        // A stamp change under an unchanged root means the cache itself moved
        // beneath open documents (an external harvest, a wipe): their published
        // findings are stale, so re-lint them. A *root* change must not
        // re-lint: with per-URI cache roots that would ping-pong forever.
        let externally_changed =
            matches!(&self.index_install, Some(prev) if prev.root == current.root);
        self.db.set_library_index(indexed);
        self.index_install = Some(current);
        if loaded_any {
            let _ = self.out_tx.send(Outbound::RefreshInlayHints);
        }
        if externally_changed {
            let _ = self.out_tx.send(Outbound::RelintAll);
        }
    }

    /// Spawn a background harvest for the document's unknown packages. On success
    /// the freshly-loaded index is sent back on `build_tx` for the lint thread to
    /// install. The "already indexed?" check reads the current salsa index.
    /// The packages the `DESCRIPTION` of the package enclosing `path` declares.
    /// Pure: it reads the tracked `DESCRIPTION` input, never disk. Empty for a
    /// loose script outside any package.
    fn declared_packages_for(&self, path: &Path) -> Vec<SmolStr> {
        let Some(root) = crate::project::package_root(path) else {
            return Vec::new();
        };
        let Some(file) = self.db.lookup_description(&root) else {
            return Vec::new();
        };
        crate::incremental::description_facts(&self.db, file)
            .declared_packages()
            .iter()
            .map(SmolStr::new)
            .collect()
    }

    fn index_request(
        &self,
        req: &LintRequest,
        anchor: PathBuf,
        cache_root: Option<PathBuf>,
    ) -> Option<IndexRequest> {
        let cache_root = cache_root?;
        (req.index_config.auto_build || req.index_config.remote_url.is_some()).then(|| {
            IndexRequest {
                anchor,
                cache_root,
                config: req.index_config.clone(),
                declared: self.declared_packages_for(&req.path),
                referenced: Vec::new(),
                attached: Vec::new(),
            }
        })
    }

    fn update_package_index(&mut self, request: &IndexRequest) {
        if request.config.auto_build {
            self.maybe_build(request);
        }
        self.maybe_fetch_remote(request);
    }

    fn maybe_build(&mut self, request: &IndexRequest) {
        let current = self.db.library_data();
        let empty = IndexedProvider::empty();
        let indexed = current.as_deref().unwrap_or(&empty);
        let to_build = packages_to_build(
            &mut self.index_attempts,
            indexed,
            &request.referenced,
            &request.declared,
        );
        if to_build.is_empty() {
            return;
        }
        let cache_root = request.cache_root.clone();
        let cfg = request.config.clone();
        let anchor = request.anchor.clone();
        let build_tx = self.build_tx.clone();
        let out_tx = self.out_tx.clone();
        self.index_pool.spawn(move || {
            // `build_index` harvests packages in parallel (`rayon`), so it's opaque
            // to per-package progress; report it indeterminately (begin/end only).
            let reporter = ProgressReporter::begin(
                out_tx,
                "Indexing R packages",
                Some(package_count(to_build.len())),
            );
            let now = now_unix_secs();
            let cache = Cache::new(cache_root);
            let search = LibrarySearch::discover(Some(&anchor), &cfg.library_paths);
            let harvest = || {
                build_index_for_lsp(
                    &to_build,
                    &cache,
                    &search,
                    BuildOptions {
                        help: cfg.help,
                        force: false,
                        // Background builds honor only the per-user env consent.
                        attach_probe: crate::rindex::attach_probe::enabled_by_env(),
                    },
                    now,
                )
            };
            // Release the workers' allocator caches when this batch finishes.
            let report = rayon::ThreadPoolBuilder::new()
                .build_scoped(|thread| thread.run(), |pool| pool.install(harvest))
                .unwrap_or_else(|_| harvest());
            let newly = report.newly_indexed().count();
            if newly > 0 {
                // Lazy, like `ensure_index`: the install swaps in a provider
                // that has read only `meta.json`; rich data fills per package
                // on demand instead of re-deserializing the whole cache.
                let _ = build_tx.send(IndexedProvider::from_cache_lazy(&cache));
            }
            reporter.end(Some(format!("Indexed {}", package_count(newly))));
        });
    }

    /// Warm the remote sidecar's disk cache into the salsa [`LibraryIndex`]'s
    /// `remote` field when the resolved cache root differs from the one
    /// installed — one installed identity for one slot, like
    /// [`ensure_index`](Self::ensure_index), so alternating roots always
    /// converge back rather than latching the first-seen set. When a sidecar
    /// URL is configured; network-free (disk only). Runs on the lint thread
    /// (sole writer); HIGH durability means later keystrokes don't revalidate
    /// resolution.
    fn ensure_remote(&mut self, cache_root: Option<&Path>, cfg: &IndexConfig) {
        let Some(url) = cfg.remote_url.as_deref() else {
            return;
        };
        let Some(root) = cache_root else {
            return;
        };
        if self.remote_install.as_deref() == Some(root) {
            return;
        }
        let cached = Sidecar::http(url, root).load_cached();
        let replacing = self.remote_install.is_some();
        self.remote_install = Some(root.to_path_buf());
        // An empty disk cache still *replaces* a previously installed root's
        // sidecar — leaving it would resolve this root's documents against
        // another cache's names. Only the very first, empty load writes nothing.
        if !cached.is_empty() || replacing {
            self.db.set_remote_exports(cached);
        }
    }

    /// Spawn a background sidecar fetch for the document's referenced packages
    /// and attached members that the offline tiers don't already cover. On
    /// success the names-only batch goes back on `remote_tx` for the lint thread
    /// to merge and install. No-op unless a sidecar URL is configured.
    fn maybe_fetch_remote(&mut self, request: &IndexRequest) {
        let Some(url) = request.config.remote_url.as_deref() else {
            return;
        };
        let empty_index = IndexedProvider::empty();
        let index = self.db.library_data();
        let index = index.as_deref().unwrap_or(&empty_index);
        let empty_remote = RemoteExports::new();
        let remote = self.db.remote_exports();
        let remote = remote.as_deref().unwrap_or(&empty_remote);
        let to_fetch = packages_to_fetch(
            &mut self.remote_attempts,
            index,
            remote,
            &request.referenced,
            &request.attached,
            &request.declared,
        );
        if to_fetch.is_empty() {
            return;
        }
        let url = url.to_string();
        let cache_root = request.cache_root.clone();
        let remote_tx = self.remote_tx.clone();
        let out_tx = self.out_tx.clone();
        self.index_pool.spawn(move || {
            // The fetch loop is our own code, so report determinate per-package
            // progress (a percentage across `to_fetch`).
            let total = to_fetch.len();
            let reporter = ProgressReporter::begin(
                out_tx,
                "Fetching R package exports",
                Some(package_count(total)),
            );
            let mut sidecar = Sidecar::http(url, &cache_root);
            let mut fetched = RemoteExports::new();
            let mut any = false;
            for (i, pkg) in to_fetch.into_iter().enumerate() {
                let percentage = (((i + 1) * 100) / total.max(1)) as u32;
                reporter.report(pkg.to_string(), Some(percentage));
                if let Some(names) = sidecar.package_names(&pkg) {
                    fetched.insert_package(pkg, names);
                    any = true;
                }
            }
            if any {
                let _ = remote_tx.send(fetched);
            }
            reporter.end(None);
        });
    }
}

/// Packages to fetch from the sidecar: everything the file references,
/// any members it attaches, and everything the enclosing package's
/// `DESCRIPTION` declares. Skip packages already covered by [`package_indexed`]
/// and mark the returned packages as attempted for this session.
fn packages_to_fetch(
    attempts: &mut HashSet<SmolStr>,
    indexed: &IndexedProvider,
    remote: &RemoteExports,
    referenced: &[SmolStr],
    attached: &[LoadedPackage],
    declared: &[SmolStr],
) -> Vec<SmolStr> {
    let referenced: BTreeSet<_> = referenced
        .iter()
        .map(SmolStr::as_str)
        .chain(attached_package_names(indexed, attached))
        .collect();
    referenced
        .into_iter()
        .chain(declared.iter().map(SmolStr::as_str))
        .filter(|pkg| !package_indexed(indexed, remote, pkg))
        .map(SmolStr::new)
        .filter(|pkg| attempts.insert(pkg.clone()))
        .collect()
}

/// Packages to harvest: the always-attached default packages plus
/// everything the file references and everything the enclosing package
/// declares, minus what we already hold a *harvested*
/// index for and minus what we've already attempted this session. Marks the
/// returned packages as attempted so they aren't built twice.
///
/// The skip test is [`IndexedProvider::has_package`] (do we have the rich,
/// harvested data?), not mere name-resolvability: the default packages and the
/// bundled-CRAN packages resolve by name from static lists, but those carry no
/// help or formals, so they still need a real harvest for hover and signatures.
fn packages_to_build(
    attempts: &mut HashSet<SmolStr>,
    indexed: &IndexedProvider,
    referenced: &[SmolStr],
    declared: &[SmolStr],
) -> Vec<SmolStr> {
    let mut candidates: Vec<SmolStr> = Vec::new();
    let referenced: BTreeSet<_> = referenced.iter().collect();
    let referenced: Vec<SmolStr> = referenced
        .into_iter()
        .cloned()
        .chain(declared.iter().cloned())
        .collect();
    for pkg in with_default_packages(referenced) {
        for member in attach_members(indexed, &pkg) {
            let member = SmolStr::new(member);
            if !candidates.contains(&member) {
                candidates.push(member);
            }
        }
        if !candidates.contains(&pkg) {
            candidates.push(pkg);
        }
    }
    candidates
        .into_iter()
        .filter(|pkg| !indexed.has_package(pkg) && attempts.insert(pkg.clone()))
        .collect()
}

/// Whether a watched `DESCRIPTION` event can be applied by re-reading that one
/// file, instead of refreshing the whole package graph.
///
/// `tracked` is whether the db already holds an input for the file's root. Both
/// halves are about *package-ness* moving, which is what the graph records:
///
/// - **An untracked root** may have just become a package — the file is new.
/// - **A file no longer on disk** may have just stopped being one. The watcher
///   collapses create/change/delete into one event, so a deletion arrives here
///   looking exactly like an edit; without the disk check it would only blank
///   the tracked text and leave the graph pointing at a package that is gone.
fn description_edit_is_local(path: &Path, tracked: bool) -> bool {
    tracked && path.is_file()
}

/// Format a package count for a progress message, pluralizing the noun
/// ("1 package", "3 packages").
fn package_count(n: usize) -> String {
    format!("{n} package{}", if n == 1 { "" } else { "s" })
}

pub(crate) fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_worker(pool: &TaskPool) -> LintWorker {
        LintWorker {
            db: IncrementalDatabase::default(),
            config_options: ConfigOptions::default(),
            index_install: None,
            index_attempts: HashSet::new(),
            remote_install: None,
            remote_attempts: HashSet::new(),
            out_tx: crossbeam_channel::unbounded().0,
            build_tx: crossbeam_channel::unbounded().0,
            remote_tx: crossbeam_channel::unbounded().0,
            done_tx: crossbeam_channel::unbounded().0,
            inflight: Some(InflightAnalyze {
                uri: uri_named("a.R"),
                version: 1,
            }),
            pending: HashMap::new(),
            read_spawner: pool.spawner(),
            index_pool: TaskPool::new("test-index", 1),
            resolved_rules: None,
            deprecations: HashMap::new(),
            position_encoding: PositionEncoding::Utf16,
        }
    }

    #[test]
    fn config_reload_replaces_pending_settings_and_preserves_edits() {
        let pool = TaskPool::new("test-reload-read", 1);
        let mut worker = test_worker(&pool);
        let uri = uri_named("a.R");
        let buffer = Arc::new(TextBuffer::new("ghost == NA\n"));
        let request = |version| LintRequest {
            uri: uri.clone(),
            path: PathBuf::from("a.R"),
            buffer: Arc::clone(&buffer),
            edits: Vec::new(),
            version,
            kind: DocumentKind::R,
            lint_config: LintConfig::default(),
            index_config: IndexConfig::default(),
        };

        let mut edit = request(2);
        edit.edits.push(Edit {
            range: 0..1,
            insert: "ghost".into(),
        });
        worker.enqueue(edit);

        // A config reload requests a fresh lint without editing the document.
        let mut reload = request(2);
        reload.lint_config.ignore.push("undefined-symbol".into());
        worker.enqueue(reload);
        worker.enqueue(request(1));

        let pending = &worker.pending[&uri];
        assert_eq!(pending.version, 2);
        assert_eq!(pending.lint_config.ignore, ["undefined-symbol"]);
        assert_eq!(pending.edits.len(), 1);
        assert_eq!(pending.edits[0].apply("x == NA\n"), "ghost == NA\n");
    }

    #[test]
    fn closing_description_discards_a_queued_unsaved_buffer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("DESCRIPTION");
        let disk = "Package: testpkg\n";
        let dirty = "Package: testpkg\nImports: dplyr\n";
        std::fs::write(&path, disk).expect("DESCRIPTION");
        std::fs::create_dir(dir.path().join("R")).expect("R directory");
        let uri = uri::from_path(&path).expect("file URI");
        let pool = TaskPool::new("test-close-read", 1);
        let mut worker = test_worker(&pool);
        let (file, _) = worker.db.upsert_description(dir.path(), dirty);
        let request = |text: &str, version| {
            LintMsg::Request(Box::new(LintRequest {
                uri: uri.clone(),
                path: path.clone(),
                buffer: Arc::new(TextBuffer::new(text)),
                edits: Vec::new(),
                version,
                kind: DocumentKind::Description,
                lint_config: LintConfig::default(),
                index_config: IndexConfig {
                    auto_build: false,
                    cache_dir: Some(dir.path().join("cache")),
                    ..Default::default()
                },
            }))
        };
        worker.handle_lint_msg(request(dirty, 2));

        // The R analysis holds the slot while a fan-out lint of the dirty
        // DESCRIPTION waits. Closing must invalidate that queued buffer before
        // it gets another chance to overwrite the restored disk contents.
        worker.try_dispatch();
        worker.handle_lint_msg(LintMsg::CloseDescription {
            uri: uri.clone(),
            path: path.clone(),
        });
        assert_eq!(file.text(&worker.db).as_ref(), disk);
        assert_eq!(worker.inflight.as_ref().unwrap().uri, uri_named("a.R"));

        worker.inflight = None;
        worker.try_dispatch();
        assert_eq!(
            file.text(&worker.db).as_ref(),
            disk,
            "a queued lint must not resurrect the closed buffer"
        );

        // Reopening starts a new version sequence; the discarded request must
        // not shadow the new buffer just because its version was higher.
        let reopened = "Package: testpkg\nImports: tidyr\n";
        worker.handle_lint_msg(request(reopened, 1));
        worker.try_dispatch();
        assert_eq!(file.text(&worker.db).as_ref(), reopened);
    }

    /// The watcher reports a create, an edit, and a delete as the same event, so
    /// the decision has to be read off the disk state, not off the event.
    #[test]
    fn a_description_delete_is_not_a_local_edit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("DESCRIPTION");
        std::fs::write(&path, "Package: p\n").expect("DESCRIPTION");

        assert!(
            description_edit_is_local(&path, true),
            "an edit to a tracked root's DESCRIPTION only re-reads that file"
        );
        assert!(
            !description_edit_is_local(&path, false),
            "an untracked root may have just become a package"
        );

        std::fs::remove_file(&path).expect("remove");
        assert!(
            !description_edit_is_local(&path, true),
            "a deleted DESCRIPTION reshapes package roots, tracked or not"
        );
    }

    #[test]
    fn guard_contains_a_panic_and_reports_completion() {
        // A panicking closure is caught (returns false) so the lint thread's
        // `select!` loop keeps running instead of taking the whole server down;
        // a normal closure runs to completion (returns true).
        assert!(!guard("test", || panic!("boom")));
        let mut ran = false;
        assert!(guard("test", || ran = true));
        assert!(ran);
    }

    #[test]
    fn decide_idle_starts_a_pending_uri() {
        let a = uri_named("a.R");
        let pending = HashMap::from([(a.clone(), 1)]);
        assert_eq!(decide(None, &pending), DispatchAction::Start(a));
    }

    #[test]
    fn decide_idle_empty_queue_waits() {
        let pending: HashMap<Uri, i32> = HashMap::new();
        assert_eq!(decide(None, &pending), DispatchAction::Wait);
    }

    #[test]
    fn decide_supersedes_same_uri_newer_version() {
        let a = uri_named("a.R");
        let pending = HashMap::from([(a.clone(), 2)]);
        assert_eq!(
            decide(Some((&a, 1)), &pending),
            DispatchAction::SupersedeAndStart(a)
        );
    }

    #[test]
    fn decide_waits_when_pending_same_uri_not_newer() {
        // A duplicate / same-version request for the in-flight URI must not
        // restart it.
        let a = uri_named("a.R");
        let pending = HashMap::from([(a.clone(), 1)]);
        assert_eq!(decide(Some((&a, 1)), &pending), DispatchAction::Wait);
    }

    #[test]
    fn decide_never_cancels_a_different_uri() {
        // The core RelintAll guard: with A in flight and only *other* URIs
        // queued, we wait for A's `done` — we never cancel A to start B/C, which
        // would silently drop A's diagnostics.
        let a = uri_named("a.R");
        let pending = HashMap::from([(uri_named("b.R"), 5), (uri_named("c.R"), 9)]);
        assert_eq!(decide(Some((&a, 1)), &pending), DispatchAction::Wait);
    }

    #[test]
    fn decide_relint_all_drains_one_uri_at_a_time() {
        // Simulate a multi-URI RelintAll: each file is dispatched only once the
        // slot is free, and `decide` never returns SupersedeAndStart for a URI
        // other than the in-flight one.
        let (a, b, c) = (uri_named("a.R"), uri_named("b.R"), uri_named("c.R"));
        let mut pending = HashMap::from([(a.clone(), 1), (b.clone(), 1), (c.clone(), 1)]);

        // Idle: start some URI.
        let DispatchAction::Start(first) = decide(None, &pending) else {
            panic!("expected Start");
        };
        assert!(pending.contains_key(&first));
        pending.remove(&first);

        // Busy with `first`, two others still queued → wait, never supersede.
        let action = decide(Some((&first, 1)), &pending);
        assert_eq!(action, DispatchAction::Wait);

        // first's `done` frees the slot; the next URI starts. Repeat to drain.
        let mut started = vec![first];
        while !pending.is_empty() {
            let DispatchAction::Start(next) = decide(None, &pending) else {
                panic!("expected Start");
            };
            pending.remove(&next);
            started.push(next);
        }
        started.sort_by_key(|u| u.as_str().to_string());
        assert_eq!(started, {
            let mut all = vec![a, b, c];
            all.sort_by_key(|u| u.as_str().to_string());
            all
        });
    }

    #[test]
    fn packages_to_build_covers_defaults_and_unharvested_deps() {
        let mut attempts = HashSet::new();
        let indexed = indexed_dplyr();
        // dplyr is already harvested (skipped). The default packages and any
        // referenced-but-unharvested package (stats is a default; notarealpkg
        // is neither default nor harvested) still need a build for rich data.
        let src = "library(dplyr)\nlibrary(stats)\nlibrary(notarealpkg)\n";
        let model = SemanticModel::build(&parse(src).cst);
        let first = packages_to_build(&mut attempts, &indexed, model.referenced_packages(), &[]);
        assert!(
            !first.contains(&SmolStr::new("dplyr")),
            "harvested dep skipped"
        );
        for default in crate::semantic::symbols::default_packages() {
            assert!(
                first.contains(&SmolStr::new(*default)),
                "default package {default} should be built, got {first:?}"
            );
        }
        assert!(first.contains(&SmolStr::new("notarealpkg")));
        let second = packages_to_build(&mut attempts, &indexed, model.referenced_packages(), &[]);
        assert!(second.is_empty(), "expected no re-attempt, got {second:?}");
    }

    #[test]
    fn packages_to_build_expands_meta_package_members() {
        use crate::rindex::schema::{PackageIndex, SCHEMA_VERSION};
        // A harvested meta-package whose attach set names an un-harvested
        // member: the member must be queued for build too, or the
        // undefined-symbol gates would suppress files indefinitely.
        let meta = PackageIndex {
            objects: Default::default(),
            schema_version: SCHEMA_VERSION,
            package: "metaverse".into(),
            version: "1.0".into(),
            lib_path: "/lib".into(),
            title: None,
            r_version: None,
            harvested_at: 0,
            attaches: vec!["helperpkg".into()],
            symbols: Vec::new(),
        };
        let indexed = IndexedProvider::from_indices([meta]);
        let mut attempts = HashSet::new();
        let got = packages_to_build(&mut attempts, &indexed, &["metaverse".into()], &[]);
        assert!(
            got.contains(&SmolStr::new("helperpkg")),
            "harvested attach member should be queued, got {got:?}"
        );
        assert!(
            !got.contains(&SmolStr::new("metaverse")),
            "the meta itself is already harvested"
        );

        // Static fallback: an un-harvested tidyverse queues the curated
        // members alongside itself.
        let mut attempts = HashSet::new();
        let got = packages_to_build(
            &mut attempts,
            &IndexedProvider::empty(),
            &["tidyverse".into()],
            &[],
        );
        assert!(got.contains(&SmolStr::new("tidyverse")));
        assert!(
            got.contains(&SmolStr::new("dplyr")),
            "static members should be queued, got {got:?}"
        );
    }

    #[test]
    fn packages_to_fetch_skips_offline_covered_and_marks_attempts() {
        let mut attempts = HashSet::new();
        let indexed = indexed_dplyr();
        let mut remote = RemoteExports::new();
        remote.insert_package("alreadyremote", [SmolStr::new("x")]);
        // dplyr: locally harvested. data.table: bundled. stats: a default package.
        // alreadyremote: already in the sidecar. notonremote: genuinely uncovered.
        let src = "library(dplyr)\nlibrary(data.table)\nlibrary(stats)\nlibrary(alreadyremote)\nlibrary(notonremote)\n";
        let model = SemanticModel::build(&parse(src).cst);
        let first = packages_to_fetch(
            &mut attempts,
            &indexed,
            &remote,
            model.referenced_packages(),
            model.loaded_packages(),
            &[],
        );
        assert!(
            first.contains(&SmolStr::new("notonremote")),
            "uncovered package fetched, got {first:?}"
        );
        for skip in ["dplyr", "data.table", "stats", "alreadyremote"] {
            assert!(
                !first.contains(&SmolStr::new(skip)),
                "{skip} is offline-covered and must not be fetched, got {first:?}"
            );
        }
        let second = packages_to_fetch(
            &mut attempts,
            &indexed,
            &remote,
            model.referenced_packages(),
            model.loaded_packages(),
            &[],
        );
        assert!(second.is_empty(), "expected no re-attempt, got {second:?}");
    }

    #[test]
    fn packages_to_fetch_expands_only_attached_meta_packages() {
        let dplyr = indexed_dplyr();
        let mut meta = dplyr.package("dplyr").unwrap().clone();
        meta.package = "metapkg".into();
        meta.attaches = vec![
            "dplyr".into(),
            "cachedmember".into(),
            "missingmember".into(),
        ];
        let mut namespace = meta.clone();
        namespace.package = "namespaceonly".into();
        namespace.attaches = vec!["unattachedmember".into()];
        let indexed = IndexedProvider::from_indices([
            meta,
            namespace,
            dplyr.package("dplyr").unwrap().clone(),
        ]);
        let mut remote = RemoteExports::new();
        remote.insert_package("cachedmember", []);
        let mut attempts = HashSet::new();
        let src = "library(metapkg)\nlibrary(metapkg)\nnamespaceonly::fn()\n";
        let model = SemanticModel::build(&parse(src).cst);
        let first = packages_to_fetch(
            &mut attempts,
            &indexed,
            &remote,
            model.referenced_packages(),
            model.loaded_packages(),
            &[],
        );
        assert_eq!(first, ["missingmember"]);
        let second = packages_to_fetch(
            &mut attempts,
            &indexed,
            &remote,
            model.referenced_packages(),
            model.loaded_packages(),
            &[],
        );
        assert!(second.is_empty());
    }
}
