//! Wire format for `arity lint --output json`. Incompatible formats need a new output mode.

use std::path::Path;

use serde::{Serialize, Serializer, ser::Error as _};

use crate::linter::{Applicability, Diagnostic, Severity};

#[derive(Serialize)]
struct JsonDiagnostic<'a> {
    rule: &'static str,
    severity: &'static str,
    #[serde(serialize_with = "serialize_path")]
    path: &'a Path,
    range: JsonRange,
    message: JsonMessage<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<JsonFix<'a>>,
}

#[derive(Serialize)]
struct JsonRange {
    start: u32,
    end: u32,
}

#[derive(Serialize)]
struct JsonMessage<'a> {
    name: &'a str,
    body: &'a str,
    suggestion: Option<&'a str>,
}

#[derive(Serialize)]
struct JsonFix<'a> {
    content: &'a str,
    start: usize,
    end: usize,
    applicability: &'static str,
    description: &'a str,
}

impl<'a> From<&'a Diagnostic> for JsonDiagnostic<'a> {
    fn from(diagnostic: &'a Diagnostic) -> Self {
        Self {
            rule: diagnostic.rule,
            severity: match diagnostic.severity {
                Severity::Error => "Error",
                Severity::Warning => "Warning",
                Severity::Info => "Info",
                Severity::Hint => "Hint",
            },
            path: &diagnostic.path,
            range: JsonRange {
                start: diagnostic.range.start().into(),
                end: diagnostic.range.end().into(),
            },
            message: JsonMessage {
                name: &diagnostic.message.name,
                body: &diagnostic.message.body,
                suggestion: diagnostic.message.suggestion.as_deref(),
            },
            fix: diagnostic.fix.as_ref().map(|fix| JsonFix {
                content: &fix.content,
                start: fix.start,
                end: fix.end,
                applicability: match fix.applicability {
                    Applicability::Safe => "safe",
                    Applicability::Unsafe => "unsafe",
                },
                description: &fix.description,
            }),
        }
    }
}

fn serialize_path<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    let text = path
        .to_str()
        .ok_or_else(|| S::Error::custom(format_args!("path {path:?} is not valid UTF-8")))?;
    serializer.serialize_str(text)
}

pub(super) fn render(findings: &[Diagnostic]) -> Result<String, serde_json::Error> {
    let mut findings: Vec<_> = findings.iter().map(JsonDiagnostic::from).collect();
    findings.sort_by_key(|finding| (finding.path, finding.range.start, finding.range.end));
    serde_json::to_string_pretty(&findings)
}
