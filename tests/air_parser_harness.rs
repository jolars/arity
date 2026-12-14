use std::fs;
use std::path::Path;

use air_r_parser::{RParserOptions, parse as air_parse};
use arity_parser::parser::parse;

// Both Air and R reject these fixtures, which Arity currently parses without
// diagnostics. Keep checking the rest of the corpus against Air.
const KNOWN_REJECTIONS: &[&str] = &[
    "air_ok_semicolons_semicolon_end_of_file_02",
    "air_ok_semicolons_semicolon_end_of_file_03",
    "air_ok_semicolons_semicolon_start_of_file_01",
    "air_ok_semicolons_semicolon_start_of_file_02",
    "air_ok_semicolons_semicolons",
    "air_undefined_extract_expression_error",
];

#[test]
fn air_parser_accepts_arity_parseable_fixtures() {
    let mut rejected = Vec::new();
    for (name, input) in fixture_inputs() {
        let output = parse(&input);
        if !output.diagnostics.is_empty() {
            continue;
        }

        let air = air_parse(&input, RParserOptions::default());
        if air.has_errors() && !KNOWN_REJECTIONS.contains(&name.as_str()) {
            rejected.push(name);
        }
    }
    assert!(rejected.is_empty(), "Air rejected fixtures: {rejected:?}");
}

fn fixture_inputs() -> Vec<(String, String)> {
    let root = Path::new("crates/arity-parser/tests/fixtures/parser");
    let entries = fs::read_dir(&root).unwrap_or_else(|err| {
        panic!(
            "failed to read parser fixtures at {}: {err}",
            root.display()
        );
    });
    let mut inputs = Vec::new();
    for entry in entries {
        let entry = entry.unwrap_or_else(|err| panic!("failed to read fixture entry: {err}"));
        let is_dir = entry.file_type().map(|ft| ft.is_dir()).unwrap_or(false);
        if !is_dir {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let input_path = entry.path().join("input.R");
        if !input_path.is_file() {
            continue;
        }
        let text = fs::read_to_string(&input_path).unwrap_or_else(|err| {
            panic!("failed to read fixture {}: {err}", input_path.display());
        });
        inputs.push((name, text));
    }
    inputs.sort_by(|a, b| a.0.cmp(&b.0));
    inputs
}
