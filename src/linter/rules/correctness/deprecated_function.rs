//! Direct calls only. A replacement name says nothing about compatible arguments.
use crate::ast::{BinaryExpr, CallExpr};
use crate::linter::diagnostic::{Diagnostic, Severity, ViolationData};
use crate::linter::rules::{Example, Rule, RuleContext};
use crate::project::source_env::SourceRead;
use crate::semantic::{
    ScopeKind,
    deprecation::{Marker, uncertain},
    symbols::unbacktick,
};
use crate::syntax::{SyntaxElement, SyntaxKind};
use rowan::ast::AstNode;

pub enum DeprecatedFunction {
    Deprecated,
    Defunct,
}

impl Rule for DeprecatedFunction {
    fn id(&self) -> &'static str {
        if matches!(self, Self::Defunct) {
            "defunct-function"
        } else {
            "deprecated-function"
        }
    }
    fn default_severity(&self) -> Severity {
        if matches!(self, Self::Defunct) {
            Severity::Error
        } else {
            Severity::Warning
        }
    }
    fn description(&self) -> &'static str {
        if matches!(self, Self::Defunct) {
            "Flag direct calls to project functions that start with base R's `.Defunct()`. These calls raise an error. When the marker names a replacement, check its arguments before switching."
        } else {
            "Flag direct calls to project functions that start with base R's `.Deprecated()`. These calls warn that the function may be removed. When the marker names a replacement, check its arguments before switching."
        }
    }
    fn examples(&self) -> &'static [Example] {
        if matches!(self, Self::Defunct) {
            &[Example {
                caption: "Calling a defunct function:",
                source: "old <- function() .Defunct(\"fresh\")\nold()\n",
            }]
        } else {
            &[Example {
                caption: "Calling a deprecated function:",
                source: "old <- function() .Deprecated(\"fresh\")\nold()\n",
            }]
        }
    }
    fn interests(&self) -> &'static [SyntaxKind] {
        &[SyntaxKind::CALL_EXPR]
    }
    fn check(&self, el: &SyntaxElement, ctx: &RuleContext<'_>, sink: &mut Vec<Diagnostic>) {
        if ctx.model.deprecations.is_empty()
            && ctx.deprecations.is_none_or(|index| index.is_empty())
        {
            return;
        }
        let Some(call) = el.as_node().cloned().and_then(CallExpr::cast) else {
            return;
        };
        let Some(token) = call.callee_token() else {
            return;
        };
        let name = if token.kind() == SyntaxKind::STRING {
            crate::semantic::decode_string_literal(token.text()).map(smol_str::SmolStr::from)
        } else {
            call.callee_name()
        };
        let Some(name) = name else { return };
        let name = unbacktick(&name);
        let Some(marker) = resolve(ctx, &call, name, token.text_range()) else {
            return;
        };
        if marker.defunct != matches!(self, Self::Defunct)
            || crate::semantic::builder::is_quoted(call.syntax())
        {
            return;
        }
        let status = if matches!(self, Self::Defunct) {
            "defunct"
        } else {
            "deprecated"
        };
        let mut message = ViolationData::new(self.id(), format!("function `{name}` is {status}"));
        if let Some(new) = &marker.replacement {
            message = message.with_suggestion(format!("use `{new}` instead"));
        }
        sink.push(Diagnostic {
            rule: self.id(),
            severity: self.default_severity(),
            path: Default::default(),
            range: token.text_range(),
            message,
            fix: None,
        });
    }
}

fn resolve<'a>(
    ctx: &'a RuleContext<'_>,
    call: &CallExpr,
    name: &str,
    range: rowan::TextRange,
) -> Option<&'a Marker> {
    if let Some(node) = call.base()?.into_node() {
        let access = BinaryExpr::cast(node)?.namespace_access()?;
        return ctx
            .deprecations?
            .qualified(&access.package, &access.name, access.internal);
    }
    let model = ctx.model;
    if uncertain(model) || model.blocks_source_navigation(range) {
        return None;
    }
    let lookup = ctx.ident_lookup.get_or_init(|| {
        model
            .idents()
            .iter()
            .enumerate()
            .map(|(i, r)| (r.range, i))
            .collect()
    });
    let &i = lookup.get(&range)?;
    let read = &model.idents()[i];
    if read.data_masked || unbacktick(&read.name) != name {
        return None;
    }
    // A source can replace a lexical binding, or supply it before a
    // later assignment. Replay knows the live definition at this read.
    if let Some(status) = ctx.source_read_binding(range) {
        match status {
            SourceRead::Bound(path, Some(key)) if path != ctx.path => {
                return ctx.deprecations?.sourced(path, name, key);
            }
            SourceRead::Bound(path, None) => {
                return ctx.deprecations?.sibling_at(ctx.path, name, path);
            }
            SourceRead::Bound(_, Some(key)) => {
                let id = model.resolve_local(read)?;
                if ctx.source_binding_key(model.binding(id).def_range)? != key {
                    return None;
                }
            }
            _ => return None,
        }
    } else if crate::semantic::calls::has_dynamic_bindings(model) {
        // Without replay, a source may have replaced the lexical binding.
        return None;
    }
    if let Some(id) = model.resolve_local(read) {
        let b = model.binding(id);
        if model.ident_bindings(i) != [id]
            || (model.frame_scope(read.scope) == model.frame_scope(b.scope)
                && range.start() < b.def_range.end())
        {
            return None;
        }
        let marker = model.deprecations.get(&id)?;
        if model.scope(b.scope).kind == ScopeKind::File
            && let Some(index) = ctx.deprecations
        {
            return index.at(ctx.path, name);
        }
        let attachments_known = model.loaded_packages().iter().all(|pkg| {
            ctx.symbols.package_indexed(&pkg.name)
                && ctx
                    .symbols
                    .attached_packages(&pkg.name)
                    .iter()
                    .all(|member| ctx.symbols.package_indexed(member))
        });
        return (!marker.bare
            || (attachments_known && ctx.introduced_call_resolves_to_base(marker.name())))
        .then_some(marker);
    }
    if !model.is_free_read(read) {
        return None;
    }
    ctx.deprecations?.sibling(ctx.path, name)
}
