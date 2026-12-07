//! Range-free OOP declarations shared by project analysis and editor consumers.
//!
//! A declaration owns an identity even when its display name duplicates another
//! declaration. Generator bindings, formal class names, and inheritance references
//! are separate facts. Project resolution confirms package origins and visibility;
//! this module only consults the current file's syntax and lexical semantics.
//! [`FileClassFacts::oop`] extends those identities with generics, methods,
//! members, signatures, and symbolic dispatch targets. [`oop_sites`] recovers
//! their declaration and use spans without putting source ranges in the projection.

mod dispatch;
mod editor;
pub(crate) use editor::{EditorCallable, EditorRead, ObjectHelp, dispatch_labels};
mod environments;
pub(crate) use self::dispatch::apply_dispatch_contexts_with_sites;
pub use self::dispatch::{
    DispatchContexts, DispatchEnvironment, GenericEffect, NamedDispatchEnvironment,
    apply_dispatch_contexts,
};
mod resolve;
mod s7;
mod s7_binding;
pub use crate::semantic::s7::S7Version;
pub use environments::{
    ClassMethodEnvironment, R6MethodEnvironment, apply_method_environments,
    standalone_semantic_model,
};
pub(crate) use environments::{has_method_candidates, standalone_semantic_model_with_floor};
pub use resolve::s3_registry::*;
pub use resolve::{ClassFile, ClassIndex, ClassResolution, ResolvedClass, S4Namespace};
pub use s7::*;
pub(crate) use s7_binding::{S7BindingContext, s7_binding_sites};
mod oop;
pub use oop::*;
mod calls;
pub(crate) use calls::class_lookups;
use calls::*;
mod r6;
pub use r6::{R6Access, R6Api, R6Member, R6Members, R6Options, R6Receiver};
mod callables;
mod member_access;
mod mutations;
mod receiver;
pub use member_access::{AccessorArgument, MemberAccess, MemberEffect};
pub use receiver::{ClassAccess, ClassReceiver, ReceiverEvidence};
mod reference;
pub use reference::{ReferenceApi, ReferenceMember, ReferenceMembers};
mod s3;
pub use s3::{S3ClassEvidence, S3Constructor, S3Facts};
mod s3_dispatch;
pub use s3_dispatch::*;
mod s4;
mod s4_dispatch;
pub use s4::{
    S4Class, S4Coercion, S4Default, S4Definition, S4Facts, S4OldClass, S4Prototype, S4Relation,
    S4RelationKind, S4Slot, S4Slots,
};
pub(crate) use s4::{slot_call, slot_operands};
pub use s4_dispatch::*;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use rowan::ast::AstNode as _;
use rowan::{TextRange, TextSize, TokenAtOffset, WalkEvent};
use serde::{Deserialize, Serialize};

use crate::ast::{AssignmentExpr, BinaryExpr, CallExpr, FunctionExpr};
use crate::semantic::symbols::unbacktick;
use crate::semantic::{BindingId, BindingKind, SemanticModel};
use crate::syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    salsa::SalsaValue,
)]
pub enum ClassSystem {
    S4,
    R6,
    RefClass,
    S7,
}

impl ClassSystem {
    pub fn label(self) -> &'static str {
        match self {
            Self::S4 => "S4 class",
            Self::R6 => "R6 class",
            Self::RefClass => "reference class",
            Self::S7 => "S7 class",
        }
    }

    pub fn package(self) -> &'static str {
        match self {
            Self::R6 => "R6",
            Self::S4 | Self::RefClass => "methods",
            Self::S7 => "S7",
        }
    }

    pub fn callee(self) -> &'static str {
        match self {
            Self::S4 => "setClass",
            Self::R6 => "R6Class",
            Self::RefClass => "setRefClass",
            Self::S7 => "new_class",
        }
    }

    fn from_callee(name: &str) -> Option<Self> {
        match name {
            "setClass" | "setClassUnion" | "setOldClass" => Some(Self::S4),
            "R6Class" => Some(Self::R6),
            "setRefClass" => Some(Self::RefClass),
            "new_class" => Some(Self::S7),
            _ => None,
        }
    }

    fn formals(self) -> &'static [&'static str] {
        match self {
            Self::R6 => &[
                "classname",
                "public",
                "private",
                "active",
                "inherit",
                "lock_objects",
                "class",
                "portable",
                "lock_class",
                "cloneable",
                "parent_env",
            ],
            Self::S4 => &[
                "Class",
                "representation",
                "prototype",
                "contains",
                "validity",
                "access",
                "where",
                "version",
                "sealed",
                "package",
                "S3methods",
                "slots",
            ],
            Self::RefClass => &[
                "Class",
                "fields",
                "contains",
                "methods",
                "where",
                "inheritPackage",
                "...",
            ],
            Self::S7 => &[
                "name",
                "parent",
                "package",
                "properties",
                "abstract",
                "constructor",
                "validator",
            ],
        }
    }
}

/// Only function frames containing OOP declarations participate in this key.
/// Adding an unrelated closure or block therefore cannot renumber owners.
#[derive(
    Debug,
    Clone,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    salsa::SalsaValue,
)]
pub struct ClassOwner(pub Vec<OwnerSegment>);

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, salsa::SalsaValue,
)]
pub struct OwnerSegment {
    pub name: Option<String>,
    pub occurrence: u32,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, salsa::SalsaValue,
)]
pub struct ClassKey {
    pub owner: ClassOwner,
    pub system: ClassSystem,
    pub occurrence: u32,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, salsa::SalsaValue,
)]
pub struct ClassId {
    pub path: PathBuf,
    pub key: ClassKey,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub enum ClassName {
    Known(String),
    Absent,
    Unknown,
}

/// A bare reference retains attachment order but never package-derived facts.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, salsa::SalsaValue)]
pub enum FunctionRef {
    Qualified {
        package: String,
        name: String,
    },
    Bare {
        name: String,
        attached: Vec<String>,
        attachment_uncertain: bool,
    },
    /// Possible origins survive an ambiguous alias without proving a call.
    Unresolved(Vec<FunctionIdentity>),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, salsa::SalsaValue)]
pub struct FunctionIdentity {
    pub package: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub enum GeneratorRef {
    Local(ClassKey),
    Free(String),
    Qualified { package: String, name: String },
    Internal { package: String, name: String },
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub enum ParentRef {
    Formal(String),
    Generator(GeneratorRef),
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, salsa::SalsaValue)]
pub enum ClassUncertainty {
    Conditional,
    CustomEnvironment,
    InvalidArguments,
    DynamicName,
    DynamicParent,
    UnresolvedCallee,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct ClassDef {
    pub key: ClassKey,
    pub name: ClassName,
    pub binding: Option<String>,
    pub factory: FunctionRef,
    pub parents: Vec<ParentRef>,
    /// A literal `c(...)` of parents is useful only if `c` really is base's.
    pub parent_vector: Option<FunctionRef>,
    /// R6 defaults to portable lookup; a computed flag leaves member lookup uncertain.
    pub portable: Option<bool>,
    pub r6: Option<R6Options>,
    pub s4: Option<S4Class>,
    pub uncertainty: BTreeSet<ClassUncertainty>,
}

impl ClassDef {
    fn returns_generator(&self) -> bool {
        self.s4
            .as_ref()
            .is_none_or(|s4| s4.definition != S4Definition::OldClass)
    }

    pub fn system(&self) -> ClassSystem {
        self.key.system
    }

    pub fn display_name(&self) -> &str {
        match &self.name {
            ClassName::Known(name) => name,
            ClassName::Absent | ClassName::Unknown => {
                self.binding.as_deref().unwrap_or("<anonymous class>")
            }
        }
    }

