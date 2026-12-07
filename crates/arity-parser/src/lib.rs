//! Lossless CST parser, typed AST wrappers, and incremental reparser for the
//! R language.
//!
//! This crate is the parsing engine of [arity](https://arity.cc), extracted so
//! that other tools can build on it. The public surface mirrors the module
//! layout of the `arity` crate itself:
//!
//! - [`syntax`] — `SyntaxKind`, the rowan language definition, and
//!   position-independent node pointers.
//! - [`parser`] — the lossless parser (`parse`/`reconstruct`), diagnostics,
//!   the incremental reparse entry points (`reparse`, `apply_edits`), and the
//!   predicates that judge a parse against R's own acceptance rules
//!   (`is_single_expression`).
//! - [`ast`] — zero-cost typed wrappers over the CST, in rust-analyzer's
//!   mould.
//! - [`dcf`] — a second, independent grammar: a lossless CST for DCF, the
//!   format of R's `DESCRIPTION`.
//! - [`namespace`] — a typed, lossless view of R package `NAMESPACE` files,
//!   built on the R CST without evaluating conditional directives.
//! - [`rd`] — an independent, lossless grammar for Rd help source files.
//!
//! # Embedding the parser
//!
//! The parser's embedding guarantees are typed traversal through the wrappers
//! in [`ast`] and byte-for-byte reconstruction of R source. Reconstruction
//! preserves whitespace, comments, and line endings, even when parsing reports
//! diagnostics. Use [`parser::reconstruct`] with source text or
//! `output.cst.to_string()` with an existing parse.
//!
//! The concrete tree's node and token layout, raw [`syntax::SyntaxKind`]
//! numbers, and recovery details may change between releases.
//!
//! ```
//! use arity_parser::ast::{AssignmentExpr, AstNode, Root};
//! use arity_parser::parser::parse;
//!
//! let source = "answer <- 42  # keep this comment\r\n";
//! let output = parse(source);
//! assert!(output.diagnostics.is_empty());
//! let root = Root::cast(output.cst).unwrap();
//! let assignment = root.expressions().find_map(AssignmentExpr::cast).unwrap();
//! assert_eq!(assignment.target_name().as_deref(), Some("answer"));
//! assert_eq!(root.syntax().to_string(), source);
//!
//! let incomplete = "answer <- (\r\n";
//! let output = parse(incomplete);
//! assert!(!output.diagnostics.is_empty());
//! assert_eq!(output.cst.to_string(), incomplete);
//! ```

pub mod ast;
pub mod dcf;
pub mod directive;
pub mod namespace;
pub mod parser;
pub mod rd;
pub mod syntax;
