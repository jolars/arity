use rowan::{NodeOrToken, SyntaxElement};

use super::super::context::FormatContext;
use super::super::core::is_trivia;
use super::super::core::{
    FormatError, format_expr_segment, ir_expr_element, ir_expr_segment,
    ir_expr_with_optional_comment, ir_line,
};
use super::super::ir::Ir;
use super::super::trivia::{ir_inline_trailing_comment, split_lines};
use super::functions::{build_named_arg_ir, ir_arg_side, ir_curly_curly, single_node};
use crate::ast::{AstNode, BinaryExpr, CallExpr, SubsetExpr};
use crate::syntax::{RLanguage, SyntaxKind, SyntaxNode};

/// IR builder for unary expressions: operator directly prefixed to the operand.
pub(crate) fn ir_unary_expr(
    node: &SyntaxNode,
    indent: usize,
    ctx: FormatContext,
) -> Result<Ir, FormatError> {
    let elements: Vec<_> = node.children_with_tokens().collect();
    let op_idx = elements
        .iter()
        .position(|el| {
            matches!(
                el,
                NodeOrToken::Token(tok)
                    if matches!(
                        tok.kind(),
                        SyntaxKind::PLUS
                            | SyntaxKind::MINUS
                            | SyntaxKind::BANG
                            | SyntaxKind::TILDE
                            | SyntaxKind::QUESTION
                    )
            )
        })
        .ok_or_else(|| FormatError::AmbiguousConstruct {
            context: "unary operator not found",
            snippet: node.text().to_string(),
        })?;
    let op = match &elements[op_idx] {
        NodeOrToken::Token(tok) => tok.text().to_string(),
        NodeOrToken::Node(_) => unreachable!(),
    };
    let rhs = ir_expr_segment(&elements[op_idx + 1..], "unary operand", indent, ctx)?;
    Ok(Ir::concat([Ir::text(op), rhs]))
}

/// IR builder for assignment: the operands are space-separated around the
/// operator with no width-driven wrapping of its own (any wrapping comes from
/// the operands' own IR).
pub(crate) fn ir_assignment_expr(
    node: &SyntaxNode,
    indent: usize,
    ctx: FormatContext,
) -> Result<Ir, FormatError> {
    let elements: Vec<_> = node.children_with_tokens().collect();
    let op_idx = elements
        .iter()
        .position(|el| {
            matches!(
                el,
                NodeOrToken::Token(tok)
                    if matches!(
                        tok.kind(),
                        SyntaxKind::ASSIGN_LEFT
                            | SyntaxKind::SUPER_ASSIGN
                            | SyntaxKind::ASSIGN_RIGHT
                            | SyntaxKind::SUPER_ASSIGN_RIGHT
                            | SyntaxKind::ASSIGN_EQ
                            | SyntaxKind::WALRUS
                    )
            )
        })
        .ok_or_else(|| FormatError::AmbiguousConstruct {
            context: "assignment operator not found",
            snippet: node.text().to_string(),
        })?;

    let op = match &elements[op_idx] {
        NodeOrToken::Token(tok) => tok.text().to_string(),
        NodeOrToken::Node(_) => unreachable!(),
    };
    let lhs = ir_expr_segment(&elements[..op_idx], "assignment lhs", indent, ctx)?;
    let (rhs_comments, rhs) =
        ir_binary_rhs(&elements[op_idx + 1..], "assignment rhs", indent, ctx)?;
    if rhs_comments.is_empty() {
        return Ok(Ir::concat([lhs, Ir::text(format!(" {op} ")), rhs]));
    }
    let op_line = Ir::concat([lhs, Ir::text(format!(" {op}"))]);
    Ok(ir_operator_leading_comments(op_line, &rhs_comments, rhs))
}

/// Only a direct argument of `box::use` can be a module path. R parses
/// `a/b/c[x]` as `(a/b) / (c[x])`. Keep the prefix together and let the
/// ordinary expression formatter handle the final name and attachment list.
fn box_module_path(node: &SyntaxNode) -> Option<(String, SyntaxElement<RLanguage>)> {
    let arg = node.parent().filter(|n| n.kind() == SyntaxKind::ARG)?;
    let call = CallExpr::cast(arg.parent()?.parent()?)?;
    let callee = BinaryExpr::cast(call.base()?.into_node()?)?.namespace_access()?;
    if callee.internal || callee.package != "box" || callee.name != "use" {
        return None;
    }

    let (mut prefix, last) = path_parts(node)?;
    match &last {
        NodeOrToken::Token(t) if t.kind() == SyntaxKind::IDENT => {}
        NodeOrToken::Node(n)
            if SubsetExpr::cast(n.clone())?.base()?.kind() == SyntaxKind::IDENT => {}
        _ => return None,
    }

    let mut names = Vec::new();
    while let NodeOrToken::Node(inner) = prefix {
        let (left, name) = path_parts(&inner)?;
        names.push(name.into_token()?);
        prefix = left;
    }
    names.push(prefix.into_token()?);
    let mut path = String::new();
    for name in names.into_iter().rev() {
        if name.kind() != SyntaxKind::IDENT {
            return None;
        }
        path.push_str(name.text());
        path.push('/');
    }
    Some((path, last))
}

/// A comment between components requires the ordinary binary layout.
fn path_parts(node: &SyntaxNode) -> Option<(SyntaxElement<RLanguage>, SyntaxElement<RLanguage>)> {
    if node.kind() != SyntaxKind::BINARY_EXPR {
        return None;
    }
    let mut parts = node.children_with_tokens().filter(|e| !is_trivia(e.kind()));
    let left = parts.next()?;
    let op = parts.next()?;
    let right = parts.next()?;
    (op.kind() == SyntaxKind::SLASH && parts.next().is_none()).then_some((left, right))
}