    /// An uncertain execution environment cannot establish a definite binding.
    pub fn binding_known(&self) -> bool {
        !self.uncertainty.iter().any(|issue| {
            matches!(
                issue,
                ClassUncertainty::Conditional
                    | ClassUncertainty::CustomEnvironment
                    | ClassUncertainty::InvalidArguments
                    | ClassUncertainty::UnresolvedCallee
            )
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct GeneratorBinding {
    pub owner: ClassOwner,
    pub name: String,
    pub target: ClassKey,
}

/// An eagerly evaluated alias whose target needs project visibility. It does
/// not become a generator until project lookup proves the target's identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct GeneratorAlias {
    pub owner: ClassOwner,
    pub name: String,
    pub target: GeneratorRef,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, salsa::SalsaValue)]
pub struct FileClassFacts {
    pub declarations: Vec<ClassDef>,
    pub generators: Vec<GeneratorBinding>,
    pub generator_aliases: Vec<GeneratorAlias>,
    pub oop: OopFacts,
    /// S3 return evidence and helper origins, distinct from class declarations.
    pub s3: S3Facts,
    pub s4: S4Facts,
}

impl FileClassFacts {
    pub fn declaration(&self, key: &ClassKey) -> Option<&ClassDef> {
        self.declarations.iter().find(|def| &def.key == key)
    }

    /// Session-local validation for opaque LSP handles, independent of offsets.
    pub fn fingerprint(&self) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassLocation {
    pub name_range: TextRange,
    pub full_range: TextRange,
    pub(crate) binding_range: Option<TextRange>,
    call_range: TextRange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClassOccurrence {
    Declaration(ClassKey),
    Reference {
        owner: ClassOwner,
        reference: ParentRef,
        /// Closures and R6 inheritance look up names in the completed environment.
        deferred: bool,
    },
}

pub(crate) struct Extracted {
    owners: HashMap<TextRange, ClassOwner>,
    pub(crate) facts: FileClassFacts,
    locations: Vec<ClassLocation>,
    occurrences: Vec<(TextRange, ClassOccurrence)>,
    oop_sites: Vec<OopSourceSite>,
    class_reference_factories: HashMap<TextRange, FunctionRef>,
    oop_event_ranges: Vec<TextRange>,
    /// Current function ranges paired with canonical callable origins.
    callable_frames: HashMap<TextRange, usize>,
    s4_calls: Vec<S4CallSite>,
    s4_old_class_sites: BTreeMap<ClassKey, TextRange>,
    s4_package_load_sites: Vec<s4_dispatch::S4PackageLoadSite>,
    pub(crate) method_implementations: Vec<MethodImplementationSite>,
}

impl Extracted {
    fn oop_point_at(&self, path: &Path, offset: TextSize) -> OopPoint {
        OopPoint {
            path: path.into(),
            event: self
                .oop_event_ranges
                .partition_point(|range| range.end() <= offset),
        }
    }
}

// The projection stores current ranges and owned facts, with no salsa IDs or
// red nodes. The range-free facts backdate separately in `file_class_defs`.
#[salsa::tracked(returns(ref), no_eq, unsafe(non_salsa_values), lru = 16)]
pub(crate) fn editor_class_facts(
    db: &dyn crate::incremental::IncrementalDb,
    file: crate::incremental::SourceFile,
) -> std::sync::Arc<Extracted> {
    std::sync::Arc::new(extract(
        crate::incremental::semantic_model(db, file),
        &crate::incremental::parsed_tree_root(db, file),
        false,
    ))
}

pub fn file_class_defs(model: &SemanticModel, root: &SyntaxNode) -> FileClassFacts {
    extract(model, root, false).facts
}

/// Body-level call lookups share the same current-file extraction.
pub(crate) struct ClassCallSites {
    extracted: Extracted,
    s4_sources: std::cell::OnceCell<Vec<s4_dispatch::S4SourceSite>>,
}

impl ClassCallSites {
    pub(crate) fn new(model: &SemanticModel, root: &SyntaxNode) -> Self {
        Self {
            extracted: extract(model, root, true),
            s4_sources: std::cell::OnceCell::new(),
        }
    }
}

#[derive(PartialEq, Eq)]
pub(crate) struct ClassSourceSites {
    pub classes: Vec<(TextRange, ClassOccurrence)>,
    pub locations: Vec<ClassLocation>,
    pub oop: Vec<OopSourceSite>,
    pub class_reference_factories: HashMap<TextRange, FunctionRef>,
}

impl ClassSourceSites {
    pub(crate) fn has_declarations(&self) -> bool {
        !self.locations.is_empty()
            || self
                .oop
                .iter()
                .any(|source| source.site.role == OopSiteRole::Declaration)
    }
}

pub(crate) fn class_source_sites(
    model: &SemanticModel,
    root: &SyntaxNode,
) -> (FileClassFacts, ClassSourceSites) {
    into_class_source_sites(extract(model, root, true))
}

pub(crate) fn class_source_sites_for_name(
    model: &SemanticModel,
    root: &SyntaxNode,
    offset: TextSize,
) -> Option<(FileClassFacts, ClassSourceSites)> {
    let (token, value) = class_name_at(root, offset)?;
    let ranges = [token.text_range(), value.text_range()];
    let extracted = extract_with_sites(model, root, Some(SiteSelection::Name(ranges)));
    let (facts, mut sites) = into_class_source_sites(extracted);
    sites
        .oop
        .retain(|source| ranges.contains(&source.site.range));
    Some((facts, sites))
}

pub(crate) fn class_source_sites_at(
    model: &SemanticModel,
    root: &SyntaxNode,
    value: &SyntaxElement,
) -> (FileClassFacts, ClassSourceSites, Option<ClassOccurrence>) {
    let extracted = extract(model, root, true);
    let occurrence = class_occurrence(model, root, value, &extracted);
    let (facts, sites) = into_class_source_sites(extracted);
    (facts, sites, occurrence)
}

fn into_class_source_sites(extracted: Extracted) -> (FileClassFacts, ClassSourceSites) {
    (
        extracted.facts,
        ClassSourceSites {
            classes: extracted.occurrences,
            locations: extracted.locations,
            oop: extracted.oop_sites,
            class_reference_factories: extracted.class_reference_factories,
        },
    )
}

pub(crate) struct MethodNavigationSites {
    pub implementations: HashMap<OopKey, TextRange>,
    pub sources: HashMap<OopKey, MethodImplementationSource>,
    pub callables: HashMap<usize, TextRange>,
}

pub(crate) fn method_navigation_sites(
    model: &SemanticModel,
    root: &SyntaxNode,
) -> MethodNavigationSites {
    let extracted = extract(model, root, false);
    MethodNavigationSites {
        implementations: extracted
            .method_implementations
            .into_iter()
            .map(|site| (site.method, site.function_range))
            .collect(),
        sources: extracted
            .facts
            .oop
            .method_implementations
            .into_iter()
            .map(|implementation| (implementation.method, implementation.source))
            .collect(),
        callables: extracted
            .callable_frames
            .into_iter()
            .map(|(range, origin)| (origin, range))
            .collect(),
    }
}

pub fn locate_class_def(root: &SyntaxNode, key: &ClassKey) -> Option<ClassLocation> {
    locate_class_def_in(&SemanticModel::build(root), root, key)
}

pub(crate) fn locate_class_def_in(
    model: &SemanticModel,
    root: &SyntaxNode,
    key: &ClassKey,
) -> Option<ClassLocation> {
    let extracted = extract(model, root, false);
    extracted
        .facts
        .declarations
        .iter()
        .position(|def| &def.key == key)
        .map(|index| extracted.locations[index].clone())
}

pub fn class_occurrence_at_offset(
    model: &SemanticModel,
    root: &SyntaxNode,
    offset: TextSize,
) -> Option<ClassOccurrence> {
    let (_, value) = class_name_at(root, offset)?;
    class_occurrence(model, root, &value, &extract(model, root, false))
}

/// Return the name token and the value it denotes, including the namespace
/// access when the cursor is on its member.
pub(crate) fn class_name_at(
    root: &SyntaxNode,
    offset: TextSize,
) -> Option<(SyntaxToken, SyntaxElement)> {
    let token = token_at(root, offset)?;
    if !matches!(token.kind(), SyntaxKind::IDENT | SyntaxKind::STRING) {
        return None;
    }
    let value = if let Some(binary) = token.parent().and_then(BinaryExpr::cast)
        && let Some(namespace) = binary.namespace_access()
    {
        if namespace.name_token != token {
            return None;
        }
        SyntaxElement::Node(binary.syntax().clone())
    } else {
        SyntaxElement::Token(token.clone())
    };
    Some((token, value))
}

fn class_occurrence(
    model: &SemanticModel,
    root: &SyntaxNode,
    value: &SyntaxElement,
    extracted: &Extracted,
) -> Option<ClassOccurrence> {
    if let Some((_, occurrence)) = extracted
        .occurrences
        .iter()
        .find(|(range, _)| *range == value.text_range())
    {
        return Some(occurrence.clone());
    }
    if value.as_token().is_some_and(|token| {
        token.kind() != SyntaxKind::IDENT
            || !model
                .idents()
                .iter()
                .any(|ident| ident.range == token.text_range())
    }) {
        return None;
    }
    let keys: HashMap<_, _> = extracted
        .facts
        .declarations
        .iter()
        .zip(&extracted.locations)
        .filter(|(def, _)| !matches!(def.factory, FunctionRef::Unresolved(_)))
        .map(|(def, loc)| (loc.call_range, def.key.clone()))
        .collect();
    // Resolve ordinary generator uses through the same lexical binding proof as
    // inheritance, rather than treating an arbitrary identifier as a class name.
    let parent = value.parent()?;
    let deferred = parent
        .ancestors()
        .any(|node| node.kind() == SyntaxKind::FUNCTION_EXPR);
    let target = generator_ref(model, root, value, &keys, &mut BTreeSet::new(), deferred);
    let owner = owner_at(
        &parent,
        &owner_map(root, &extracted.facts.declarations, &extracted.locations),
    );
    Some(ClassOccurrence::Reference {
        owner,
        reference: ParentRef::Generator(target),
        deferred,
    })
}

fn extract(model: &SemanticModel, root: &SyntaxNode, include_sites: bool) -> Extracted {
    extract_with_sites(model, root, include_sites.then_some(SiteSelection::All))
}

#[derive(Clone, Copy)]
enum SiteSelection {
    All,
    Name([TextRange; 2]),
}

impl SiteSelection {
    fn contains(self, range: TextRange) -> bool {
        match self {
            Self::All => true,
            Self::Name(ranges) => ranges.contains(&range),
        }
    }
}

fn extract_with_sites(
    model: &SemanticModel,
    root: &SyntaxNode,
    sites: Option<SiteSelection>,
) -> Extracted {
    let include_sites = sites.is_some();
    // Every object system projects the same callee provenance from this tree.
    let factory_calls = factories(model, root);
    let calls: Vec<_> = factory_calls
        .iter()
        .flat_map(|(call, factory, name)| {
            let Some(system) = ClassSystem::from_callee(name) else {
                return Vec::new();
            };
            let count = if system == ClassSystem::S4 {
                s4::declaration_count(model, root, call, name)
            } else {
                1
            };
            (0..count)
                .map(|ordinal| (call.clone(), system, factory.clone(), name.clone(), ordinal))
                .collect::<Vec<_>>()
        })
        .collect();
    let oop_roots = oop::declaration_roots(root, &factory_calls);
    let mut owners: HashMap<TextRange, ClassOwner> = HashMap::new();
    let mut owner_counts = BTreeMap::new();
    for node in root
        .descendants()
        .filter(|node| node.kind() == SyntaxKind::FUNCTION_EXPR)
    {
        if !calls
            .iter()
            .any(|(call, _, _, _, _)| node.text_range().contains_range(call.syntax().text_range()))
            && !oop_roots
                .iter()
                .any(|decl| node.text_range().contains_range(decl.text_range()))
        {
            continue;
        }
        let parent = owner_at(&node.parent().unwrap_or_else(|| root.clone()), &owners);
        let name = direct_assignment(&SyntaxElement::Node(node.clone()))
            .and_then(|assignment| assignment.target_name())
            .map(|name| unbacktick(&name).to_string());
        let occurrence = owner_counts
            .entry((parent.clone(), name.clone()))
            .or_insert(0);
        let mut owner = parent;
        owner.0.push(OwnerSegment {
            name,
            occurrence: *occurrence,
        });
        *occurrence += 1;
        owners.insert(node.text_range(), owner);
    }
    let mut counts = BTreeMap::new();
    let calls: Vec<_> = calls
        .into_iter()
        .map(|(call, system, factory, name, ordinal)| {
            let owner = owner_at(call.syntax(), &owners);
            let occurrence = counts.entry((owner.clone(), system)).or_insert(0);
            let key = ClassKey {
                owner,
                system,
                occurrence: *occurrence,
            };
            *occurrence += 1;
            (call, system, factory, name, ordinal, key)
        })
        .collect();
    let keys: HashMap<_, _> = calls
        .iter()
        .filter(|(_, _, factory, name, _, _)| {
            name != "setOldClass" && !matches!(factory, FunctionRef::Unresolved(_))
        })
        .map(|(call, _, _, _, _, key)| (call.syntax().text_range(), key.clone()))
        .collect();
    let mut result = Extracted {
        owners: owners.clone(),
        facts: FileClassFacts::default(),
        locations: Vec::new(),
        occurrences: Vec::new(),
        oop_sites: Vec::new(),
        class_reference_factories: HashMap::new(),
        oop_event_ranges: Vec::new(),
        callable_frames: HashMap::new(),
        s4_calls: Vec::new(),
        s4_old_class_sites: BTreeMap::new(),
        s4_package_load_sites: Vec::new(),
        method_implementations: Vec::new(),
    };
    for (call, system, factory, factory_name, ordinal, key) in calls {
        let binding_token = assigned_binding(model, call.syntax());
        let mut def = ClassDef {
            key: key.clone(),
            name: ClassName::Unknown,
            binding: binding_token
                .as_ref()
                .and_then(|token| resolve::namespace_name(SyntaxElement::Token(token.clone()))),
            factory,
            parents: Vec::new(),
            parent_vector: None,
            portable: None,
            r6: None,
            s4: None,
            uncertainty: BTreeSet::new(),
        };
        if matches!(def.factory, FunctionRef::Unresolved(_)) {
            def.uncertainty.insert(ClassUncertainty::UnresolvedCallee);
        }
        if !declaration_eager(model, call.syntax()) {
            def.uncertainty.insert(ClassUncertainty::Conditional);
        }
        let mut selection = binding_token
            .as_ref()
            .map(SyntaxToken::text_range)
            .unwrap_or_else(|| {
                call.callee_token()
                    .map_or(call.syntax().text_range(), |token| token.text_range())
            });
        if let Some(args) = declaration_args(
            model,
            &call,
            if system == ClassSystem::S4 {
                s4::formals(&factory_name)
            } else {
                system.formals()
            },
        ) {
            let argument = |formal: &str| argument(&args, formal);
            if factory_name == "setClass"
                && args.contains_key("slots")
                && args.contains_key("representation")
            {
                def.uncertainty.insert(ClassUncertainty::InvalidArguments);
            }
            if system == ClassSystem::R6 {
                let flag = |name| match argument(name) {
                    None => Some(true),
                    Some(SyntaxElement::Token(token)) if token.text() == "TRUE" => Some(true),
                    Some(SyntaxElement::Token(token)) if token.text() == "FALSE" => Some(false),
                    _ => None,
                };
                def.portable = flag("portable");
                def.r6 = Some(R6Options {
                    class_attribute: flag("class"),
                    cloneable: flag("cloneable"),
                    lock_class: if argument("lock_class").is_none() {
                        Some(false)
                    } else {
                        flag("lock_class")
                    },
                    lock_objects: flag("lock_objects"),
                });
            }
            let name_arg = argument(match system {
                ClassSystem::R6 => "classname",
                ClassSystem::S7 => "name",
                ClassSystem::S4 if factory_name == "setClassUnion" => "name",
                ClassSystem::S4 if factory_name == "setOldClass" => "Classes",
                _ => "Class",
            });
            def.name = match name_arg {
                None if system == ClassSystem::S7
                    && s7_named_target(model, call.syntax()).is_some() =>
                {
                    ClassName::Known(def.binding.clone().expect("validated S7 binding"))
                }
                None if system == ClassSystem::R6 => ClassName::Absent,
                Some(SyntaxElement::Token(token))
                    if system == ClassSystem::R6 && token.text() == "NULL" =>
                {
                    ClassName::Absent
                }
                Some(SyntaxElement::Token(token)) if token.kind() == SyntaxKind::STRING => {
                    if let Some(name) = crate::semantic::decode_string_literal(token.text()) {
                        selection = token.text_range();
                        result
                            .occurrences
                            .push((selection, ClassOccurrence::Declaration(key.clone())));
                        ClassName::Known(name)
                    } else {
                        ClassName::Unknown
                    }
                }
                _ => ClassName::Unknown,
            };
            if argument(if system == ClassSystem::R6 {
                "parent_env"
            } else {
                "where"
            })
            .is_some()
            {
                def.uncertainty.insert(ClassUncertainty::CustomEnvironment);
            }
            if system == ClassSystem::S4 {
                if let Some(shape) = s4::class_shape(model, root, &call, &factory_name, ordinal) {
                    def.name = shape.name;
                    if matches!(def.name, ClassName::Known(_))
                        && let Some(range) = shape.name_range
                    {
                        selection = range;
                        if !result
                            .occurrences
                            .iter()
                            .any(|(range, _)| *range == selection)
                        {
                            result
                                .occurrences
                                .push((selection, ClassOccurrence::Declaration(key.clone())));
                        }
                    }
                    for (name, range) in shape.parents {
                        let reference = ParentRef::Formal(name);
                        if include_sites {
                            result
                                .class_reference_factories
                                .insert(range, def.factory.clone());
                        }
                        result.occurrences.push((
                            range,
                            ClassOccurrence::Reference {
                                owner: key.owner.clone(),
                                reference: reference.clone(),
                                deferred: !key.owner.0.is_empty(),
                            },
                        ));
                        def.parents.push(reference);
                    }
                    if !shape.metadata.parents_complete {
                        def.parents.push(ParentRef::Unknown);
                        def.uncertainty.insert(ClassUncertainty::DynamicParent);
                    }
                    def.s4 = Some(shape.metadata);
                }
            } else if let Some(parent) = argument(match system {
                ClassSystem::R6 => "inherit",
                ClassSystem::S7 => "parent",
                _ => "contains",
            }) {
                if matches!(system, ClassSystem::R6 | ClassSystem::S7) {
                    if !matches!(parent, SyntaxElement::Token(ref token) if token.text() == "NULL")
                    {
                        let target = generator_ref(
                            model,
                            root,
                            &parent,
                            &keys,
                            &mut BTreeSet::new(),
                            system == ClassSystem::R6,
                        );
                        if target == GeneratorRef::Unknown {
                            def.uncertainty.insert(ClassUncertainty::DynamicParent);
                        }
                        let reference = ParentRef::Generator(target);
                        result.occurrences.push((
                            parent.text_range(),
                            ClassOccurrence::Reference {
                                owner: key.owner.clone(),
                                reference: reference.clone(),
                                deferred: system == ClassSystem::R6 || !key.owner.0.is_empty(),
                            },
                        ));
                        def.parents.push(reference);
                    }
                } else {
                    match formal_parents(model, root, &parent) {
                        Some(parents) => {
                            def.parent_vector = parents.vector;
                            for (name, range) in parents.names {
                                let reference = ParentRef::Formal(name);
                                if include_sites {
                                    result
                                        .class_reference_factories
                                        .insert(range, def.factory.clone());
                                }
                                result.occurrences.push((
                                    range,
                                    ClassOccurrence::Reference {
                                        owner: key.owner.clone(),
                                        reference: reference.clone(),
                                        deferred: !key.owner.0.is_empty(),
                                    },
                                ));
                                def.parents.push(reference);
                            }
                        }
                        None => {
                            def.parents.push(ParentRef::Unknown);
                            def.uncertainty.insert(ClassUncertainty::DynamicParent);
                        }
                    }
                }
            }
            if def.name == ClassName::Unknown {
                def.uncertainty.insert(ClassUncertainty::DynamicName);
            }
        } else {
            def.uncertainty.insert(ClassUncertainty::InvalidArguments);
        }
        if def.binding_known()
            && let Some(old) = def
                .s4
                .as_ref()
                .filter(|s4| s4.definition == S4Definition::OldClass)
                .and_then(|s4| s4.old_class.as_ref())
            && old.s4_class
                == match &def.name {
                    ClassName::Known(name) => Some(ParentRef::Formal(name.clone())),
                    _ => None,
                }
            && let Some(previous) = result.facts.declarations.iter_mut().rev().find(|previous| {
                previous.key.owner == key.owner
                    && previous.name == def.name
                    && previous
                        .s4
                        .as_ref()
                        .is_some_and(|s4| s4.definition == S4Definition::Class)
            })
            && let Some(s4) = &mut previous.s4
        {
            let mut old = old.clone();
            old.parent_start = previous.parents.len();
            previous.parents.extend(def.parents);
            s4.old_class = Some(old);
            let previous_key = previous.key.clone();
            if include_sites {
                result
                    .s4_old_class_sites
                    .insert(previous_key.clone(), call.syntax().text_range());
            }
            for (_, occurrence) in &mut result.occurrences {
                if matches!(occurrence, ClassOccurrence::Declaration(candidate) if *candidate == key)
                {
                    *occurrence = ClassOccurrence::Declaration(previous_key.clone());
                }
            }
            continue;
        }
        if factory_name == "setOldClass"
            && ordinal > 0
            && def.binding_known()
            && matches!(def.name, ClassName::Known(_))
            && result.facts.declarations.iter().any(|previous| {
                previous.key.owner == key.owner
                    && previous.name == def.name
                    && previous.binding_known()
                    && previous.s4.is_some()
                    && (previous.factory == def.factory
                        || matches!(&previous.factory, FunctionRef::Qualified { package, .. } if package == "methods"))
            })
        {
            for (range, occurrence) in &mut result.occurrences {
                if matches!(occurrence, ClassOccurrence::Declaration(candidate) if *candidate == key)
                    && let ClassName::Known(name) = &def.name
                {
                    if include_sites {
                        result.class_reference_factories.insert(*range, def.factory.clone());
                    }
                    *occurrence = ClassOccurrence::Reference {
                        owner: key.owner.clone(),
                        reference: ParentRef::Formal(name.clone()),
                        deferred: !key.owner.0.is_empty(),
                    };
                }
            }
            continue;
        }
        if factory_name == "setOldClass" {
            def.binding = None;
        }
        if let Some(token) = &binding_token
            && def.returns_generator()
        {
            result
                .occurrences
                .push((token.text_range(), ClassOccurrence::Declaration(key)));
        }
        result.locations.push(ClassLocation {
            name_range: selection,
            binding_range: binding_token
                .filter(|_| def.binding.is_some())
                .map(|token| token.text_range()),
            full_range: s7_binding_node(model, call.syntax())
                .filter(|_| s7_named_target(model, call.syntax()).is_some())
                .map_or_else(
                    || {
                        direct_assignment(&SyntaxElement::Node(call.syntax().clone()))
                            .map(|assignment| assignment.syntax().clone())
                    },
                    Some,
                )
                .as_ref()
                .map_or_else(
                    || call.syntax().text_range(),
                    |assignment| assignment.text_range(),
                ),
            call_range: call.syntax().text_range(),
        });
        result.facts.declarations.push(def);
    }
    for (index, binding) in model.bindings().iter().enumerate() {
        let frame = root
            .covering_element(binding.def_range)
            .parent()
            .and_then(|node| {
                node.ancestors()
                    .find(|node| node.kind() == SyntaxKind::FUNCTION_EXPR)
            });
        if frame
            .as_ref()
            .is_some_and(|frame| !owners.contains_key(&frame.text_range()))
        {
            continue;
        }
        let id = BindingId::from_index(index);
        let Some(value) = stable_value(model, root, id) else {
            continue;
        };
        let target = generator_ref(model, root, &value, &keys, &mut BTreeSet::new(), false);
        let owner = owner_at(
            &root
                .covering_element(binding.def_range)
                .parent()
                .unwrap_or_else(|| root.clone()),
            &owners,
        );
        if let GeneratorRef::Local(target) = target {
            if result
                .facts
                .declaration(&target)
                .is_none_or(|def| !def.binding_known() || !def.returns_generator())
            {
                continue;
            }
            result.facts.generators.push(GeneratorBinding {
                owner,
                name: unbacktick(&binding.name).to_string(),
                target,
            });
        } else if matches!(
            target,
            GeneratorRef::Free(_) | GeneratorRef::Qualified { .. } | GeneratorRef::Internal { .. }
        ) {
            result.facts.generator_aliases.push(GeneratorAlias {
                owner,
                name: unbacktick(&binding.name).to_string(),
                target,
            });
        }
    }
    result
        .facts
        .generators
        .sort_by(|a, b| (&a.owner, &a.name, &a.target).cmp(&(&b.owner, &b.name, &b.target)));
    let (s4, s4_events) = s4::project(model, root, &owners, &result, &factory_calls);
    result.facts.s4 = s4;
    let projection = oop::project(
        model,
        root,
        &owners,
        &result,
        sites,
        s4_events,
        &factory_calls,
    );
    result.method_implementations = projection.implementations;
    result.facts.oop = projection.facts;
    result.oop_event_ranges = projection.event_ranges;
    result.callable_frames = projection.callable_frames;
    result.s4_calls = projection.s4_calls;
    result.facts.s3 = s3::project(model, root, &factory_calls);
    let loads = s4_dispatch::package_load_sites(root, model, include_sites);
    result.facts.s4.namespace_loads = loads
        .iter()
        .filter(|site| site.function.is_none())
        .map(|site| site.load.clone())
        .collect();
    if include_sites {
        result.s4_package_load_sites = loads;
    }
    result.oop_sites = projection.sites;
    result
}

fn owner_at(node: &SyntaxNode, owners: &HashMap<TextRange, ClassOwner>) -> ClassOwner {
    node.ancestors()
        .find_map(|ancestor| owners.get(&ancestor.text_range()).cloned())
        .unwrap_or_default()
}

fn owner_map(
    root: &SyntaxNode,
    defs: &[ClassDef],
    locations: &[ClassLocation],
) -> HashMap<TextRange, ClassOwner> {
    let mut owners = HashMap::new();
    for (def, location) in defs.iter().zip(locations) {
        if let Some(node) = root.covering_element(location.full_range).into_node() {
            let functions: Vec<_> = node
                .ancestors()
                .filter(|node| node.kind() == SyntaxKind::FUNCTION_EXPR)
                .collect();
            for (depth, node) in functions.into_iter().rev().enumerate() {
                owners.insert(
                    node.text_range(),
                    ClassOwner(def.key.owner.0[..=depth].to_vec()),
                );
            }
        }
    }
    owners
}

fn unconditional(node: &SyntaxNode) -> bool {
    for ancestor in node.ancestors().skip(1) {
        match ancestor.kind() {
            SyntaxKind::ROOT => return true,
            SyntaxKind::FUNCTION_EXPR => {
                return FunctionExpr::cast(ancestor)
                    .and_then(|function| function.body())
                    .is_some_and(|body| body.text_range().contains_range(node.text_range()));
            }
            SyntaxKind::BLOCK_EXPR | SyntaxKind::ASSIGNMENT_EXPR => {}
            _ => return false,
        }
    }
    true
}

fn direct_assignment(value: &SyntaxElement) -> Option<AssignmentExpr> {
    let assignment = value.parent().and_then(AssignmentExpr::cast)?;
    (assignment.value_element()?.text_range() == value.text_range()).then_some(assignment)
}

fn s7_binding_node(model: &SemanticModel, node: &SyntaxNode) -> Option<SyntaxNode> {
    node.ancestors()
        .take(4)
        .find(|node| model.s7_bindings.contains(&node.text_range()))
}

fn s7_named_target(model: &SemanticModel, call: &SyntaxNode) -> Option<SyntaxToken> {
    let parent = s7_binding_node(model, &call.parent()?)?;
    let (target, rhs) = crate::semantic::s7::binding_parts(&parent)?;
    (rhs.syntax() == call).then_some(target)
}

fn declaration_eager(model: &SemanticModel, node: &SyntaxNode) -> bool {
    if s7_named_target(model, node).is_some()
        && let Some(binding) = s7_binding_node(model, node)
    {
        return unconditional(&binding);
    }
    unconditional(node)
}

fn assigned_binding(model: &SemanticModel, value: &SyntaxNode) -> Option<SyntaxToken> {
    if let Some(target) = s7_named_target(model, value) {
        return Some(target);
    }
    let assignment = direct_assignment(&SyntaxElement::Node(value.clone()))?;
    if assignment.op_kind() == Some(SyntaxKind::WALRUS) {
        return None;
    }
    assignment.target_name_token()
}

fn stable_value(model: &SemanticModel, root: &SyntaxNode, id: BindingId) -> Option<SyntaxElement> {
    let binding = model.binding(id);
    if binding.kind != BindingKind::Local
        || model.variable_cohort_ids(id).len() != 1
        || model.bindings().iter().any(|other| {
            other.kind == BindingKind::Implicit
                && unbacktick(&other.name) == unbacktick(&binding.name)
        })
    {
        return None;
    }
    if crate::semantic::calls::has_dynamic_bindings(model)
        && opaque_binding_frame(root, binding.def_range)
    {
        return None;
    }
    let token = root.covering_element(binding.def_range).into_token()?;
    let node = token.parent()?;
    if let Some(named) = s7_binding_node(model, &node)
        && let Some((target, call)) = crate::semantic::s7::binding_parts(&named)
        && target == token
    {
        return unconditional(&named).then(|| SyntaxElement::Node(call.syntax().clone()));
    }
    let assignment = AssignmentExpr::cast(node)?;
    unconditional(assignment.syntax())
        .then(|| assignment.value_element())
        .flatten()
}

fn binding_assignment(root: &SyntaxNode, range: TextRange) -> Option<AssignmentExpr> {
    root.covering_element(range)
        .into_token()?
        .parent()
        .and_then(AssignmentExpr::cast)
}

fn opaque_binding_frame(root: &SyntaxNode, range: TextRange) -> bool {
    let frame = root.covering_element(range).parent().and_then(|node| {
        node.ancestors()
            .find(|node| node.kind() == SyntaxKind::FUNCTION_EXPR)
    });
    let mut nodes = frame.as_ref().unwrap_or(root).preorder();
    while let Some(event) = nodes.next() {
        let WalkEvent::Enter(node) = event else {
            continue;
        };
        // Nested functions have their own binding frames.
        if node.kind() == SyntaxKind::FUNCTION_EXPR && Some(&node) != frame.as_ref() {
            nodes.skip_subtree();
            continue;
        }
        let Some(call) = CallExpr::cast(node) else {
            continue;
        };
        if call.callee_name().is_some_and(|name| {
            if replacement_assignment(&call).is_some() {
                crate::semantic::calls::changes_bindings(&format!("{name}<-"))
            } else {
                crate::semantic::calls::changes_bindings(unbacktick(&name))
            }
        }) {
            return true;
        }
    }
    false
}

fn read_binding(model: &SemanticModel, token: &SyntaxToken) -> Option<BindingId> {
    if let Some(ident) = model
        .idents()
        .iter()
        .find(|ident| ident.range == token.text_range())
    {
        return model.resolve_local(ident);
    }
    if token.kind() != SyntaxKind::STRING {
        return None;
    }
    let name = crate::semantic::decode_string_literal(token.text())?;
    read_named_binding(model, token, &name)
}

fn read_named_binding(model: &SemanticModel, token: &SyntaxToken, name: &str) -> Option<BindingId> {
    let mut scope = Some(model.innermost_scope_at(token.text_range().start()));
    while let Some(id) = scope {
        let frame = model.scope(id);
        if let Some(binding) = frame
            .bindings
            .iter()
            .find(|id| unbacktick(&model.binding(**id).name) == name)
        {
            return Some(*binding);
        }
        scope = frame.parent;
    }
    None
}

fn function_ref(
    model: &SemanticModel,
    root: &SyntaxNode,
    value: &SyntaxElement,
    visiting: &mut BTreeSet<u32>,
) -> Option<FunctionRef> {
    if let SyntaxElement::Node(node) = value {
        if let Some(paren) = crate::ast::ParenExpr::cast(node.clone()) {
            return function_ref(model, root, &paren.inner()?, visiting);
        }
        if let Some(branch) = crate::ast::IfExpr::cast(node.clone()) {
            let mut candidates = BTreeSet::new();
            for value in branch
                .then_elements()
                .into_iter()
                .flatten()
                .chain(branch.else_elements().into_iter().flatten())
            {
                if let Some(reference) = function_ref(model, root, &value, &mut visiting.clone()) {
                    candidates.extend(possible_functions(&reference));
                }
            }
            return (!candidates.is_empty())
                .then(|| FunctionRef::Unresolved(candidates.into_iter().collect()));
        }
        let namespace = BinaryExpr::cast(node.clone())?.namespace_access()?;
        return Some(FunctionRef::Qualified {
            package: unbacktick(&namespace.package).to_string(),
            name: unbacktick(&namespace.name).to_string(),
        });
    }
    let token = value.as_token()?;
    if !matches!(token.kind(), SyntaxKind::IDENT | SyntaxKind::STRING) {
        return None;
    }
    let name = if token.kind() == SyntaxKind::STRING {
        crate::semantic::decode_string_literal(token.text())?
    } else {
        unbacktick(token.text()).to_string()
    };
    named_function_ref(model, root, token, &name, visiting)
}

fn named_function_ref(
    model: &SemanticModel,
    root: &SyntaxNode,
    token: &SyntaxToken,
    name: &str,
    visiting: &mut BTreeSet<u32>,
) -> Option<FunctionRef> {
    if let Some(id) = read_named_binding(model, token, name) {
        if visiting.len() >= 64 || !visiting.insert(id.0) {
            return None;
        }
        if let Some(target) = stable_value(model, root, id)
            && model.binding(id).def_range.start() < token.text_range().start()
        {
            return function_ref(model, root, &target, visiting);
        }
        let mut candidates = BTreeSet::new();
        for &candidate in model.variable_cohort_ids(id) {
            let Some(target) = binding_assignment(root, model.binding(candidate).def_range)
                .and_then(|assignment| assignment.value_element())
            else {
                continue;
            };
            if let Some(reference) = function_ref(model, root, &target, &mut visiting.clone()) {
                candidates.extend(possible_functions(&reference));
            }
        }
        return (!candidates.is_empty())
            .then(|| FunctionRef::Unresolved(candidates.into_iter().collect()));
    }
    free_function_ref(model, root, token, name)
}

fn free_function_ref(
    model: &SemanticModel,
    root: &SyntaxNode,
    token: &SyntaxToken,
    name: &str,
) -> Option<FunctionRef> {
    let in_function = token
        .parent()?
        .ancestors()
        .any(|node| node.kind() == SyntaxKind::FUNCTION_EXPR);
    let mut attached = Vec::new();
    let mut attachment_uncertain = false;
    let mut seen_attachments = BTreeSet::new();
    for package in model
        .loaded_packages()
        .iter()
        .filter(|package| in_function || package.range.start() < token.text_range().start())
    {
        let call = root
            .covering_element(package.range)
            .parent()
            .and_then(|node| node.ancestors().find_map(CallExpr::cast));
        if call
            .as_ref()
            .and_then(CallExpr::base)
            .and_then(SyntaxElement::into_node)
            .and_then(BinaryExpr::cast)
            .and_then(|binary| binary.namespace_access())
            .is_some_and(|namespace| namespace.package != "base")
        {
            continue;
        }
        if name == ":=" && seen_attachments.contains(&package.name) {
            // Repeated library/require calls leave the existing attachment alone.
            continue;
        }
        let exposes = call.as_ref().and_then(|call| {
            let callee = call.callee_token()?;
            let origin_known = match call.base() {
                Some(SyntaxElement::Node(node)) => BinaryExpr::cast(node)
                    .and_then(|binary| binary.namespace_access())
                    .is_some_and(|namespace| namespace.package == "base"),
                Some(SyntaxElement::Token(_)) => read_binding(model, &callee).is_none(),
                None => false,
            };
            if !origin_known || !unconditional(call.syntax()) {
                return None;
            }
            if name == ":=" {
                s7_binding::attachment_exposes_operator(model, call, unbacktick(callee.text()))
            } else {
                Some(true)
            }
        });
        match exposes {
            Some(exposes) => {
                if name == ":=" {
                    seen_attachments.insert(package.name.clone());
                }
                if exposes {
                    attached.push(package.name.to_string());
                }
            }
            None => attachment_uncertain = true,
        }
    }
    Some(FunctionRef::Bare {
        name: name.into(),
        attached,
        attachment_uncertain,
    })
}

fn generator_ref(
    model: &SemanticModel,
    root: &SyntaxNode,
    value: &SyntaxElement,
    keys: &HashMap<TextRange, ClassKey>,
    visiting: &mut BTreeSet<u32>,
    deferred: bool,
) -> GeneratorRef {
    if let Some(key) = keys.get(&value.text_range()) {
        return GeneratorRef::Local(key.clone());
    }
    if let Some(namespace) = value
        .as_node()
        .cloned()
        .and_then(BinaryExpr::cast)
        .and_then(|binary| binary.namespace_access())
    {
        let package = namespace.package.to_string();
        let name = namespace.name.to_string();
        return if namespace.internal {
            GeneratorRef::Internal { package, name }
        } else {
            GeneratorRef::Qualified { package, name }
        };
    }
    let Some(token) = value
        .as_token()
        .filter(|token| token.kind() == SyntaxKind::IDENT)
    else {
        return GeneratorRef::Unknown;
    };
    let Some(id) = read_binding(model, token) else {
        return GeneratorRef::Free(unbacktick(token.text()).to_string());
    };
    if visiting.len() >= 64
        || !visiting.insert(id.0)
        || (!deferred && model.binding(id).def_range.start() >= token.text_range().start())
    {
        return GeneratorRef::Unknown;
    }
    let Some(target) = stable_value(model, root, id) else {
        return GeneratorRef::Unknown;
    };
    if target.text_range().contains_range(token.text_range()) {
        return GeneratorRef::Unknown;
    }
    // R6 captures the inheritance expression, but an alias assignment still
    // evaluates its right-hand side when that assignment executes.
    generator_ref(model, root, &target, keys, visiting, false)
}

struct FormalParents {
    names: Vec<(String, TextRange)>,
    vector: Option<FunctionRef>,
}

fn formal_parents(
    model: &SemanticModel,
    root: &SyntaxNode,
    value: &SyntaxElement,
) -> Option<FormalParents> {
    if let SyntaxElement::Token(token) = value {
        return (token.kind() == SyntaxKind::STRING)
            .then(|| {
                crate::semantic::decode_string_literal(token.text()).map(|name| FormalParents {
                    names: vec![(name, token.text_range())],
                    vector: None,
                })
            })
            .flatten();
    }
    let call = value.as_node().cloned().and_then(CallExpr::cast)?;
    let function = function_ref(model, root, &call.base()?, &mut BTreeSet::new())?;
    match &function {
        FunctionRef::Qualified { package, name } if package == "base" && name == "c" => {}
        FunctionRef::Bare { name, .. } if name == "c" => {}
        _ => return None,
    }
    let mut names = Vec::new();
    for arg in call.arg_list()?.args() {
        let token = arg.value()?.into_token()?;
        if token.kind() != SyntaxKind::STRING {
            return None;
        }
        names.push((
            crate::semantic::decode_string_literal(token.text())?,
            token.text_range(),
        ));
    }
    Some(FormalParents {
        names,
        vector: Some(function),
    })
}

fn token_at(root: &SyntaxNode, offset: TextSize) -> Option<SyntaxToken> {
    match root.token_at_offset(offset) {
        TokenAtOffset::None => None,
        TokenAtOffset::Single(token) => Some(token),
        TokenAtOffset::Between(left, right) => {
            if matches!(right.kind(), SyntaxKind::IDENT | SyntaxKind::STRING) {
                Some(right)
            } else {
                Some(left)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    #[test]
    fn focused_name_sites_match_the_whole_file_projection() {
        let source = "
Parent <- R6::R6Class('Parent', public = list(value = 1))
alias <- Parent
obj <- alias$new()
obj$value
Child <- R6::R6Class('Child', inherit = alias)
remote <- pkg:::external
remote()
describe <- function(x) UseMethod('describe')
describe.Parent <- function(x) x
method <- describe.Parent
method(obj)
methods::setClass('Formal')
methods::new('Formal')
plain <- function() 1
plain()
";
        let root = parse(source).cst;
        let model = SemanticModel::build(&root);
        let (facts, all) = class_source_sites(&model, &root);
        for token in root
            .descendants_with_tokens()
            .filter_map(SyntaxElement::into_token)
            .filter(|token| matches!(token.kind(), SyntaxKind::IDENT | SyntaxKind::STRING))
        {
            let offset = token.text_range().start() + TextSize::new(1);
            let Some((token, value)) = class_name_at(&root, offset) else {
                continue;
            };
            let (focused_facts, focused) =
                class_source_sites_for_name(&model, &root, token.text_range().start()).unwrap();
            let ranges = [token.text_range(), value.text_range()];
            assert_eq!(focused_facts, facts);
            assert!(
                focused.oop.iter().eq(all
                    .oop
                    .iter()
                    .filter(|source| ranges.contains(&source.site.range))),
                "different sites for {token:?}",
            );
        }
    }

    struct Projection {
        system: ClassSystem,
        parents: Vec<String>,
    }

    fn facts_of(src: &str) -> FileClassFacts {
        let root = parse(src).cst;
        assert_eq!(root.text().to_string(), src);
        file_class_defs(&SemanticModel::build(&root), &root)
    }

    fn defs_of(src: &str) -> BTreeMap<String, Projection> {
        let facts = facts_of(src);
        facts
            .declarations
            .iter()
            .map(|def| {
                (
                    def.display_name().to_string(),
                    Projection {
                        system: def.system(),
                        parents: def
                            .parents
                            .iter()
                            .filter_map(|parent| match parent {
                                ParentRef::Formal(name)
                                | ParentRef::Generator(GeneratorRef::Free(name)) => {
                                    Some(name.clone())
                                }
                                ParentRef::Generator(GeneratorRef::Local(key)) => facts
                                    .declaration(key)
                                    .map(|def| def.display_name().to_string()),
                                _ => None,
                            })
                            .collect(),
                    },
                )
            })
            .collect()
    }

    fn parents_of<'a>(defs: &'a BTreeMap<String, Projection>, name: &str) -> &'a [String] {
        &defs.get(name).expect("class def").parents
    }

    #[test]
    fn s4_contains_single_string() {
        let defs = defs_of("setClass(\"Child\", contains = \"Parent\")\n");
        assert_eq!(defs["Child"].system, ClassSystem::S4);
        assert_eq!(parents_of(&defs, "Child"), ["Parent"]);
    }

    #[test]
    fn s4_contains_vector() {
        let defs = defs_of("setClass(\"C\", contains = c(\"A\", \"B\"))\n");
        assert_eq!(parents_of(&defs, "C"), ["A", "B"]);
    }

    #[test]
    fn s4_without_contains_has_no_parents() {
        let defs = defs_of("setClass(\"Root\")\n");
        assert_eq!(defs["Root"].system, ClassSystem::S4);
        assert!(parents_of(&defs, "Root").is_empty());
    }

    #[test]
    fn r6_inherit_identifier() {
        let defs = defs_of("Child <- R6Class(\"Child\", inherit = Parent)\n");
        assert_eq!(defs["Child"].system, ClassSystem::R6);
        assert_eq!(parents_of(&defs, "Child"), ["Parent"]);
    }

    #[test]
    fn r6_without_inherit_has_no_parents() {
        let defs = defs_of("Animal <- R6Class(\"Animal\", public = list())\n");
        assert_eq!(defs["Animal"].system, ClassSystem::R6);
        assert!(parents_of(&defs, "Animal").is_empty());
    }

    #[test]
    fn refclass_contains_string() {
        let defs = defs_of("Child <- setRefClass(\"Child\", contains = \"Parent\")\n");
        assert_eq!(defs["Child"].system, ClassSystem::RefClass);
        assert_eq!(parents_of(&defs, "Child"), ["Parent"]);
    }

    #[test]
    fn single_quoted_class_name_is_unquoted() {
        let defs = defs_of("setClass('Child', contains = 'Parent')\n");
        assert_eq!(parents_of(&defs, "Child"), ["Parent"]);
    }

    #[test]
    fn non_class_calls_are_ignored() {
        let defs = defs_of("print(\"hello\")\nx <- list(contains = \"y\")\n");
        assert!(defs.is_empty());
    }

    #[test]
    fn locate_yields_name_and_statement_spans() {
        let src = "Child <- R6Class(\"Child\", inherit = Parent)\n";
        let root = parse(src).cst;
        let facts = file_class_defs(&SemanticModel::build(&root), &root);
        let loc = locate_class_def(&root, &facts.declarations[0].key).expect("located");
        assert_eq!(facts.declarations[0].system(), ClassSystem::R6);
        // Selection is the class-name string literal (quotes included).
        assert_eq!(&src[loc.name_range], "\"Child\"");
        // Full range is the whole assignment statement (sans trailing newline).
        assert_eq!(
            &src[loc.full_range],
            "Child <- R6Class(\"Child\", inherit = Parent)"
        );
    }

    fn name_at(src: &str, needle: &str) -> Option<String> {
        let root = parse(src).cst;
        let offset = TextSize::new(src.find(needle).expect("needle") as u32 + 1);
        let model = SemanticModel::build(&root);
        let facts = file_class_defs(&model, &root);
        match class_occurrence_at_offset(&model, &root, offset)? {
            ClassOccurrence::Declaration(key) => facts
                .declaration(&key)
                .map(|def| def.display_name().to_string()),
            ClassOccurrence::Reference {
                reference: ParentRef::Formal(name) | ParentRef::Generator(GeneratorRef::Free(name)),
                ..
            } => Some(name),
            ClassOccurrence::Reference {
                reference: ParentRef::Generator(GeneratorRef::Local(key)),
                ..
            } => facts
                .declaration(&key)
                .map(|def| def.display_name().to_string()),
            _ => None,
        }
    }

    #[test]
    fn cursor_on_class_name_string() {
        assert_eq!(
            name_at("setClass(\"Child\", contains = \"Parent\")\n", "\"Child\""),
            Some("Child".to_string())
        );
    }

    #[test]
    fn cursor_on_contains_string() {
        assert_eq!(
            name_at("setClass(\"Child\", contains = \"Parent\")\n", "\"Parent\""),
            Some("Parent".to_string())
        );
    }

    #[test]
    fn cursor_on_contains_vector_element() {
        assert_eq!(
            name_at("setClass(\"C\", contains = c(\"A\", \"B\"))\n", "\"B\""),
            Some("B".to_string())
        );
    }

    #[test]
    fn cursor_on_r6_binding_identifier() {
        assert_eq!(
            name_at(
                "Child <- R6Class(\"Child\", inherit = Parent)\n",
                "Child <-"
            ),
            Some("Child".to_string())
        );
    }

    #[test]
    fn cursor_on_inherit_identifier() {
        assert_eq!(
            name_at("Child <- R6Class(\"Child\", inherit = Parent)\n", "Parent)"),
            Some("Parent".to_string())
        );
    }

    #[test]
    fn cursor_on_plain_string_names_nothing() {
        assert_eq!(name_at("x <- \"Parent\"\n", "\"Parent\""), None);
    }

    #[test]
    fn class_facts_retain_dynamic_conditional_and_custom_environment_declarations() {
        let facts = facts_of(
            "if (flag) A <- R6::R6Class(classname = name, inherit = choose())\nmethods::setRefClass(\"Local\", where = env)\n",
        );
        assert_eq!(facts.declarations.len(), 2);
        assert_eq!(facts.declarations[0].name, ClassName::Unknown);
        assert!(
            facts.declarations[0]
                .uncertainty
                .contains(&ClassUncertainty::Conditional)
        );
        assert!(
            facts.declarations[0]
                .uncertainty
                .contains(&ClassUncertainty::DynamicParent)
        );
        assert!(
            facts.declarations[1]
                .uncertainty
                .contains(&ClassUncertainty::CustomEnvironment)
        );
    }

    #[test]
    fn class_facts_reject_invalid_argument_matching() {
        for source in [
            "R6::R6Class(clas = \"A\")",
            "R6::R6Class(classname = \"A\", classname = \"B\")",
            "methods::setClass(\"A\", nonsense = 1)",
            "R6::R6Class(\"A\", ...)",
        ] {
            let facts = facts_of(source);
            assert_eq!(facts.declarations.len(), 1, "{source}");
            assert!(
                facts.declarations[0]
                    .uncertainty
                    .contains(&ClassUncertainty::InvalidArguments),
                "{source}"
            );
        }
    }

    #[test]
    fn class_facts_match_partial_positional_and_backticked_arguments() {
        let facts = facts_of(
            "`make` <- R6::R6Class\n`Generator<-` <- `make`(public = list(), classn = \"Display\")\nChild <- R6::R6Class(\"Child\", list(), NULL, NULL, `Generator<-`)\n",
        );
        assert_eq!(facts.declarations.len(), 2);
        assert_eq!(
            facts.declarations[0].binding.as_deref(),
            Some("Generator<-")
        );
        assert_eq!(
            facts.declarations[0].name,
            ClassName::Known("Display".into())
        );
        assert_eq!(
            facts.declarations[1].parents,
            [ParentRef::Generator(GeneratorRef::Local(
                facts.declarations[0].key.clone()
            ))]
        );
    }

    #[test]
    fn class_owner_keys_ignore_unrelated_closures_and_prose() {
        let before = "f <- function() { A <- R6::R6Class(\"A\"); A }\n";
        let after = "# Prose.\ng <- function() 2\nf <- function() { h <- function() 1; A <- R6::R6Class(\"A\"); A }\n";
        let before = facts_of(before);
        let after = facts_of(after);
        assert_eq!(before.declarations, after.declarations);
        assert_eq!(before.generators, after.generators);
        // Ordinary callable declarations are now retained for installations in
        // other files. Adding g changes that projection, but never class keys.
        assert_eq!(after.oop.callables.len(), before.oop.callables.len() + 1);
        let before = "A <- R6::R6Class(\"A\")\nf <- function() 1\n";
        let after = "A <- R6::R6Class(\"A\")\nf <- function() { alias <- A; alias }\n";
        assert_eq!(facts_of(before), facts_of(after));
    }

    #[test]
    fn class_facts_decode_literal_names_without_evaluating_expressions() {
        let facts = facts_of(r#"methods::setClass("\u0041", contains = r"(Parent)")"#);
        assert_eq!(facts.declarations[0].name, ClassName::Known("A".into()));
        assert_eq!(
            facts.declarations[0].parents,
            [ParentRef::Formal("Parent".into())]
        );
    }
    #[test]
    fn class_facts_keep_uncertain_callee_aliases_without_proving_generators() {
        for source in [
            "if (flag) make <- R6::R6Class\nA <- make(\"A\")\n",
            "make <- R6::R6Class\nmake <- function(...) NULL\nA <- make(\"A\")\n",
            "make <- R6::R6Class\nsource(path)\nA <- make(\"A\")\n",
        ] {
            let facts = facts_of(source);
            assert_eq!(facts.declarations.len(), 1, "{source}");
            assert!(
                facts.declarations[0]
                    .uncertainty
                    .contains(&ClassUncertainty::UnresolvedCallee),
                "{source}"
            );
            assert!(facts.generators.is_empty(), "{source}");
        }
        let facts = facts_of("make <- R6::R6Class\nmake <- methods::setClass\nA <- make(\"A\")\n");
        assert_eq!(facts.declarations.len(), 2);
        assert_ne!(facts.declarations[0].key, facts.declarations[1].key);
    }

    #[test]
    fn binding_frame_opacity_respects_nested_functions() {
        let source = r#"
file_binding <- 1
outer <- function() {
  outer_binding <- 2
  inner <- function(arg = evalq(expr)) {
    inner_binding <- 3
  }
}
setter <- function() {
  setter_binding <- 4
  base::body(target) <- value
}
"#;
        let root = parse(source).cst;
        for (name, opaque) in [
            ("file_binding", false),
            ("outer_binding", false),
            ("inner_binding", true),
            ("setter_binding", true),
        ] {
            let start = TextSize::try_from(source.find(name).unwrap()).unwrap();
            let range = TextRange::at(start, TextSize::of(name));
            assert_eq!(opaque_binding_frame(&root, range), opaque, "{name}");
        }
    }

    #[test]
    fn class_facts_reject_shadowed_quoted_callees() {
        assert!(
            facts_of("setClass <- function(...) NULL\n\"setClass\"(\"A\")\n")
                .declarations
                .is_empty()
        );
    }
    #[test]
    fn class_facts_decode_utf8_byte_escapes_as_r_strings() {
        for source in [
            r#"methods::setClass("\303\251")"#,
            r#"methods::setClass("\xc3\xa9")"#,
        ] {
            assert_eq!(
                facts_of(source).declarations[0].name,
                ClassName::Known("é".into())
            );
        }
        for source in ["R6::R6Class(", "R6::R6Class(\"", "R6::R6Class(classname = "] {
            let _ = facts_of(source);
        }
    }
}
