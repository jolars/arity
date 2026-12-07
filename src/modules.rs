// Shared by the CLI and the repository's unpublished test support crate.
pub use arity_parser::{ast, dcf, directive, namespace, parser, rd, syntax};

pub mod bench_docs;
pub mod config;
pub mod file_discovery;
pub mod formatter;
pub mod incremental;
pub mod linter;
pub mod lsp;
pub mod project;
pub mod rindex;
pub mod roxygen;
pub mod semantic;
pub mod text;