/// IR builder for binary expressions. Mirrors [`format_binary_expr`]:
/// - `::` / `:::` / `^` / `:` / `$` / `@` are sticky and never wrap;
/// - `|>` and `%>%` always break after the operator;
/// - everything else gets a space-separated group whose broken form keeps the
///   operator on the prior line (R-valid continuation) and indents the right
///   operand one level.
pub(crate) fn ir_binary_expr(
    node: &SyntaxNode,
    indent: usize,
    ctx: FormatContext,
) -> Result<Ir, FormatError> {
    let elements: Vec<_> = node.children_with_tokens().collect();
    let op_idx = find_binary_op(&elements).ok_or_else(|| FormatError::AmbiguousConstruct {
        context: "binary operator not found",
        snippet: node.text().to_string(),
    })?;

    let (op_kind, op_text) = match &elements[op_idx] {
        NodeOrToken::Token(tok) => (tok.kind(), tok.text().to_string()),
        NodeOrToken::Node(_) => unreachable!(),
    };

    if op_kind == SyntaxKind::SLASH
        && let Some((prefix, last)) = box_module_path(node)
    {
        return Ok(Ir::concat([
            Ir::text(prefix),
            ir_expr_element(&last, indent, ctx)?,
        ]));
    }

    // Sticky operators never wrap --- unless a comment trails the operator, in
    // which case we must break after it (a comment runs to end of line, so the
    // operand cannot stay on the same line).
    if matches!(
        op_kind,
        SyntaxKind::COLON2
            | SyntaxKind::COLON3
            | SyntaxKind::CARET
            | SyntaxKind::COLON
            | SyntaxKind::DOLLAR
            | SyntaxKind::AT
    ) {
        // A comment trailing the LHS operand cannot sit before a sticky operator
        // (the operator never wraps), so relocate it to trail the whole
        // expression as a zero-width line suffix (matching air: `a$b # note`).
        let (lhs, lhs_comments) = ir_binary_lhs(&elements[..op_idx], "binary lhs", indent, ctx)?;
        let (rhs_comments, rhs) =
            ir_binary_rhs(&elements[op_idx + 1..], "binary rhs", indent, ctx)?;
        if rhs_comments.is_empty() {
            return Ok(Ir::concat([
                lhs,
                Ir::text(op_text),
                rhs,
                comment_suffix(&lhs_comments),
            ]));
        }
        return Ok(Ir::concat([
            lhs,
            Ir::text(op_text),
            comment_suffix(&rhs_comments),
            Ir::indent(Ir::hard_line()),
            rhs,
            comment_suffix(&lhs_comments),
        ]));
    }

    // Pipes always break after the operator, indenting the continuation. The
    // continuation *and the right operand itself* live one level in, so when the
    // RHS call breaks its own arg list those args nest relative to the pipe stage
    // (close paren aligned with the call head) rather than dangling at the base
    // indent. The chain is left-associative, so only the final stage's RHS is a
    // leaf call here; deeper stages sit in the LHS and keep their own indent.
    if op_kind == SyntaxKind::PIPE || (op_kind == SyntaxKind::USER_OP && op_text == "%>%") {
        // A comment trailing the LHS is relocated onto the operator's line ahead
        // of any operator-trailing comment (matching air: `x |> # note`), since
        // the pipe always breaks after the operator anyway.
        let (lhs, lhs_comments) = ir_binary_lhs(&elements[..op_idx], "binary lhs", indent, ctx)?;
        let (rhs_comments, rhs) =
            ir_binary_rhs(&elements[op_idx + 1..], "binary rhs", indent, ctx)?;
        let comments: Vec<String> = lhs_comments.into_iter().chain(rhs_comments).collect();
        return Ok(Ir::concat([
            lhs,
            Ir::text(format!(" {op_text}")),
            comment_suffix(&comments),
            Ir::indent(Ir::concat([Ir::hard_line(), rhs])),
        ]));
    }

    // Non-sticky binary operators. A run of same-precedence operators
    // (`a | b | c`, `a + b - c`) is flattened into a *single* group so the
    // break decision is shared: either the whole chain fits on one line, or
    // every operator breaks (air-style). Building each nesting level as its own
    // group instead would produce *fill*---only as many operators break as
    // needed to reach column width, so the break point depends on arbitrary
    // arithmetic rather than the chain's structure. Operators of a different
    // precedence sit in operand position (`b * c` inside `a + b * c + d`) and
    // keep their own nested group, so they break independently.
    let level = binary_level(op_kind, &op_text)
        .expect("non-sticky, non-pipe binary operator has a precedence level");
    let (first, segments) = collect_binary_chain(node, level, indent, ctx)?;
    // The first operand sits at the chain's base; every continuation---operator
    // *and* right operand---lives one level in, wrapped in a single `Ir::indent`.
    // Indenting the operand (not just the newline before it) is what makes a
    // nested breaking operand---e.g. a parenthesized `||` chain that is the RHS
    // of `&&`---break relative to its own line rather than the chain base. All
    // continuations share the one indent so same-level operators stay aligned
    // (air-style) instead of stair-stepping. This mirrors the pipe path.
    Ok(Ir::group(Ir::concat([
        first,
        Ir::indent(Ir::concat(segments)),
    ])))
}

/// Position of the binary operator token among a `BINARY_EXPR`'s children.
fn find_binary_op(elements: &[SyntaxElement<RLanguage>]) -> Option<usize> {
    elements.iter().position(|el| {
        matches!(
            el,
            NodeOrToken::Token(tok)
                if matches!(
                    tok.kind(),
                    SyntaxKind::PLUS
                        | SyntaxKind::MINUS
                        | SyntaxKind::STAR
                        | SyntaxKind::SLASH
                        | SyntaxKind::CARET
                        | SyntaxKind::PIPE
                        | SyntaxKind::COLON
                        | SyntaxKind::OR
                        | SyntaxKind::OR2
                        | SyntaxKind::AND
                        | SyntaxKind::AND2
                        | SyntaxKind::EQUAL2
                        | SyntaxKind::NOT_EQUAL
                        | SyntaxKind::LESS_THAN
                        | SyntaxKind::LESS_THAN_OR_EQUAL
                        | SyntaxKind::GREATER_THAN
                        | SyntaxKind::GREATER_THAN_OR_EQUAL
                        | SyntaxKind::TILDE
                        | SyntaxKind::QUESTION
                        | SyntaxKind::USER_OP
                        | SyntaxKind::COLON2
                        | SyntaxKind::COLON3
                        | SyntaxKind::DOLLAR
                        | SyntaxKind::AT
                )
        )
    })
}

/// Precedence level of a *flattenable* binary operator (higher binds tighter),
/// mirroring R's operator table. Returns `None` for the sticky operators
/// (`::`/`^`/`:`/`$`/`@`) and the pipes, which are laid out by their own paths
/// and never participate in chain flattening. `%>%` is excluded here (it is
/// pipe-handled); every other `%any%` user operator shares one level.
fn binary_level(op_kind: SyntaxKind, op_text: &str) -> Option<u8> {
    Some(match op_kind {
        SyntaxKind::QUESTION => 0,
        SyntaxKind::TILDE => 1,
        SyntaxKind::OR | SyntaxKind::OR2 => 2,
        SyntaxKind::AND | SyntaxKind::AND2 => 3,
        SyntaxKind::EQUAL2
        | SyntaxKind::NOT_EQUAL
        | SyntaxKind::LESS_THAN
        | SyntaxKind::LESS_THAN_OR_EQUAL
        | SyntaxKind::GREATER_THAN
        | SyntaxKind::GREATER_THAN_OR_EQUAL => 4,
        SyntaxKind::PLUS | SyntaxKind::MINUS => 5,
        SyntaxKind::STAR | SyntaxKind::SLASH => 6,
        SyntaxKind::USER_OP if op_text != "%>%" => 7,
        _ => return None,
    })
}

