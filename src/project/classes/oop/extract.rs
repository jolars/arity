use super::super::*;

mod mutations;
mod s4_metadata;
mod s7;

struct StringVector {
    entries: Vec<(Option<String>, ClassName, TextRange)>,
    factory: Option<FunctionRef>,
}

struct Dispatch {
    arguments: Vec<(DispatchArgument, TextRange)>,
    factory: Option<FunctionRef>,
}

struct MemberEntry {
    name: Option<String>,
    value: Option<SyntaxElement>,
    range: TextRange,
    untyped: bool,
}

struct MemberInput {
    system: ClassSystem,
    class: Option<ClassKey>,
    visibility: MemberVisibility,
    kind: MemberKind,
    reference_field: bool,
    issues: BTreeSet<OopUncertainty>,
    entry: MemberEntry,
}

struct Projection<'a> {
    model: &'a SemanticModel,
    root: &'a SyntaxNode,
    owners: &'a HashMap<TextRange, ClassOwner>,
    classes: &'a Extracted,
    class_keys: HashMap<TextRange, ClassKey>,
    facts: OopFacts,
    sites: Vec<OopSourceSite>,
    method_bodies: Vec<(TextRange, ClassKey)>,
    method_implementations: Vec<MethodImplementationSite>,
    generic_values: HashMap<TextRange, OopKey>,
    s4_defaults: HashMap<OopKey, TextRange>,
    counts: BTreeMap<(ClassOwner, OopSystem, OopKind), u32>,
    include_sites: bool,
    events: Vec<(TextRange, OopEvent)>,
}

pub(in crate::project::classes) struct OopProjection {
    pub facts: OopFacts,
    pub sites: Vec<OopSourceSite>,
    pub implementations: Vec<MethodImplementationSite>,
    pub s4_calls: Vec<S4CallSite>,
    pub event_ranges: Vec<TextRange>,
    pub callable_frames: HashMap<TextRange, usize>,
}

impl Projection<'_> {
    fn implementation_binding(
        &self,
        name: String,
        binding: Option<BindingId>,
    ) -> MethodImplementationSource {
        let Some(binding) = binding else {
            return MethodImplementationSource::Reference { name };
        };
        let node = self
            .root
            .covering_element(self.model.binding(binding).def_range)
            .parent()
            .unwrap_or_else(|| self.root.clone());
        MethodImplementationSource::Binding {
            owner: owner_at(&node, self.owners),
            name,
        }
    }

    fn supplied_implementation(
        &self,
        mut value: SyntaxElement,
    ) -> Option<MethodImplementationSource> {
        while let Some(paren) = value
            .as_node()
            .cloned()
            .and_then(crate::ast::ParenExpr::cast)
        {
            value = paren.inner()?;
        }
        if let Some(name) = literal(&value) {
            return Some(
                self.implementation_binding(
                    name,
                    value
                        .as_token()
                        .and_then(|token| read_binding(self.model, token)),
                ),
            );
        }
        if let Some(namespace) = value
            .as_node()
            .cloned()
            .and_then(BinaryExpr::cast)
            .and_then(|binary| binary.namespace_access())
        {
            return Some(MethodImplementationSource::Qualified {
                package: namespace.package.to_string(),
                name: namespace.name.to_string(),
            });
        }
        value
            .into_node()
            .and_then(FunctionExpr::cast)
            .map(|_| MethodImplementationSource::Inline)
    }

    fn implementation(&mut self, key: &OopKey, value: Option<SyntaxElement>, keep_original: bool) {
        if let Some(source) = self.implementation_site(key, value, keep_original) {
            self.facts
                .method_implementations
                .push(MethodImplementationDef {
                    method: key.clone(),
                    source,
                });
        }
    }

    fn implementation_site(
        &mut self,
        key: &OopKey,
        value: Option<SyntaxElement>,
        keep_original: bool,
    ) -> Option<MethodImplementationSource> {
        let Some(function) = self
            .implementation_value(
                value.clone(),
                &mut BTreeSet::new(),
                key.system == OopSystem::S3,
            )
            .and_then(SyntaxElement::into_node)
            .and_then(FunctionExpr::cast)
        else {
            if let Some(namespace) = value
                .as_ref()
                .and_then(SyntaxElement::as_node)
                .cloned()
                .and_then(BinaryExpr::cast)
                .and_then(|binary| binary.namespace_access())
            {
                return Some(MethodImplementationSource::Qualified {
                    package: namespace.package.to_string(),
                    name: namespace.name.to_string(),
                });
            }
            if let Some(token) = value.as_ref().and_then(SyntaxElement::as_token)
                && (token.kind() == SyntaxKind::IDENT
                    || (key.system == OopSystem::S3 && token.kind() == SyntaxKind::STRING))
                && read_binding(self.model, token).is_none_or(|binding| {
                    self.model.scope(self.model.binding(binding).scope).kind
                        == crate::semantic::ScopeKind::File
                })
                && let Some(name) = literal(&SyntaxElement::Token(token.clone()))
            {
                return Some(MethodImplementationSource::Reference { name });
            }
            return None;
        };
        let source = direct_assignment(&SyntaxElement::Node(function.syntax().clone()))
            .and_then(|assignment| {
                Some(MethodImplementationSource::Binding {
                    owner: owner_at(assignment.syntax(), self.owners),
                    name: unbacktick(&assignment.target_name()?).to_string(),
                })
            })
            .unwrap_or(MethodImplementationSource::Inline);
        let keep_original = keep_original && !matches!(source, MethodImplementationSource::Inline);
        self.method_implementations.push(MethodImplementationSite {
            method: key.clone(),
            function_range: function.syntax().text_range(),
            owner_range: function
                .syntax()
                .ancestors()
                .skip(1)
                .find_map(FunctionExpr::cast)
                .map_or(self.root.text_range(), |owner| owner.syntax().text_range()),
            keep_original,
        });
        Some(source)
    }

    fn key(&mut self, node: &SyntaxNode, system: OopSystem, kind: OopKind) -> OopKey {
        let owner = owner_at(node, self.owners);
        let count = self
            .counts
            .entry((owner.clone(), system, kind))
            .or_default();
        let key = OopKey {
            owner,
            system,
            kind,
            occurrence: *count,
        };
        *count += 1;
        key
    }

    fn site(&mut self, range: TextRange, role: OopSiteRole, target: OopTarget) {
        self.site_with_callee(range, role, target, None, None, None);
    }

    fn site_with_callee(
        &mut self,
        range: TextRange,
        role: OopSiteRole,
        target: OopTarget,
        required_callee: Option<(FunctionRef, &'static str)>,
        dispatch_factory: Option<FunctionRef>,
        registration: Option<OopKey>,
    ) {
        if !self.include_sites {
            return;
        }
        let node = self
            .root
            .covering_element(range)
            .parent()
            .unwrap_or_else(|| self.root.clone());
        let owner = owner_at(&node, self.owners);
        let in_function = node
            .ancestors()
            .any(|node| node.kind() == SyntaxKind::FUNCTION_EXPR);
        self.sites.push(OopSourceSite {
            site: OopSite {
                range,
                role,
                target,
                owner,
                in_function,
            },
            registration,
            required_callee,
            dispatch_factory,
        });
    }

    fn generator(&self, value: &SyntaxElement) -> GeneratorRef {
        generator_ref(
            self.model,
            self.root,
            value,
            &self.class_keys,
            &mut BTreeSet::new(),
            false,
        )
    }
}

fn signature(value: Option<SyntaxElement>) -> Option<CallableSignature> {
    let function = value?.into_node().and_then(FunctionExpr::cast)?;
    function.rparen_index()?;
    Some(CallableSignature {
        parameters: function
            .formals()
            .into_iter()
            .map(|formal| CallableParameter {
                name: unbacktick(&formal.name()).to_string(),
                default: formal.default().map(|value| value.to_string()),
            })
            .collect(),
    })
}

fn s3_dispatch_argument(
    object: Option<SyntaxElement>,
    signature: Option<&CallableSignature>,
) -> Option<String> {
    let signature = signature?;
    let Some(mut object) = object else {
        return signature
            .parameters
            .first()
            .map(|parameter| parameter.name.clone());
    };
    while let Some(paren) = object
        .as_node()
        .cloned()
        .and_then(crate::ast::ParenExpr::cast)
    {
        object = paren.inner()?;
    }
    let token = object
        .as_token()
        .filter(|token| token.kind() == SyntaxKind::IDENT)?;
    signature
        .parameters
        .iter()
        .find(|parameter| parameter.name == unbacktick(token.text()))
        .map(|parameter| parameter.name.clone())
}

fn literal(value: &SyntaxElement) -> Option<String> {
    let token = value.as_token()?;
    match token.kind() {
        SyntaxKind::STRING => crate::semantic::decode_string_literal(token.text()),
        SyntaxKind::IDENT => Some(unbacktick(token.text()).to_string()),
        _ => None,
    }
}

fn string_name(value: Option<SyntaxElement>) -> ClassName {
    value
        .and_then(|value| {
            let token = value.as_token()?;
            (token.kind() == SyntaxKind::STRING)
                .then(|| literal(&value))
                .flatten()
        })
        .map_or(ClassName::Unknown, ClassName::Known)
}

fn factory(
    model: &SemanticModel,
    root: &SyntaxNode,
    call: &CallExpr,
) -> Option<(FunctionRef, String)> {
    let reference = call_function_ref(model, root, call)?;
    let name = match &reference {
        FunctionRef::Qualified { name, .. } | FunctionRef::Bare { name, .. } => name.clone(),
        FunctionRef::Unresolved(_) => return None,
    };
    Some((reference, name))
}

fn accepts(reference: &FunctionRef, package: &str) -> bool {
    match reference {
        FunctionRef::Qualified {
            package: origin, ..
        } => origin == package,
        FunctionRef::Bare { .. } => true,
        FunctionRef::Unresolved(candidates) => candidates
            .iter()
            .any(|candidate| candidate.package == package),
    }
}

