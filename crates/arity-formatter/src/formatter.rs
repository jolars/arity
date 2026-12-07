pub(crate) mod context;
pub mod core;
pub mod description;
pub mod directive;
pub(crate) mod ir;
pub(crate) mod printer;
pub(crate) mod render;
pub(crate) mod roxygen;
pub(crate) mod rules;
pub mod style;
pub(crate) mod trivia;
pub mod verify;

pub use core::{
    FormatAnalysis, FormatError, RangeFormatEdit, RangeFormatError, RangeFormatted,
    analyze_format_with_options, format, format_node, format_range, format_source_range,
    format_source_range_with_options, format_with_options, format_with_style,
};
pub use description::{
    DeclineReason, DescriptionFormatError, format_description, format_description_with_style,
};
pub use style::{FormatStyle, LineEnding};
pub use verify::{
    FormatVerificationError, format_verified, format_verified_with_options,
    format_verified_with_style,
};