/// Collects a flattened non-sticky binary chain at precedence `level` into its
/// first operand and the ordered continuation segments (each an
/// `operator + right operand`). The caller wraps the segments in one enclosing
/// group (so every operator's break is decided together) and one `Ir::indent`
/// (so the whole continuation nests a single level). Descends the
/// left-associative LHS spine directly (bypassing the per-node group) as long as
/// it stays at the same precedence level; a higher-precedence LHS is left as an
/// operand and keeps its own nested group.
fn collect_binary_chain(
    node: &SyntaxNode,
    level: u8,
    indent: usize,
    ctx: FormatContext,
) -> Result<(Ir, Vec<Ir>), FormatError> {
    let elements: Vec<_> = node.children_with_tokens().collect();
    let op_idx = find_binary_op(&elements).ok_or_else(|| FormatError::AmbiguousConstruct {
        context: "binary operator not found",
        snippet: node.text().to_string(),
    })?;
    let op_text = match &elements[op_idx] {
        NodeOrToken::Token(tok) => tok.text().to_string(),
        NodeOrToken::Node(_) => unreachable!(),
    };
    let (rhs_comments, rhs) = ir_binary_rhs(&elements[op_idx + 1..], "binary rhs", indent, ctx)?;

    // A comment trailing the LHS operand is relocated onto this operator's line
    // (matching air: `a && # note` then the RHS on the next line), whether the
    // LHS is a leaf (the `None`/operand path) or a same-level binary we descend
    // into. Relocating it identically in both cases is what makes the chain a
    // fixed point: a comment sitting *before* an operator (trailing the prior
    // operand) and one sitting *after* it (leading the next operand) format the
    // same way, so re-formatting our own output cannot flip a partial break into
    // a full one.
    let lhs_elements = &elements[..op_idx];
    let (first, mut segments, lhs_comments) = match same_level_binary_lhs(lhs_elements, level) {
        Some((inner, comments)) => {
            let (first, segments) = collect_binary_chain(&inner, level, indent, ctx)?;
            (first, segments, comments)
        }
        None => {
            let (operand, comments) = ir_binary_lhs(lhs_elements, "binary lhs", indent, ctx)?;
            (operand, Vec::new(), comments)
        }
    };
    let rhs_comments: Vec<String> = lhs_comments.into_iter().chain(rhs_comments).collect();

    // When broken, the operator stays on the prior line so the continuation is
    // R-valid (a leading operator on the next line would parse as a separate
    // unary statement outside brackets). The newline is a bare `hard_line`; the
    // caller's single `Ir::indent` supplies the continuation's indentation. A
    // comment trailing the operator forces the broken form (the operand cannot
    // share the comment's line) and, being a hard break, forces the whole
    // enclosing group broken too.
    let segment = if rhs_comments.is_empty() {
        Ir::concat([
            Ir::if_break(
                Ir::text(format!(" {op_text} ")),
                Ir::concat([Ir::text(format!(" {op_text}")), Ir::hard_line()]),
            ),
            rhs,
        ])
    } else {
        ir_binary_comment_segment(&op_text, &rhs_comments, rhs)
    };
    segments.push(segment);
    Ok((first, segments))
}

/// A binary-chain continuation whose comments sit between the operator and its
/// right operand. The chain supplies the structural indent around this segment,
/// so multiple comments need only remain on distinct forced lines here.
fn ir_binary_comment_segment(op_text: &str, comments: &[String], rhs: Ir) -> Ir {
    match comments {
        [single] => Ir::concat([
            Ir::text(format!(" {op_text}")),
            ir_inline_trailing_comment(single),
            Ir::hard_line(),
            rhs,
        ]),
        many => {
            let mut parts = Vec::with_capacity(many.len() * 2 + 2);
            parts.push(Ir::text(format!(" {op_text}")));
            for comment in many {
                parts.push(Ir::hard_line());
                parts.push(Ir::verbatim_forced(comment.clone()));
            }
            parts.push(Ir::hard_line());
            parts.push(rhs);
            Ir::concat(parts)
        }
    }
}

/// If `elements` is a single `BINARY_EXPR` whose operator is at precedence
/// `level`, returns that node (so the chain builder can descend into it) plus any
/// comments trailing it, which the caller relocates onto the enclosing operator's
/// line. Returns `None` for anything else (a leaf, a parenthesized expression, or
/// a different-level binary), which the caller then renders as a self-contained
/// operand. A trailing comment is *not* a reason to bail: it relocates just like
/// a comment leading the RHS would, keeping the flattened chain a fixed point. A
/// *leading* comment (or any other significant element before the node) still
/// falls back to the operand path, so leading comments stay with the operand
/// rather than migrating onto an operator.
fn same_level_binary_lhs(
    elements: &[SyntaxElement<RLanguage>],
    level: u8,
) -> Option<(SyntaxNode, Vec<String>)> {
    // The last significant element must be the inner binary node; only comments
    // and layout trivia may trail it.
    let last_sig = elements
        .iter()
        .rposition(|el| !is_relocatable_comment_or_trivia(el.kind()))?;
    let NodeOrToken::Node(inner) = &elements[last_sig] else {
        return None;
    };
    // Nothing but layout trivia may precede the node. `is_trivia` excludes
    // `COMMENT`, so a leading comment lands here and bails to the operand path.
    if elements[..last_sig].iter().any(|el| !is_trivia(el.kind())) {
        return None;
    }
    if inner.kind() != SyntaxKind::BINARY_EXPR {
        return None;
    }
    let inner_elements: Vec<_> = inner.children_with_tokens().collect();
    let op_idx = find_binary_op(&inner_elements)?;
    let tok = inner_elements[op_idx].as_token()?;
    if binary_level(tok.kind(), tok.text()) != Some(level) {
        return None;
    }
    let comments = relocated_comment_texts(&elements[last_sig + 1..]);
    Some((inner.clone(), comments))
}

fn ir_binary_side(
    elements: &[SyntaxElement<RLanguage>],
    context: &'static str,
    indent: usize,
    ctx: FormatContext,
) -> Result<Ir, FormatError> {
    if let Some(curly_curly) = try_format_curly_curly(elements, indent, ctx)? {
        return Ok(curly_curly);
    }
    ir_expr_segment(elements, context, indent, ctx)
}