fn uncertainty(node: &SyntaxNode, reference: &FunctionRef) -> BTreeSet<OopUncertainty> {
    let mut issues = BTreeSet::new();
    if !unconditional(node) {
        issues.insert(OopUncertainty::Conditional);
    }
    // Bare calls retain their origin proof obligation for the project resolver.
    if !matches!(reference, FunctionRef::Qualified { .. }) {
        issues.insert(OopUncertainty::UnresolvedCallee);
    }
    issues
}

/// Declaration roots also determine lexical owners. Ordinary closures that do
/// not contain declarations cannot renumber the shared owner keys.
pub(in crate::project::classes) fn declaration_roots(
    root: &SyntaxNode,
    calls: &[FactoryCall],
) -> Vec<SyntaxNode> {
    calls
        .iter()
        .filter_map(|(call, reference, name)| {
            let package = match name.as_str() {
                "setGeneric" | "setMethod" | "setReplaceMethod" | "removeMethod" | "setIs"
                | "setAs" => "methods",
                "new_generic" | "method<-" => "S7",
                "registerS3method" | ".S3method" | "UseMethod" => "base",
                _ => return None,
            };
            if !accepts(reference, package) {
                return None;
            }
            if name == "UseMethod" {
                let function = call.syntax().ancestors().find_map(FunctionExpr::cast)?;
                return direct_assignment(&SyntaxElement::Node(function.syntax().clone()))
                    .map(|assignment| assignment.syntax().clone());
            }
            Some(call.syntax().clone())
        })
        .chain(
            root.descendants()
                .filter_map(CallExpr::cast)
                .filter(|call| {
                    call.base()
                        .and_then(SyntaxElement::into_node)
                        .and_then(BinaryExpr::cast)
                        .is_some_and(|binary| {
                            binary.op_kind() == Some(SyntaxKind::DOLLAR)
                                && binary.rhs().as_ref().and_then(literal).is_some_and(|name| {
                                    matches!(name.as_str(), "set" | "methods" | "lock" | "unlock")
                                })
                        })
                })
                .map(|call| call.syntax().clone()),
        )
        .chain(
            root.descendants()
                .filter_map(AssignmentExpr::cast)
                .filter(|assignment| {
                    assignment.target_name().is_some_and(|name| {
                        let name = unbacktick(&name);
                        name.char_indices()
                            .any(|(i, ch)| ch == '.' && i > 0 && i + 1 < name.len())
                    }) && assignment
                        .value_element()
                        .is_some_and(|value| signature(Some(value)).is_some())
                })
                .map(|assignment| assignment.syntax().clone()),
        )
        .collect()
}

fn projection_for<'a>(
    model: &'a SemanticModel,
    root: &'a SyntaxNode,
    owners: &'a HashMap<TextRange, ClassOwner>,
    classes: &'a Extracted,
    include_sites: bool,
    s4_events: Vec<(TextRange, OopEvent)>,
) -> Projection<'a> {
    Projection {
        model,
        root,
        owners,
        classes,
        class_keys: classes
            .facts
            .declarations
            .iter()
            .zip(&classes.locations)
            .filter(|(def, _)| !matches!(def.factory, FunctionRef::Unresolved(_)))
            .map(|(def, loc)| (loc.call_range, def.key.clone()))
            .collect(),
        facts: OopFacts {
            s7: S7Facts {
                version: model.s7_version,
                ..S7Facts::default()
            },
            ..OopFacts::default()
        },
        sites: Vec::new(),
        method_bodies: Vec::new(),
        method_implementations: Vec::new(),
        generic_values: HashMap::new(),
        s4_defaults: HashMap::new(),
        counts: BTreeMap::new(),
        include_sites,
        events: s4_events,
    }
}

pub(in crate::project::classes) fn live_s7_spec(
    model: &SemanticModel,
    root: &SyntaxNode,
    classes: &Extracted,
    value: &SyntaxElement,
) -> S7ClassSpec {
    projection_for(model, root, &classes.owners, classes, false, Vec::new()).s7_spec(value, 0)
}

pub(in crate::project::classes) fn project(
    model: &SemanticModel,
    root: &SyntaxNode,
    owners: &HashMap<TextRange, ClassOwner>,
    classes: &Extracted,
    sites: Option<SiteSelection>,
    s4_events: Vec<(TextRange, OopEvent)>,
    calls: &[FactoryCall],
) -> OopProjection {
    let include_sites = sites.is_some();
    let mut projection = projection_for(model, root, owners, classes, include_sites, s4_events);
    projection.members();
    projection.mutations();
    let callable_frames = projection.execution_events();
    projection.generics(calls);
    projection.generic_bindings();
    projection.registered_methods(calls);
    projection.s7_hooks(calls);
    projection.s7_s4_registrations(calls);
    projection.s3_methods();
    projection.facts.class_lookups = class_lookups_in(model, root, calls, false);
    projection.events.sort_by_key(|(range, _)| range.end());
    if let Some(sites) = sites {
        projection.use_sites(calls, sites);
    }
    let s4_calls = if include_sites {
        projection.s4_call_sites(&callable_frames, calls)
    } else {
        Vec::new()
    };
    projection.retire_s4_generic_bindings();
    projection
        .sites
        .sort_by_key(|source| (source.site.range.start(), source.site.range.end()));
    let (event_ranges, events) = projection.events.into_iter().unzip();
    projection.facts.events = events;
    OopProjection {
        facts: projection.facts,
        sites: projection.sites,
        implementations: projection.method_implementations,
        s4_calls,
        callable_frames,
        event_ranges,
    }
}

/// The declaration projection is range-free. Call this against the current CST
/// to obtain declaration, alias, registration-reference, and member-use spans.
pub fn oop_sites(model: &SemanticModel, root: &SyntaxNode) -> Vec<OopSite> {
    extract(model, root, true)
        .oop_sites
        .into_iter()
        .map(|source| source.site)
        .collect()
}

pub fn method_implementation_sites(
    model: &SemanticModel,
    root: &SyntaxNode,
) -> Vec<MethodImplementationSite> {
    extract(model, root, false).method_implementations
}

pub fn oop_point(
    model: &SemanticModel,
    root: &SyntaxNode,
    path: &std::path::Path,
    offset: TextSize,
) -> OopPoint {
    extract(model, root, false).oop_point_at(path, offset)
}

