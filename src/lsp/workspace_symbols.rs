use std::collections::BTreeMap;

use super::*;
use crate::incremental::{
    IncrementalDb, SourceFile, file_class_source, parsed_tree_root, semantic_model,
};
use crate::project::graph::workspace_project;
use crate::project::project_classes;

#[derive(PartialEq, Eq)]
struct WorkspaceObjectSymbol {
    name: String,
    kind: LspSymbolKind,
    selection: TextRange,
    binding: Option<TextRange>,
    container: Option<String>,
    qualified_name: Option<String>,
}

#[derive(Default, PartialEq, Eq)]
pub(crate) struct WorkspaceObjectFile {
    declarations: Vec<WorkspaceObjectSymbol>,
    /// Definition spans presented by these declarations.
    replaced_bindings: HashSet<TextRange>,
}

/// Query-independent presentation for a single workspace file. Keep these
/// ranges downstream of the class graph so moving a declaration refreshes
/// its location without rebuilding the graph.
#[salsa::tracked(returns(ref))]
fn workspace_symbol_declarations(
    db: &dyn IncrementalDb,
    source: SourceFile,
    path: PathBuf,
) -> Arc<WorkspaceObjectFile> {
    let index = project_classes(db);
    let Some(file) = index.file(&path) else {
        return Arc::default();
    };
    let declarations: Vec<_> = oop::presentation::declarations(
        &parsed_tree_root(db, source),
        semantic_model(db, source),
        &file.facts,
        &file_class_source(db, source).1,
        index,
        &path,
    )
    .into_iter()
    .filter(|decl| decl.top_level)
    .map(|decl| WorkspaceObjectSymbol {
        qualified_name: decl
            .container
            .as_ref()
            .map(|container| format!("{container} {}", decl.name)),
        name: decl.name,
        kind: decl.kind,
        selection: decl.selection,
        binding: decl.binding,
        container: decl.container,
    })
    .collect();
    let replaced_bindings = declarations.iter().filter_map(|decl| decl.binding).collect();
    Arc::new(WorkspaceObjectFile {
        declarations,
        replaced_bindings,
    })
}

/// Reuse the ordered, query-independent class symbols across searches. The
/// per-file queries own the locations, so edits can refresh them independently.
#[salsa::tracked(returns(ref))]
pub(crate) fn workspace_object_symbols(
    db: &dyn IncrementalDb,
) -> BTreeMap<PathBuf, Arc<WorkspaceObjectFile>> {
    let project = workspace_project(db);
    let index = project_classes(db);
    project
        .members
        .iter()
        .filter_map(|member| {
            let facts = &index.file(&member.path)?.facts;
            if facts.declarations.is_empty()
                && facts.oop.generics.is_empty()
                && facts.oop.methods.is_empty()
                && facts.oop.possible_methods.is_empty()
                && facts.oop.members.is_empty()
            {
                return None;
            }
            let file = workspace_symbol_declarations(db, member.file, member.path.clone());
            (!file.declarations.is_empty()).then(|| (member.path.clone(), Arc::clone(file)))
        })
        .collect()
}

/// Resolve `workspace/symbol`: the workspace's top-level definitions whose name
/// fuzzily matches `query`, as modern [`WorkspaceSymbol`]s carrying a full
/// [`Location`]. An empty query returns every top-level symbol; the client
/// re-filters and ranks, so the server only needs a lenient filter. Returns an
/// empty vec when no workspace is seeded (single-file mode). Snapshot reads are
/// wrapped in [`salsa::Cancelled::catch`] (as hover wraps its read).
///
/// Include classes, generics, method registrations, and class members alongside
/// top-level definitions from the project index.
pub(crate) fn workspace_symbols_via_db(
    snapshot: &Analysis,
    query: &str,
    encoding: PositionEncoding,
) -> Vec<WorkspaceSymbol> {
    let needle = query.to_lowercase();
    salsa::Cancelled::catch(AssertUnwindSafe(|| {
        let hits = snapshot.workspace_symbols(|name| fuzzy_subsequence(&needle, name));
        let object_files = snapshot.workspace_object_symbols();
        // Carry matches on original binding names over to their declarations.
        let mut matched_bindings = BTreeMap::<&Path, HashSet<TextRange>>::new();
        let mut symbols = Vec::with_capacity(hits.len());
        for (name, kind, path, range) in hits {
            if let Some((path, _)) = object_files
                .get_key_value(&path)
                .filter(|(_, file)| file.replaced_bindings.contains(&range))
            {
                if !needle.is_empty() {
                    matched_bindings
                        .entry(path.as_path())
                        .or_default()
                        .insert(range);
                }
            } else if let Some(location) = location_in(snapshot, &path, range, encoding) {
                symbols.push(WorkspaceSymbol {
                    name,
                    kind: match kind {
                        DefKind::Function => LspSymbolKind::FUNCTION,
                        DefKind::Value => LspSymbolKind::VARIABLE,
                    },
                    tags: None,
                    container_name: None,
                    location: OneOf::Left(location),
                    data: None,
                });
            }
        }
        for (path, file) in object_files {
            let matched = matched_bindings.get(path.as_path());
            for decl in &file.declarations {
                let binding_matched = decl
                    .binding
                    .is_some_and(|binding| matched.is_some_and(|hits| hits.contains(&binding)));
                let search_name = decl.qualified_name.as_deref().unwrap_or(&decl.name);
                if (binding_matched || fuzzy_subsequence(&needle, search_name))
                    && let Some(location) = location_in(snapshot, path, decl.selection, encoding)
                {
                    symbols.push(WorkspaceSymbol {
                        name: decl.name.clone(),
                        kind: decl.kind,
                        tags: None,
                        container_name: decl.container.clone(),
                        location: OneOf::Left(location),
                        data: None,
                    });
                }
            }
        }
        symbols
    }))
    .unwrap_or_default()
}