/// Builds a binary operand, splitting off any comments that appear *before* the
/// operand (a trailing comment on the operator's line, e.g. `a |> # note` then
/// the operand on the next line). Returns the comment texts in order plus the
/// operand IR, built from the first significant element onward so the normal
/// segment path still sees a single operand.
fn ir_binary_rhs(
    elements: &[SyntaxElement<RLanguage>],
    context: &'static str,
    indent: usize,
    ctx: FormatContext,
) -> Result<(Vec<String>, Ir), FormatError> {
    let Some(first_significant) = elements
        .iter()
        .position(|el| !is_relocatable_comment_or_trivia(el.kind()))
    else {
        // No operand: let the normal path raise the error.
        return Ok((Vec::new(), ir_binary_side(elements, context, indent, ctx)?));
    };
    let comments = relocated_comment_texts(&elements[..first_significant]);
    let operand = ir_binary_side(&elements[first_significant..], context, indent, ctx)?;
    Ok((comments, operand))
}

/// Builds a binary operand, splitting off any comments that appear *after* the
/// operand (a trailing comment on the operand's line, before the operator, e.g.
/// `a # note` then `&& b` on the next line). A comment runs to end of line, so
/// the operator cannot share the operand's line; the caller relocates these
/// comments onto the operator's line (matching air). Returns the operand IR
/// (built through the last significant element so the normal segment path still
/// sees a single operand) plus the trailing comment texts in order.
fn ir_binary_lhs(
    elements: &[SyntaxElement<RLanguage>],
    context: &'static str,
    indent: usize,
    ctx: FormatContext,
) -> Result<(Ir, Vec<String>), FormatError> {
    let Some(last_significant) = elements
        .iter()
        .rposition(|el| !is_relocatable_comment_or_trivia(el.kind()))
    else {
        // No operand: let the normal path raise the error.
        return Ok((ir_binary_side(elements, context, indent, ctx)?, Vec::new()));
    };
    let comments = relocated_comment_texts(&elements[last_significant + 1..]);
    let operand = ir_binary_side(&elements[..=last_significant], context, indent, ctx)?;
    Ok((operand, comments))
}

/// A bare roxygen leaf token. When a `#'` comment sits between an operator and
/// its operand, the parser leaves the roxygen line unwrapped (rather than
/// building the `ROXYGEN_BLOCK` it emits in statement/argument position), so its
/// tokens land directly among the operand's siblings. For layout they are just
/// comment text to relocate, exactly like a `#` [`COMMENT`](SyntaxKind::COMMENT).
fn is_roxygen_leaf(kind: SyntaxKind) -> bool {
    matches!(
        kind,
        SyntaxKind::ROXYGEN_MARKER
            | SyntaxKind::ROXYGEN_AT
            | SyntaxKind::ROXYGEN_TAG_NAME
            | SyntaxKind::ROXYGEN_TAG_ARG
            | SyntaxKind::ROXYGEN_TEXT
            | SyntaxKind::ROXYGEN_CODE
            | SyntaxKind::ROXYGEN_RD_MACRO
            | SyntaxKind::ROXYGEN_MD_LINK
    )
}

/// True for anything that is not an operand: layout trivia, a `#` comment, or a
/// bare roxygen `#'` leaf. Used to find the operand among a binary side's
/// elements, skipping any comments to be relocated onto the operator's line.
fn is_relocatable_comment_or_trivia(kind: SyntaxKind) -> bool {
    is_trivia(kind) || kind == SyntaxKind::COMMENT || is_roxygen_leaf(kind)
}

/// Reconstruct the comment strings in a run of comments and trivia (the elements
/// between a binary operator and its operand, or between an operand and the
/// operator). Each `#` comment yields one string; each bare roxygen `#'` line is
/// stitched back into one `#'...` string from its leaves (marker, tag tokens,
/// text) and the whitespace between them. The caller relocates these off the
/// operand's line (onto the operator's line, or stacked above the operand via
/// [`ir_operator_leading_comments`]), treating roxygen exactly like a `#`
/// comment.
fn relocated_comment_texts(elements: &[SyntaxElement<RLanguage>]) -> Vec<String> {
    let mut out = Vec::new();
    let mut roxygen_line: Option<String> = None;
    for el in elements {
        let NodeOrToken::Token(tok) = el else {
            continue;
        };
        match tok.kind() {
            SyntaxKind::COMMENT => {
                if let Some(line) = roxygen_line.take() {
                    out.push(line.trim_end().to_string());
                }
                out.push(tok.text().to_string());
            }
            SyntaxKind::NEWLINE => {
                if let Some(line) = roxygen_line.take() {
                    out.push(line.trim_end().to_string());
                }
            }
            SyntaxKind::WHITESPACE => {
                // Whitespace between roxygen leaves is part of the line; leading
                // indentation (before any marker) is dropped, as for `#` comments.
                if let Some(line) = roxygen_line.as_mut() {
                    line.push_str(tok.text());
                }
            }
            kind if is_roxygen_leaf(kind) => {
                roxygen_line
                    .get_or_insert_with(String::new)
                    .push_str(tok.text());
            }
            _ => {}
        }
    }
    if let Some(line) = roxygen_line.take() {
        out.push(line.trim_end().to_string());
    }
    out
}

/// A leading ` ` plus the comments joined by spaces, or nothing when there are
/// none. Emitted on the operator's line, always followed by a forced break.
/// A trailing comment is a zero-width [line suffix](Ir::LineSuffix): it never
/// counts toward the line's width, so it cannot force an otherwise-fitting
/// operand group to break (matching air). The forced break after it is supplied
/// by the adjacent `hard_line` on the caller's segment.
fn comment_suffix(comments: &[String]) -> Ir {
    if comments.is_empty() {
        Ir::nil()
    } else {
        ir_inline_trailing_comment(&comments.join(" "))
    }
}

/// Lay out the comment(s) that sit between an operator and its operand, given the
/// already-built `op_line` (the operator and everything before it) and the
/// `operand`. Comments run to end of line, so the operand always breaks below
/// them and comments are **never merged onto one line** (which would swallow all
/// but the first as text of the first, destroying `#'` tags in particular):
///
/// - a single comment trails the operator's line as a zero-width suffix (so it
///   cannot force an otherwise-fitting operand to break), the operand indented
///   one level below---arity's established rule, matching air for the common
///   comment-on-the-operator-line input;
/// - multiple comments each take their own line, indented to the operand, with
///   the operator left bare (matching air), then the operand.
fn ir_operator_leading_comments(op_line: Ir, comments: &[String], operand: Ir) -> Ir {
    match comments {
        [] => Ir::concat([op_line, Ir::text(" "), operand]),
        [single] => Ir::concat([
            op_line,
            comment_suffix(std::slice::from_ref(single)),
            Ir::indent(Ir::concat([Ir::hard_line(), operand])),
        ]),
        many => {
            let mut stacked = Vec::with_capacity(many.len() * 2 + 1);
            for comment in many {
                stacked.push(Ir::hard_line());
                stacked.push(Ir::verbatim_forced(comment.clone()));
            }
            stacked.push(Ir::hard_line());
            stacked.push(operand);
            Ir::concat([op_line, Ir::indent(Ir::concat(stacked))])
        }
    }
}