impl Projection<'_> {
    fn retire_s4_generic_bindings(&mut self) {
        // Implicit setGeneric bindings are needed while resolving earlier local
        // references, but only surviving bindings may enter namespace lookup.
        self.facts.generic_bindings.retain(|binding| {
            if binding.target.system != OopSystem::S4 || !binding.owner.0.is_empty() {
                return true;
            }
            let Some(def) = self
                .facts
                .generics
                .iter()
                .find(|def| def.key == binding.target)
            else {
                return true;
            };
            if def.name != ClassName::Known(binding.name.clone()) {
                return true;
            }
            self.events
                .iter()
                .rev()
                .find_map(|(_, event)| match event {
                    OopEvent::Generic { name, target }
                        if name == &def.name && target.owner == binding.owner =>
                    {
                        Some(target == &binding.target)
                    }
                    OopEvent::Callable(index)
                        if self.facts.callables[*index].name == binding.name =>
                    {
                        Some(false)
                    }
                    OopEvent::Binding(name)
                    | OopEvent::Generator { name, .. }
                    | OopEvent::UncertainGenerator { name, .. }
                        if name == &binding.name =>
                    {
                        Some(false)
                    }
                    OopEvent::InvalidateBindings => Some(false),
                    _ => None,
                })
                .unwrap_or(true)
        });
    }

    fn members(&mut self) {
        for (def, location) in self
            .classes
            .facts
            .declarations
            .iter()
            .zip(&self.classes.locations)
        {
            let Some(call) = self
                .root
                .covering_element(location.call_range)
                .into_node()
                .and_then(CallExpr::cast)
            else {
                continue;
            };
            if let Some(s4) = &def.s4 {
                if self.model.s7_version == S7Version::Development
                    && s4.definition == S4Definition::Class
                {
                    self.s7_s4_contains(def, &call);
                }
                let factory = match s4.definition {
                    S4Definition::Class => "setClass",
                    S4Definition::Union => "setClassUnion",
                    S4Definition::OldClass => "setOldClass",
                };
                let ordinal = s4.old_class.as_ref().map_or(0, |old| old.index);
                let Some(shape) = s4::class_shape(self.model, self.root, &call, factory, ordinal)
                else {
                    continue;
                };
                let mut issues = BTreeSet::new();
                if !shape.metadata.slots_complete {
                    issues.insert(OopUncertainty::DynamicMembers);
                }
                self.facts.member_groups.push(MemberGroup {
                    class: def.key.clone(),
                    name: "slots".into(),
                    factory: None,
                    uncertainty: issues.clone(),
                });
                for entry in shape.slots {
                    self.member_entry(
                        &call,
                        MemberInput {
                            system: ClassSystem::S4,
                            class: Some(def.key.clone()),
                            visibility: MemberVisibility::Public,
                            kind: MemberKind::Slot,
                            reference_field: false,
                            issues: issues.clone(),
                            entry: MemberEntry {
                                name: entry.name,
                                value: entry.value,
                                range: entry.range,
                                untyped: entry.untyped,
                            },
                        },
                    );
                }
                continue;
            }
            let Some(args) = declaration_args(self.model, &call, def.system().formals()) else {
                continue;
            };
            if def.system() == ClassSystem::S7 {
                self.s7_class(def, &call, &args);
            }
            let groups: &[(&str, MemberVisibility, MemberKind)] = match def.system() {
                ClassSystem::R6 => &[
                    ("public", MemberVisibility::Public, MemberKind::Field),
                    ("private", MemberVisibility::Private, MemberKind::Field),
                    (
                        "active",
                        MemberVisibility::Public,
                        MemberKind::ActiveBinding,
                    ),
                ],
                ClassSystem::RefClass => &[
                    ("fields", MemberVisibility::Public, MemberKind::Field),
                    ("methods", MemberVisibility::Public, MemberKind::Method),
                ],
                ClassSystem::S4 => &[("slots", MemberVisibility::Public, MemberKind::Slot)],
                ClassSystem::S7 => {
                    &[("properties", MemberVisibility::Public, MemberKind::Property)]
                }
            };
            for &(group, visibility, kind) in groups {
                let Some(value) = argument(&args, group) else {
                    continue;
                };
                if matches!(&value, SyntaxElement::Token(token) if token.text() == "NULL") {
                    continue;
                }
                let reference_field = def.system() == ClassSystem::RefClass && group == "fields";
                let constructor = value.as_node().cloned().and_then(CallExpr::cast);
                let factory = constructor
                    .as_ref()
                    .and_then(|call| factory(self.model, self.root, call));
                let mut issues: BTreeSet<_> = def
                    .uncertainty
                    .iter()
                    .filter_map(|issue| {
                        Some(match issue {
                            ClassUncertainty::Conditional => OopUncertainty::Conditional,
                            ClassUncertainty::CustomEnvironment => {
                                OopUncertainty::CustomEnvironment
                            }
                            ClassUncertainty::InvalidArguments => OopUncertainty::InvalidArguments,
                            ClassUncertainty::DynamicName => OopUncertainty::DynamicName,
                            ClassUncertainty::UnresolvedCallee => OopUncertainty::UnresolvedCallee,
                            ClassUncertainty::DynamicParent => return None,
                        })
                    })
                    .collect();
                let entries = match (constructor, &factory) {
                    (Some(call), Some((reference, constructor_name)))
                        if accepts(reference, "base")
                            && (constructor_name == "list"
                                || (reference_field
                                    && constructor_name == "character"
                                    && call
                                        .arg_list()
                                        .is_some_and(|args| args.args().next().is_none()))
                                || (constructor_name == "c"
                                    && matches!(kind, MemberKind::Field | MemberKind::Slot))) =>
                    {
                        if !matches!(reference, FunctionRef::Qualified { .. }) {
                            issues.insert(OopUncertainty::UnresolvedCallee);
                        }
                        if call
                            .syntax()
                            .children_with_tokens()
                            .any(|e| e.kind() == SyntaxKind::RPAREN)
                        {
                            call.arg_list().map(|list| {
                                list.args()
                                    .map(|arg| {
                                        let mut name =
                                            arg.name().map(|name| unbacktick(&name).to_string());
                                        let untyped = reference_field
                                            && name.is_none()
                                            && constructor_name == "c";
                                        if untyped
                                            && let ClassName::Known(field) =
                                                string_name(arg.value())
                                        {
                                            name = Some(field);
                                        }
                                        MemberEntry {
                                            name,
                                            value: arg.value(),
                                            range: arg.name_token().map_or_else(
                                                || arg.syntax().text_range(),
                                                |token| token.text_range(),
                                            ),
                                            untyped,
                                        }
                                    })
                                    .collect::<Vec<_>>()
                            })
                        } else {
                            None
                        }
                    }
                    _ if reference_field => match string_name(Some(value.clone())) {
                        ClassName::Known(name) => Some(vec![MemberEntry {
                            name: Some(name),
                            value: Some(value.clone()),
                            range: value.text_range(),
                            untyped: true,
                        }]),
                        _ => None,
                    },
                    _ => None,
                };
                if entries.as_ref().is_some_and(|entries| {
                    reference_field
                        && entries.iter().any(|entry| entry.untyped)
                        && entries.iter().any(|entry| !entry.untyped)
                }) {
                    issues.insert(OopUncertainty::InvalidArguments);
                    issues.insert(OopUncertainty::DynamicMembers);
                }
                if entries.is_none() {
                    issues.insert(OopUncertainty::DynamicMembers);
                }
                self.facts.member_groups.push(MemberGroup {
                    class: def.key.clone(),
                    name: group.into(),
                    factory: factory.map(|(reference, _)| reference),
                    uncertainty: issues.clone(),
                });
                for mut arg in entries.into_iter().flatten() {
                    let property = (kind == MemberKind::Property)
                        .then(|| self.s7_property(call.syntax(), &mut arg));
                    let key = self.member_entry(
                        &call,
                        MemberInput {
                            system: def.system(),
                            class: Some(def.key.clone()),
                            visibility,
                            kind,
                            reference_field,
                            issues: issues.clone(),
                            entry: arg,
                        },
                    );
                    if let Some(property) = property {
                        if let Some(member) = self.facts.members.last_mut() {
                            member.declared_type = property.class.as_ref().map(|spec| match spec {
                                S7ClassSpec::Generator(reference) => {
                                    DispatchClass::Generator(reference.clone())
                                }
                                _ => DispatchClass::S7(spec.clone()),
                            });
                        }
                        self.facts.s7.properties.insert(key, property);
                    }
                }
            }
        }
    }

    fn member_entry(&mut self, call: &CallExpr, input: MemberInput) -> OopKey {
        let MemberInput {
            system,
            class,
            visibility,
            kind,
            reference_field,
            issues,
            entry: arg,
        } = input;
        let name = arg.name;
        let mut member_issues = issues.clone();
        if name.is_none() {
            member_issues.insert(OopUncertainty::DynamicName);
        }
        let implementation =
            self.implementation_value(arg.value.clone(), &mut BTreeSet::new(), false);
        let callable = signature(implementation.clone());
        let member_kind = if reference_field && callable.is_some() {
            MemberKind::ActiveBinding
        } else if reference_field
            && !arg.untyped
            && string_name(implementation.clone()) == ClassName::Unknown
        {
            member_issues.insert(OopUncertainty::UnresolvedImplementation);
            MemberKind::Unknown
        } else if kind == MemberKind::Field && system == ClassSystem::R6 {
            if callable.is_some() {
                MemberKind::Method
            } else if implementation
                .clone()
                .and_then(crate::ast::Expr::cast)
                .is_some_and(|value| match value {
                    crate::ast::Expr::Name(name) => name.is_reserved_constant(),
                    crate::ast::Expr::IntLiteral(_)
                    | crate::ast::Expr::FloatLiteral(_)
                    | crate::ast::Expr::StringLiteral(_)
                    | crate::ast::Expr::ComplexLiteral(_) => true,
                    _ => false,
                })
                || implementation.as_ref().is_some_and(|value| {
                    value
                        .as_node()
                        .cloned()
                        .and_then(CallExpr::cast)
                        .and_then(|call| call_function_ref(self.model, self.root, &call))
                        .is_some_and(|reference| {
                            matches!(reference,
                                            FunctionRef::Qualified { package, name }
                                                if package == "base" && name == "list")
                        })
                })
            {
                MemberKind::Field
            } else {
                member_issues.insert(OopUncertainty::UnresolvedImplementation);
                MemberKind::Unknown
            }
        } else {
            kind
        };
        if callable.is_none()
            && matches!(member_kind, MemberKind::Method | MemberKind::ActiveBinding)
        {
            member_issues.insert(OopUncertainty::UnresolvedImplementation);
        }
        let key = self.key(call.syntax(), system.into(), OopKind::Member);
        let method = if matches!(
            member_kind,
            MemberKind::Method | MemberKind::ActiveBinding | MemberKind::Unknown
        ) {
            let method_key = self.key(call.syntax(), system.into(), OopKind::Method);
            let declaration = MethodDef {
                key: method_key.clone(),
                system: system.into(),
                name: name.clone().map_or(ClassName::Unknown, ClassName::Known),
                class: class.clone(),
                generic: None,
                dispatch: Vec::new(),
                dispatch_factory: None,
                signature: callable,
                registration: None,
                uncertainty: member_issues.clone(),
            };
            if member_kind == MemberKind::Unknown {
                self.facts.possible_methods.push(declaration);
            } else {
                self.facts.methods.push(declaration);
            }
            self.implementation(&method_key, arg.value.clone(), true);
            if let Some(body) = arg.value.clone()
                && let Some(class) = &class
            {
                self.method_bodies.push((body.text_range(), class.clone()));
            }
            Some(method_key)
        } else {
            None
        };
        let declared_type = match member_kind {
            MemberKind::Slot if arg.untyped => Some(DispatchClass::Any),
            MemberKind::Slot => match string_name(arg.value.clone()) {
                ClassName::Known(name) if name == "ANY" => Some(DispatchClass::Any),
                ClassName::Known(name) => Some(DispatchClass::Formal(name)),
                _ => Some(DispatchClass::Unknown),
            },
            MemberKind::Field if system == ClassSystem::RefClass => {
                match string_name(implementation.clone()) {
                    _ if arg.untyped => Some(DispatchClass::Any),
                    ClassName::Known(name) if name == "ANY" => Some(DispatchClass::Any),
                    ClassName::Known(name) => Some(DispatchClass::Formal(name)),
                    _ => Some(DispatchClass::Unknown),
                }
            }
            MemberKind::Property => arg
                .value
                .clone()
                .map(|value| DispatchClass::Generator(self.generator(&value))),
            _ => None,
        };
        if matches!(system, ClassSystem::RefClass | ClassSystem::S4)
            && let Some(value) = &arg.value
            && let ClassName::Known(name) = string_name(Some(value.clone()))
            && matches!(&declared_type, Some(DispatchClass::Formal(class)) if *class == name)
            && let Some(callee) = call_function_ref(self.model, self.root, call)
        {
            self.site_with_callee(
                value.text_range(),
                OopSiteRole::Use,
                OopTarget::ClassReference(ParentRef::Formal(name)),
                Some((callee, "methods")),
                None,
                None,
            );
        }
        self.facts.members.push(MemberDef {
            key: key.clone(),
            class: class.clone(),
            name: name.map_or(ClassName::Unknown, ClassName::Known),
            visibility,
            kind: member_kind,
            method,
            declared_type,
            value_factory: implementation
                .as_ref()
                .and_then(SyntaxElement::as_node)
                .cloned()
                .and_then(CallExpr::cast)
                .and_then(|call| call_function_ref(self.model, self.root, &call)),
            uncertainty: member_issues,
        });
        self.site(
            arg.range,
            OopSiteRole::Declaration,
            OopTarget::Declaration(key.clone()),
        );
        key
    }

    fn generics(&mut self, calls: &[FactoryCall]) {
        for (call, reference, name) in calls.iter().cloned() {
            let (system, node, formals) = match name.as_str() {
                "setGeneric" if accepts(&reference, "methods") => (
                    OopSystem::S4,
                    call.syntax().clone(),
                    &[
                        "name",
                        "def",
                        "group",
                        "valueClass",
                        "where",
                        "package",
                        "signature",
                        "useAsDefault",
                        "genericFunction",
                        "simpleInheritanceOnly",
                    ][..],
                ),
                "new_generic" if accepts(&reference, "S7") => (
                    OopSystem::S7,
                    call.syntax().clone(),
                    &["name", "dispatch_args", "fun"][..],
                ),
                "UseMethod" if accepts(&reference, "base") => {
                    let Some(function) = call.syntax().ancestors().find_map(FunctionExpr::cast)
                    else {
                        continue;
                    };
                    let Some(assignment) =
                        direct_assignment(&SyntaxElement::Node(function.syntax().clone()))
                    else {
                        continue;
                    };
                    (
                        OopSystem::S3,
                        assignment.syntax().clone(),
                        &["generic", "object"][..],
                    )
                }
                _ => continue,
            };
            let key = self.key(&node, system, OopKind::Generic);
            let mut issues = uncertainty(&node, &reference);
            if declaration_eager(self.model, call.syntax()) {
                issues.remove(&OopUncertainty::Conditional);
            } else {
                issues.insert(OopUncertainty::Conditional);
            }
            let args = declaration_args(self.model, &call, formals);
            if args.is_none() {
                issues.insert(OopUncertainty::InvalidArguments);
            }
            let value = |name: &str| args.as_ref().and_then(|args| argument(args, name));
            let name_value = value(if system == OopSystem::S3 {
                "generic"
            } else {
                "name"
            });
            let named = s7_named_target(self.model, call.syntax());
            let generic_name = match named.as_ref() {
                Some(target) => ClassName::Known(unbacktick(target.text()).to_string()),
                None => string_name(name_value.clone()),
            };
            if generic_name == ClassName::Unknown {
                issues.insert(OopUncertainty::DynamicName);
            }
            if value("where").is_some() {
                issues.insert(OopUncertainty::CustomEnvironment);
            }
            let function = if system == OopSystem::S3 {
                AssignmentExpr::cast(node.clone()).and_then(|assignment| assignment.value_element())
            } else {
                value(if system == OopSystem::S7 {
                    "fun"
                } else {
                    "def"
                })
                .filter(|value| system != OopSystem::S4 || value.to_string() != "NULL")
            };
            let function =
                function.filter(|value| system != OopSystem::S7 || !constant_atom(value, "NULL"));
            let mut signature =
                self.implementation_signature(function.clone(), &mut BTreeSet::new());
            let dispatch_value = value(if system == OopSystem::S7 {
                "dispatch_args"
            } else {
                "signature"
            })
            .filter(|value| system != OopSystem::S4 || value.to_string() != "NULL");
            let mut dispatch_factory = None;
            let dispatch_arguments: Vec<_> = if let Some(value) = dispatch_value {
                match self.string_vector(&value) {
                    Some(vector) => {
                        dispatch_factory = vector.factory;
                        let values = vector.entries;
                        if values
                            .iter()
                            .any(|(_, name, _)| *name == ClassName::Unknown)
                        {
                            issues.insert(OopUncertainty::DynamicSignature);
                        }
                        values.into_iter().map(|(_, name, _)| name).collect()
                    }
                    None => {
                        issues.insert(OopUncertainty::DynamicSignature);
                        Vec::new()
                    }
                }
            } else if system == OopSystem::S3 {
                let argument = s3_dispatch_argument(value("object"), signature.as_ref());
                if argument.is_none() {
                    issues.insert(OopUncertainty::DynamicSignature);
                }
                vec![argument.map_or(ClassName::Unknown, ClassName::Known)]
            } else if system == OopSystem::S4 {
                signature
                    .as_ref()
                    .map(s4_dispatch_arguments)
                    .unwrap_or_default()
            } else {
                issues.insert(OopUncertainty::DynamicSignature);
                Vec::new()
            };
            let binding = if system == OopSystem::S3 {
                AssignmentExpr::cast(node.clone())
                    .and_then(|a| a.target_name())
                    .map(|name| unbacktick(&name).to_string())
            } else {
                assigned_binding(self.model, &node)
                    .and_then(|token| literal(&SyntaxElement::Token(token)))
            };
            let s4 = (system == OopSystem::S4)
                .then(|| self.s4_generic_definition(&args, function.clone(), &generic_name));
            if let Some(s4) = &s4 {
                let default = match s4.default.kind {
                    S4DefaultKind::Definition => function.clone(),
                    S4DefaultKind::Explicit => value("useAsDefault"),
                    _ => None,
                };
                if let Some(function) = self
                    .implementation_value(default, &mut BTreeSet::new(), false)
                    .and_then(SyntaxElement::into_node)
                    .and_then(FunctionExpr::cast)
                {
                    self.s4_defaults
                        .insert(key.clone(), function.syntax().text_range());
                }
                self.events.push((
                    call.syntax().text_range(),
                    OopEvent::Generic {
                        name: generic_name.clone(),
                        target: key.clone(),
                    },
                ));
            }
            if system == OopSystem::S7 {
                let mut names = BTreeSet::new();
                if dispatch_arguments.is_empty()
                    || dispatch_arguments.iter().any(|argument| {
                        !matches!(argument, ClassName::Known(name)
                        if !name.is_empty() && name != "..." && names.insert(name))
                    })
                {
                    issues.insert(OopUncertainty::DynamicSignature);
                }
                let shape = self.s7_generic_shape(&key, function.clone());
                if shape == S7GenericDef::Generated
                    && !issues.contains(&OopUncertainty::DynamicSignature)
                {
                    let parameters = dispatch_arguments
                        .iter()
                        .filter_map(|name| match name {
                            ClassName::Known(name) => Some(CallableParameter {
                                name: name.clone(),
                                default: None,
                            }),
                            _ => None,
                        })
                        .chain([CallableParameter {
                            name: "...".into(),
                            default: None,
                        }])
                        .collect();
                    signature = Some(CallableSignature { parameters });
                }
                self.facts.s7.generics.insert(key.clone(), shape);
                self.events
                    .push((call.syntax().text_range(), OopEvent::S7Generic(key.clone())));
            }
            let def = GenericDef {
                key: key.clone(),
                name: generic_name,
                binding,
                factory: reference,
                signature,
                dispatch_arguments,
                dispatch_factory,
                s3_dispatch: (system == OopSystem::S3).then(|| {
                    super::super::s3_dispatch::generic_dispatch(
                        self.model,
                        &call,
                        function.as_ref(),
                    )
                }),
                s4,
                uncertainty: issues,
            };
            let binding_possible = def.binding_possible();
            if binding_possible
                && system == OopSystem::S4
                && let ClassName::Known(name) = &def.name
            {
                self.facts.generic_bindings.push(GenericBinding {
                    owner: key.owner.clone(),
                    name: name.clone(),
                    target: key.clone(),
                });
            }
            self.facts.generics.push(def);
            if system == OopSystem::S4 {
                self.implementation(&key, function.clone(), true);
                if let Some(default) = value("useAsDefault")
                    && function
                        .as_ref()
                        .is_none_or(|function| function.text_range() != default.text_range())
                {
                    self.implementation(&key, Some(default), true);
                }
            }
            let generic_value = if system == OopSystem::S3 {
                function
            } else {
                Some(SyntaxElement::Node(node.clone()))
            };
            if binding_possible && let Some(value) = generic_value {
                self.generic_values.insert(value.text_range(), key.clone());
            }
            self.site(
                name_value
                    .as_ref()
                    .map_or(call.syntax().text_range(), SyntaxElement::text_range),
                OopSiteRole::Declaration,
                OopTarget::Declaration(key.clone()),
            );
            if let Some(token) = match system {
                OopSystem::S3 => AssignmentExpr::cast(node.clone())
                    .and_then(|assignment| assignment.target_name_token()),
                OopSystem::S7 => assigned_binding(self.model, &node),
                _ => None,
            } {
                self.site(
                    token.text_range(),
                    OopSiteRole::Declaration,
                    OopTarget::BindingDeclaration(key),
                );
            }
        }
    }

    fn string_vector(&self, value: &SyntaxElement) -> Option<StringVector> {
        if let Some(paren) = value
            .as_node()
            .cloned()
            .and_then(crate::ast::ParenExpr::cast)
        {
            return self.string_vector(&paren.inner()?);
        }
        if value
            .as_token()
            .is_some_and(|token| token.kind() == SyntaxKind::STRING)
        {
            return Some(StringVector {
                entries: vec![(None, string_name(Some(value.clone())), value.text_range())],
                factory: None,
            });
        }
        let call = value.as_node().cloned().and_then(CallExpr::cast)?;
        let (reference, name) = factory(self.model, self.root, &call)?;
        if !accepts(&reference, "base") || !matches!(name.as_str(), "c" | "character") {
            return None;
        }
        if name == "character" && call.arg_list()?.args().next().is_some() {
            return None;
        }
        Some(StringVector {
            factory: Some(reference),
            entries: call
                .arg_list()?
                .args()
                .map(|arg| {
                    (
                        arg.name().map(|name| unbacktick(&name).to_string()),
                        string_name(arg.value()),
                        arg.value()
                            .map_or(arg.syntax().text_range(), |value| value.text_range()),
                    )
                })
                .collect(),
        })
    }

    fn generic_value(
        &self,
        value: &SyntaxElement,
        visiting: &mut BTreeSet<u32>,
        registration_names: bool,
    ) -> Option<OopKey> {
        if let Some(key) = self.generic_values.get(&value.text_range()) {
            // setGeneric() returns a name. Registrars accept that string as a
            // reference, but ordinary reads of the value are not callable.
            return (registration_names || key.system != OopSystem::S4).then(|| key.clone());
        }
        if let Some(paren) = value
            .as_node()
            .cloned()
            .and_then(crate::ast::ParenExpr::cast)
        {
            return self.generic_value(&paren.inner()?, visiting, registration_names);
        }
        let token = value.as_token()?;
        if token.kind() != SyntaxKind::IDENT {
            return None;
        }
        // setGeneric and setMethod can replace an ordinary lexical binding.
        // Follow the installed object at this read, including reads captured
        // by aliases, before consulting the original assignment's value.
        if let Some(target) = self.s4_generic_binding(token) {
            return target;
        }
        let Some(binding) = read_binding(self.model, token) else {
            let owner = owner_at(&token.parent()?, self.owners);
            for depth in (0..=owner.0.len()).rev() {
                let candidates: BTreeSet<_> = self
                    .facts
                    .generic_bindings
                    .iter()
                    .filter(|binding| {
                        binding.name == unbacktick(token.text())
                            && binding.owner.0 == owner.0[..depth]
                            && self.generic_values.iter().any(|(range, key)| {
                                key == &binding.target && range.end() <= token.text_range().start()
                            })
                    })
                    .map(|binding| binding.target.clone())
                    .collect();
                if !candidates.is_empty() {
                    return (candidates.len() == 1)
                        .then(|| candidates.into_iter().next())
                        .flatten();
                }
            }
            return None;
        };
        if visiting.len() >= 64
            || !visiting.insert(binding.0)
            || self.model.binding(binding).def_range.start() >= token.text_range().start()
        {
            return None;
        }
        self.generic_value(
            &stable_value(self.model, self.root, binding)?,
            visiting,
            registration_names,
        )
    }

    fn generic_bindings(&mut self) {
        for (index, binding) in self.model.bindings().iter().enumerate() {
            let frame = self
                .root
                .covering_element(binding.def_range)
                .parent()
                .and_then(|node| {
                    node.ancestors()
                        .find(|node| node.kind() == SyntaxKind::FUNCTION_EXPR)
                });
            if frame
                .as_ref()
                .is_some_and(|frame| !self.owners.contains_key(&frame.text_range()))
            {
                continue;
            }
            let Some(value) = stable_value(self.model, self.root, BindingId::from_index(index))
            else {
                continue;
            };
            let Some(target) = self.generic_value(&value, &mut BTreeSet::new(), true) else {
                continue;
            };
            let owner = owner_at(
                &self
                    .root
                    .covering_element(binding.def_range)
                    .parent()
                    .unwrap_or_else(|| self.root.clone()),
                self.owners,
            );
            let fact = GenericBinding {
                owner,
                name: unbacktick(&binding.name).to_string(),
                target: target.clone(),
            };
            if !self.facts.generic_bindings.contains(&fact) {
                self.facts.generic_bindings.push(fact);
            }
            let declares_generic = self.sites.iter().any(|source| {
                source.site.range == binding.def_range
                    && matches!(&source.site.target, OopTarget::BindingDeclaration(key) if *key == target)
            });
            if !declares_generic
                && (target.system != OopSystem::S4
                    || self
                        .generic_value(&value, &mut BTreeSet::new(), false)
                        .is_some())
            {
                self.site(
                    binding.def_range,
                    OopSiteRole::Alias,
                    OopTarget::Declaration(target),
                );
            }
        }
    }

    fn generic_reference(
        &self,
        value: Option<SyntaxElement>,
        system: OopSystem,
        owner: &ClassOwner,
        by_binding: bool,
    ) -> GenericRef {
        let mut result = GenericRef {
            system,
            owner: owner.clone(),
            name: ClassName::Unknown,
            package: None,
            by_binding,
            local: None,
            lookup: None,
        };
        let Some(value) = value else {
            return result;
        };
        if system == OopSystem::S3 {
            result.lookup = Some(
                function_ref(self.model, self.root, &value, &mut BTreeSet::new())
                    .unwrap_or_else(|| FunctionRef::Unresolved(Vec::new())),
            );
        }
        let local = self
            .generic_value(&value, &mut BTreeSet::new(), true)
            .or_else(|| {
                if system != OopSystem::S3 {
                    return None;
                }
                let binding = read_binding(self.model, value.as_token()?)?;
                self.generic_value(
                    &stable_value(self.model, self.root, binding)?,
                    &mut BTreeSet::new(),
                    true,
                )
            });
        if let Some(key) = local
            && let Some(name) = self
                .facts
                .generics
                .iter()
                .find(|def| def.key == key && def.key.system == system)
                .map(|def| def.name.clone())
                .or_else(|| {
                    if system != OopSystem::S4 {
                        return None;
                    }
                    self.facts
                        .methods
                        .iter()
                        .find(|def| def.key == key)
                        .map(|def| def.name.clone())
                })
        {
            result.name = if system == OopSystem::S3 && value.kind() == SyntaxKind::STRING {
                string_name(Some(value))
            } else {
                name
            };
            result.owner = key.owner.clone();
            result.by_binding = false;
            result.local = Some(key);
            return result;
        }
        if system == OopSystem::S4
            && let Some(namespace) = value
                .as_node()
                .cloned()
                .and_then(BinaryExpr::cast)
                .and_then(|binary| binary.namespace_access())
        {
            result.name = ClassName::Known(namespace.name.to_string());
            result.package = Some(namespace.package.to_string());
            result.by_binding = true;
            return result;
        }
        if by_binding {
            if let Some(namespace) = value
                .as_node()
                .cloned()
                .and_then(BinaryExpr::cast)
                .and_then(|binary| binary.namespace_access())
            {
                result.name = ClassName::Known(namespace.name.to_string());
                result.package = Some(namespace.package.to_string());
                return result;
            }
            // A lexical binding that is not a proven generic must not fall
            // through to a same-named generic in a sourced file or package.
            if value
                .as_token()
                .is_some_and(|token| read_binding(self.model, token).is_some())
            {
                return result;
            }
            result.name = literal(&value).map_or(ClassName::Unknown, ClassName::Known);
        } else {
            result.name = string_name(Some(value));
        }
        result
    }

    fn implementation_signature(
        &self,
        value: Option<SyntaxElement>,
        visiting: &mut BTreeSet<u32>,
    ) -> Option<CallableSignature> {
        signature(self.implementation_value(value, visiting, true))
    }

    fn implementation_value(
        &self,
        value: Option<SyntaxElement>,
        visiting: &mut BTreeSet<u32>,
        quoted_names: bool,
    ) -> Option<SyntaxElement> {
        let value = value?;
        if let Some(paren) = value
            .as_node()
            .cloned()
            .and_then(crate::ast::ParenExpr::cast)
        {
            return self.implementation_value(paren.inner(), visiting, quoted_names);
        }
        let Some(token) = value.as_token().filter(|token| {
            token.kind() == SyntaxKind::IDENT
                || (quoted_names && token.kind() == SyntaxKind::STRING)
        }) else {
            return Some(value);
        };
        if crate::ast::Expr::cast(value.clone()).is_some_and(
            |value| matches!(value, crate::ast::Expr::Name(name) if name.is_reserved_constant()),
        ) {
            return Some(value);
        }
        let binding = read_binding(self.model, token)?;
        if visiting.len() >= 64
            || !visiting.insert(binding.0)
            || self.model.binding(binding).def_range.start() >= token.text_range().start()
        {
            return None;
        }
        self.implementation_value(
            stable_value(self.model, self.root, binding),
            visiting,
            quoted_names,
        )
    }

    fn dispatch(&mut self, value: Option<SyntaxElement>, system: OopSystem) -> Dispatch {
        let Some(value) = value else {
            return Dispatch {
                arguments: Vec::new(),
                factory: None,
            };
        };
        if system == OopSystem::S7 {
            let list = value
                .as_node()
                .cloned()
                .and_then(CallExpr::cast)
                .filter(|call| {
                    factory(self.model, self.root, call).is_some_and(|(reference, name)| {
                        accepts(&reference, "base") && name == "list"
                    })
                });
            let dispatch_factory = list
                .as_ref()
                .and_then(|call| call_function_ref(self.model, self.root, call));
            let entries: Vec<_> = list
                .and_then(|call| call.arg_list())
                .map(|list| {
                    list.args()
                        .map(|arg| {
                            (
                                arg.name().map(|name| unbacktick(&name).to_string()),
                                arg.value(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_else(|| vec![(None, Some(value.clone()))]);
            return Dispatch {
                factory: dispatch_factory,
                arguments: entries
                    .into_iter()
                    .map(|(argument, entry)| {
                        let range = entry
                            .as_ref()
                            .map_or(value.text_range(), SyntaxElement::text_range);
                        (
                            DispatchArgument {
                                argument,
                                class: entry.as_ref().map_or(DispatchClass::Unknown, |entry| {
                                    match self.s7_spec(entry, 0) {
                                        S7ClassSpec::Generator(generator) => {
                                            DispatchClass::Generator(generator)
                                        }
                                        S7ClassSpec::Unknown => {
                                            DispatchClass::Generator(GeneratorRef::Unknown)
                                        }
                                        spec => DispatchClass::S7(spec),
                                    }
                                }),
                            },
                            range,
                        )
                    })
                    .collect(),
            };
        }
        let vector = self
            .string_vector(&value)
            .or_else(|| {
                let call = value.as_node().cloned().and_then(CallExpr::cast)?;
                let (reference, name) = factory(self.model, self.root, &call)?;
                if name != "signature" || !accepts(&reference, "methods") {
                    return None;
                }
                Some(StringVector {
                    factory: Some(reference),
                    entries: call
                        .arg_list()?
                        .args()
                        .map(|arg| {
                            (
                                arg.name().map(|name| unbacktick(&name).to_string()),
                                string_name(arg.value()),
                                arg.value()
                                    .map_or(arg.syntax().text_range(), |entry| entry.text_range()),
                            )
                        })
                        .collect(),
                })
            })
            .unwrap_or_else(|| StringVector {
                entries: vec![(None, ClassName::Unknown, value.text_range())],
                factory: None,
            });
        Dispatch {
            factory: vector.factory,
            arguments: vector
                .entries
                .into_iter()
                .map(|(argument, name, range)| {
                    (
                        DispatchArgument {
                            argument,
                            class: match name {
                                ClassName::Known(name) if system == OopSystem::S3 => {
                                    DispatchClass::S3(name)
                                }
                                ClassName::Known(name) if name == "ANY" => DispatchClass::Any,
                                ClassName::Known(name) if name == "missing" => {
                                    DispatchClass::Missing
                                }
                                ClassName::Known(name) => DispatchClass::Formal(name),
                                _ => DispatchClass::Unknown,
                            },
                        },
                        range,
                    )
                })
                .collect(),
        }
    }

    fn registered_methods(&mut self, calls: &[FactoryCall]) {
        for (call, reference, name) in calls.iter().cloned() {
            let (system, formals) = match name.as_str() {
                "setMethod" | "setReplaceMethod" if accepts(&reference, "methods") => (
                    OopSystem::S4,
                    &[
                        "f",
                        "signature",
                        "definition",
                        "where",
                        "valueClass",
                        "sealed",
                    ][..],
                ),
                "removeMethod" if accepts(&reference, "methods") => {
                    (OopSystem::S4, &["f", "signature", "where"][..])
                }
                "method<-" if accepts(&reference, "S7") => {
                    (OopSystem::S7, &["generic", "signature", "value"][..])
                }
                ".S3method" if accepts(&reference, "base") => {
                    (OopSystem::S3, &["generic", "class", "method"][..])
                }
                "registerS3method" if accepts(&reference, "base") => {
                    (OopSystem::S3, &["genname", "class", "method", "envir"][..])
                }
                _ => continue,
            };
            let assignment = replacement_assignment(&call);
            let node = assignment
                .as_ref()
                .filter(|_| system == OopSystem::S7)
                .map_or(call.syntax(), |assignment| assignment.syntax());
            let key = self.key(node, system, OopKind::Method);
            let mut issues = uncertainty(node, &reference);
            let args = registration_args(&call, &name, formals);
            if args.is_none() {
                issues.insert(OopUncertainty::InvalidArguments);
            }
            let value = |name: &str| args.as_ref().and_then(|args| argument(args, name));
            let generic_value = value(match system {
                OopSystem::S4 => "f",
                OopSystem::S7 => "generic",
                _ if name == ".S3method" => "generic",
                _ => "genname",
            });
            let mut generic = self.generic_reference(
                generic_value.clone(),
                system,
                &key.owner,
                system == OopSystem::S7,
            );
            let s7_external = if system == OopSystem::S7 {
                generic_value
                    .as_ref()
                    .and_then(|value| self.s7_external_generic(value))
            } else {
                None
            };
            let s7_origin = generic_value
                .as_ref()
                .filter(|_| system == OopSystem::S7)
                .and_then(|value| function_ref(self.model, self.root, value, &mut BTreeSet::new()));
            if let Some(external) = &s7_external {
                generic.name = ClassName::Known(external.name.clone());
                generic.package = Some(external.package.clone());
                generic.by_binding = true;
            } else if generic.local.is_none()
                && let Some(FunctionRef::Qualified { package, name }) = &s7_origin
            {
                generic.name = ClassName::Known(name.clone());
                generic.package = Some(package.clone());
            } else if system == OopSystem::S7 && generic.local.is_none() {
                for system in [OopSystem::S3, OopSystem::S4] {
                    let alternative =
                        self.generic_reference(generic_value.clone(), system, &key.owner, true);
                    if alternative.local.is_some() {
                        generic = alternative;
                        break;
                    }
                }
            }
            if name == "setReplaceMethod"
                && let ClassName::Known(name) = &mut generic.name
            {
                name.push_str("<-");
                // The getter's object proves its name, not the setter's identity.
                generic.local = None;
                generic.owner = key.owner.clone();
            }
            if generic.name == ClassName::Unknown {
                issues.insert(OopUncertainty::DynamicName);
            }
            if generic.by_binding
                && generic.local.is_none()
                && s7_external.is_none()
                && !matches!(s7_origin, Some(FunctionRef::Qualified { .. }))
                && generic_value
                    .as_ref()
                    .and_then(SyntaxElement::as_token)
                    .is_some_and(|token| read_binding(self.model, token).is_some())
            {
                issues.insert(OopUncertainty::UnresolvedAlias);
            }
            if value(if system == OopSystem::S4 {
                "where"
            } else if system == OopSystem::S7 {
                "env"
            } else {
                "envir"
            })
            .is_some()
            {
                issues.insert(OopUncertainty::CustomEnvironment);
            }
            let dispatch_value = value(if matches!(system, OopSystem::S4 | OopSystem::S7) {
                "signature"
            } else {
                "class"
            });
            let mut dispatch = self.dispatch(dispatch_value.clone(), system);
            if system == OopSystem::S3 && dispatch.arguments.len() != 1 {
                dispatch.arguments = vec![(
                    DispatchArgument {
                        argument: None,
                        class: DispatchClass::Unknown,
                    },
                    call.syntax().text_range(),
                )];
            }
            if (dispatch.arguments.is_empty() && system != OopSystem::S4)
                || dispatch.arguments.iter().any(|(arg, _)| {
                    matches!(
                        arg.class,
                        DispatchClass::Unknown | DispatchClass::Generator(GeneratorRef::Unknown)
                    )
                })
            {
                issues.insert(OopUncertainty::DynamicSignature);
            }
            let implementation = value(if system == OopSystem::S4 {
                "definition"
            } else if system == OopSystem::S7 {
                "value"
            } else {
                "method"
            });
            if system == OopSystem::S4
                && (name == "removeMethod"
                    || implementation
                        .as_ref()
                        .is_some_and(|value| constant_atom(value, "NULL")))
            {
                if !issues.contains(&OopUncertainty::CustomEnvironment) {
                    if let Some(value) = &generic_value {
                        self.site_with_callee(
                            value.text_range(),
                            OopSiteRole::Use,
                            OopTarget::Generic(generic.clone()),
                            Some((reference.clone(), "methods")),
                            None,
                            None,
                        );
                    }
                    for (argument, range) in &dispatch.arguments {
                        if let DispatchClass::Formal(name) = &argument.class {
                            self.site_with_callee(
                                *range,
                                OopSiteRole::Use,
                                OopTarget::ClassReference(ParentRef::Formal(name.clone())),
                                Some((reference.clone(), "methods")),
                                dispatch.factory.clone(),
                                None,
                            );
                        }
                    }
                }
                self.facts.s4_removals.push(S4RemovalDef {
                    key: key.clone(),
                    generic,
                    dispatch: dispatch
                        .arguments
                        .into_iter()
                        .map(|(argument, _)| argument)
                        .collect(),
                    dispatch_factory: dispatch.factory,
                    factory: reference,
                    uncertainty: issues,
                });
                self.events
                    .push((call.syntax().text_range(), OopEvent::RemoveS4Method(key)));
                continue;
            }
            let implicit = if name == ".S3method"
                && implementation.is_none()
                && let ClassName::Known(generic) = &generic.name
                && let Some((
                    DispatchArgument {
                        class: DispatchClass::S3(class),
                        ..
                    },
                    _,
                )) = dispatch.arguments.first()
            {
                let name = format!("{generic}.{class}");
                let binding = call
                    .callee_token()
                    .and_then(|token| read_named_binding(self.model, &token, &name));
                Some((name, binding))
            } else {
                None
            };
            if system == OopSystem::S3 {
                let supplied = implementation
                    .clone()
                    .and_then(|value| self.supplied_implementation(value))
                    .or_else(|| {
                        implicit.as_ref().map(|(name, binding)| {
                            self.implementation_binding(name.clone(), *binding)
                        })
                    });
                if let Some(source) = supplied {
                    self.facts.s3_implementations.push(MethodImplementationDef {
                        method: key.clone(),
                        source,
                    });
                }
            }
            let signature =
                self.implementation_signature(implementation.clone(), &mut BTreeSet::new());
            let s7_removal = system == OopSystem::S7
                && self.model.s7_version == S7Version::Development
                && implementation
                    .as_ref()
                    .is_some_and(|value| constant_atom(value, "NULL"));
            if signature.is_none() && !s7_removal {
                issues.insert(OopUncertainty::UnresolvedImplementation);
            }
            if system == OopSystem::S4 {
                // Keep the supplied name for project lookup. The lexical site
                // alone cannot establish which closure is live at registration.
                self.implementation_site(&key, implementation.clone(), true);
                if let Some(source) = implementation
                    .filter(|value| value.kind() != SyntaxKind::STRING)
                    .and_then(|value| self.supplied_implementation(value))
                    && (key.owner.0.is_empty()
                        || matches!(
                            source,
                            MethodImplementationSource::Inline
                                | MethodImplementationSource::Qualified { .. }
                        )
                        || !crate::semantic::calls::has_dynamic_bindings(self.model)
                        || !opaque_binding_frame(self.root, call.syntax().text_range()))
                {
                    self.facts
                        .method_implementations
                        .push(MethodImplementationDef {
                            method: key.clone(),
                            source,
                        });
                }
            } else if !s7_removal {
                self.implementation(&key, implementation.clone(), true);
                if let Some((name, binding)) = implicit {
                    if let Some(value) = binding
                        .filter(|binding| {
                            !self.model.binding_is_file_scope(*binding)
                                && self.model.binding(*binding).available_from
                                    <= call.syntax().text_range().start()
                        })
                        .and_then(|binding| stable_value(self.model, self.root, binding))
                    {
                        self.implementation(&key, Some(value), true);
                    } else {
                        self.facts
                            .method_implementations
                            .push(MethodImplementationDef {
                                method: key.clone(),
                                source: MethodImplementationSource::Reference { name },
                            });
                    }
                }
            }
            if system == OopSystem::S7 {
                self.facts.s7.methods.insert(
                    key.clone(),
                    S7MethodDef {
                        list_signature: dispatch.factory.is_some(),
                        removal: s7_removal,
                        external: s7_external,
                        generic_origin: s7_origin,
                    },
                );
                self.events
                    .push((node.text_range(), OopEvent::S7Method(key.clone())));
            }
            let registration_environment_known =
                !issues.contains(&OopUncertainty::CustomEnvironment);
            self.facts.methods.push(MethodDef {
                key: key.clone(),
                system,
                name: generic.name.clone(),
                class: None,
                generic: Some(generic.clone()),
                dispatch: dispatch
                    .arguments
                    .iter()
                    .map(|(arg, _)| arg.clone())
                    .collect(),
                dispatch_factory: dispatch.factory.clone(),
                signature,
                registration: Some(reference.clone()),
                uncertainty: issues,
            });
            if matches!(system, OopSystem::S3 | OopSystem::S4) {
                self.events
                    .push((call.syntax().text_range(), OopEvent::Method(key.clone())));
            }
            self.site(
                call.callee_token()
                    .map_or(call.syntax().text_range(), |token| token.text_range()),
                OopSiteRole::Declaration,
                OopTarget::Declaration(key.clone()),
            );
            let package = match system {
                OopSystem::S4 => "methods",
                OopSystem::S7 => "S7",
                _ => "base",
            };
            if let Some(value) = generic_value {
                self.site_with_callee(
                    value.text_range(),
                    OopSiteRole::Use,
                    OopTarget::Generic(generic),
                    registration_environment_known.then(|| (reference.clone(), package)),
                    None,
                    Some(key),
                );
            }
            for (arg, range) in dispatch.arguments {
                let class_reference = match arg.class {
                    DispatchClass::Formal(name) => ParentRef::Formal(name),
                    DispatchClass::Generator(generator) => ParentRef::Generator(generator),
                    class @ (DispatchClass::S3(_)
                    | DispatchClass::S7(_)
                    | DispatchClass::Any
                    | DispatchClass::Missing) => {
                        self.site_with_callee(
                            range,
                            OopSiteRole::Use,
                            OopTarget::DispatchClass { system, class },
                            registration_environment_known.then(|| (reference.clone(), package)),
                            dispatch.factory.clone(),
                            None,
                        );
                        continue;
                    }
                    _ => continue,
                };
                self.site_with_callee(
                    range,
                    OopSiteRole::Use,
                    OopTarget::ClassReference(class_reference),
                    registration_environment_known.then(|| (reference.clone(), package)),
                    dispatch.factory.clone(),
                    None,
                );
            }
        }
    }

    fn s3_methods(&mut self) {
        for assignment in self.root.descendants().filter_map(AssignmentExpr::cast) {
            let Some(binding) = assignment.target_name() else {
                continue;
            };
            let binding = unbacktick(&binding);
            let owner = owner_at(assignment.syntax(), self.owners);
            let mut references = BTreeMap::new();
            for generic in &self.facts.generics {
                if generic.key.system != OopSystem::S3 || generic.key.owner != owner {
                    continue;
                }
                let ClassName::Known(name) = &generic.name else {
                    continue;
                };
                if let Some(class) = binding.strip_prefix(&format!("{name}."))
                    && !class.is_empty()
                {
                    references.insert(
                        (name.clone(), class.to_string()),
                        GenericRef {
                            system: OopSystem::S3,
                            owner: owner.clone(),
                            name: generic.name.clone(),
                            package: None,
                            by_binding: false,
                            local: None,
                            lookup: None,
                        },
                    );
                }
            }
            let Some(signature) =
                self.implementation_signature(assignment.value_element(), &mut BTreeSet::new())
            else {
                continue;
            };
            if references.is_empty() {
                // An external generic or NAMESPACE registration may establish
                // dispatch. A name alone proves neither dispatch nor its absence.
                if let Some((name, class)) = binding.rsplit_once('.')
                    && !name.is_empty()
                    && !class.is_empty()
                {
                    references.insert(
                        (name.to_string(), class.to_string()),
                        GenericRef {
                            system: OopSystem::S3,
                            owner: owner.clone(),
                            name: ClassName::Known(name.to_string()),
                            package: None,
                            by_binding: false,
                            local: None,
                            lookup: None,
                        },
                    );
                }
            }
            for ((_, class), generic) in references {
                let implementation = self.implementation_value(
                    assignment.value_element(),
                    &mut BTreeSet::new(),
                    false,
                );
                let key = self.key(assignment.syntax(), OopSystem::S3, OopKind::Method);
                let mut issues: BTreeSet<_> = self
                    .facts
                    .generics
                    .iter()
                    .filter(|def| {
                        def.key.system == OopSystem::S3
                            && def.key.owner == owner
                            && def.name == generic.name
                    })
                    .flat_map(|def| def.uncertainty.iter().copied())
                    .collect();
                if !self.facts.generics.iter().any(|def| {
                    def.key.system == OopSystem::S3
                        && def.key.owner == owner
                        && def.name == generic.name
                }) {
                    issues.insert(OopUncertainty::UnprovenMethod);
                }
                if !unconditional(assignment.syntax()) {
                    issues.insert(OopUncertainty::Conditional);
                }
                self.facts.methods.push(MethodDef {
                    key: key.clone(),
                    system: OopSystem::S3,
                    name: ClassName::Known(binding.to_string()),
                    class: None,
                    generic: Some(generic),
                    dispatch: vec![DispatchArgument {
                        argument: signature.parameters.first().map(|p| p.name.clone()),
                        class: DispatchClass::S3(class),
                    }],
                    dispatch_factory: None,
                    signature: Some(signature.clone()),
                    registration: None,
                    uncertainty: issues,
                });
                let keep_original = implementation.as_ref().is_some_and(|value| {
                    !assignment
                        .syntax()
                        .text_range()
                        .contains_range(value.text_range())
                });
                self.implementation(&key, assignment.value_element(), keep_original);
                if let Some(token) = assignment.target_name_token() {
                    self.site(
                        token.text_range(),
                        OopSiteRole::Declaration,
                        OopTarget::Declaration(key),
                    );
                }
            }
        }
    }

    fn generic_use_sites(
        &mut self,
        range: TextRange,
        role: OopSiteRole,
        value: &SyntaxElement,
        methods: &HashMap<TextRange, OopKey>,
    ) {
        if value.kind() == SyntaxKind::STRING {
            return;
        }
        let mut target = value.clone();
        let mut visited = BTreeSet::new();
        loop {
            if let Some(paren) = target
                .as_node()
                .cloned()
                .and_then(crate::ast::ParenExpr::cast)
                && let Some(inner) = paren.inner()
            {
                target = inner;
                continue;
            }
            let Some(binding) = target
                .as_token()
                .and_then(|token| read_binding(self.model, token))
            else {
                break;
            };
            let definition = self.model.binding(binding).def_range;
            if definition.start() >= target.text_range().start() || !visited.insert(binding.0) {
                break;
            }
            let Some(value) = stable_value(self.model, self.root, binding) else {
                break;
            };
            if let Some(key) = methods.get(&definition) {
                self.site(range, role, OopTarget::Declaration(key.clone()));
                return;
            }
            target = value;
        }
        let Some(lookup) = function_ref(self.model, self.root, value, &mut BTreeSet::new()) else {
            return;
        };
        let (name, package) = match &lookup {
            FunctionRef::Bare { name, .. } => (name.clone(), None),
            FunctionRef::Qualified { name, package } => (name.clone(), Some(package.clone())),
            FunctionRef::Unresolved(_) => return,
        };
        let Some(node) = value.parent() else { return };
        let owner = owner_at(&node, self.owners);
        let internal = target
            .as_node()
            .cloned()
            .and_then(BinaryExpr::cast)
            .and_then(|binary| binary.namespace_access())
            .is_some_and(|access| access.internal);
        for system in [OopSystem::S3, OopSystem::S4, OopSystem::S7] {
            let reference = GenericRef {
                system,
                owner: owner.clone(),
                name: ClassName::Known(name.clone()),
                package: package.clone(),
                by_binding: true,
                local: None,
                lookup: Some(lookup.clone()),
            };
            let target = if internal {
                OopTarget::InternalGeneric(reference)
            } else {
                OopTarget::Generic(reference)
            };
            self.site(range, role, target);
        }
    }

    fn use_sites(&mut self, calls: &[FactoryCall], selection: SiteSelection) {
        for (range, occurrence) in &self.classes.occurrences {
            match occurrence {
                ClassOccurrence::Declaration(key) => self.site(
                    *range,
                    OopSiteRole::Declaration,
                    OopTarget::Class(key.clone()),
                ),
                ClassOccurrence::Reference { reference, .. } => self.site(
                    *range,
                    OopSiteRole::Use,
                    OopTarget::ClassReference(reference.clone()),
                ),
            }
        }
        for (call, callee, name) in calls.iter().cloned() {
            if name == "new"
                && accepts(&callee, "methods")
                && let Some(args) = matched_args(&call, &["Class", "..."])
                && let Some(value) = argument(&args, "Class")
                && value.kind() == SyntaxKind::STRING
                && let Some(class) = literal(&value)
            {
                self.site_with_callee(
                    value.text_range(),
                    OopSiteRole::Use,
                    OopTarget::ClassReference(ParentRef::Formal(class)),
                    Some((callee, "methods")),
                    None,
                    None,
                );
            }
        }
        let mut known_sites: std::collections::HashSet<_> =
            self.sites.iter().map(|source| source.site.range).collect();
        let declarations: std::collections::HashSet<_> = self
            .sites
            .iter()
            .filter(|source| source.site.role == OopSiteRole::Declaration)
            .map(|source| source.site.range)
            .collect();
        let methods = self
            .sites
            .iter()
            .filter_map(|source| match &source.site.target {
                OopTarget::Declaration(key)
                    if source.site.role == OopSiteRole::Declaration
                        && key.kind == OopKind::Method
                        && key.system == OopSystem::S3 =>
                {
                    Some((source.site.range, key.clone()))
                }
                _ => None,
            })
            .collect();
        // Declarations above supply context for alias resolution throughout
        // the file. Ordinary uses only need to be resolved at requested spans.
        for (index, binding) in self.model.bindings().iter().enumerate() {
            if !selection.contains(binding.def_range) {
                continue;
            }
            let Some(value) = stable_value(self.model, self.root, BindingId::from_index(index))
            else {
                continue;
            };
            if !known_sites.contains(&binding.def_range) {
                self.generic_use_sites(binding.def_range, OopSiteRole::Alias, &value, &methods);
            }
            let generator = self.generator(&value);
            if generator != GeneratorRef::Unknown && !declarations.contains(&binding.def_range) {
                self.site(
                    binding.def_range,
                    OopSiteRole::Alias,
                    match generator {
                        GeneratorRef::Local(key) => OopTarget::Class(key),
                        _ => OopTarget::ClassReference(ParentRef::Generator(generator)),
                    },
                );
            }
        }
        known_sites.extend(self.sites.iter().map(|source| source.site.range));
        for ident in self.model.idents() {
            if !selection.contains(ident.range) || !known_sites.insert(ident.range) {
                continue;
            }
            let Some(token) = self.root.covering_element(ident.range).into_token() else {
                continue;
            };
            let value = SyntaxElement::Token(token);
            if let Some(key) = self.generic_value(&value, &mut BTreeSet::new(), false) {
                self.site(ident.range, OopSiteRole::Use, OopTarget::Declaration(key));
            } else {
                self.generic_use_sites(ident.range, OopSiteRole::Use, &value, &methods);
                let generator = self.generator(&value);
                if generator != GeneratorRef::Unknown {
                    self.site(
                        ident.range,
                        OopSiteRole::Use,
                        OopTarget::ClassReference(ParentRef::Generator(generator)),
                    );
                }
            }
        }
        for binary in self.root.descendants().filter_map(BinaryExpr::cast) {
            if let Some(namespace) = binary.namespace_access() {
                if !selection.contains(namespace.name_token.text_range()) {
                    continue;
                }
                if !known_sites.contains(&binary.syntax().text_range()) {
                    self.generic_use_sites(
                        namespace.name_token.text_range(),
                        OopSiteRole::Use,
                        &SyntaxElement::Node(binary.syntax().clone()),
                        &methods,
                    );
                }
                let generator = self.generator(&SyntaxElement::Node(binary.syntax().clone()));
                self.site(
                    namespace.name_token.text_range(),
                    OopSiteRole::Use,
                    OopTarget::ClassReference(ParentRef::Generator(generator)),
                );
                continue;
            }
            let slot = match binary.op_kind() {
                Some(SyntaxKind::DOLLAR) => false,
                Some(SyntaxKind::AT) => true,
                _ => continue,
            };
            let Some(rhs) = binary
                .rhs()
                .filter(|rhs| selection.contains(rhs.text_range()))
            else {
                continue;
            };
            let Some(name) = literal(&rhs) else {
                continue;
            };
            let Some(lhs) = binary.lhs() else {
                continue;
            };
            let implicit = literal(&lhs)
                .filter(|name| matches!(name.as_str(), "self" | "private" | "super" | ".self"))
                .filter(|_| {
                    lhs.as_token()
                        .is_some_and(|token| read_binding(self.model, token).is_none())
                })
                .and_then(|name| {
                    self.method_bodies
                        .iter()
                        .filter(|(range, _)| range.contains_range(binary.syntax().text_range()))
                        .min_by_key(|(range, _)| range.len())
                        .map(|(_, class)| MemberReceiver::Implicit {
                            class: class.clone(),
                            name,
                        })
                });
            let receiver = implicit.unwrap_or_else(|| match self.generator(&lhs) {
                GeneratorRef::Unknown => MemberReceiver::Unknown,
                GeneratorRef::Free(name) => MemberReceiver::Binding(name),
                generator => MemberReceiver::Generator(generator),
            });
            self.site(
                rhs.text_range(),
                OopSiteRole::Use,
                OopTarget::Member {
                    receiver,
                    name,
                    slot,
                },
            );
        }
        for call in self.root.descendants().filter_map(CallExpr::cast) {
            let Some((reference, name)) = factory(self.model, self.root, &call) else {
                continue;
            };
            if name == "NextMethod"
                && accepts(&reference, "base")
                && let Some(args) = matched_args(&call, &["generic", "object", "..."])
                && let Some(value) = argument(&args, "generic")
                && !constant_atom(&value, "NULL")
            {
                let generic = GenericRef {
                    system: OopSystem::S3,
                    owner: owner_at(call.syntax(), self.owners),
                    name: string_name(Some(value.clone())),
                    package: None,
                    by_binding: false,
                    local: None,
                    lookup: None,
                };
                self.site_with_callee(
                    value.text_range(),
                    OopSiteRole::Use,
                    OopTarget::Generic(generic),
                    Some((reference.clone(), "base")),
                    None,
                    None,
                );
            }
            let member_package =
                if matches!(name.as_str(), "slot" | "slot<-") && accepts(&reference, "methods") {
                    Some("methods")
                } else if matches!(name.as_str(), "prop" | "prop<-") && accepts(&reference, "S7") {
                    Some("S7")
                } else {
                    None
                };
            if let Some(package) = member_package {
                let formals: &[_] = if name.ends_with("<-") {
                    &["object", "name", "check", "value"]
                } else {
                    &["object", "name"]
                };
                if let Some(value) = registration_args(&call, &name, formals)
                    .and_then(|args| argument(&args, "name"))
                    && let ClassName::Known(name) = string_name(Some(value.clone()))
                {
                    self.site_with_callee(
                        value.text_range(),
                        OopSiteRole::Use,
                        OopTarget::Member {
                            receiver: MemberReceiver::Unknown,
                            name,
                            slot: true,
                        },
                        Some((reference.clone(), package)),
                        None,
                        None,
                    );
                }
            }
            if name == "new_external_class"
                && accepts(&reference, "S7")
                && let Some(args) = matched_args(&call, &["package", "name", "version"])
                && let Some(name) = argument(&args, "name")
            {
                let class = self.s7_spec(&SyntaxElement::Node(call.syntax().clone()), 0);
                if matches!(class, S7ClassSpec::External { .. }) {
                    self.site_with_callee(
                        name.text_range(),
                        OopSiteRole::Use,
                        OopTarget::DispatchClass {
                            system: OopSystem::S7,
                            class: DispatchClass::S7(class),
                        },
                        Some((reference.clone(), "S7")),
                        None,
                        None,
                    );
                }
            }
            let class_formals: Option<(&[_], &str, Option<&str>)> = match name.as_str() {
                "getClass" => Some((&["Class", ".Force", "where", "package"], "Class", None)),
                "getClassDef" => Some((&["Class", "where", "package", "inherits"], "Class", None)),
                "isClass" => Some((&["Class", "formal", "where"], "Class", None)),
                "getRefClass" => Some((&["Class", "where"], "Class", None)),
                "extends" => Some((
                    &["class1", "class2", "maybe", "fullInfo"],
                    "class1",
                    Some("class2"),
                )),
                "as" => Some((&["object", "Class", "strict", "ext"], "Class", None)),
                "is" => Some((&["object", "class2"], "class2", None)),
                "setValidity" => Some((&["Class", "method", "where"], "Class", None)),
                name => {
                    s4::relation_formals(name).map(|(formals, from, to)| (formals, from, Some(to)))
                }
            };
            if accepts(&reference, "methods")
                && let Some((formals, first, second)) = class_formals
                && let Some(args) = matched_args(&call, formals)
                && ["where", "package", "classDef", "extensionObject"]
                    .into_iter()
                    .all(|argument| !args.contains_key(argument))
            {
                for name in [Some(first), second].into_iter().flatten() {
                    if let Some(value) = argument(&args, name)
                        && let ClassName::Known(class) = string_name(Some(value.clone()))
                    {
                        self.site_with_callee(
                            value.text_range(),
                            OopSiteRole::Use,
                            OopTarget::ClassReference(ParentRef::Formal(class)),
                            Some((reference.clone(), "methods")),
                            None,
                            None,
                        );
                    }
                }
            }
            if name == "new" && accepts(&reference, "methods") {
                let value = matched_args(&call, &["Class", "..."])
                    .and_then(|args| argument(&args, "Class"));
                if let Some(value) = value
                    && let ClassName::Known(name) = string_name(Some(value.clone()))
                {
                    self.site(
                        value.text_range(),
                        OopSiteRole::Use,
                        OopTarget::ClassReference(ParentRef::Formal(name)),
                    );
                }
            } else if accepts(&reference, "base") {
                let value = if name == "structure" {
                    call.arg_list()
                        .and_then(|list| {
                            list.args()
                                .find(|arg| arg.name().as_deref() == Some("class"))
                        })
                        .and_then(|arg| arg.value())
                } else if name == "class<-" {
                    replacement_assignment(&call)
                        .and_then(|assignment| assignment.value_element())
                        .or_else(|| {
                            matched_args(&call, &["x", "value"])
                                .and_then(|args| argument(&args, "value"))
                        })
                } else {
                    None
                };
                if let Some(value) = value
                    && let Some(classes) = self.string_vector(&value)
                {
                    for (_, class, range) in classes.entries {
                        if let ClassName::Known(name) = class {
                            // S3 tags are uses of a dispatch name, not declarations
                            // of a unique class object or a constructor binding.
                            self.site_with_callee(
                                range,
                                OopSiteRole::Use,
                                OopTarget::DispatchClass {
                                    system: OopSystem::S3,
                                    class: DispatchClass::S3(name),
                                },
                                Some((reference.clone(), "base")),
                                classes.factory.clone(),
                                None,
                            );
                        }
                    }
                }
            }
        }
    }
}