/// Whether the lowercased `query` is a subsequence of `name` (matched
/// case-insensitively): its characters appear in `name` in order, not
/// necessarily contiguously. An empty query matches everything. Dependency-free
/// and lenient by design — the client does the final ranking.
fn fuzzy_subsequence(query: &str, name: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    if name.is_ascii() {
        let mut remaining = query.as_bytes();
        for byte in name.bytes() {
            if byte.to_ascii_lowercase() == remaining[0] {
                remaining = &remaining[1..];
                if remaining.is_empty() {
                    return true;
                }
            }
        }
        return false;
    }

    let mut q = query.chars().peekable();
    let mut name_chars = name.chars().flat_map(char::to_lowercase);
    while let Some(&target) = q.peek() {
        match name_chars.next() {
            // The query char is matched: advance to the next one.
            Some(ch) if ch == target => {
                q.next();
            }
            // This name char doesn't match the pending query char: skip it.
            Some(_) => {}
            // Name exhausted with query chars still pending: no match.
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seed a two-file workspace and return a read snapshot. Mirrors the
    /// `navigation` tests' setup.
    fn workspace(a_src: &str, b_src: &str) -> Analysis {
        let mut db = IncrementalDatabase::default();
        let a = db.upsert_file(&ws_path("a.R"), a_src.to_string());
        let b = db.upsert_file(&ws_path("b.R"), b_src.to_string());
        db.set_workspace_members(vec![a, b], vec![ws_root()]);
        db.snapshot()
    }

    fn names(symbols: &[WorkspaceSymbol]) -> Vec<&str> {
        symbols.iter().map(|s| s.name.as_str()).collect()
    }

    fn location_of<'a>(symbols: &'a [WorkspaceSymbol], name: &str) -> &'a Location {
        let symbol = symbols
            .iter()
            .find(|s| s.name == name)
            .expect("symbol present");
        match &symbol.location {
            OneOf::Left(location) => location,
            OneOf::Right(_) => panic!("expected a full Location, not a uri-only WorkspaceLocation"),
        }
    }

    #[test]
    fn workspace_search_returns_oop_symbols_with_real_source_locations() {
        let source =
            "G <- R6::R6Class('Display', public = list(value = 1, read = function() self$value))";
        let snapshot = workspace(
            source,
            "f <- function(x) UseMethod('f')\nf.Display <- function(x) x\nordinary.name <- function() 1",
        );
        let symbols = workspace_symbols_via_db(&snapshot, "", PositionEncoding::Utf16);
        let find = |name: &str| symbols.iter().find(|symbol| symbol.name == name).unwrap();
        assert_eq!(find("Display").kind, LspSymbolKind::CLASS);
        assert_eq!(find("read").kind, LspSymbolKind::METHOD);
        assert_eq!(find("read").container_name.as_deref(), Some("Display"));
        assert_eq!(find("value").kind, LspSymbolKind::FIELD);
        assert_eq!(find("f.Display").kind, LspSymbolKind::METHOD);
        assert_eq!(find("ordinary.name").kind, LspSymbolKind::FUNCTION);
        assert!(!names(&symbols).contains(&"G"));
        let location = location_of(&symbols, "value");
        assert_eq!(location.uri, uri::from_path(&ws_path("a.R")).unwrap());
        let start = source.find("value").unwrap() as u32;
        assert_eq!(
            location.range,
            Range::new(Position::new(0, start), Position::new(0, start + 5))
        );
        assert_eq!(
            names(&workspace_symbols_via_db(
                &snapshot,
                "Display read",
                PositionEncoding::Utf16
            )),
            ["read"]
        );
    }

    #[test]
    fn workspace_search_matches_a_replaced_binding_only_in_its_own_file() {
        let snapshot = workspace("G <- R6::R6Class('Display')", "G <- 1");
        let symbols = workspace_symbols_via_db(&snapshot, "G", PositionEncoding::Utf16);
        assert_eq!(names(&symbols), ["G", "Display"]);
        assert_eq!(
            location_of(&symbols, "G").uri,
            uri::from_path(&ws_path("b.R")).unwrap()
        );
        assert_eq!(
            location_of(&symbols, "Display").uri,
            uri::from_path(&ws_path("a.R")).unwrap()
        );
    }

    #[test]
    fn workspace_search_refreshes_oop_locations_after_edit() {
        let path = ws_path("a.R");
        let mut db = IncrementalDatabase::default();
        let source = "G <- R6::R6Class('Display', public = list(value = 1))";
        let file = db.upsert_file(&path, source);
        db.set_workspace_members(vec![file], vec![ws_root()]);

        for (line, text) in [source.to_owned(), format!("\n{source}")]
            .into_iter()
            .enumerate()
        {
            db.upsert_file(&path, text);
            let snapshot = db.snapshot();
            let symbols =
                workspace_symbols_via_db(&snapshot, "Display value", PositionEncoding::Utf16);
            assert_eq!(names(&symbols), ["value"]);
            assert_eq!(location_of(&symbols, "value").range.start.line, line as u32);
        }

        db.set_workspace_members(Vec::new(), vec![ws_root()]);
        assert!(
            workspace_symbols_via_db(&db.snapshot(), "Display value", PositionEncoding::Utf16)
                .is_empty()
        );
    }

    #[test]
    fn fuzzy_subsequence_matches_in_order() {
        assert!(fuzzy_subsequence("", "anything"));
        assert!(fuzzy_subsequence("foo", "foo"));
        assert!(fuzzy_subsequence("fb", "foobar")); // non-contiguous
        assert!(fuzzy_subsequence("foo", "FOObar")); // case-insensitive name
        assert!(!fuzzy_subsequence("bf", "foobar")); // wrong order
        assert!(!fuzzy_subsequence("xyz", "foobar"));
        assert!(!fuzzy_subsequence("fooo", "foo")); // query longer than match run
        assert!(!fuzzy_subsequence("é", "EXAMPLE"));
        assert!(fuzzy_subsequence("kb", "KelvinBinding"));
        assert!(fuzzy_subsequence("i\u{307}x", "İtemX"));
    }

    #[test]
    fn exact_hit_across_files() {
        let snapshot = workspace("foo <- function() 1\n", "bar <- 2\n");
        let symbols = workspace_symbols_via_db(&snapshot, "foo", PositionEncoding::Utf16);
        assert_eq!(names(&symbols), ["foo"]);
        assert_eq!(symbols[0].kind, LspSymbolKind::FUNCTION);
        let uri_a = uri::from_path(&ws_path("a.R")).unwrap();
        assert_eq!(location_of(&symbols, "foo").uri, uri_a);
    }

    #[test]
    fn fuzzy_subsequence_query_hits_a_value() {
        let snapshot = workspace("foo <- function() 1\n", "bar <- 2\n");
        let symbols = workspace_symbols_via_db(&snapshot, "br", PositionEncoding::Utf16);
        assert_eq!(names(&symbols), ["bar"]);
        assert_eq!(symbols[0].kind, LspSymbolKind::VARIABLE);
    }

    #[test]
    fn empty_query_returns_all_top_level_defs() {
        let snapshot = workspace("foo <- function() 1\n", "bar <- 2\n");
        let symbols = workspace_symbols_via_db(&snapshot, "", PositionEncoding::Utf16);
        let mut got = names(&symbols);
        got.sort_unstable();
        assert_eq!(got, ["bar", "foo"]);
    }

    #[test]
    fn no_workspace_returns_empty() {
        // A pathless in-memory buffer with no seeded workspace.
        let mut db = IncrementalDatabase::default();
        db.upsert_file(&ws_path("a.R"), "foo <- function() 1\n".to_string());
        let snapshot = db.snapshot();
        assert!(workspace_symbols_via_db(&snapshot, "foo", PositionEncoding::Utf16).is_empty());
    }

    #[test]
    fn location_indexes_the_defining_identifier() {
        let a_src = "x <- 1\nfoo <- function() 1\n";
        let snapshot = workspace(a_src, "bar <- 2\n");
        let symbols = workspace_symbols_via_db(&snapshot, "foo", PositionEncoding::Utf16);
        let location = location_of(&symbols, "foo");
        // `foo` is defined on the second line, starting at column 0.
        assert_eq!(location.range.start.line, 1);
        assert_eq!(location.range.start.character, 0);
        assert_eq!(location.range.end.character, 3);
    }

    #[test]
    fn nested_locals_are_excluded() {
        // `inner` is a local inside `outer`'s body, not a file-scope binding, so
        // it must not surface as a workspace symbol.
        let snapshot = workspace(
            "outer <- function() {\n  inner <- 1\n  inner\n}\n",
            "z <- 2\n",
        );
        let symbols = workspace_symbols_via_db(&snapshot, "inner", PositionEncoding::Utf16);
        let got = names(&symbols);
        assert!(
            got.is_empty(),
            "nested local leaked into workspace symbols: {got:?}"
        );
    }
}