/// A binary-operand curly-curly `{{ symbol }}`, rendered as a single-line atom on
/// the IR. Returns `None` (so the caller falls through to the general segment
/// path, which renders nested blocks) for any shape that isn't a single-line,
/// comment-free `{{ … }}`. The single-line/comment guard still renders the inner
/// body to a string to decide, but the emitted body is composable IR --- the
/// layout engine, not a baked string, owns it.
fn try_format_curly_curly(
    elements: &[SyntaxElement<RLanguage>],
    indent: usize,
    ctx: FormatContext,
) -> Result<Option<Ir>, FormatError> {
    let significant: Vec<_> = elements
        .iter()
        .filter(|el| !super::super::core::is_trivia(el.kind()))
        .cloned()
        .collect();
    let [NodeOrToken::Node(outer)] = significant.as_slice() else {
        return Ok(None);
    };
    if outer.kind() != SyntaxKind::BLOCK_EXPR {
        return Ok(None);
    }

    let outer_significant: Vec<_> = outer
        .children_with_tokens()
        .filter(|el| !super::super::core::is_trivia(el.kind()))
        .collect();
    if outer_significant.len() != 3 {
        return Ok(None);
    }
    let [
        NodeOrToken::Token(outer_l),
        NodeOrToken::Node(inner),
        NodeOrToken::Token(outer_r),
    ] = outer_significant.as_slice()
    else {
        return Ok(None);
    };
    if outer_l.kind() != SyntaxKind::LBRACE || outer_r.kind() != SyntaxKind::RBRACE {
        return Ok(None);
    }
    if inner.kind() != SyntaxKind::BLOCK_EXPR {
        return Ok(None);
    }

    let inner_significant: Vec<_> = inner
        .children_with_tokens()
        .filter(|el| !super::super::core::is_trivia(el.kind()))
        .collect();
    if inner_significant.len() < 2 {
        return Ok(None);
    }
    let Some(NodeOrToken::Token(inner_l)) = inner_significant.first() else {
        return Ok(None);
    };
    let Some(NodeOrToken::Token(inner_r)) = inner_significant.last() else {
        return Ok(None);
    };
    if inner_l.kind() != SyntaxKind::LBRACE || inner_r.kind() != SyntaxKind::RBRACE {
        return Ok(None);
    }

    let inner_body = &inner_significant[1..inner_significant.len() - 1];
    if inner_body.is_empty() {
        return Ok(None);
    }
    let body = format_expr_segment(inner_body, "curly-curly inner body", indent, ctx)?;
    if body.contains('\n') || body.trim_start().starts_with('#') {
        return Ok(None);
    }
    let body_ir = ir_expr_segment(inner_body, "curly-curly inner body", indent, ctx)?;
    Ok(Some(Ir::concat([
        Ir::text("{{ "),
        body_ir,
        Ir::text(" }}"),
    ])))
}

/// IR builder for parenthesized expressions: a single inner expression is
/// wrapped inline in `( )` and lets the inner expression handle its own
/// wrapping; the multi-statement form --- and any inner expression whose tail
/// is a trailing comment, which would otherwise swallow the closing `)` --- is
/// laid out like a block body: one statement per line, indented one level, with
/// the closing `)` back at the base indent.
pub(crate) fn ir_paren_expr(
    node: &SyntaxNode,
    indent: usize,
    ctx: FormatContext,
) -> Result<Ir, FormatError> {
    let elements: Vec<_> = node.children_with_tokens().collect();
    let open_idx = elements
        .iter()
        .position(|el| matches!(el, NodeOrToken::Token(tok) if tok.kind() == SyntaxKind::LPAREN))
        .ok_or_else(|| FormatError::AmbiguousConstruct {
            context: "missing '(' in parenthesized expression",
            snippet: node.text().to_string(),
        })?;
    let close_idx = elements
        .iter()
        .rposition(|el| matches!(el, NodeOrToken::Token(tok) if tok.kind() == SyntaxKind::RPAREN))
        .ok_or_else(|| FormatError::AmbiguousConstruct {
            context: "missing ')' in parenthesized expression",
            snippet: node.text().to_string(),
        })?;

    if close_idx <= open_idx {
        return Err(FormatError::AmbiguousConstruct {
            context: "invalid parenthesized expression bounds",
            snippet: node.text().to_string(),
        });
    }

    let inner_elements = &elements[open_idx + 1..close_idx];
    match ir_expr_with_optional_comment(inner_elements, "parenthesized expression", indent, ctx) {
        Ok(inner) if !inner.ends_with_line_suffix() => {
            return Ok(Ir::concat([Ir::text("("), inner, Ir::text(")")]));
        }
        _ => {}
    }

    // Multi-statement / empty parens: lay out like a block body.
    let lines = split_lines(inner_elements.to_vec(), "parenthesized expression")?;
    let items = lines
        .iter()
        .map(|line| ir_line(line, indent + 1, ctx))
        .collect::<Result<Vec<_>, _>>()?;
    if items.is_empty() {
        return Ok(Ir::text("()"));
    }
    let body = Ir::concat(
        items
            .into_iter()
            .map(|it| Ir::concat([Ir::hard_line(), it])),
    );
    Ok(Ir::concat([
        Ir::text("("),
        Ir::indent(body),
        Ir::hard_line(),
        Ir::text(")"),
    ]))
}

fn bracket_open_text(kind: SyntaxKind) -> &'static str {
    match kind {
        SyntaxKind::LBRACK => "[",
        SyntaxKind::LBRACK2 => "[[",
        _ => "",
    }
}

fn bracket_close_text(kind: SyntaxKind) -> &'static str {
    match kind {
        SyntaxKind::RBRACK => "]",
        SyntaxKind::RBRACK2 => "]]",
        _ => "",
    }
}

// ============================ Native IR subset =============================
//
// `ir_subset_expr` renders `target[args]` / `target[[args]]` directly onto the
// document IR. The arg list is one `Group`: flat when it fits, otherwise broken
// one-per-line with the closing bracket on its own line. A trailing block hugs
// the bracket via `group_hug` (e.g. `dt[, {`…`}]`). Holes, comment slots, and
// the leading-hole hug mirror the tidyverse layout the legacy string renderer
// produced.

