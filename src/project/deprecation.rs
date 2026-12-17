//! Range-free status of direct project calls. Keep marker resolution in the
//! defining environment, even when the caller loads different packages.
use super::graph::{attached_names, visible_symbols, workspace_project};
use super::source_env::{BindingKey, ReadKey, SourceRead, binding_keys};
use crate::incremental::{
    IncrementalDb, LibraryIndex, SourceFile, file_exports, runtime_semantic_model,
};
use crate::rindex::provider::{package_indexed, resolve_origin};
use crate::semantic::{
    LoadedPackage, PackageOrigin, ScopeKind,
    deprecation::{Marker, uncertain},
    symbols::unbacktick,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Default, Clone, PartialEq, Eq, Debug, salsa::SalsaValue)]
struct Facts {
    definitions: BTreeMap<String, (BindingKey, Marker)>,
    mutation: bool,
}

#[salsa::tracked(returns(ref))]
fn facts(db: &dyn IncrementalDb, file: SourceFile) -> Facts {
    let model = runtime_semantic_model(db, file);
    let mut out = Facts {
        mutation: uncertain(model),
        ..Default::default()
    };
    if model.deprecations.is_empty() {
        return out;
    }
    let keys = binding_keys(model);
    for (&id, marker) in &model.deprecations {
        let b = model.binding(id);
        if model.scope(b.scope).kind == ScopeKind::File {
            out.definitions.insert(
                unbacktick(&b.name).into(),
                (keys[&b.def_range].clone(), marker.clone()),
            );
        }
    }
    out
}

fn confirmed(db: &dyn IncrementalDb, file: SourceFile, marker: &Marker) -> bool {
    if !marker.bare {
        return true;
    }
    let name = marker.name();
    let visibility = visible_symbols(db, file);
    if visibility.incomplete
        || visibility.visible.contains(name)
        || visibility.source_reads.as_ref().is_some_and(|reads| {
            reads.reads.iter().any(|(key, value)| {
                !key.local && unbacktick(&key.name) == name && !matches!(value, SourceRead::Unbound)
            })
        })
    {
        return false;
    }
    let library = LibraryIndex::get(db);
    let index = library.data(db);
    let remote = library.remote(db);
    let loaded = attached_names(db, file);
    if loaded.iter().any(|p| !package_indexed(index, remote, p)) {
        return false;
    }
    let packages: Vec<_> = loaded
        .iter()
        .map(|name| LoadedPackage {
            name: name.into(),
            range: Default::default(),
        })
        .collect();
    matches!(resolve_origin(index, remote, name, &packages), PackageOrigin::Resolved(pkg) if pkg == "base")
}

#[derive(Default, Clone, Debug, PartialEq, Eq, salsa::SalsaValue)]
pub struct Deprecations {
    files: BTreeMap<PathBuf, BTreeMap<String, (BindingKey, Marker)>>,
    source_reads: BTreeMap<PathBuf, BTreeMap<ReadKey, SourceRead>>,
    packages: BTreeMap<PathBuf, BTreeMap<String, PathBuf>>,
    namespaces: BTreeMap<String, PathBuf>,
    exports: BTreeMap<PathBuf, Arc<BTreeSet<String>>>,
    roots: BTreeMap<PathBuf, PathBuf>,
}

impl Deprecations {
    pub(crate) fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub(crate) fn at(&self, path: &Path, name: &str) -> Option<&Marker> {
        Some(&self.files.get(path)?.get(name)?.1)
    }
    pub(crate) fn sourced(&self, path: &Path, name: &str, key: &BindingKey) -> Option<&Marker> {
        let (definition, marker) = self.files.get(path)?.get(name)?;
        (definition == key).then_some(marker)
    }

    pub(crate) fn sibling_at(&self, caller: &Path, name: &str, path: &Path) -> Option<&Marker> {
        let definer = self.packages.get(self.roots.get(caller)?)?.get(name)?;
        (definer == path).then(|| self.at(path, name)).flatten()
    }

    pub(crate) fn sibling(&self, path: &Path, name: &str) -> Option<&Marker> {
        self.at(self.packages.get(self.roots.get(path)?)?.get(name)?, name)
    }
    pub(crate) fn qualified(&self, pkg: &str, name: &str, internal: bool) -> Option<&Marker> {
        let root = self.namespaces.get(pkg)?;
        if !internal && !self.exports.get(root)?.contains(name) {
            return None;
        }
        self.at(self.packages.get(root)?.get(name)?, name)
    }
}

#[salsa::tracked(returns(ref))]
pub(crate) fn project_deprecations(db: &dyn IncrementalDb) -> Arc<Deprecations> {
    db.record_query(crate::incremental::QueryLogEntry {
        kind: crate::incremental::QueryKind::ProjectDeprecations,
        file: None,
    });
    let project = workspace_project(db);
    let mut result = Deprecations::default();
    let mut candidates = BTreeSet::new();
    for m in &project.members {
        for (name, (key, marker)) in &facts(db, m.file).definitions {
            if confirmed(db, m.file, marker) {
                candidates.insert(name.clone());
                result
                    .files
                    .entry(m.path.clone())
                    .or_default()
                    .insert(name.clone(), (key.clone(), marker.clone()));
            }
        }
    }
    if candidates.is_empty() {
        return Arc::new(result);
    }
    // A competing definition can be an ordinary value or an unmarked closure.
    // Count all exports of candidate names before trusting any package slot.
    let mut seen = BTreeSet::new();
    let mut ambiguous = BTreeSet::new();
    let mut dynamic = BTreeSet::new();
    for m in &project.members {
        let Some(root) = &m.package_root else {
            continue;
        };
        result.roots.insert(m.path.clone(), root.clone());
        if m.path.parent() != Some(root.join("R").as_path()) {
            continue;
        }
        if facts(db, m.file).mutation {
            dynamic.insert(root);
        }
        for name in file_exports(db, m.file)
            .iter()
            .map(|s| unbacktick(s))
            .filter(|n| candidates.contains(*n))
        {
            if !seen.insert((root, name)) {
                ambiguous.insert((root, name));
            }
        }
    }
    for m in &project.members {
        let Some(root) = &m.package_root else {
            continue;
        };
        if m.path.parent() != Some(root.join("R").as_path()) {
            continue;
        }
        let Some(defs) = result.files.get_mut(&m.path) else {
            continue;
        };
        defs.retain(|name, _| {
            !dynamic.contains(root) && !ambiguous.contains(&(root, name.as_str()))
        });
        for name in defs.keys() {
            result
                .packages
                .entry(root.clone())
                .or_default()
                .insert(name.clone(), m.path.clone());
        }
        result
            .exports
            .entry(root.clone())
            .or_insert_with(|| visible_symbols(db, m.file).namespace_exports.clone());
    }
    for member in &project.members {
        if let Some(reads) = &visible_symbols(db, member.file).source_reads {
            let reads: BTreeMap<_, _> = reads
                .reads
                .iter()
                .filter(|(key, _)| candidates.contains(unbacktick(&key.name)))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            if !reads.is_empty() {
                result.source_reads.insert(member.path.clone(), reads);
            }
        }
    }
    let mut names = BTreeSet::new();
    for d in &project.declarations {
        if let Some(name) = &d.name {
            if names.insert(name) {
                result.namespaces.insert(name.clone(), d.root.clone());
            } else {
                result.namespaces.remove(name);
            }
        }
    }
    Arc::new(result)
}
