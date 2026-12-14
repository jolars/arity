//! Flag Markdown destinations that depend on the layout outside the package.

use rowan::TextRange;

use crate::linter::diagnostic::{Diagnostic, Severity, ViolationData};
use crate::linter::rules::{Example, ReadmeRule};

pub struct ReadmeLinkOutsidePackage;

impl ReadmeRule for ReadmeLinkOutsidePackage {
    fn id(&self) -> &'static str {
        "readme-link-outside-package"
    }

    fn description(&self) -> &'static str {
        "Flag relative Markdown links and images in a package's `README.md` that traverse \
         outside the package root. A link to a sibling project can work in a monorepo \
         checkout and break in the built R package. Use a URL or link to a file shipped \
         inside the package.\n\n\
         This rule covers inline and reference links. It offers no autofix because the \
         intended replacement depends on where the target is published."
    }

    fn examples(&self) -> &'static [Example] {
        &[Example {
            caption: "The CLI README sits outside the R package.",
            source: "[Command-line guide](../cli/README.md)\n",
        }]
    }

    fn doc_package(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("DESCRIPTION", "Package: example\nVersion: 0.1.0\n"),
            ("R/example.R", ""),
        ]
    }

    fn check_link(&self, destination: &str, range: TextRange, sink: &mut Vec<Diagnostic>) {
        if escapes_package(destination) {
            sink.push(Diagnostic {
                rule: self.id(),
                severity: Severity::Warning,
                path: Default::default(),
                range,
                message: ViolationData::new(
                    self.id(),
                    format!("Relative destination {destination:?} points outside the R package."),
                ),
                fix: None,
            });
        }
    }
}

fn escapes_package(destination: &str) -> bool {
    let path = destination.split(['?', '#']).next().unwrap_or_default();
    if path.starts_with(['/', '\\']) || path.split('/').next().is_some_and(|p| p.contains(':')) {
        return false;
    }

    let mut depth = 0usize;
    for segment in path.split('/') {
        match segment {
            "" | "." | "%2e" | "%2E" => {}
            ".." | ".%2e" | ".%2E" | "%2e." | "%2E." | "%2e%2e" | "%2e%2E" | "%2E%2e" | "%2E%2E" => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            _ => depth += 1,
        }
    }
    false
}