/// One comma-delimited position in an arg list (subset `[ ]` or call `( )`).
pub(crate) enum ArgSlot {
    /// An empty hole, e.g. the gaps in `x[, 2]` / `f(, a)`.
    Empty,
    /// A comment-only slot (no expression), e.g. `x[\n  # note\n]`. Carries the
    /// already-built IR so a stray roxygen block (`#'` inside `[ ]`) can render
    /// through the same slot as a plain comment.
    Comment(Ir),
    /// A formatted argument expression.
    Expr {
        ir: Ir,
        /// The argument's significant expression node, when it is a node (used
        /// to detect a trailing block to hug); `None` for a bare token.
        expr_node: Option<SyntaxNode>,
        /// A value-less named argument (`name =`): its rendered IR ends in `=`,
        /// so a following comma or the closing bracket keeps a separating space
        /// (`fn(NULL = )`, `fn(NULL = , )`), matching air's hole spacing.
        ends_with_eq: bool,
    },
}

impl ArgSlot {
    pub(crate) fn is_empty_hole(&self) -> bool {
        matches!(self, ArgSlot::Empty)
    }

    /// Whether the slot will unconditionally force its arg list to break (a
    /// comment, or an expression containing a block / other hard break).
    pub(crate) fn has_forced_break(&self) -> bool {
        match self {
            ArgSlot::Empty => false,
            ArgSlot::Comment(_) => true,
            ArgSlot::Expr { ir, .. } => ir.contains_forced_break(),
        }
    }

    pub(crate) fn content(&self) -> Ir {
        match self {
            ArgSlot::Empty => Ir::nil(),
            ArgSlot::Comment(ir) => ir.clone(),
            ArgSlot::Expr { ir, .. } => ir.clone(),
        }
    }

    /// Whether this slot is a value-less named argument (`name =`); see
    /// [`ArgSlot::Expr`]'s `ends_with_eq`.
    pub(crate) fn ends_with_eq(&self) -> bool {
        matches!(
            self,
            ArgSlot::Expr {
                ends_with_eq: true,
                ..
            }
        )
    }
}

struct ArgSlots {
    slots: Vec<ArgSlot>,
    has_comment_only: bool,
    has_comment_prefixed: bool,
}

pub(crate) fn ir_subset_expr(
    node: &SyntaxNode,
    indent: usize,
    ctx: FormatContext,
) -> Result<Ir, FormatError> {
    let elements: Vec<_> = node.children_with_tokens().collect();
    let (open_kind, close_kind) = match node.kind() {
        SyntaxKind::SUBSET_EXPR => (SyntaxKind::LBRACK, SyntaxKind::RBRACK),
        SyntaxKind::SUBSET2_EXPR => (SyntaxKind::LBRACK2, SyntaxKind::RBRACK2),
        _ => {
            return Err(FormatError::AmbiguousConstruct {
                context: "subset formatter called on non-subset node",
                snippet: node.text().to_string(),
            });
        }
    };
    let open_idx = elements
        .iter()
        .position(|el| matches!(el, NodeOrToken::Token(tok) if tok.kind() == open_kind))
        .ok_or_else(|| FormatError::AmbiguousConstruct {
            context: "missing opening bracket in subset expression",
            snippet: node.text().to_string(),
        })?;
    let target = ir_expr_segment(&elements[..open_idx], "subset target", indent, ctx)?;
    let arg_list = elements
        .iter()
        .find_map(|el| match el {
            NodeOrToken::Node(n) if n.kind() == SyntaxKind::ARG_LIST => Some(n.clone()),
            _ => None,
        })
        .ok_or_else(|| FormatError::AmbiguousConstruct {
            context: "missing arg list in subset expression",
            snippet: node.text().to_string(),
        })?;

    let data = collect_subset_ir_slots(&arg_list, indent, ctx)?;
    let open = bracket_open_text(open_kind);
    let close = bracket_close_text(close_kind);
    Ok(Ir::concat([
        target,
        build_subset_args_ir(&data, open, close),
    ]))
}

fn collect_subset_ir_slots(
    arg_list: &SyntaxNode,
    indent: usize,
    ctx: FormatContext,
) -> Result<ArgSlots, FormatError> {
    let mut slots: Vec<ArgSlot> = Vec::new();
    // Each entry is a comment-only leader's already-built IR (a plain `# note`
    // renders as `verbatim_forced`; a stray `#'` block renders via
    // `ir_roxygen_block`).
    let mut comments: Vec<Ir> = Vec::new();
    let mut expr: Option<(Ir, Option<SyntaxNode>, bool)> = None;
    let mut has_comment_only = false;
    let mut has_comment_prefixed = false;

    // Several `ARG` nodes can share one comma-delimited slot (e.g. a comment
    // `ARG` directly followed by an expression `ARG`); fold them together,
    // emitting one slot per comma.
    fn finalize(
        comments: &mut Vec<Ir>,
        expr: &mut Option<(Ir, Option<SyntaxNode>, bool)>,
        has_comment_prefixed: &mut bool,
    ) -> ArgSlot {
        let lead = std::mem::take(comments);
        match expr.take() {
            Some((ir, node, ends_with_eq)) => {
                if !lead.is_empty() {
                    *has_comment_prefixed = true;
                }
                let ir = if lead.is_empty() {
                    ir
                } else {
                    let mut parts: Vec<Ir> = Vec::new();
                    for comment in lead {
                        parts.push(comment);
                        parts.push(Ir::hard_line());
                    }
                    parts.push(ir);
                    Ir::concat(parts)
                };
                ArgSlot::Expr {
                    ir,
                    expr_node: node,
                    ends_with_eq,
                }
            }
            None if lead.is_empty() => ArgSlot::Empty,
            None => ArgSlot::Comment(Ir::join(Ir::hard_line(), lead)),
        }
    }

    for element in arg_list.children_with_tokens() {
        match element {
            NodeOrToken::Node(arg) if arg.kind() == SyntaxKind::ARG => {
                let arg_elements: Vec<_> = arg.children_with_tokens().collect();
                if arg_elements.is_empty() {
                    continue;
                }
                // A stray `#'` block inside `[ ]` is a comment, not
                // documentation (see the parser's arg-list handling); render it
                // through the same comment-only slot machinery.
                let roxygen = arg_elements.iter().find_map(|el| match el {
                    NodeOrToken::Node(n) if n.kind() == SyntaxKind::ROXYGEN_BLOCK => {
                        Some(n.clone())
                    }
                    _ => None,
                });
                let has_comment = arg_elements.iter().any(
                    |el| matches!(el, NodeOrToken::Token(tok) if tok.kind() == SyntaxKind::COMMENT),
                );
                let has_non_comment = arg_elements.iter().any(|el| match el {
                    NodeOrToken::Node(n) => n.kind() != SyntaxKind::ROXYGEN_BLOCK,
                    NodeOrToken::Token(tok) => !matches!(
                        tok.kind(),
                        SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE | SyntaxKind::COMMENT
                    ),
                });
                if let Some(block) = roxygen.filter(|_| !has_non_comment) {
                    comments.push(super::super::roxygen::ir_roxygen_block(&block, indent, ctx));
                    has_comment_only = true;
                } else if has_comment && !has_non_comment {
                    if let Some(text) = arg_elements.iter().find_map(|el| match el {
                        NodeOrToken::Token(tok) if tok.kind() == SyntaxKind::COMMENT => {
                            Some(tok.text().to_string())
                        }
                        _ => None,
                    }) {
                        comments.push(Ir::verbatim_forced(text));
                    }
                    has_comment_only = true;
                } else {
                    let (ir, node, prefixed, ends_with_eq) =
                        ir_subset_argument(&arg_elements, indent, ctx)?;
                    if prefixed {
                        has_comment_prefixed = true;
                    }
                    expr = Some((ir, node, ends_with_eq));
                }
            }
            NodeOrToken::Token(tok) if tok.kind() == SyntaxKind::COMMA => {
                slots.push(finalize(
                    &mut comments,
                    &mut expr,
                    &mut has_comment_prefixed,
                ));
            }
            _ => {}
        }
    }
    slots.push(finalize(
        &mut comments,
        &mut expr,
        &mut has_comment_prefixed,
    ));

    Ok(ArgSlots {
        slots,
        has_comment_only,
        has_comment_prefixed,
    })
}

