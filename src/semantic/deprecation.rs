//! Entry markers belong to a closure binding. Project masking is checked later.
use super::{BindingId, SemanticModel, calls::unconditional_closure, symbols::unbacktick};
use crate::ast::{BinaryExpr, BlockExpr, CallExpr, HasArgList};
use crate::syntax::SyntaxNode;
use rowan::ast::AstNode;
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, salsa::SalsaValue)]
pub(crate) struct Marker {
    pub defunct: bool,
    pub replacement: Option<String>,
    pub bare: bool,
}

impl Marker {
    pub fn name(&self) -> &'static str {
        if self.defunct {
            ".Defunct"
        } else {
            ".Deprecated"
        }
    }
}

pub(crate) fn uncertain(model: &SemanticModel) -> bool {
    model.signature_effects.mutation || model.attaches_opaque_env()
}

pub(super) fn collect(model: &SemanticModel, root: &SyntaxNode) -> HashMap<BindingId, Marker> {
    if !model.signature_effects.marker || uncertain(model) {
        return HashMap::new();
    }
    let implicit: std::collections::HashSet<_> = model
        .bindings()
        .iter()
        .filter(|binding| binding.kind == super::BindingKind::Implicit)
        .map(|binding| unbacktick(&binding.name))
        .collect();
    (0..model.bindings().len())
        .filter_map(|i| {
            let id = BindingId::from_index(i);
            if implicit.contains(unbacktick(&model.binding(id).name)) {
                return None;
            }
            let body = unconditional_closure(model, root, id)?
                .body()?
                .into_node()?;
            let entry = if let Some(block) = BlockExpr::cast(body.clone()) {
                block.statements().next()?.into_node()?
            } else {
                body
            };
            let call = CallExpr::cast(entry)?;
            let token = call.callee_token()?;
            let name = call.callee_name()?;
            let defunct = match unbacktick(&name) {
                ".Defunct" => true,
                ".Deprecated" => false,
                _ => return None,
            };
            let bare = if let Some(node) = call.base()?.into_node() {
                if BinaryExpr::cast(node)?.namespace_access()?.package != "base" {
                    return None;
                }
                false
            } else {
                let read = model
                    .idents()
                    .iter()
                    .find(|r| r.range == token.text_range())?;
                if !model.is_free_read(read) || read.data_masked {
                    return None;
                }
                true
            };
            let args: Vec<_> = call.args().collect();
            let names: Vec<_> = args.iter().map(|a| a.name()).collect();
            let formals = &["new", "package", "msg", "old"][..if defunct { 3 } else { 4 }];
            let matched = super::checked_match_args_to_formals(&names, formals).ok()?;
            let forwarded = args.iter().any(|arg| {
                arg.name().is_none()
                    && arg.value().is_some_and(|value| {
                        value.as_token().is_some_and(|token| token.text() == "...")
                    })
            });
            let replacement = if forwarded {
                None
            } else {
                matched
                    .iter()
                    .position(|f| *f == Some("new"))
                    .and_then(|i| {
                        let token = args[i].value()?.into_token()?;
                        super::decode_string_literal(token.text()).filter(|name| {
                            !name.trim().is_empty() && !name.contains(char::is_control)
                        })
                    })
            };
            Some((
                id,
                Marker {
                    defunct,
                    replacement,
                    bare,
                },
            ))
        })
        .collect()
}
