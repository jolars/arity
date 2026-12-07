//! Deterministic, rule-based formatter for the R language.
//!
//! This crate is the formatting engine of [arity](https://arity.cc),
//! extracted so that other tools (e.g. a dprint plugin) can embed it. Output
//! is decided solely by the formatter's rules and its best-fit layout engine;
//! the input's existing line breaks never influence the result. The target
//! style is the tidyverse R style guide.
//!
//! The primary entry points are [`format`] and [`format_with_style`], configured
//! via [`FormatStyle`]. Their [`format_verified`] counterparts additionally
//! check normalized syntax, ordinary comments, and idempotence. With the
//! `serde` feature, `FormatStyle` is (de)serializable; the `schema` feature
//! additionally derives `schemars::JsonSchema`.
//!
//! Use [`format_source_range`] to format a selection using source text and
//! UTF-8 byte offsets.
//!
//! A package's `DESCRIPTION` is a second grammar with its own entry point,
//! [`format_description`]; see [`formatter::description`].

pub mod formatter;

pub mod ast;
pub mod dcf;
pub mod parser;
pub mod syntax;

/// The `rowan` version this crate's CST types are built on.
///
/// Use this re-export to name CST types such as the `rowan::TextRange`
/// accepted by [`format_range`].
pub use rowan;

pub use formatter::{
    DeclineReason, DescriptionFormatError, FormatAnalysis, FormatError, FormatStyle,
    FormatVerificationError, LineEnding, RangeFormatEdit, RangeFormatError, RangeFormatted,
    analyze_format_with_options, format, format_description, format_description_with_style,
    format_node, format_range, format_source_range, format_source_range_with_options,
    format_verified, format_verified_with_options, format_verified_with_style, format_with_options,
    format_with_style,
};