/// IR counterpart of [`format_subset_argument`]: the argument expression, the
/// significant node (if any), and whether a leading comment prefixes it.
/// Build IR for one subset argument. Returns the argument IR, the significant
/// value node (if any), whether a leading comment prefixes it, and whether it is
/// a value-less named arg (`name =`).
fn ir_subset_argument(
    elements: &[SyntaxElement<RLanguage>],
    indent: usize,
    ctx: FormatContext,
) -> Result<(Ir, Option<SyntaxNode>, bool, bool), FormatError> {
    let expr_start = elements.iter().position(|el| {
        !matches!(el, NodeOrToken::Token(tok) if matches!(
            tok.kind(),
            SyntaxKind::WHITESPACE | SyntaxKind::NEWLINE | SyntaxKind::COMMENT
        ))
    });
    let Some(expr_start) = expr_start else {
        return Ok((
            ir_expr_segment(elements, "subset argument", indent, ctx)?,
            None,
            false,
            false,
        ));
    };
    let leading_comments: Vec<String> = elements[..expr_start]
        .iter()
        .filter_map(|el| match el {
            NodeOrToken::Token(tok) if tok.kind() == SyntaxKind::COMMENT => {
                Some(tok.text().to_string())
            }
            _ => None,
        })
        .collect();

    // Named subscript argument `name = value`: like a call argument, these are
    // flat tokens (not an `ASSIGNMENT_EXPR`), so split on `=`. `expr_node` points
    // at the value so a `name = { ... }` arg still hugs as a trailing block.
    let eq_idx = elements[expr_start..]
        .iter()
        .position(|el| matches!(el, NodeOrToken::Token(tok) if tok.kind() == SyntaxKind::ASSIGN_EQ))
        .map(|rel| expr_start + rel);

    let (body_ir, expr_node, ends_with_eq) = if let Some(eq_idx) = eq_idx {
        let (name_ir, name_empty) = ir_arg_side(
            &elements[expr_start..eq_idx],
            "named subset arg name",
            indent,
            ctx,
        )?;
        let value_elements = &elements[eq_idx + 1..];
        let value_significant: Vec<_> = value_elements
            .iter()
            .filter(|el| !is_trivia(el.kind()))
            .cloned()
            .collect();
        let value_node = single_node(&value_significant);
        let value_ir = if value_significant.is_empty() {
            None
        } else if let Some(curly) = ir_curly_curly(&value_significant, indent, ctx)? {
            Some(curly)
        } else {
            Some(ir_expr_segment(
                value_elements,
                "named subset arg value",
                indent,
                ctx,
            )?)
        };
        let ends_with_eq = value_significant.is_empty();
        (
            build_named_arg_ir(name_ir, name_empty, value_ir),
            value_node,
            ends_with_eq,
        )
    } else {
        let expr_node = match &elements[expr_start] {
            NodeOrToken::Node(n) => Some(n.clone()),
            NodeOrToken::Token(_) => None,
        };
        let ir = if leading_comments.is_empty() {
            ir_expr_segment(elements, "subset argument", indent, ctx)?
        } else {
            ir_expr_with_optional_comment(&elements[expr_start..], "subset argument", indent, ctx)?
        };
        (ir, expr_node, false)
    };

    if leading_comments.is_empty() {
        return Ok((body_ir, expr_node, false, ends_with_eq));
    }
    let mut parts: Vec<Ir> = Vec::new();
    for comment in &leading_comments {
        parts.push(Ir::verbatim_forced(comment.clone()));
        parts.push(Ir::hard_line());
    }
    parts.push(body_ir);
    Ok((Ir::concat(parts), expr_node, true, ends_with_eq))
}

fn build_subset_args_ir(data: &ArgSlots, open: &str, close: &str) -> Ir {
    let slots = &data.slots;
    let last = slots.len() - 1;
    let first_non_empty = slots.iter().position(|s| !s.is_empty_hole());
    let no_non_empty = first_non_empty.is_none();

    // Trailing-block hug: the last slot ends in a non-empty block, leading slots
    // are single-line, and there are no comments.
    let trailing_block = !data.has_comment_only
        && !data.has_comment_prefixed
        && slots[..last].iter().all(|s| !s.has_forced_break())
        && matches!(&slots[last], ArgSlot::Expr { ir, expr_node: Some(node), .. }
            if expr_ends_in_block(node) && ir.contains_forced_break());

    if trailing_block {
        return build_arg_hug(slots, open, close, first_non_empty, no_non_empty);
    }

    let force = data.has_comment_only
        || data.has_comment_prefixed
        || should_force_leading_hole_expand(slots, first_non_empty);

    build_arg_group(slots, open, close, first_non_empty, no_non_empty, force)
}

/// Whether a subset arg's expression ends in a block (`{ … }`), so its arg list
/// can hug the opening brace: a bare block or a named arg `name = { … }`.
pub(crate) fn expr_ends_in_block(node: &SyntaxNode) -> bool {
    match node.kind() {
        SyntaxKind::BLOCK_EXPR => true,
        SyntaxKind::ASSIGNMENT_EXPR => node
            .children()
            .last()
            .is_some_and(|child| child.kind() == SyntaxKind::BLOCK_EXPR),
        _ => false,
    }
}

/// Mirrors the legacy `should_force_subset_multiline`: a leading hole followed
/// by a multi-line first argument and at least one more non-empty arg forces the
/// whole list open (so the block is not the trailing element and cannot hug).
pub(crate) fn should_force_leading_hole_expand(
    slots: &[ArgSlot],
    first_non_empty: Option<usize>,
) -> bool {
    let Some(first) = first_non_empty else {
        return false;
    };
    let leading_hole = slots[0].is_empty_hole();
    let non_empty_count = slots.iter().filter(|s| !s.is_empty_hole()).count();
    leading_hole && slots[first].has_forced_break() && non_empty_count > 1
}

/// The flat (inline) separator for the gap after slot `idx`. Adjacent holes
/// before the first real argument collapse to a bare `,`; everything else gets
/// `, `. Mirrors `format_subset_args_inline_from_parts`.
pub(crate) fn flat_arg_sep(
    slots: &[ArgSlot],
    idx: usize,
    first_non_empty: Option<usize>,
    no_non_empty: bool,
) -> &'static str {
    let left_empty = slots[idx].is_empty_hole();
    let right_empty = slots[idx + 1].is_empty_hole();
    let compact = left_empty
        && right_empty
        && (no_non_empty || first_non_empty.is_some_and(|first| idx + 1 < first));
    if compact { "," } else { ", " }
}

/// Number of consecutive empty holes at the start of the slot list. These pack
/// onto the open-bracket line (`fn(,,`) rather than each taking their own line
/// when the group breaks --- matching air's treatment of leading holes. An
/// interior hole (one preceded by any non-hole slot) still breaks onto its own
/// line.
pub(crate) fn leading_empty_run(slots: &[ArgSlot]) -> usize {
    slots.iter().take_while(|s| s.is_empty_hole()).count()
}

pub(crate) fn build_arg_group(
    slots: &[ArgSlot],
    open: &str,
    close: &str,
    first_non_empty: Option<usize>,
    no_non_empty: bool,
    force: bool,
) -> Ir {
    let n = slots.len();
    // Leading holes pack onto the open line: suppress the break before each one
    // so their bare commas trail the opening bracket. In flat mode soft lines
    // emit nothing anyway, so this only changes the broken layout. The whole
    // list being empty is never reached forced, so the run never covers `n`.
    let lead_run = leading_empty_run(slots);

    let mut body: Vec<Ir> = Vec::new();
    for idx in 0..n {
        let is_last = idx + 1 == n;
        // A trailing empty slot is dropped: the preceding arg keeps its comma
        // but there is no final blank line (`fn[a, , b, , ]`, `fn(x, {}, )`).
        if is_last && idx > 0 && slots[idx].is_empty_hole() {
            continue;
        }
        if idx >= lead_run {
            body.push(Ir::soft_line());
        }
        body.push(slots[idx].content());
        if !is_last {
            // A value-less named arg (`name =`) keeps a space before the comma
            // (` , ` flat, ` ,` broken) so the empty value position stays visible.
            if slots[idx].ends_with_eq() {
                body.push(Ir::if_break(Ir::text(" , "), Ir::text(" ,")));
            } else {
                let sep = flat_arg_sep(slots, idx, first_non_empty, no_non_empty);
                body.push(Ir::if_break(Ir::text(sep), Ir::text(",")));
            }
        }
    }

    // When the final argument is a value-less named arg, the closing bracket
    // keeps a separating space on a single line (`fn(NULL = )`); broken, the
    // arg sits alone on its line with no trailing space.
    let close_space = slots[n - 1].ends_with_eq();
    let inner = Ir::concat([
        Ir::text(open),
        Ir::indent(Ir::concat(body)),
        if close_space {
            Ir::concat([Ir::if_break(Ir::text(" "), Ir::nil()), Ir::soft_line()])
        } else {
            Ir::soft_line()
        },
        Ir::text(close),
    ]);
    if force {
        Ir::group_expanded(inner)
    } else {
        Ir::group(inner)
    }
}

pub(crate) fn build_arg_hug(
    slots: &[ArgSlot],
    open: &str,
    close: &str,
    first_non_empty: Option<usize>,
    no_non_empty: bool,
) -> Ir {
    let inner = build_arg_hug_inner(slots, open, close, first_non_empty, no_non_empty);
    // Excuse a leading argument that overflows on its own line *only* when every
    // leading argument is a bare atom: a nested breakable group could be
    // rescued by breaking, so its overflow must still force the list open. With
    // only bare atoms, breaking buys no width — just lines — so the prefix hugs
    // (e.g. `test_that("<very long desc>", { … })`).
    let last = slots.len() - 1;
    let leading_all_atoms = slots[..last]
        .iter()
        .all(|slot| !slot.content().contains_group());
    if leading_all_atoms {
        Ir::group_hug_excused(inner)
    } else {
        Ir::group_hug(inner)
    }
}

fn build_arg_hug_inner(
    slots: &[ArgSlot],
    open: &str,
    close: &str,
    first_non_empty: Option<usize>,
    no_non_empty: bool,
) -> Ir {
    let last = slots.len() - 1;

    // Leading args (everything before the trailing block) render flat in the
    // prefix; each is followed by its comma.
    let mut leading: Vec<Ir> = vec![Ir::soft_line()];
    for idx in 0..last {
        // A leading argument must fit flat even if it offers a braced fallback.
        // Only the trailing argument may supply the hug's first hard break.
        leading.push(Ir::group(slots[idx].content()));
        if slots[idx].ends_with_eq() {
            leading.push(Ir::if_break(Ir::text(" , "), Ir::text(" ,")));
        } else {
            leading.push(Ir::if_break(
                Ir::text(flat_arg_sep(slots, idx, first_non_empty, no_non_empty)),
                Ir::text(","),
            ));
        }
        if idx + 1 < last {
            leading.push(Ir::soft_line());
        }
    }

    let block_ir = slots[last].content();
    Ir::concat([
        Ir::text(open),
        Ir::indent(Ir::concat(leading)),
        // Flat: the block hugs the prefix. Broken: it drops to its own indented
        // line so the whole list expands.
        Ir::if_break(
            block_ir.clone(),
            Ir::indent(Ir::concat([Ir::soft_line(), block_ir])),
        ),
        Ir::soft_line(),
        Ir::text(close),
    ])
}
