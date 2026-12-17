use std::path::Path;
use std::process::{Command, Stdio};

use arity::config::{DEFAULT_EXCLUDE, LintConfig};
use arity::file_discovery::ExcludeFilter;
use arity::linter::{
    Applicability, LintResult, LintStatus, apply_fixes, check_document, check_paths,
    check_paths_with_config, check_paths_with_index,
};
use tempfile::tempdir;

#[test]
fn per_file_ignores_leave_named_suppressions_dormant() {
    let config: LintConfig = toml::from_str(
        r#"
select = ["unused-binding", "outdated-suppression"]
[per-file-ignores]
"*.R" = ["unused-binding"]
"#,
    )
    .unwrap();
    for source in [
        "# arity-lint skip unused-binding: intentional\nx <- 1\n",
        "# arity-lint skip unused-binding: intentional\nx <- 1\nprint(x)\n",
    ] {
        let findings = check_document(Path::new("test.R"), source, &config).unwrap();
        assert!(findings.is_empty(), "{findings:?}");
    }
}

#[test]
fn per_file_ignores_disable_post_suppression_rules() {
    let config: LintConfig = toml::from_str(
        r#"
select = ["unused-binding", "outdated-suppression"]
[per-file-ignores]
"*.R" = ["outdated-suppression"]
"#,
    )
    .unwrap();
    let source = "# arity-lint skip unused-binding: intentional\nx <- 1\nprint(x)\n";
    let findings = check_document(Path::new("test.R"), source, &config).unwrap();
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn terminal_close_reports_function_tails_without_a_fix() {
    for (src, tail) in [
        (
            "f <- function(path) {\n  con <- file(path)\n  readLines(con)\n  close(con)\n}\n",
            "close(con)",
        ),
        ("f <- function(con) close(con)\n", "close(con)"),
        ("f <- \\(con) close(con)\n", "close(con)"),
        ("f <- function(con) { close(con); # done\n}\n", "close(con)"),
        (
            "f <- function(con) { { print(con); (close(con)) } }\n",
            "close(con)",
        ),
        (
            "f <- function(con) { close(con = con, type = 'output') }\n",
            "close(con = con, type = 'output')",
        ),
        ("f <- function(con) `close`(con)\n", "`close`(con)"),
    ] {
        assert!(arity::parser::parse(src).diagnostics.is_empty(), "{src}");
        assert_eq!(arity::parser::reconstruct(src), src);
        let findings = diagnostics_selecting(src, &["terminal-close"]);
        assert_eq!(findings.len(), 1, "{src}: {findings:?}");
        let d = &findings[0];
        assert_eq!(
            &src[usize::from(d.range.start())..usize::from(d.range.end())],
            tail,
        );
        assert_eq!(d.severity, arity::linter::Severity::Warning);
        assert!(d.message.body.contains("close()"), "{d:?}");
        let suggestion = d.message.suggestion.as_deref().expect("cleanup advice");
        assert!(suggestion.contains("on.exit("), "{d:?}");
        assert!(suggestion.contains("acquir"), "{d:?}");
        assert!(d.fix.is_none(), "{d:?}");
        let fixes: Vec<_> = findings.into_iter().filter_map(|d| d.fix).collect();
        assert_eq!(apply_fixes(src, &fixes, true).output, src);
    }
}

#[test]
fn terminal_close_requires_a_direct_function_tail() {
    for src in [
        "close(con)\n",
        "{ close(con) }\n",
        "f <- function(con) { close(con); NULL }\n",
        "f <- function(con) { { close(con) }; NULL }\n",
        "f <- function(con) { close(con); identity }\n",
        "f <- function(con) { on.exit(close(con), add = TRUE); readLines(con) }\n",
        "f <- function(con) on.exit(close(con), add = TRUE)\n",
        "f <- function(con) if (flag) close(con)\n",
        "f <- function(con) for (i in 1:2) close(con)\n",
        "f <- function(con) while (flag) close(con)\n",
        "f <- function(con) invisible(close(con))\n",
        "f <- function(con) { result <- close(con) }\n",
        "f <- function(con) { closeAllConnections() }\n",
        "f <- function(con = close(other)) NULL\n",
        "f <- function() { # empty\n}\n",
    ] {
        assert!(arity::parser::parse(src).diagnostics.is_empty(), "{src}");
        let findings = diagnostics_selecting(src, &["terminal-close"]);
        assert!(findings.is_empty(), "{src}: {findings:?}");
    }
}

#[test]
fn terminal_close_requires_an_evaluated_base_callee() {
    for src in [
        "f <- function(con, close) close(con)\n",
        "f <- function(con, close) `close`(con)\n",
        "f <- function(con, `close`) close(con)\n",
        "close <- function(...) NULL\nf <- function(con) close(con)\n",
        "f <- function(con) { close <- identity; close(con) }\n",
        "f <- function(con) custom::close(con)\n",
        "f <- function(con) base::close(con)\n",
        "f <- function(con) object$close(con)\n",
        "f <- function(con) (close)(con)\n",
        "quote(function(con) close(con))\n",
        "expression(function(con) close(con))\n",
        "substitute(function(con) close(con))\n",
        "f <- function(con) quote(close(con))\n",
    ] {
        let findings = diagnostics_selecting(src, &["terminal-close"]);
        assert!(findings.is_empty(), "{src}: {findings:?}");
    }
}

#[test]
fn terminal_close_respects_attached_package_masks() {
    let provider = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
        "custompkg",
        &["close"],
    )]));
    let config = LintConfig {
        select: Some(vec!["terminal-close".into()]),
        ..Default::default()
    };
    for (src, expected) in [
        ("f <- function(con) close(con)\n", 1),
        ("library(custompkg)\nf <- function(con) close(con)\n", 0),
    ] {
        let findings = check_document_with_provider(Path::new("t.R"), src, &config, &provider)
            .expect("lint should succeed");
        assert_eq!(findings.len(), expected, "{src}: {findings:?}");
    }
}

#[test]
fn terminal_close_checks_nested_functions_independently() {
    let src =
        "outer <- function(con) {\n  inner <- function(other) close(other)\n  inner(con)\n}\n";
    let findings = diagnostics_selecting(src, &["terminal-close"]);
    assert_eq!(findings.len(), 1, "{findings:?}");
    let range = findings[0].range;
    assert_eq!(
        &src[usize::from(range.start())..usize::from(range.end())],
        "close(other)",
    );
    let src = "outer <- function(con) function(other) close(other)\n";
    assert_eq!(diagnostics_selecting(src, &["terminal-close"]).len(), 1);
}

#[test]
fn terminal_close_is_opt_in_and_suppressible() {
    let src = "f <- function(con) close(con)\nf(con)\n";
    assert!(diagnostics(src).iter().all(|d| d.rule != "terminal-close"));
    let config = LintConfig {
        extend_select: vec!["terminal-close".into()],
        ..Default::default()
    };
    let findings = check_document(Path::new("t.R"), src, &config).unwrap();
    assert_eq!(
        findings
            .iter()
            .filter(|d| d.rule == "terminal-close")
            .count(),
        1,
    );
    for src in [
        "# arity-lint skip terminal-close: ownership transfer\nf <- function(con) close(con)\n",
        "f <- function(con) {\n  # arity-lint skip terminal-close: finalizer\n  close(con)\n}\n",
        "# arity-lint skip-file terminal-close: cleanup helpers\nf <- function(con) close(con)\n",
    ] {
        assert!(diagnostics_selecting(src, &["terminal-close"]).is_empty());
    }
}

#[test]
fn confusable_identifier_reports_code_points_ascii_spelling_and_byte_spans() {
    for (name, spelling, points) in [
        ("с", "c", vec!["U+0441"]),
        ("pаyload", "payload", vec!["U+0430"]),
        (
            "ѕсоре",
            "scope",
            vec!["U+0455", "U+0441", "U+043E", "U+0440", "U+0435"],
        ),
        ("СОРЕ", "COPE", vec!["U+0421", "U+041E", "U+0420", "U+0415"]),
        (
            "ｓｃｏｐｅ",
            "scope",
            vec!["U+FF53", "U+FF43", "U+FF4F", "U+FF50", "U+FF45"],
        ),
        (".с_1", ".c_1", vec!["U+0441"]),
    ] {
        let src = format!("# café\n{name} <- 1\n");
        assert!(arity::parser::parse(&src).diagnostics.is_empty());
        let findings = diagnostics_selecting(&src, &["confusable-identifier"]);
        assert_eq!(findings.len(), 1, "{src}: {findings:?}");
        let d = &findings[0];
        assert_eq!(
            &src[usize::from(d.range.start())..usize::from(d.range.end())],
            name
        );
        assert!(d.message.body.contains(&format!("`{spelling}`")), "{d:?}");
        for point in points {
            assert!(d.message.body.contains(point), "{d:?}");
        }
        assert!(d.fix.is_none());
        assert_eq!(d.severity, arity::linter::Severity::Warning);
    }
}

#[test]
fn confusable_identifier_preserves_other_scripts_and_quoted_text() {
    let src = "café <- 1\nданные <- 1\n日本語 <- 1\nα <- 1\nρ <- 1\nΩx <- 1\n.δ_1 <- 1\nμ <- 1\nµ <- 1\nрадар <- 1\nсα <- 1\n`с` <- 1\n`pаyload` <- 1\ns <- 'с'\nr <- r'(с)'\n# с\n#' с\n#' @param с с\n1 %с% 2\n";
    assert!(arity::parser::parse(src).diagnostics.is_empty());
    assert!(diagnostics_selecting(src, &["confusable-identifier"]).is_empty());
}

#[test]
fn confusable_identifier_covers_identifier_positions() {
    for src in [
        "с(1)\n",
        "f <- function(с) с\n",
        "f(с = 1)\n",
        "x$с\n",
        "x@с\n",
        "base::с\n",
    ] {
        let findings = diagnostics_selecting(src, &["confusable-identifier"]);
        let expected = if src.contains("function") { 2 } else { 1 };
        assert_eq!(findings.len(), expected, "{src}: {findings:?}");
    }
}

#[test]
fn confusable_identifier_is_opt_in_suppressible_and_never_fixed() {
    let src = "с <- 1\nprint(с)\n";
    assert!(
        diagnostics(src)
            .iter()
            .all(|d| d.rule != "confusable-identifier")
    );
    let findings = diagnostics_selecting(src, &["confusable-identifier"]);
    assert_eq!(findings.len(), 2);
    let fixes: Vec<_> = findings.iter().filter_map(|d| d.fix.clone()).collect();
    let result = apply_fixes(src, &fixes, true);
    assert_eq!(result.output, src);
    assert!(arity::parser::parse(&result.output).diagnostics.is_empty());
    assert_eq!(arity::parser::reconstruct(&result.output), src);
    assert!(
        diagnostics_selecting(
            "# arity-lint skip confusable-identifier\nс <- 1\n",
            &["confusable-identifier"]
        )
        .is_empty()
    );
}

/// A `DESCRIPTION` complete enough that the `packaging` rules have nothing to
/// say about it, so a package fixture only ever reports what its test is about.
const TEST_DESCRIPTION: &str = "\
Package: testpkg
Version: 0.1.0
Title: A Test Package
Description: Fixture data for arity's own tests.
License: MIT + file LICENSE
Authors@R: person(\"Test\", \"User\", email = \"test@example.com\", role = c(\"aut\", \"cre\"))
";

/// Rule ids reported for the file named `file_name` in `result`.
fn rules_for<'a>(result: &'a LintResult, file_name: &str) -> Vec<&'a str> {
    result
        .reports
        .iter()
        .find(|r| r.path.file_name().and_then(|n| n.to_str()) == Some(file_name))
        .map(|r| r.diagnostics.iter().map(|d| d.rule).collect())
        .unwrap_or_default()
}

#[test]
fn lint_reports_clean_status_for_parseable_files() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("ok.R");
    std::fs::write(&path, "x <- 1\nprint(x)\n").expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert_eq!(result.checked_files, 1);
    assert_eq!(result.total_findings, 0);
    assert_eq!(result.reports.len(), 1);
    assert_eq!(result.reports[0].status, LintStatus::Clean);
    assert!(result.reports[0].source.is_none());
}

#[test]
fn lint_skips_non_utf8_file_and_continues() {
    // A single ISO-8859 source in a directory must not abort the whole run:
    // skip-and-record it, and still lint the valid sibling.
    let dir = tempdir().expect("failed to create temp dir");
    let good = dir.path().join("good.R");
    std::fs::write(&good, "x <- 1\nprint(x)\n").expect("failed to write file");
    let bad = dir.path().join("bad.R");
    // 0xFF is not valid UTF-8; wrap it in otherwise-R-looking bytes.
    std::fs::write(&bad, b"x <- \"\xff\"\n").expect("failed to write file");

    let result =
        check_paths(std::slice::from_ref(&dir.path().to_path_buf())).expect("lint should succeed");

    assert_eq!(result.checked_files, 1);
    assert_eq!(result.reports.len(), 1);
    assert_eq!(result.reports[0].status, LintStatus::Clean);
    assert_eq!(result.skipped, vec![bad]);
}

#[test]
fn lint_flags_duplicate_formal() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("dup.R");
    std::fs::write(&path, "f <- function(x, x) x\nf(1, 2)\n").expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    let report = &result.reports[0];
    assert!(matches!(report.status, LintStatus::Findings { count: 1 }));
    assert_eq!(report.diagnostics[0].rule, "duplicate-formal");
    assert_eq!(
        report.source.as_deref(),
        Some("f <- function(x, x) x\nf(1, 2)\n")
    );
}

#[test]
fn lint_flags_unused_binding() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("unused.R");
    std::fs::write(&path, "x <- 1\nprint(2)\n").expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    let diags: Vec<&str> = result.reports[0]
        .diagnostics
        .iter()
        .map(|d| d.rule)
        .collect();
    assert!(diags.contains(&"unused-binding"));
}

#[test]
fn interpolation_and_literal_get_count_as_binding_reads() {
    let findings = diagnostics(
        "missing <- \"WT-KO\"\n\
         glue::glue(\"Missing entries: {missing}\")\n\
         detail <- \"extra\"\n\
         cli::cli_inform(c(\"Detail: {detail}\"))\n\
         indirect <- 1\n\
         get(\"indirect\")\n",
    );
    assert!(
        findings.iter().all(|d| d.rule != "unused-binding"),
        "got: {findings:?}"
    );
}

#[test]
fn declared_dynamic_get_marks_only_the_named_binding_used() {
    let source = r#"f <- function(kind) {
  geom_foo <- function() 42
  unrelated <- 1
  get(
    # arity-read geom_foo
    paste0("geom_", kind)
  )()
}
f("foo")
"#;
    let unused = |source| {
        diagnostics(source)
            .into_iter()
            .filter(|finding| finding.rule == "unused-binding")
            .map(|finding| finding.message.body)
            .collect::<Vec<_>>()
    };
    assert_eq!(unused(source).len(), 1);
    assert!(unused(source)[0].contains("unrelated"));
    assert_eq!(
        unused(&source.replace("# arity-read geom_foo", "")).len(),
        2
    );
}

#[test]
fn declared_dynamic_get_respects_scope_and_call_shape() {
    let lookup = "get(\n# arity-read helper\nkey\n)";
    for call in [
        lookup.replace("key", "key, new.env()"),
        lookup.replace("key", "en = new.env(), x = key"),
        lookup.replace("key", "key, inherits = FALSE"),
        lookup.replace("key", "key, ..."),
        lookup.replace("key", "key,"),
        lookup.replace("key", "\"different\""),
        lookup.replace("helper", "helper extra"),
        format!("quote({lookup})"),
        format!("key |> {lookup}"),
        format!("get <- identity\n{lookup}"),
    ] {
        let source = format!("helper <- 1\nkey <- \"helper\"\n{call}\n");
        assert!(
            diagnostics(&source)
                .iter()
                .any(|d| d.rule == "unused-binding" && d.message.body.contains("helper")),
            "{source}"
        );
    }
    let before_definition = format!("key <- \"helper\"\n{lookup}\nhelper <- 1\n");
    assert!(
        diagnostics(&before_definition)
            .iter()
            .any(|d| d.rule == "unused-binding")
    );
}

#[test]
fn declared_dynamic_get_survives_formatting_and_reads_package_siblings() {
    let source = "key <- 'helper'\nbase::get( # arity-read helper\n# arity-read `other helper`\nmode = 'function', x = key)()\n";
    let formatted = arity_formatter::formatter::format_node(
        &arity::parser::parse(source).cst,
        Default::default(),
        source,
    )
    .unwrap();
    let result = lint_package_files(
        "",
        &[
            (
                "a.R",
                "helper <- function() 1\n`other helper` <- function() 2\n",
            ),
            ("b.R", &formatted),
        ],
        &LintConfig::default(),
    );
    assert!(!rules_for(&result, "a.R").contains(&"unused-binding"));
    assert!(!rules_for(&result, "b.R").contains(&"undefined-symbol"));
}

#[test]
fn declared_dynamic_get_reads_sourced_bindings() {
    let dir = tempdir().unwrap();
    let helper = dir.path().join("helper.R");
    let caller = dir.path().join("caller.R");
    std::fs::write(&helper, "helper <- function() 1\n").unwrap();
    std::fs::write(
        &caller,
        "source('helper.R')\nkey <- 'helper'\nget(\n# arity-read helper\nkey\n)()\n",
    )
    .unwrap();
    let result = check_paths(&[helper, caller]).unwrap();
    assert!(!rules_for(&result, "helper.R").contains(&"unused-binding"));
}

#[test]
fn interpolation_candidates_never_become_undefined_symbols() {
    let findings = diagnostics("glue::glue(\"Value: {not_in_scope}\")\n");
    assert!(
        findings.iter().all(|d| d.rule != "undefined-symbol"),
        "got: {findings:?}"
    );
}

#[test]
fn interpolation_marks_a_package_sibling_binding_used() {
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), "label <- \"value\"\n").unwrap();
    std::fs::write(r_dir.join("b.R"), "glue::glue(\"Label: {label}\")\n").unwrap();

    let result =
        check_paths(std::slice::from_ref(&dir.path().to_path_buf())).expect("lint should succeed");
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-binding"),
        "reports: {:?}",
        result.reports
    );
}

#[test]
fn roxygen_eval_reads_package_bindings() {
    let result = lint_package_files(
        "export(topic)\n",
        &[
            (
                "helpers.R",
                "doc <- function() \"@param x Input.\"\nqualified_doc <- function() \"More.\"\n",
            ),
            (
                "topic.R",
                concat!(
                    "local_doc <- function() \"Details.\"\n",
                    "unused <- function() \"Unused.\"\n",
                    "shadowed <- function() \"Shadowed.\"\n",
                    "#' Topic\n",
                    "#' @eval doc()\n",
                    "#' @eval testpkg:::qualified_doc()\n",
                    "#' @eval unused(\n",
                    "#' @eval {\n",
                    "#'   shadowed <- local_doc()\n",
                    "#'   shadowed\n",
                    "#' }\n",
                    "#' @examples unused()\n",
                    "topic <- function(x) x\n",
                ),
            ),
        ],
        &LintConfig {
            select: Some(vec!["unused-binding".into()]),
            ..LintConfig::default()
        },
    );
    assert!(!rules_for(&result, "helpers.R").contains(&"unused-binding"));
    let report = result
        .reports
        .iter()
        .find(|report| report.path.ends_with("topic.R"))
        .unwrap();
    assert_eq!(report.diagnostics.len(), 2, "{report:?}");
    assert!(
        report
            .diagnostics
            .iter()
            .any(|diag| diag.message.body.contains("`unused`"))
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|diag| diag.message.body.contains("`shadowed`"))
    );
}

#[test]
fn super_assignment_is_not_unused() {
    // `done <<- TRUE` mutates the enclosing `done` (read via `if (done)`), so it
    // is a stateful write, not a dead local. A super-assignment must never flag
    // as an unused binding.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("super.R");
    std::fs::write(
        &path,
        "make <- function() {\n  done <- FALSE\n  function() {\n    if (done) return(NULL)\n    done <<- TRUE\n  }\n}\nmake()\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "super.R").contains(&"unused-binding"),
        "super.R: {:?}",
        rules_for(&result, "super.R")
    );
}

#[test]
fn infix_operator_uses_are_not_unused() {
    // User-defined opaque and normally-transparent infix operators both read
    // their definitions, so neither binding may flag as unused.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("op.R");
    std::fs::write(
        &path,
        "`%||%` <- function(x, y) if (is.null(x)) y else x\n\
         `%>%` <- function(x, f) f(x)\n\
         z <- 1 %||% 2\n\
         w <- 1 %>% abs\n\
         print(z + w)\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "op.R").contains(&"unused-binding"),
        "op.R: {:?}",
        rules_for(&result, "op.R")
    );
}

#[test]
fn replacement_function_calls_use_the_replacement_binding() {
    let src = "`foo<-` <- function(x, value) value\n\
               x <- 0\n\
               foo(x) <- 42\n\
               print(x)\n";
    let findings = diagnostics(src);
    assert!(
        findings
            .iter()
            .all(|d| d.rule != "unused-binding" && d.rule != "undefined-symbol"),
        "got: {findings:?}"
    );
}

#[test]
fn require_namespace_reads_a_variable_argument() {
    let src = "pkg <- \"stats\"\nrequireNamespace(pkg, quietly = TRUE)\n";
    let findings = diagnostics(src);
    assert!(
        findings.iter().all(|d| d.rule != "unused-binding"),
        "got: {findings:?}"
    );
}

#[test]
fn walrus_outside_a_subscript_binds_nothing() {
    // R parses `a := b` as a call to `` `:=` ``, a function base R does not
    // define — it never binds. rlang's dynamic-dots name injection
    // (`list2("{name}" := value)`) is the common shape, and the target there is
    // a string, not even an identifier.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("walrus.R");
    std::fs::write(
        &path,
        "list2 <- function(...) list(...)\n\
         f <- function(name) {\n  list2(\"{name}\" := \"none\")\n}\nf(\"a\")\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    let rules = rules_for(&result, "walrus.R");
    // Masked, not merely un-bound: recording the target as a plain read would
    // trade the false unused-binding for a false undefined-symbol.
    assert!(
        !rules.contains(&"unused-binding") && !rules.contains(&"undefined-symbol"),
        "walrus.R: {rules:?}"
    );
}

#[test]
fn reassigned_binding_read_after_each_assignment_is_not_unused() {
    // A name assigned twice in one scope, with a read after each assignment, is
    // used both times. The later binding's read must resolve to it, not to the
    // first binding — otherwise the reassignment is a false unused-binding.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("reassign.R");
    std::fs::write(
        &path,
        "f <- function() {\n  fit <- one()\n  use(fit)\n  fit <- two()\n  use(fit)\n}\nf()\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "reassign.R").contains(&"unused-binding"),
        "reassign.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn for_body_binding_read_after_loop_is_not_unused() {
    // A `for`-body assignment read after the loop leaks into the enclosing
    // frame (R has no loop scope), so it must not be flagged unused.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("forbody.R");
    std::fs::write(&path, "xs <- 1:3\nfor (i in xs) last <- i\nprint(last)\n")
        .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "forbody.R").contains(&"unused-binding"),
        "forbody.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn default_arg_reads_body_local_binding() {
    // A parameter default is a promise evaluated in the function's own frame, so
    // `upper = hmax` reads the body-local `hmax` assigned later. `hmax` is used.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("default.R");
    std::fs::write(
        &path,
        "f <- function(x, upper = hmax) {\n  hmax <- sqrt(x)\n  upper\n}\nf(4)\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "default.R").contains(&"unused-binding"),
        "default.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn on_exit_reads_later_assigned_local() {
    // `on.exit(par(oldpar))` runs at function exit and reads `oldpar` assigned on
    // the next line, so `oldpar` is used.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("onexit.R");
    std::fs::write(
        &path,
        "f <- function() {\n  on.exit(par(oldpar))\n  oldpar <- par(pty = \"s\")\n  plot(1)\n}\nf()\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "onexit.R").contains(&"unused-binding"),
        "onexit.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn next_method_uses_reassigned_formal() {
    // `NextMethod()` dispatches to the next method with the current frame values
    // of the formals, so the reassigned formal `x <- M` (and `M`) are used.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("nextmethod.R");
    std::fs::write(
        &path,
        "print.foo <- function(x, ...) {\n  M <- cbind(x)\n  x <- M\n  NextMethod(\"print\")\n}\nregisterS3method(\"print\", \"foo\", print.foo)\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "nextmethod.R").contains(&"unused-binding"),
        "nextmethod.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn expression_body_binding_not_unused() {
    // An assignment inside `expression({ ... })` is captured unevaluated, so the
    // inner `n <-` is not a local binding and must not be flagged unused.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("expr.R");
    std::fs::write(
        &path,
        "f <- function() {\n  e <- expression({ n <- rep(1, nobs) })\n  e\n}\nf()\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "expr.R").contains(&"unused-binding"),
        "expr.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn genuine_unused_local_still_flagged_beside_default_arg() {
    // The promise relaxation is scoped, not global: a genuinely dead local in a
    // function that also has a param default is still flagged.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("mixed.R");
    std::fs::write(
        &path,
        "f <- function(x, upper = hmax) {\n  hmax <- sqrt(x)\n  dead <- 1\n  upper\n}\nf(4)\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        rules_for(&result, "mixed.R").contains(&"unused-binding"),
        "mixed.R should still flag `dead`: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn s3method_registration_is_not_unused() {
    // S3 methods registered via `S3method(generic, class)` are public API; the
    // bound `generic.class` function must not be flagged unused even though
    // nothing in the package reads it directly.
    let result = lint_package(
        "S3method(coef, SLOPE)\n",
        "coef.SLOPE <- function(object, ...) object$coefficients\n",
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-binding"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn unregistered_s3_method_is_not_unused() {
    // Dispatch reaches a method defined in the namespace whether or not
    // `S3method()` registers it, so an *unregistered* `generic.class` is live
    // code. Confirmed against R: with `` `$.cls` `` defined and no NAMESPACE
    // entry at all, `x$foo` dispatches to it.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("dispatch.R");
    std::fs::write(
        &path,
        "x <- structure(list(), class = \"cls\")\n`$.cls` <- function(self, arg) \"dispatched\"\nprint(x$foo)\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "dispatch.R").contains(&"unused-binding"),
        "dispatch.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn unregistered_s3_method_in_a_package_is_not_unused() {
    // The same holds *with* a project: NAMESPACE is authoritative for "is this
    // public", not for "is this reachable". An internal method registered
    // nowhere is still dispatched to from inside the package.
    let result = lint_package("", "print.foo <- function(x, ...) invisible(x)\n");
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-binding"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn local_s3_method_is_not_unused() {
    // Dispatch searches the frame the generic was called from, so a method
    // defined inside a function body is reachable there too (confirmed against
    // R). Same data-loss risk, same exemption.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("local.R");
    std::fs::write(
        &path,
        "f <- function() {\n  print.myclass <- function(x, ...) cat(\"hi\\n\")\n  print(structure(list(), class = \"myclass\"))\n}\nf()\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "local.R").contains(&"unused-binding"),
        "local.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn dotted_non_function_binding_is_still_unused() {
    // The exemption is for *methods*: only a function-valued binding can be
    // dispatched to, so a dotted constant is reported as before.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("konst.R");
    std::fs::write(&path, "my.const <- 1\nprint(2)\n").expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        rules_for(&result, "konst.R").contains(&"unused-binding"),
        "konst.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn undotted_dead_function_is_still_unused() {
    // No dot, no dispatch: a plain dead helper keeps its finding and its fix.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("dead.R");
    std::fs::write(&path, "helper <- function() 1\nprint(2)\n").expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        rules_for(&result, "dead.R").contains(&"unused-binding"),
        "dead.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn named_subscript_argument_is_not_a_binding() {
    // `drop = FALSE` inside `[` is a named argument to the subset operator, not
    // a local assignment — it must not be reported as an unused binding.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("subset.R");
    std::fs::write(&path, "f <- function(x, i) x[i, , drop = FALSE]\nf(1, 2)\n")
        .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "subset.R").contains(&"unused-binding"),
        "subset.R: {:?}",
        result.reports[0].diagnostics,
    );
}

#[test]
fn package_resolves_bindings_across_files() {
    // A package shares one namespace across R/*.R: `foo` defined in a.R both
    // resolves from b.R (no undefined-symbol) and counts as used (no
    // unused-binding in a.R).
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), "foo <- function() 1\n").unwrap();
    std::fs::write(r_dir.join("b.R"), "foo()\n").unwrap();

    let result =
        check_paths(std::slice::from_ref(&dir.path().to_path_buf())).expect("lint should succeed");

    assert_eq!(result.total_findings, 0, "reports: {:?}", result.reports);
    assert!(rules_for(&result, "a.R").is_empty());
    assert!(rules_for(&result, "b.R").is_empty());
}

#[test]
fn undefined_symbol_suppresses_package_local_defused_arguments() {
    let result = lint_pkg_with_test(
        "euler <- function(data, by) {\n  by <- substitute(by)\n  list(data, by)\n}\n",
        "dat <- data.frame(value = 1)\neuler(dat, by = list(sex, age))\n",
        IndexedProvider::empty(),
    );

    let messages: Vec<&str> = result
        .reports
        .iter()
        .flat_map(|report| &report.diagnostics)
        .filter(|diagnostic| diagnostic.rule == "undefined-symbol")
        .map(|diagnostic| diagnostic.message.body.as_str())
        .collect();
    assert!(
        messages.is_empty(),
        "defused names were flagged: {messages:?}"
    );
}

#[test]
fn undefined_symbol_propagates_package_local_defusal_through_wrappers() {
    let result = lint_pkg_with_test(
        "inner <- function(x) substitute(x)\nouter <- function(x) inner(x)\n",
        "outer(column_name)\n",
        IndexedProvider::empty(),
    );

    let messages: Vec<&str> = result
        .reports
        .iter()
        .flat_map(|report| &report.diagnostics)
        .filter(|diagnostic| diagnostic.rule == "undefined-symbol")
        .map(|diagnostic| diagnostic.message.body.as_str())
        .collect();
    assert!(
        messages.is_empty(),
        "forwarded defusal was flagged: {messages:?}"
    );
}

#[test]
fn undefined_symbol_keeps_package_local_eager_arguments() {
    let result = lint_pkg_with_test(
        "add_one <- function(x) x + 1\n",
        "add_one(misspelled_name)\n",
        IndexedProvider::empty(),
    );

    let messages: Vec<&str> = result
        .reports
        .iter()
        .flat_map(|report| &report.diagnostics)
        .filter(|diagnostic| diagnostic.rule == "undefined-symbol")
        .map(|diagnostic| diagnostic.message.body.as_str())
        .collect();
    assert_eq!(
        messages.len(),
        1,
        "expected the eager argument finding: {messages:?}"
    );
    assert!(messages[0].contains("misspelled_name"));
}

#[test]
fn undefined_symbol_suppresses_unclassified_package_local_arguments() {
    let result = lint_pkg_with_test(
        "forward <- function(x) external_helper(x)\n",
        "forward(maybe_symbolic)\n",
        IndexedProvider::empty(),
    );

    let messages: Vec<&str> = result
        .reports
        .iter()
        .flat_map(|report| &report.diagnostics)
        .filter(|diagnostic| diagnostic.rule == "undefined-symbol")
        .map(|diagnostic| diagnostic.message.body.as_str())
        .collect();
    assert!(
        messages
            .iter()
            .all(|message| !message.contains("maybe_symbolic")),
        "unclassified promise behavior was flagged: {messages:?}"
    );
}

#[test]
fn undefined_symbol_suppresses_conditionally_forced_package_local_arguments() {
    let result = lint_pkg_with_test(
        "maybe <- function(x, use) {\n  if (use) x else 1\n}\n",
        "maybe(symbolic_when_unused, FALSE)\n",
        IndexedProvider::empty(),
    );

    let messages: Vec<&str> = result
        .reports
        .iter()
        .flat_map(|report| &report.diagnostics)
        .filter(|diagnostic| diagnostic.rule == "undefined-symbol")
        .map(|diagnostic| diagnostic.message.body.as_str())
        .collect();
    assert!(
        messages
            .iter()
            .all(|message| !message.contains("symbolic_when_unused")),
        "conditionally forced promise was flagged: {messages:?}"
    );
}

#[test]
fn undefined_symbol_suppresses_brace_free_conditional_package_local_arguments() {
    // `if (use) x else 1` skips `x` exactly like the braced form does; the
    // missing braces must not make the formal look unconditionally forced.
    let result = lint_pkg_with_test(
        "maybe <- function(x, use) if (use) x else 1\nguard <- function(x, ok) ok || x\n",
        "maybe(symbolic_when_unused, FALSE)\nguard(symbolic_guard, TRUE)\n",
        IndexedProvider::empty(),
    );

    let messages: Vec<&str> = result
        .reports
        .iter()
        .flat_map(|report| &report.diagnostics)
        .filter(|diagnostic| diagnostic.rule == "undefined-symbol")
        .map(|diagnostic| diagnostic.message.body.as_str())
        .collect();
    assert!(
        messages.iter().all(|message| !message.contains("symbolic")),
        "a bypassable use proved eagerness: {messages:?}"
    );
}

#[test]
fn undefined_symbol_suppresses_conditionally_forwarded_package_local_arguments() {
    // The forward reaches an eager formal, but the call that would force it is
    // guarded, so the outer formal is not proven eager.
    let result = lint_pkg_with_test(
        "inner <- function(y) y + 1\nouter <- function(x, use) {\n  if (use) inner(x) else 0\n}\n",
        "outer(symbolic_when_unused, FALSE)\n",
        IndexedProvider::empty(),
    );

    let messages: Vec<&str> = result
        .reports
        .iter()
        .flat_map(|report| &report.diagnostics)
        .filter(|diagnostic| diagnostic.rule == "undefined-symbol")
        .map(|diagnostic| diagnostic.message.body.as_str())
        .collect();
    assert!(
        messages
            .iter()
            .all(|message| !message.contains("symbolic_when_unused")),
        "a guarded forward proved eagerness: {messages:?}"
    );
}

#[test]
fn undefined_symbol_suppresses_package_local_default_value_arguments() {
    // `b = a` forces `a` only when `b` itself is forced, which the summary
    // does not track.
    let result = lint_pkg_with_test(
        "defaulted <- function(a, b = a) 0\n",
        "defaulted(symbolic_default)\n",
        IndexedProvider::empty(),
    );

    let messages: Vec<&str> = result
        .reports
        .iter()
        .flat_map(|report| &report.diagnostics)
        .filter(|diagnostic| diagnostic.rule == "undefined-symbol")
        .map(|diagnostic| diagnostic.message.body.as_str())
        .collect();
    assert!(
        messages
            .iter()
            .all(|message| !message.contains("symbolic_default")),
        "a default-value use proved eagerness: {messages:?}"
    );
}

#[test]
fn undefined_symbol_suppresses_arguments_of_a_local_shadow() {
    let result = lint_pkg_with_test(
        "evaluate <- function(x) x + 1\n",
        "evaluate <- function(x) substitute(x)\nevaluate(symbolic_local)\n",
        IndexedProvider::empty(),
    );

    let messages: Vec<&str> = result
        .reports
        .iter()
        .flat_map(|report| &report.diagnostics)
        .filter(|diagnostic| diagnostic.rule == "undefined-symbol")
        .map(|diagnostic| diagnostic.message.body.as_str())
        .collect();
    assert!(
        messages
            .iter()
            .all(|message| !message.contains("symbolic_local")),
        "a test-local defuser shadow was treated as the package function: {messages:?}"
    );
}

#[test]
fn package_sources_resolve_the_implicit_package_name() {
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), "print(.packageName)\n").unwrap();

    let result =
        check_paths(std::slice::from_ref(&dir.path().to_path_buf())).expect("lint should succeed");
    assert_eq!(result.total_findings, 0, "reports: {:?}", result.reports);
}

#[test]
fn excluded_generated_file_still_contributes_bindings() {
    // `cpp11.R` is in the default exclude set, so it is never linted. But it
    // defines the R wrappers (`native_fn`) that hand-written siblings call, so
    // its top-level bindings must still enter the package namespace — otherwise
    // every caller is a false `undefined-symbol`. (The exclude only suppresses
    // findings *in* the generated file, not its contribution to scope.)
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(
        r_dir.join("cpp11.R"),
        "native_fn <- function(x) .Call(`_testpkg_native_fn`, x)\n",
    )
    .unwrap();
    std::fs::write(
        r_dir.join("use.R"),
        "wrap <- function(x) native_fn(x)\nwrap(1)\n",
    )
    .unwrap();

    // Exercise the real default exclude set (as the CLI builds it), which
    // `check_paths`/`check_paths_with_config` skip (they exclude nothing).
    let patterns: Vec<String> = DEFAULT_EXCLUDE.iter().map(|p| p.to_string()).collect();
    let exclude = ExcludeFilter::new(dir.path(), &patterns).expect("valid exclude patterns");
    let result = check_paths_with_index(
        std::slice::from_ref(&dir.path().to_path_buf()),
        &LintConfig::default(),
        &exclude,
        IndexedProvider::empty(),
    )
    .expect("lint should succeed");

    // The generated file is excluded from linting entirely.
    assert!(
        !result
            .reports
            .iter()
            .any(|r| r.path.file_name().and_then(|n| n.to_str()) == Some("cpp11.R")),
        "cpp11.R should be excluded from linting: {:?}",
        result.reports
    );
    // ...but the call to its wrapper resolves, so no false undefined-symbol.
    assert!(
        !rules_for(&result, "use.R").contains(&"undefined-symbol"),
        "use.R: {:?}",
        rules_for(&result, "use.R")
    );
}

/// Build a package on disk with a `tests/testthat/` test file and lint it,
/// returning the result. `r_file` is written to `R/foo.R`, `test_file` to
/// `tests/testthat/test-foo.R`.
fn lint_pkg_with_test(r_file: &str, test_file: &str, indexed: IndexedProvider) -> LintResult {
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("foo.R"), r_file).unwrap();
    let tt = dir.path().join("tests").join("testthat");
    std::fs::create_dir_all(&tt).unwrap();
    std::fs::write(tt.join("test-foo.R"), test_file).unwrap();

    let patterns: Vec<String> = DEFAULT_EXCLUDE.iter().map(|p| p.to_string()).collect();
    let exclude = ExcludeFilter::new(dir.path(), &patterns).expect("valid exclude patterns");
    check_paths_with_index(
        std::slice::from_ref(&dir.path().to_path_buf()),
        &LintConfig::default(),
        &exclude,
        indexed,
    )
    .expect("lint should succeed")
}

#[test]
fn testthat_verbs_resolve_in_test_files() {
    // testthat attaches itself before sourcing `tests/testthat/` files, so their
    // `test_that`/`expect_*` calls must resolve without an explicit
    // `library(testthat)`. With testthat indexed, a genuine typo is still flagged.
    let indexed =
        IndexedProvider::from_indices([indexed_pkg("testthat", &["test_that", "expect_equal"])]);
    let result = lint_pkg_with_test(
        "foo <- function() 1\n",
        "test_that(\"foo works\", {\n  expect_equal(foo(), 1)\n  bogus_undefined_fn()\n})\n",
        indexed,
    );

    let undefined: Vec<&str> = result
        .reports
        .iter()
        .find(|r| r.path.file_name().and_then(|n| n.to_str()) == Some("test-foo.R"))
        .map(|r| {
            r.diagnostics
                .iter()
                .filter(|d| d.rule == "undefined-symbol")
                .map(|d| d.message.body.as_str())
                .collect()
        })
        .unwrap_or_default();

    assert_eq!(
        undefined.len(),
        1,
        "expected only the typo, got {undefined:?}"
    );
    assert!(
        undefined[0].contains("bogus_undefined_fn"),
        "unexpected finding: {undefined:?}"
    );
}

#[test]
fn testthat_attach_is_scoped_to_test_files() {
    // The implicit testthat attach must not leak into ordinary package sources:
    // testthat unindexed (empty index) gate-suppresses the *test* file, but a
    // genuine unknown symbol in `R/foo.R` is still flagged.
    let result = lint_pkg_with_test(
        "foo <- function() bogus_in_r()\n",
        "test_that(\"x\", expect_equal(1, 1))\n",
        IndexedProvider::empty(),
    );

    assert!(
        !rules_for(&result, "test-foo.R").contains(&"undefined-symbol"),
        "test file should not flag testthat verbs: {:?}",
        rules_for(&result, "test-foo.R")
    );
    assert!(
        rules_for(&result, "foo.R").contains(&"undefined-symbol"),
        "R/ source should still flag unknown symbols: {:?}",
        rules_for(&result, "foo.R")
    );
}

#[test]
fn source_closure_resolves_bindings_across_scripts() {
    // a.R sources helpers.R, so `greet` resolves there, and helpers.R's `greet`
    // is used (not flagged unused).
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("a.R"), "source(\"helpers.R\")\ngreet()\n").unwrap();
    std::fs::write(dir.path().join("helpers.R"), "greet <- function() \"hi\"\n").unwrap();

    let result =
        check_paths(std::slice::from_ref(&dir.path().to_path_buf())).expect("lint should succeed");

    assert!(
        !rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
    assert!(
        !rules_for(&result, "helpers.R").contains(&"unused-binding"),
        "helpers.R: {:?}",
        rules_for(&result, "helpers.R")
    );
}

#[test]
fn dynamic_source_suppresses_undefined_symbol() {
    // A `source()` we can't resolve statically could define anything, so we must
    // not flag otherwise-unresolved names in that file.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("a.R");
    std::fs::write(&path, "source(paste0(d, \".R\"))\nmystery()\n").unwrap();

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");

    assert!(
        !rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn shadowed_builtin_flags_call_of_shadowed_name() {
    // The footgun the rule targets: `c` is bound to a *function* that shadows
    // base `c`, then `c(2, 3)` calls the local instead of base. Fire.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("call.R");
    std::fs::write(
        &path,
        "f <- function() {\n  c <- function(x, y) x\n  c(2, 3)\n}\nf()\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        rules_for(&result, "call.R").contains(&"shadowed-builtin"),
        "call.R: {:?}",
        rules_for(&result, "call.R")
    );
}

#[test]
fn shadowed_builtin_ignores_value_binding_shadow() {
    // The dominant tidyverse idiom: `names <- names(data)` binds a *value*, then
    // `names(data)` is called again. R's call-position lookup skips the
    // non-function local and reaches base `names`, so there is no hazard. The
    // rule must stay silent (verified against R; this was a false positive on
    // tidyr).
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("valbind.R");
    std::fs::write(
        &path,
        "f <- function(data) {\n  names <- names(data)\n  names(data)\n}\nf(x)\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "valbind.R").contains(&"shadowed-builtin"),
        "value binding should not trigger shadowed-builtin: {:?}",
        rules_for(&result, "valbind.R")
    );
}

#[test]
fn shadowed_builtin_ignores_default_package_datasets() {
    let findings = diagnostics("sleep <- function(n) n\nsleep(1)\n");
    assert!(
        findings.iter().all(|d| d.rule != "shadowed-builtin"),
        "got: {findings:?}"
    );
}

#[test]
fn shadowed_builtin_ignores_value_use_of_shadowed_name() {
    // `beta` shadows base `beta`, but is only ever indexed as a value
    // (`beta[[i]]`), never called — there's no "I meant base::beta()" hazard, so
    // the rule must stay silent.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("value.R");
    std::fs::write(
        &path,
        "interp <- function(beta) {\n  beta[[1]] + beta[[2]]\n}\ninterp(x)\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "value.R").contains(&"shadowed-builtin"),
        "value use should not trigger shadowed-builtin: {:?}",
        rules_for(&result, "value.R")
    );
}

#[test]
fn shadowed_builtin_ignores_call_in_own_defining_rhs() {
    // `sign <- sign(x)` is idiomatic and safe: R evaluates the RHS `sign(x)`
    // before the local binding is live (and function lookup skips the
    // non-function local anyway). The call is part of the *defining assignment*,
    // not a "later" call, so the rule must stay silent.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("selfrhs.R");
    std::fs::write(
        &path,
        "f <- function(x) {\n  sign <- sign(x)\n  x * sign\n}\nf(1)\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "selfrhs.R").contains(&"shadowed-builtin"),
        "defining RHS call should not trigger shadowed-builtin: {:?}",
        rules_for(&result, "selfrhs.R")
    );
}

#[test]
fn shadowed_builtin_ignores_parameters() {
    // A parameter named after a base function (`transform = identity`, then
    // `transform(x)`) is idiomatic: it's the intended target of the call, and R's
    // function-vs-value lookup resolves same-named calls correctly. The rule only
    // targets local `<-` shadowing, so a parameter must not trigger it.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("param.R");
    std::fs::write(
        &path,
        "f <- function(x, transform = identity) {\n  transform(x)\n}\nf(1)\n",
    )
    .expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(
        !rules_for(&result, "param.R").contains(&"shadowed-builtin"),
        "parameter should not trigger shadowed-builtin: {:?}",
        rules_for(&result, "param.R")
    );
}

/// Write a minimal package (DESCRIPTION + NAMESPACE + R/a.R) and lint it.
fn lint_package(namespace: &str, a_r: &str) -> LintResult {
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::write(dir.path().join("NAMESPACE"), namespace).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), a_r).unwrap();
    check_paths(std::slice::from_ref(&dir.path().to_path_buf())).expect("lint should succeed")
}

#[test]
fn namespace_export_is_not_unused() {
    // `foo` is exported, so it's public API — not an unused binding even though
    // nothing in the package reads it.
    let result = lint_package("export(foo)\n", "foo <- function() 1\n");
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-binding"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn backtick_quoted_namespace_export_is_not_unused() {
    // A non-syntactic name can only be *bound* backtick-quoted, but NAMESPACE
    // stores it bare. The two spellings must still meet.
    let result = lint_package(
        "export(\"names2<-\")\n",
        "`names2<-` <- function(x, value) x\n",
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-binding"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn backtick_quoted_s3_method_is_not_unused() {
    // `S3method("[", cls)` registers `[.cls`, which is reachable only by
    // dispatch and can only be bound backtick-quoted.
    let result = lint_package("S3method(\"[\",cls)\n", "`[.cls` <- function(x, i) x\n");
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-binding"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn sibling_read_matches_across_backtick_spelling() {
    // Backticking is a spelling of the *same* name, so a sibling's read counts
    // whichever side wears the backticks.
    let result = lint_package_files(
        "export(nothing)\n",
        &[
            (
                "a.R",
                "`helper_bt` <- function(x) x\n\nplain_helper <- function(x) x\n",
            ),
            (
                "b.R",
                "caller <- function() {\n  helper_bt(1)\n  `plain_helper`(2)\n}\n",
            ),
        ],
        &LintConfig::default(),
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-binding"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

// ---------------------------------------------------------------------------
// unused-function
// ---------------------------------------------------------------------------

/// Write a minimal package (DESCRIPTION + NAMESPACE + `R/<name>` per entry) and
/// lint it under `config`.
fn lint_package_files(namespace: &str, files: &[(&str, &str)], config: &LintConfig) -> LintResult {
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::write(dir.path().join("NAMESPACE"), namespace).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    for (name, src) in files {
        std::fs::write(r_dir.join(name), src).unwrap();
    }
    check_paths_with_config(std::slice::from_ref(&dir.path().to_path_buf()), config)
        .expect("lint should succeed")
}

/// `unused-function` is default-off, so every test must select it explicitly.
fn unused_function_only() -> LintConfig {
    LintConfig {
        select: Some(vec!["unused-function".to_string()]),
        ..LintConfig::default()
    }
}

#[test]
fn unused_function_flags_export_no_one_calls() {
    let result = lint_package_files(
        "export(foo)\n",
        &[("a.R", "foo <- function() 1\n")],
        &unused_function_only(),
    );
    assert!(
        rules_for(&result, "a.R").contains(&"unused-function"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn unused_function_is_disabled_by_default() {
    let result = lint_package_files(
        "export(foo)\n",
        &[("a.R", "foo <- function() 1\n")],
        &LintConfig::default(),
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-function"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn unused_function_skips_export_called_by_a_sibling() {
    let result = lint_package_files(
        "export(foo)\n",
        &[
            ("a.R", "foo <- function() 1\n"),
            ("b.R", "bar <- function() foo()\n"),
        ],
        &unused_function_only(),
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-function"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn unused_function_skips_export_called_in_its_own_file() {
    let result = lint_package_files(
        "export(foo)\n",
        &[("a.R", "foo <- function() 1\nfoo()\n")],
        &unused_function_only(),
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-function"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn unused_function_skips_unexported_helper() {
    // A dead *private* helper is `unused-binding`'s finding, not this rule's —
    // the two must never both report the same binding.
    let result = lint_package_files(
        "",
        &[("a.R", "helper <- function() 1\n")],
        &unused_function_only(),
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-function"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn unused_function_and_unused_binding_never_both_report() {
    // Both rules on, over the whole matrix: exported dead function, private dead
    // function, exported dead constant. No binding may draw both findings.
    let result = lint_package_files(
        "export(pub)\nexport(konst)\n",
        &[(
            "a.R",
            "pub <- function() 1\npriv <- function() 2\nkonst <- 3\n",
        )],
        &LintConfig {
            select: Some(vec![
                "unused-function".to_string(),
                "unused-binding".to_string(),
            ]),
            ..LintConfig::default()
        },
    );
    let report = result
        .reports
        .iter()
        .find(|r| r.path.file_name().and_then(|n| n.to_str()) == Some("a.R"))
        .expect("a.R report");
    let at = |offset: u32| -> Vec<&str> {
        report
            .diagnostics
            .iter()
            .filter(|d| u32::from(d.range.start()) == offset)
            .map(|d| d.rule)
            .collect()
    };
    // `pub` at 0 → exported dead function → unused-function only.
    assert_eq!(
        at(0),
        vec!["unused-function"],
        "all: {:?}",
        report.diagnostics
    );
    // `priv` at 20 → private dead function → unused-binding only.
    assert_eq!(
        at(20),
        vec!["unused-binding"],
        "all: {:?}",
        report.diagnostics
    );
    // `konst` → exported non-function → neither.
    assert_eq!(report.diagnostics.len(), 2, "all: {:?}", report.diagnostics);
}

#[test]
fn unused_function_skips_non_function_export() {
    let result = lint_package_files(
        "export(foo)\n",
        &[("a.R", "foo <- 1\n")],
        &unused_function_only(),
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-function"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn unused_function_skips_s3_method_registration() {
    // `S3method(print, foo)` puts `print.foo` in the namespace, but dispatch
    // reaches it — no direct call is expected, so it is not dead code.
    let result = lint_package_files(
        "S3method(print, foo)\n",
        &[("a.R", "print.foo <- function(x, ...) invisible(x)\n")],
        &unused_function_only(),
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-function"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn unused_function_skips_dotted_name_without_a_project() {
    // Single-file, arity can't reproduce roxygen2's `generic.class` split (it
    // needs the build-time generic set), so a dotted `@export` is withheld.
    let diags = check_document(
        Path::new("t.R"),
        "#' Print\n#' @export\nprint.foo <- function(x, ...) invisible(x)\n",
        &unused_function_only(),
    )
    .expect("lint should succeed");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn unused_function_withholds_unresolved_possible_method_in_a_project() {
    // An export does not prove that downstream dispatch cannot reach this name.
    let result = lint_package_files(
        "export(my.util)\n",
        &[("a.R", "my.util <- function() 1\n")],
        &unused_function_only(),
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-function"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn unused_function_flags_roxygen_export() {
    // No project needed: a roxygen `@export` on the block above the definition
    // is the same public-API declaration, visible single-file.
    let diags = check_document(
        Path::new("t.R"),
        "#' Add one\n#'\n#' @export\nadd_one <- function(x) x + 1\n",
        &unused_function_only(),
    )
    .expect("lint should succeed");
    assert_eq!(
        diags.iter().map(|d| d.rule).collect::<Vec<_>>(),
        vec!["unused-function"]
    );
}

#[test]
fn unused_function_skips_undocumented_function_without_project() {
    let diags = check_document(
        Path::new("t.R"),
        "helper <- function(x) x + 1\n",
        &unused_function_only(),
    )
    .expect("lint should succeed");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn unused_function_skips_local_closure() {
    // Only *top-level* definitions can be exported; a dead closure inside a body
    // stays `unused-binding`'s.
    let diags = check_document(
        Path::new("t.R"),
        "#' Outer\n#' @export\nouter <- function() {\n  helper <- function() 1\n  2\n}\nouter()\n",
        &unused_function_only(),
    )
    .expect("lint should succeed");
    assert!(diags.is_empty(), "{diags:?}");
}

#[test]
fn unused_function_reports_without_a_fix() {
    // Deleting public API is never a mechanical edit — report only.
    let diags = check_document(
        Path::new("t.R"),
        "#' Add one\n#' @export\nadd_one <- function(x) x + 1\n",
        &unused_function_only(),
    )
    .expect("lint should succeed");
    assert!(diags[0].fix.is_none(), "{:?}", diags[0]);
}

#[test]
fn self_qualified_internal_use_is_not_unused() {
    // A non-exported helper read only via `pkg:::helper()` in a sibling file
    // (here a test) is used cross-file, so it must not flag unused. Mirrors the
    // real-world `SLOPE:::randomProblem(...)` case.
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::write(dir.path().join("NAMESPACE"), "").unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), "helper <- function() 1\n").unwrap();
    let test_dir = dir.path().join("tests").join("testthat");
    std::fs::create_dir_all(&test_dir).unwrap();
    std::fs::write(test_dir.join("test-a.R"), "testpkg:::helper()\n").unwrap();

    let result =
        check_paths(std::slice::from_ref(&dir.path().to_path_buf())).expect("lint should succeed");
    assert!(
        !rules_for(&result, "a.R").contains(&"unused-binding"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn qualified_reads_from_outside_a_package_mark_only_that_package_used() {
    for entry_read in [
        "testpkg:::entry()",
        "testpkg:::entry",
        "`testpkg`:::`entry`()",
        "\"testpkg\":::entry()",
        "\"testpkg\":::\"entry\"()",
        "\"testpkg\":::\"entry\"",
        "function() testpkg:::entry()",
    ] {
        let dir = tempdir().unwrap();
        for (directory, package) in [("bundled", "testpkg"), ("other", "otherpkg")] {
            let root = dir.path().join(directory);
            std::fs::create_dir_all(root.join("R")).unwrap();
            std::fs::write(
                root.join("DESCRIPTION"),
                TEST_DESCRIPTION.replace("Package: testpkg", &format!("Package: {package}")),
            )
            .unwrap();
            std::fs::write(root.join("NAMESPACE"), "export(public)\n").unwrap();
            std::fs::write(
                root.join("R").join(format!("{package}.R")),
                "entry <- function() 1\npublic <- function() 2\nunused <- function() 3\n",
            )
            .unwrap();
        }
        std::fs::write(
            dir.path().join("runner.R"),
            format!("{entry_read}\ntestpkg::public()\nentry()\n"),
        )
        .unwrap();
        let config = LintConfig {
            select: Some(
                ["unused-binding", "unused-function", "undefined-symbol"]
                    .map(str::to_string)
                    .to_vec(),
            ),
            ..LintConfig::default()
        };
        let result = check_paths_with_config(&[dir.path().to_path_buf()], &config).unwrap();
        let unused_names = |file_name| {
            let report = result
                .reports
                .iter()
                .find(|report| report.path.file_name().unwrap() == file_name)
                .unwrap();
            let text = std::fs::read_to_string(&report.path).unwrap();
            report
                .diagnostics
                .iter()
                .map(|diagnostic| (diagnostic.rule, text[diagnostic.range].to_string()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            unused_names("testpkg.R"),
            [("unused-binding", "unused".to_string())],
            "caller: {entry_read}"
        );
        assert_eq!(
            unused_names("otherpkg.R"),
            [
                ("unused-binding", "entry".to_string()),
                ("unused-function", "public".to_string()),
                ("unused-binding", "unused".to_string()),
            ]
        );
        assert_eq!(rules_for(&result, "runner.R"), ["undefined-symbol"]);
    }
}

#[test]
fn qualified_reads_do_not_mark_unrelated_siblings_or_sourced_bindings_used() {
    let dir = tempdir().unwrap();
    let root = dir.path().join("package");
    std::fs::create_dir_all(root.join("R")).unwrap();
    std::fs::create_dir(root.join("tests")).unwrap();
    std::fs::write(root.join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::write(root.join("NAMESPACE"), "").unwrap();
    std::fs::write(root.join("R/member.R"), "entry <- function() 1\n").unwrap();
    let sourced = dir.path().join("unrelated.R");
    std::fs::write(&sourced, "entry <- function() 2\n").unwrap();
    std::fs::write(
        root.join("tests/caller.R"),
        format!(
            "source({:?})\notherpkg:::entry()\n",
            sourced.to_str().unwrap()
        ),
    )
    .unwrap();
    let config = LintConfig {
        select: Some(vec!["unused-binding".to_string()]),
        ..LintConfig::default()
    };
    let result = check_paths_with_config(&[dir.path().to_path_buf()], &config).unwrap();
    assert_eq!(rules_for(&result, "member.R"), ["unused-binding"]);
    assert_eq!(rules_for(&result, "unrelated.R"), ["unused-binding"]);
}

#[test]
fn namespace_import_from_resolves_symbol() {
    // `filter` is imported from dplyr, so it resolves.
    let result = lint_package(
        "importFrom(dplyr, filter)\n",
        "my_fun <- function(d) filter(d)\nmy_fun(1)\n",
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn namespace_wholesale_import_suppresses_undefined_symbol() {
    // `import(rlang)` brings unknown exports into scope, so `abort` must not
    // flag as undefined.
    let result = lint_package("import(rlang)\n", "f <- function() abort(\"boom\")\nf()\n");
    assert!(
        !rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

// ---------------------------------------------------------------------------
// useDynLib: native routines bound in the package namespace
// ---------------------------------------------------------------------------

/// Write a minimal package (DESCRIPTION + NAMESPACE + R/a.R + one `src/` file
/// per entry, path relative to `src/`) and lint it.
fn lint_package_with_src(namespace: &str, a_r: &str, src: &[(&str, &str)]) -> LintResult {
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::write(dir.path().join("NAMESPACE"), namespace).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), a_r).unwrap();
    for (name, contents) in src {
        let path = dir.path().join("src").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
    check_paths(std::slice::from_ref(&dir.path().to_path_buf())).expect("lint should succeed")
}

/// A registration table in the shape `R CMD check`'s `package_native_routine_
/// registration_skeleton` writes: string-literal entry names.
const INIT_C: &str = "\
#include <R_ext/Rdynload.h>

extern SEXP ffi_enquo(SEXP, SEXP);

static const R_CallMethodDef CallEntries[] = {
    {\"ffi_enquo\", (DL_FUNC) &ffi_enquo, 2},
    {NULL, NULL, 0}
};

void R_init_testpkg(DllInfo *dll) {
    R_registerRoutines(dll, NULL, CallEntries, NULL, NULL);
}
";

#[test]
fn registered_native_routine_resolves_outside_call_head() {
    // `useDynLib(pkg, .registration = TRUE)` binds every routine of the
    // registration table in the package namespace, so passing one around as a
    // value is a read of a real binding, not an undefined symbol.
    let result = lint_package_with_src(
        "useDynLib(testpkg, .registration = TRUE)\nexport(f)\n",
        "f <- function(x) identical(x, ffi_enquo)\n",
        &[("init.c", INIT_C)],
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn registration_does_not_silence_unrelated_undefined_symbol() {
    // Harvesting the table is precise, so it must not become a blanket
    // suppression: a typo in the same package is still a finding.
    let result = lint_package_with_src(
        "useDynLib(testpkg, .registration = TRUE)\nexport(f)\n",
        "f <- function(x) lenth(x)\n",
        &[("init.c", INIT_C)],
    );
    assert!(
        rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn registered_native_routine_honors_fixes_prefix() {
    // `.fixes` renames every registered routine on the R side; the bare C name
    // is *not* bound.
    let result = lint_package_with_src(
        "useDynLib(testpkg, .registration = TRUE, .fixes = \"C_\")\nexport(f)\n",
        "f <- function(x) identical(x, C_ffi_enquo)\n",
        &[("init.c", INIT_C)],
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );

    let bare = lint_package_with_src(
        "useDynLib(testpkg, .registration = TRUE, .fixes = \"C_\")\nexport(f)\n",
        "f <- function(x) identical(x, ffi_enquo)\n",
        &[("init.c", INIT_C)],
    );
    assert!(
        rules_for(&bare, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&bare, "a.R")
    );
}

#[test]
fn explicitly_named_dynlib_routine_resolves_without_c_sources() {
    // `useDynLib(pkg, routine)` enumerates the binding in the NAMESPACE itself,
    // so no `src/` scan is involved.
    let result = lint_package_with_src(
        "useDynLib(testpkg, dotsElt)\nexport(f)\n",
        "f <- function(x) identical(x, dotsElt)\n",
        &[],
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn aliased_dynlib_routine_binds_the_alias() {
    // `useDynLib(pkg, alias = routine)` binds `alias`, not `routine`.
    let result = lint_package_with_src(
        "useDynLib(testpkg, my_alias = ffi_enquo)\nexport(f)\n",
        "f <- function(x) identical(x, my_alias)\n",
        &[],
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn registration_table_found_in_src_subdirectory() {
    // rlang keeps its table in `src/internal/internal.c`, so the harvest cannot
    // stop at the top level of `src/`.
    let result = lint_package_with_src(
        "useDynLib(testpkg, .registration = TRUE)\nexport(f)\n",
        "f <- function(x) identical(x, ffi_enquo)\n",
        &[("internal/internal.c", INIT_C)],
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn registration_table_written_with_a_macro_resolves() {
    // The other ubiquitous table shape stringifies its entries through a macro
    // (`#define CALLDEF(name, n) {#name, (DL_FUNC) &name, n}`).
    let src = "\
#include <R_ext/Rdynload.h>
#define CALLDEF(name, n)  {#name, (DL_FUNC) &name, n}

static R_CallMethodDef CallEntries[] = {
    CALLDEF(R_all0, 1),
    {NULL, NULL, 0}
};
";
    let result = lint_package_with_src(
        "useDynLib(testpkg, .registration = TRUE)\nexport(f)\n",
        "f <- function(x) identical(x, R_all0)\n",
        &[("init.c", src)],
    );
    assert!(
        !rules_for(&result, "a.R").contains(&"undefined-symbol"),
        "a.R: {:?}",
        rules_for(&result, "a.R")
    );
}

#[test]
fn project_aware_document_resolves_cross_file() {
    // The LSP entry: linting b.R (live buffer) resolves `foo` from a sibling
    // a.R read off disk.
    use arity::incremental::IncrementalDatabase;
    use arity::linter::check_document_in_project;
    use arity::rindex::provider::CompositeProvider;

    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), "foo <- function() 1\n").unwrap();
    let b = r_dir.join("b.R");
    std::fs::write(&b, "foo()\n").unwrap();

    let mut db = IncrementalDatabase::default();
    let active = db.upsert_file(&b, std::fs::read_to_string(&b).unwrap());
    let provider = CompositeProvider::base_only();

    let diags = check_document_in_project(&mut db, &b, active, &LintConfig::default(), &provider)
        .expect("lint should succeed");
    let rules: Vec<&str> = diags.iter().map(|d| d.rule).collect();
    assert!(!rules.contains(&"undefined-symbol"), "diags: {rules:?}");
}

#[test]
fn project_aware_document_keeps_excluded_generated_scope() {
    // The single-document seed path (check_document_in_project -> seed_workspace_for)
    // must apply the exclude config yet keep generated package sources in scope:
    // `cpp11.R` is default-excluded (never a lint member) but defines wrappers the
    // active file calls, so dropping it from scope would be a false undefined-symbol.
    use arity::incremental::IncrementalDatabase;
    use arity::linter::check_document_in_project;
    use arity::rindex::provider::CompositeProvider;

    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(
        r_dir.join("cpp11.R"),
        "native_fn <- function(x) .Call(`_testpkg_native_fn`, x)\n",
    )
    .unwrap();
    let b = r_dir.join("use.R");
    std::fs::write(&b, "wrap <- function(x) native_fn(x)\nwrap(1)\n").unwrap();

    let mut db = IncrementalDatabase::default();
    let active = db.upsert_file(&b, std::fs::read_to_string(&b).unwrap());
    let provider = CompositeProvider::base_only();

    let diags = check_document_in_project(&mut db, &b, active, &LintConfig::default(), &provider)
        .expect("lint should succeed");
    let rules: Vec<&str> = diags.iter().map(|d| d.rule).collect();
    assert!(
        !rules.contains(&"undefined-symbol"),
        "excluded cpp11.R wrapper should still resolve: {rules:?}"
    );
}

#[test]
fn project_aware_relint_reuses_unchanged_siblings() {
    // Re-linting with unchanged content must not re-parse sibling files: the
    // salsa caches stay warm across LSP keystrokes.
    use arity::incremental::IncrementalDatabase;
    use arity::linter::check_document_in_project;
    use arity::rindex::provider::CompositeProvider;

    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), "foo <- function() 1\n").unwrap();
    let b = r_dir.join("b.R");
    std::fs::write(&b, "foo()\n").unwrap();

    let mut db = IncrementalDatabase::default();
    let active = db.upsert_file(&b, std::fs::read_to_string(&b).unwrap());
    let provider = CompositeProvider::base_only();

    check_document_in_project(&mut db, &b, active, &LintConfig::default(), &provider).unwrap();
    db.clear_query_log();
    check_document_in_project(&mut db, &b, active, &LintConfig::default(), &provider).unwrap();

    assert!(
        db.query_log().is_empty(),
        "unchanged re-lint re-ran queries: {:?}",
        db.query_log().len()
    );
}

#[test]
fn project_scope_is_seeded_once_per_project() {
    // The sibling walk is per *project*, not per document: once the active
    // file's project is in the workspace, a second lint reuses that file-set
    // instead of re-walking disk and re-reading every sibling. Rewriting a
    // sibling behind the database's back and finding no query re-run is the
    // observable proof that no second walk happened.
    //
    // Refreshing the file-set after a disk change is the caller's job — the
    // language server does it from watched-file events, and the CLI's `--fix`
    // loop writes back through the database it is linting against.
    use arity::incremental::IncrementalDatabase;
    use arity::linter::check_document_in_project;
    use arity::rindex::provider::CompositeProvider;

    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    let a = r_dir.join("a.R");
    std::fs::write(&a, "foo <- function() 1\n").unwrap();
    let b = r_dir.join("b.R");
    std::fs::write(&b, "foo()\n").unwrap();

    let mut db = IncrementalDatabase::default();
    let active = db.upsert_file(&b, std::fs::read_to_string(&b).unwrap());
    let provider = CompositeProvider::base_only();

    check_document_in_project(&mut db, &b, active, &LintConfig::default(), &provider).unwrap();
    std::fs::write(&a, "foo <- function() 1\nbar <- function() 2\n").unwrap();
    db.clear_query_log();
    check_document_in_project(&mut db, &b, active, &LintConfig::default(), &provider).unwrap();

    assert!(
        db.query_log().is_empty(),
        "re-lint re-walked the project and re-read its siblings: {:?}",
        db.query_log().len()
    );
}

#[test]
fn body_edit_relint_does_not_rebuild_project_scope() {
    // The firewall on the real two-phase path: editing the active file's
    // function *body* re-parses it but must not rebuild the cross-file project
    // graph, since its exports / free reads / source edges are unchanged.
    use arity::incremental::{IncrementalDatabase, QueryKind};
    use arity::linter::check_document_in_project;
    use arity::rindex::provider::CompositeProvider;

    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), "foo <- function() 1\n").unwrap();
    let b = r_dir.join("b.R");
    std::fs::write(&b, "bar <- function() {\n  foo()\n}\n").unwrap();

    let mut db = IncrementalDatabase::default();
    let provider = CompositeProvider::base_only();
    let cfg = LintConfig::default();

    let active = db.upsert_file(&b, std::fs::read_to_string(&b).unwrap());
    check_document_in_project(&mut db, &b, active, &cfg, &provider).unwrap();
    db.clear_query_log();

    // Edit b's body only (still defines `bar`, still reads `foo`).
    let active = db.upsert_file(&b, "bar <- function() {\n  foo()\n  2\n}\n".to_string());
    check_document_in_project(&mut db, &b, active, &cfg, &provider).unwrap();

    let kinds: Vec<QueryKind> = db.query_log().iter().map(|e| e.kind).collect();
    assert!(
        !kinds.contains(&QueryKind::ProjectGraph),
        "body edit rebuilt the project graph: {kinds:?}"
    );
}

#[test]
fn prepared_split_matches_wrapper_and_runs_on_clone() {
    // The write/read split (prepare_document_in_project + analyze_prepared) must
    // reproduce check_document_in_project exactly, and the read-phase must work
    // off a db *clone* — the property the LSP relies on to lint off its thread.
    use arity::incremental::IncrementalDatabase;
    use arity::linter::{
        analyze_prepared, check_document_in_project, prepare_document_in_project,
        seed_workspace_for,
    };
    use arity::rindex::provider::CompositeProvider;

    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), "foo <- function() 1\n").unwrap();
    let b = r_dir.join("b.R");
    // `foo` resolves cross-file; `bar` is genuinely undefined → one finding.
    std::fs::write(&b, "foo()\nbar()\n").unwrap();

    let keys = |diags: &[arity::linter::Diagnostic]| -> Vec<(String, u32, u32)> {
        let mut v: Vec<_> = diags
            .iter()
            .map(|d| {
                (
                    d.rule.to_string(),
                    u32::from(d.range.start()),
                    u32::from(d.range.end()),
                )
            })
            .collect();
        v.sort();
        v
    };
    let provider = CompositeProvider::base_only();
    let cfg = LintConfig::default();

    // Reference: the wrapper.
    let mut db_ref = IncrementalDatabase::default();
    let active_ref = db_ref.upsert_file(&b, std::fs::read_to_string(&b).unwrap());
    let want = check_document_in_project(&mut db_ref, &b, active_ref, &cfg, &provider).unwrap();
    assert!(
        want.iter().any(|d| d.rule == "undefined-symbol"),
        "fixture should flag `bar`: {:?}",
        keys(&want)
    );

    // Split: prepare on the owner, analyze on a clone. The caller seeds the
    // workspace first (as the wrapper and the LSP's write-phase do), since
    // membership now comes from the explicit file-set, not a per-call walk.
    let mut db = IncrementalDatabase::default();
    let active = db.upsert_file(&b, std::fs::read_to_string(&b).unwrap());
    seed_workspace_for(&mut db, &b, active, &ExcludeFilter::none());
    let (rules, _) = arity::linter::rules::ResolvedRules::resolve(&cfg);
    let prepared = prepare_document_in_project(&mut db, &b, active, std::sync::Arc::new(rules))
        .expect("clean file should prepare");
    let snapshot = db.snapshot();
    let got = analyze_prepared(&snapshot, &prepared, &provider);
    drop(snapshot);

    assert_eq!(keys(&got), keys(&want), "split diverged from the wrapper");
}

#[test]
fn prepare_returns_none_on_parse_error() {
    // A parse-erroring active buffer skips analysis entirely (None), mirroring
    // the wrapper's empty-diagnostics early return.
    use arity::incremental::IncrementalDatabase;
    use arity::linter::prepare_document_in_project;
    use arity::linter::rules::ResolvedRules;

    let dir = tempdir().expect("failed to create temp dir");
    let f = dir.path().join("broken.R");
    std::fs::write(&f, "foo(\n").unwrap();

    let mut db = IncrementalDatabase::default();
    let active = db.upsert_file(&f, std::fs::read_to_string(&f).unwrap());
    let rules = std::sync::Arc::new(ResolvedRules::default_set());
    let prepared = prepare_document_in_project(&mut db, &f, active, rules);
    assert!(prepared.is_none(), "parse error should yield None");
}

#[test]
fn lint_reports_parse_diagnostics_pathway() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("bad.R");
    std::fs::write(&path, "x <-\n").expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    assert!(matches!(
        result.reports[0].status,
        LintStatus::ParseDiagnostics { count: c } if c > 0
    ));
}

#[test]
fn syntax_error_diagnostics_map_message_range_and_rule() {
    use arity::incremental::ParseDiagnosticData;
    use arity::linter::syntax_error_diagnostics;

    let diags = vec![ParseDiagnosticData {
        message: "expected ')' to close function call".to_string(),
        start: 10,
        end: 11,
    }];
    let mapped = syntax_error_diagnostics(&diags, Path::new("bad.R"));
    assert_eq!(mapped.len(), 1);
    let d = &mapped[0];
    assert_eq!(d.rule, "syntax-error");
    assert_eq!(d.severity, arity::linter::Severity::Error);
    assert_eq!(u32::from(d.range.start()), 10);
    assert_eq!(u32::from(d.range.end()), 11);
    assert_eq!(d.message.body, "expected ')' to close function call");
    assert!(d.fix.is_none());
}

#[test]
fn render_sorts_diagnostics_by_offset() {
    use arity::incremental::ParseDiagnosticData;
    use arity::linter::{OutputMode, render_findings, syntax_error_diagnostics};

    // Parser recovery can emit diagnostics out of source order (a late-recovered
    // outer call closes after inner ones). Rendering sorts them by offset.
    let diags = syntax_error_diagnostics(
        &[
            ParseDiagnosticData {
                message: "later".to_string(),
                start: 27,
                end: 28,
            },
            ParseDiagnosticData {
                message: "earlier".to_string(),
                start: 10,
                end: 11,
            },
        ],
        Path::new("t.R"),
    );
    let src = "x <- cbind(1:5, 6:10\n\nmatrix(c(2)\n".to_string();
    let out = render_findings(&diags, OutputMode::Concise, false, &|_| Some(src.clone()));
    let earlier = out.find("earlier").expect("earlier diagnostic rendered");
    let later = out.find("later").expect("later diagnostic rendered");
    assert!(earlier < later, "diagnostics not sorted by offset:\n{out}");
}

#[test]
fn lint_surfaces_parse_diagnostics_as_findings() {
    // Parse errors block the lint rules but must still be reported, not swallowed:
    // the report carries a `syntax-error` diagnostic bearing the parser's message.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("bad.R");
    std::fs::write(&path, "x <- cbind(1:5, 6:10\n").expect("failed to write file");

    let result = check_paths(std::slice::from_ref(&path)).expect("lint should succeed");
    let report = &result.reports[0];
    assert!(matches!(report.status, LintStatus::ParseDiagnostics { .. }));
    assert_eq!(report.diagnostics.len(), 1, "one parse diagnostic surfaced");
    let diag = &report.diagnostics[0];
    assert_eq!(diag.rule, "syntax-error");
    assert!(
        diag.message
            .body
            .contains("expected ')' to close function call"),
        "got: {}",
        diag.message.body
    );
}

#[test]
fn cli_lint_check_passes_when_no_findings() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("ok.R");
    std::fs::write(&path, "x <- 1\nprint(x)\n").expect("failed to write file");

    let output = run_cli([
        "lint",
        dir.path().to_str().expect("temp dir path should be utf-8"),
    ]);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn cli_lint_reports_concise_output() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("dup.R");
    std::fs::write(&path, "f <- function(x, x) x\nf(1, 2)\n").expect("failed to write file");

    let output = run_cli([
        "lint",
        "--output=concise",
        dir.path().to_str().expect("temp dir path should be utf-8"),
    ]);

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("dup.R:1:18: error [duplicate-formal]"),
        "got stderr: {stderr}"
    );
}

#[test]
fn cli_lint_reports_pretty_output_by_default() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("dup.R");
    std::fs::write(&path, "f <- function(x, x) x\nf(1, 2)\n").expect("failed to write file");

    let output = run_cli([
        "lint",
        dir.path().to_str().expect("temp dir path should be utf-8"),
    ]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    // annotate-snippets uses an arrow and pipe characters in its plain renderer.
    assert!(stderr.contains("duplicate-formal"), "got stderr: {stderr}");
    assert!(stderr.contains("dup.R"), "got stderr: {stderr}");
}

#[test]
fn cli_lint_works_without_check_flag() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("dup.R");
    std::fs::write(&path, "f <- function(x, x) x\nf(1, 2)\n").expect("failed to write file");

    let output = run_cli([
        "lint",
        dir.path().to_str().expect("temp dir path should be utf-8"),
    ]);

    // Without --check, the exit code still signals findings; this is consistent
    // with the formatter (where --check just controls write-vs-report).
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn cli_lint_reports_parse_diagnostics_pathway() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("bad.R");
    std::fs::write(&path, "x <- cbind(1:5, 6:10\n").expect("failed to write file");

    let output = run_cli([
        "lint",
        "--output=concise",
        dir.path().to_str().expect("temp dir path should be utf-8"),
    ]);

    assert!(!output.status.success());
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    // The parser's side-channel message is surfaced, not just a blocked count.
    assert!(
        stderr.contains("bad.R:1:11: error [syntax-error]"),
        "got stderr: {stderr}"
    );
    assert!(
        stderr.contains("expected ')' to close function call"),
        "got stderr: {stderr}"
    );
}

#[test]
fn cli_lint_empty_stdin_is_clean() {
    // With no paths and empty stdin there is nothing to lint: exit 0.
    let output = run_cli(["lint"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn cli_lint_reads_stdin_findings() {
    let output = run_cli_stdin(
        ["lint", "--stdin-filename", "buf.R", "--output=concise"],
        "x == NA\n",
    );
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("buf.R:1:1:") && stderr.contains("equals-na"),
        "got stderr: {stderr}"
    );
}

#[test]
fn cli_lint_stdin_fix_writes_to_stdout() {
    // `--fix` over stdin emits the fixed source to stdout (like `format`).
    let output = run_cli_stdin(["lint", "--fix"], "any(is.na(x))\n");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "anyNA(x)\n");
}

#[test]
fn cli_lint_color_flag_controls_ansi() {
    let always = run_cli_stdin(["--color", "always", "lint"], "x == NA\n");
    assert!(
        String::from_utf8_lossy(&always.stderr).contains('\u{1b}'),
        "--color always should emit ANSI escapes"
    );
    let never = run_cli_stdin(["--color", "never", "lint"], "x == NA\n");
    assert!(
        !String::from_utf8_lossy(&never.stderr).contains('\u{1b}'),
        "--color never should emit no ANSI escapes"
    );
}

#[test]
fn cli_lint_emits_json_output() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("dup.R");
    std::fs::write(&path, "f <- function(x, x) x\nf(1, 2)\n").expect("failed to write file");

    let output = run_cli([
        "lint",
        "--output=json",
        dir.path().to_str().expect("temp dir path should be utf-8"),
    ]);

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(stdout.trim()).expect("json should parse");
    assert!(parsed.is_array());
    let array = parsed.as_array().unwrap();
    assert_eq!(array.len(), 1);
    assert_eq!(array[0]["rule"], "duplicate-formal");
}

// ---------------------------------------------------------------------------
// undefined-symbol: default-on, gated on all attached packages being indexed
// ---------------------------------------------------------------------------

use arity::linter::check_document_with_provider;
use arity::rindex::provider::{CompositeProvider, IndexedProvider};
use arity::rindex::schema::{PackageIndex, SymbolEntry, SymbolKind};

fn indexed_pkg(name: &str, exports: &[&str]) -> PackageIndex {
    PackageIndex {
        objects: Default::default(),
        schema_version: arity::rindex::schema::SCHEMA_VERSION,
        package: name.into(),
        version: "1.0".into(),
        lib_path: "/lib".into(),
        title: None,
        r_version: None,
        harvested_at: 0,
        attaches: Vec::new(),
        symbols: exports
            .iter()
            .map(|n| SymbolEntry {
                name: (*n).into(),
                kind: SymbolKind::Function,
                exported: true,
                formals: None,
                help: None,
            })
            .collect(),
    }
}

fn indexed_meta_pkg(name: &str, exports: &[&str], attaches: &[&str]) -> PackageIndex {
    let mut idx = indexed_pkg(name, exports);
    idx.attaches = attaches.iter().map(|m| (*m).into()).collect();
    idx
}

fn undefined_with(src: &str, provider: &CompositeProvider) -> Vec<String> {
    check_document_with_provider(Path::new("t.R"), src, &LintConfig::default(), provider)
        .expect("lint should succeed")
        .into_iter()
        .filter(|d| d.rule == "undefined-symbol")
        .map(|d| d.message.body.clone())
        .collect()
}

#[test]
fn undefined_symbol_flags_base_only_typo() {
    // No attached packages: base R is fully known, so a typo is genuinely
    // undefined and is flagged.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("lenth(1)\n", &p);
    assert_eq!(msgs.len(), 1, "expected one finding, got {msgs:?}");
    assert!(msgs[0].contains("lenth"));
}

fn undefined_findings(src: &str, provider: &CompositeProvider) -> Vec<arity::linter::Diagnostic> {
    check_document_with_provider(Path::new("t.R"), src, &LintConfig::default(), provider)
        .unwrap()
        .into_iter()
        .filter(|d| d.rule == "undefined-symbol")
        .collect()
}

#[test]
fn undefined_symbol_suggests_unique_visible_spellings_without_fixes() {
    let provider = CompositeProvider::base_only();
    for (src, expected) in [
        ("lenth(1)\n", "length"),
        ("lenght(1)\n", "length"),
        ("lenggth(1)\n", "length"),
        (
            "f <- function(customer_total) custmer_total\n",
            "customer_total",
        ),
        (
            "customer_total <- 1\nf <- function() custmer_total\n",
            "customer_total",
        ),
        ("résultat <- 1\nrésultt\n", "résultat"),
        ("`customer total` <- 1\n`custmer total`\n", "customer total"),
    ] {
        let findings = undefined_findings(src, &provider);
        assert_eq!(findings.len(), 1, "{src}: {findings:?}");
        assert_eq!(
            findings[0].message.suggestion.as_deref(),
            Some(format!("did you mean `{expected}`?").as_str()),
            "{src}"
        );
        assert!(findings[0].fix.is_none());
        let range = findings[0].range;
        assert!(src[usize::from(range.start())..usize::from(range.end())].contains("t"));
    }
}

#[test]
fn undefined_symbol_withholds_ambiguous_distant_short_or_hidden_spellings() {
    let provider = CompositeProvider::base_only();
    for src in [
        "customer_total <- 1\ncustomer_totel <- 2\ncustomer_totl\n",
        "f <- function(customer_total) 1\ncustmer_total\n",
        "f <- function(customer_total) 1\ng <- function() custmer_total\n",
        "customer_total <- 1\ncstm_total\n",
        "xyzq\n",
        "zq\n",
        "lengthh(1)\n",
    ] {
        let findings = undefined_findings(src, &provider);
        assert_eq!(findings.len(), 1, "{src}: {findings:?}");
        assert!(
            findings[0].message.suggestion.is_none(),
            "{src}: {findings:?}"
        );
    }
}

#[test]
fn undefined_symbol_suggests_only_attached_exported_package_names() {
    let mut index = indexed_pkg("suggestpkg", &["customer_total"]);
    index.symbols.push(SymbolEntry {
        name: "private_total".into(),
        exported: false,
        kind: SymbolKind::Function,
        formals: None,
        help: None,
    });
    let provider = CompositeProvider::with_index(IndexedProvider::from_indices([index]));
    let findings = undefined_findings("library(suggestpkg)\ncustmer_total()\n", &provider);
    assert_eq!(
        findings[0].message.suggestion.as_deref(),
        Some("did you mean `customer_total`?")
    );
    for src in ["custmer_total()\n", "library(suggestpkg)\nprivat_total()\n"] {
        assert!(
            undefined_findings(src, &provider)[0]
                .message
                .suggestion
                .is_none()
        );
    }
    assert!(undefined_findings("library(unknown_suggestpkg)\nlenth(1)\n", &provider).is_empty());
}

#[test]
fn undefined_symbol_suggestions_follow_project_visibility_and_imports() {
    for (namespace, description, helper, expected) in [
        (
            "",
            TEST_DESCRIPTION.to_owned(),
            "customer_total <- 1\n",
            Some("did you mean `customer_total`?"),
        ),
        (
            "importFrom(suggestpkg, customer_total)\n",
            TEST_DESCRIPTION.to_owned(),
            "",
            Some("did you mean `customer_total`?"),
        ),
        (
            "import(suggestpkg)\n",
            TEST_DESCRIPTION.to_owned(),
            "",
            Some("did you mean `customer_total`?"),
        ),
        (
            "",
            format!("{TEST_DESCRIPTION}Depends: suggestpkg\n"),
            "",
            Some("did you mean `customer_total`?"),
        ),
        (
            "",
            format!("{TEST_DESCRIPTION}Imports: suggestpkg\n"),
            "",
            None,
        ),
    ] {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("R")).unwrap();
        std::fs::write(dir.path().join("DESCRIPTION"), description).unwrap();
        std::fs::write(dir.path().join("NAMESPACE"), namespace).unwrap();
        std::fs::write(dir.path().join("R/helper.R"), helper).unwrap();
        std::fs::write(dir.path().join("R/use.R"), "custmer_total\n").unwrap();
        let index = IndexedProvider::from_indices([indexed_pkg("suggestpkg", &["customer_total"])]);
        let result = check_paths_with_index(
            &[dir.path().to_owned()],
            &LintConfig::default(),
            &ExcludeFilter::none(),
            index,
        )
        .unwrap();
        let finding = result
            .reports
            .iter()
            .find(|report| report.path.ends_with("use.R"))
            .unwrap()
            .diagnostics
            .iter()
            .find(|d| d.rule == "undefined-symbol")
            .unwrap();
        assert_eq!(
            finding.message.suggestion.as_deref(),
            expected,
            "{namespace}"
        );
        assert!(finding.fix.is_none());
    }
}

#[test]
fn undefined_symbol_withholds_hints_when_export_enumeration_is_truncated() {
    let names: Vec<_> = (0..8193).map(|i| format!("generated_export_{i}")).collect();
    let exports: Vec<_> = names.iter().map(String::as_str).collect();
    let provider = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
        "large_suggestpkg",
        &exports,
    )]));
    let findings = undefined_findings("library(large_suggestpkg)\nlenth(1)\n", &provider);
    assert_eq!(findings.len(), 1);
    assert!(findings[0].message.suggestion.is_none());
    assert!(findings[0].fix.is_none());
}

#[test]
fn undefined_symbol_suggestions_deduplicate_names_and_respect_scope() {
    let provider = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
        "suggestpkg",
        &["customer_total"],
    )]));
    let src = "library(suggestpkg)\ncustomer_total <- 1\nf <- function(customer_total) {\n  custmer_total\n  custmer_total\n}\n";
    let findings = undefined_findings(src, &provider);
    assert_eq!(findings.len(), 2);
    for finding in findings {
        assert_eq!(
            finding.message.suggestion.as_deref(),
            Some("did you mean `customer_total`?")
        );
    }
    let src = "library(suggestpkg)\nf <- function(customer_totel) customer_totl\ncustomer_totl\n";
    let findings = undefined_findings(src, &provider);
    assert_eq!(findings.len(), 2);
    assert!(findings[0].message.suggestion.is_none());
    assert_eq!(
        findings[1].message.suggestion.as_deref(),
        Some("did you mean `customer_total`?")
    );
}

#[test]
fn undefined_symbol_bounds_total_search_work_and_reuses_repeated_hints() {
    let mut src = String::from("customer_total <- 1\n");
    for i in 0..5000 {
        src.push_str(&format!("unrelated_binding_{i} <- 1\n"));
    }
    for suffix in 'a'..='z' {
        src.push_str(&format!("customer_total{suffix}\n"));
    }
    src.push_str("customer_totala\n");
    let findings = undefined_findings(&src, &CompositeProvider::base_only());
    assert_eq!(findings.len(), 27);
    assert_eq!(
        findings[0].message.suggestion.as_deref(),
        Some("did you mean `customer_total`?")
    );
    assert!(findings[25].message.suggestion.is_none());
    assert_eq!(
        findings[26].message.suggestion,
        findings[0].message.suggestion
    );
}

#[test]
fn undefined_symbol_resolves_backtick_quoted_base_names() {
    // Backticks are part of the IDENT token, but the export lists store the
    // bare name, so the provider lookup has to try the stripped form.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with(
        "f <- function(imp, topic) {\n  \
           e <- new.env()\n  \
           e$a <- `:`\n  \
           vapply(imp, `%in%`, logical(1), x = topic)\n\
         }\n",
        &p,
    );
    assert!(msgs.is_empty(), "expected no findings, got {msgs:?}");
}

#[test]
fn undefined_symbol_flags_backtick_quoted_unknown_name() {
    // Stripping the backticks must not make every quoted name resolve.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("`no such thing`()\n", &p);
    assert_eq!(msgs.len(), 1, "expected one finding, got {msgs:?}");
    assert!(msgs[0].contains("no such thing"));
}

#[test]
fn undefined_symbol_gated_off_when_attached_package_unindexed() {
    // `library(somepkg)` with somepkg un-indexed: the rule stays silent for the
    // whole file because somepkg could export `bogus`.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("library(somepkg)\nbogus()\n", &p);
    assert!(msgs.is_empty(), "gate should suppress, got {msgs:?}");
}

#[test]
fn undefined_symbol_resolves_indexed_export_and_flags_others() {
    // dplyr indexed (exports `across`): `across()` resolves, `bogus()` doesn't.
    let p = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
        "dplyr",
        &["across"],
    )]));
    let msgs = undefined_with("library(dplyr)\nacross()\nbogus()\n", &p);
    assert_eq!(msgs.len(), 1, "expected only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_resolves_bundled_cran_export_and_flags_others() {
    // data.table is a bundled (names-only) CRAN package, not locally indexed.
    // With it attached, a real export (`fread`) resolves and the gate no longer
    // suppresses the file, so a genuine typo (`bogus`) is still flagged.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("library(data.table)\nfread(\"x.csv\")\nbogus()\n", &p);
    assert_eq!(msgs.len(), 1, "expected only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_still_gated_for_unbundled_package() {
    // A package neither indexed nor bundled keeps the conservative whole-file
    // suppression — no regression for the long tail.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("library(some_obscure_pkg_xyz)\nbogus()\n", &p);
    assert!(msgs.is_empty(), "gate should suppress, got {msgs:?}");
}

#[test]
fn undefined_symbol_resolves_harvested_attach_members() {
    // A harvested meta-package (not in the static curated table) attaches an
    // indexed member: the member's exports resolve, the gate passes, and a
    // genuine typo is still flagged.
    let p = CompositeProvider::with_index(IndexedProvider::from_indices([
        indexed_meta_pkg("metaverse", &[], &["helperpkg"]),
        indexed_pkg("helperpkg", &["helper_fn"]),
    ]));
    let msgs = undefined_with("library(metaverse)\nhelper_fn()\nbogus()\n", &p);
    assert_eq!(msgs.len(), 1, "expected only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_gated_when_harvested_attach_member_unindexed() {
    // A harvested meta-package attaches a member we know nothing about: that
    // member could export any unresolved name, so the whole file is suppressed.
    let p = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_meta_pkg(
        "metaverse",
        &[],
        &["ghost_pkg_xyz"],
    )]));
    let msgs = undefined_with("library(metaverse)\nbogus()\n", &p);
    assert!(msgs.is_empty(), "gate should suppress, got {msgs:?}");
}

#[test]
fn undefined_symbol_harvested_attaches_override_static_gate() {
    // A harvested tidyverse whose attach set names an un-indexed package: the
    // version-exact capture overrides the static table (whose nine members are
    // all bundled and would have let the gate pass), so the file is suppressed.
    let p = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_meta_pkg(
        "tidyverse",
        &[],
        &["ghost_pkg_xyz"],
    )]));
    let msgs = undefined_with("library(tidyverse)\nbogus()\n", &p);
    assert!(msgs.is_empty(), "gate should suppress, got {msgs:?}");
}

#[test]
fn undefined_symbol_empty_harvested_attaches_keep_static_members() {
    // An installed tidyverse whose capture found nothing falls back to the
    // curated members: `across` resolves via bundled dplyr and the typo is
    // still flagged.
    let p = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_meta_pkg(
        "tidyverse",
        &[],
        &[],
    )]));
    let msgs = undefined_with("library(tidyverse)\nacross()\nbogus()\n", &p);
    assert_eq!(msgs.len(), 1, "expected only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_standalone_attaches_testthat_for_test_files() {
    // Single-file (standalone) path: a `tests/testthat/` file has testthat
    // attached implicitly, so `expect_true` resolves against the indexed package
    // while a genuine typo (`bogus`) is still flagged.
    let p = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
        "testthat",
        &["expect_true"],
    )]));
    let diags = check_document_with_provider(
        Path::new("tests/testthat/test-x.R"),
        "expect_true(TRUE)\nbogus()\n",
        &LintConfig::default(),
        &p,
    )
    .expect("lint should succeed");
    let msgs: Vec<&str> = diags
        .iter()
        .filter(|d| d.rule == "undefined-symbol")
        .map(|d| d.message.body.as_str())
        .collect();
    assert_eq!(msgs.len(), 1, "expected only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn tinytest_runner_bindings_resolve_without_an_index() {
    // Pinned from tinytest 1.4.3's run_test_file evaluation environment, with
    // its default tt.RUnitStyle = TRUE. The runner also masks base options and
    // Sys.setenv, which already resolve through the default packages.
    let injected = "\
expect_equal, expect_equivalent, expect_length, expect_true, expect_false,
expect_inherits, expect_null, expect_message, expect_warning, expect_error,
expect_stdout, expect_identical, expect_silent, expect_equal_to_reference,
expect_equivalent_to_reference, expect_match, exit_file, exit_if_not, ignore,
at_home, using, report_side_effects,
checkEqual, checkEquivalent, checkLength, checkTrue, checkFalse, checkInherits,
checkNull, checkMessage, checkWarning, checkError, checkStdout, checkIdentical,
checkSilent, checkEqual_to_reference, checkEquivalent_to_reference, checkMatch";
    let source = format!(
        "invisible(list({injected}))\nexpect_made_up(TRUE)\nbogus()\nrun_test_file('x.R')\nget_call_wd()\n"
    );
    // Even a base-only provider must know the runner bindings. Pretending the
    // package is attached would gate off every undefined-symbol diagnostic.
    let base = arity::semantic::StaticBaseR::new();
    let composite = CompositeProvider::base_only();
    for provider in [&base as &dyn arity::semantic::SymbolProvider, &composite] {
        for path in ["inst/tinytest/test-x.R", "/pkg/inst/tinytest/test-x.R"] {
            let findings = check_document_with_provider(
                Path::new(path),
                &source,
                &LintConfig::default(),
                provider,
            )
            .unwrap();
            let names: Vec<_> = findings
                .iter()
                .filter(|d| d.rule == "undefined-symbol")
                .map(|d| &source[usize::from(d.range.start())..usize::from(d.range.end())])
                .collect();
            assert_eq!(
                names,
                ["expect_made_up", "bogus", "run_test_file", "get_call_wd"],
                "{path}: {findings:?}"
            );
        }
    }
}

#[test]
fn tinytest_runner_bindings_supply_spelling_suggestions() {
    let source = "expect_tru(TRUE)\ncheckTru(TRUE)\n";
    let findings = check_document_with_provider(
        Path::new("inst/tinytest/test-x.R"),
        source,
        &LintConfig::default(),
        &arity::semantic::StaticBaseR::new(),
    )
    .unwrap();
    let hints: Vec<_> = findings
        .iter()
        .filter(|d| d.rule == "undefined-symbol")
        .map(|d| d.message.suggestion.as_deref())
        .collect();
    assert_eq!(
        hints,
        [
            Some("did you mean `expect_true`?"),
            Some("did you mean `checkTrue`?")
        ]
    );
}

#[test]
fn tinytest_runner_bindings_are_scoped_to_direct_test_files() {
    for path in [
        "R/test-x.R",
        "tests/test-x.R",
        "tests/tinytest/test-x.R",
        "tinytest/test-x.R",
        "inst/other/test-x.R",
        "inst/tinytest/fixtures/helper.R",
    ] {
        let findings = check_document_with_provider(
            Path::new(path),
            "expect_true(TRUE)\ncheckTrue(TRUE)\nat_home()\n",
            &LintConfig::default(),
            &CompositeProvider::base_only(),
        )
        .unwrap();
        assert_eq!(
            findings
                .iter()
                .filter(|d| d.rule == "undefined-symbol")
                .count(),
            3,
            "{path}: {findings:?}"
        );
    }
}

#[test]
fn tinytest_runner_bindings_preserve_local_shadowing_and_other_rules() {
    let source = "\
expect_true <- function(x) x
expect_true(TRUE)
f <- function(expect_equal) expect_equal(1)
f(identity)
local({ checkTrue <- identity; checkTrue(TRUE) })
`expect_equal`(1, 1)
unused <- 1
bogus()
";
    let findings = check_document_with_provider(
        Path::new("inst/tinytest/test-x.R"),
        source,
        &LintConfig::default(),
        &CompositeProvider::base_only(),
    )
    .unwrap();
    let relevant: Vec<_> = findings
        .iter()
        .filter(|d| matches!(d.rule, "undefined-symbol" | "unused-binding"))
        .map(|d| {
            (
                d.rule,
                &source[usize::from(d.range.start())..usize::from(d.range.end())],
            )
        })
        .collect();
    assert_eq!(
        relevant,
        [("unused-binding", "unused"), ("undefined-symbol", "bogus")]
    );
}

#[test]
fn undefined_symbol_skips_data_masked_columns() {
    // Inside dplyr's data-masking `mutate()`, a bare name like `a` is a column
    // reference evaluated in the data mask, not an undefined symbol. The rule
    // must not flag data-masked bare names.
    let p = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
        "dplyr",
        &["mutate", "tibble"],
    )]));
    let msgs = undefined_with("library(dplyr)\ntibble(a = 1) |> mutate(b = a + 1)\n", &p);
    assert!(
        msgs.is_empty(),
        "data-masked `a` must not be flagged, got {msgs:?}"
    );
}

#[test]
fn undefined_symbol_still_flags_outside_data_mask() {
    // Masking suppresses only the masked argument expressions: a genuine typo
    // elsewhere (and a typo'd verb name) is still flagged.
    let p = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
        "dplyr",
        &["mutate"],
    )]));
    let msgs = undefined_with("library(dplyr)\nbogus()\nmutate(df, b = a + 1)\n", &p);
    assert_eq!(msgs.len(), 1, "only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_skips_data_table_columns() {
    // data.table masks through `[`, not a call: every slot of `dt[i, j, by]` is
    // evaluated against the table's columns.
    let p = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
        "data.table",
        &["data.table", "fread"],
    )]));
    let src = "library(data.table)\n\
               dt <- data.table(a = 1)\n\
               dt[grp == 1, .(m = mean(val)), by = key]\n\
               dt[, newcol := val * 2]\n\
               dt[filtered > 3]\n";
    let msgs = undefined_with(src, &p);
    assert!(
        msgs.is_empty(),
        "data.table column reads must not be flagged, got {msgs:?}"
    );
}

#[test]
fn undefined_symbol_still_flags_plain_subset_index() {
    // Ordinary indexing carries no data.table marker and its base is not a known
    // table, so an undefined subscript is still a genuine finding.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("v <- c(1, 2)\nv[bogus]\n", &p);
    assert_eq!(msgs.len(), 1, "expected only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_flags_args_of_shadowed_verb() {
    // The masking table is name-only. A file that defines its own `filter` is
    // calling an ordinary function, which evaluates its arguments — so a typo
    // there must still be flagged.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("filter <- function(x, y) x\nd <- 1\nfilter(d, bogus)\n", &p);
    assert_eq!(msgs.len(), 1, "expected only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_skips_inline_lambda_body_in_mask() {
    // A closure written inside a masked argument is created *in* the data mask,
    // which is therefore its lexical parent: a bare column name in its body
    // resolves. Verified against R --
    // `with(d, sapply(col, function(v) v + other[1]))` finds `other` in `d`.
    let p = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
        "dplyr",
        &["mutate"],
    )]));
    let msgs = undefined_with(
        "library(dplyr)\nmutate(df, y = sapply(col, function(v) v + other))\n",
        &p,
    );
    assert!(
        msgs.is_empty(),
        "a closure body inherits the data mask, got {msgs:?}"
    );
}

#[test]
fn undefined_symbol_skips_formula_operands() {
    // A formula (`y ~ x`) captures its operands symbolically — they name model
    // terms (data-frame columns), not in-scope bindings — so neither side is an
    // undefined symbol. Covers the two-sided infix `~`, its nested terms, and a
    // one-sided (prefix) formula.
    let p = CompositeProvider::base_only();
    assert!(
        undefined_with("y ~ x\n", &p).is_empty(),
        "two-sided formula operands must not be flagged"
    );
    assert!(
        undefined_with("Sepal.Length ~ Species + Petal.Width\n", &p).is_empty(),
        "nested formula terms must not be flagged"
    );
    assert!(
        undefined_with("~ x\n", &p).is_empty(),
        "one-sided formula operand must not be flagged"
    );
    // A real `lm()` call: the formula operands are masked, and `mm` is bound.
    assert!(
        undefined_with("mm <- data.frame()\nlm(Speed ~ Run, data = mm)\n", &p).is_empty(),
        "formula in a call must not flag its operands"
    );
}

#[test]
fn undefined_symbol_skips_model_frame_columns() {
    // A model-fitting call with `data =` evaluates `weights`/`subset`/`offset`
    // in the model frame, where a bare name is a column of the data frame, not
    // an in-scope binding. Covers both the bare and `pkg::`-qualified callee.
    let p = CompositeProvider::base_only();
    assert!(
        undefined_with(
            "tonsils <- data.frame()\nMASS::polr(size ~ carrier, data = tonsils, weights = count)\n",
            &p,
        )
        .is_empty(),
        "model-frame column `count` must not be flagged"
    );
    assert!(
        undefined_with(
            "d <- data.frame()\nlm(y ~ x, data = d, subset = grp > 1, offset = adj)\n",
            &p,
        )
        .is_empty(),
        "`subset` / `offset` columns must not be flagged"
    );
}

#[test]
fn undefined_symbol_skips_model_frame_columns_positional_data() {
    // `data` may be supplied positionally: it is `lm`'s second formal and
    // `glm`'s third (after `family`). Simulated R argument matching finds it.
    let p = CompositeProvider::base_only();
    assert!(
        undefined_with("d <- data.frame()\nlm(y ~ x, d, weights = cyl)\n", &p).is_empty(),
        "positional `data` must open the model-frame gate"
    );
    assert!(
        undefined_with(
            "d <- data.frame()\nglm(y ~ x, poisson, d, weights = cyl)\n",
            &p,
        )
        .is_empty(),
        "`glm`'s third positional argument is `data`"
    );
}

#[test]
fn undefined_symbol_skips_model_frame_columns_partial_names() {
    // R accepts a unique prefix of a formal name: `weight = cyl` matches
    // `weights`, and `dat = d` matches `data`.
    let p = CompositeProvider::base_only();
    assert!(
        undefined_with("d <- data.frame()\nlm(y ~ x, data = d, weight = cyl)\n", &p).is_empty(),
        "`weight =` must partial-match `weights`"
    );
    assert!(
        undefined_with("d <- data.frame()\nlm(y ~ x, dat = d, weights = cyl)\n", &p).is_empty(),
        "`dat =` must partial-match `data`"
    );
}

#[test]
fn undefined_symbol_still_flags_when_positional_arg_is_not_data() {
    // `glm`'s second formal is `family`: with only two positional args no
    // data frame is supplied, so `weights` is an ordinary read.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("d <- data.frame()\nglm(y ~ x, d, weights = bogus)\n", &p);
    assert_eq!(msgs.len(), 1, "expected only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_still_flags_model_frame_args_without_data() {
    // Without `data`, R evaluates `weights` in the calling environment, so an
    // unresolved bare name there is genuinely undefined.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("lm(y ~ x, weights = bogus)\n", &p);
    assert_eq!(msgs.len(), 1, "expected only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_still_flags_outside_model_frame() {
    // Masking is confined to the model-frame arguments: a genuine typo
    // elsewhere in the file is still flagged.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with(
        "d <- data.frame()\nbogus()\nlm(y ~ x, data = d, weights = w)\n",
        &p,
    );
    assert_eq!(msgs.len(), 1, "only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_still_flags_outside_formula() {
    // Masking is confined to the formula: a genuine typo elsewhere is flagged.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("bogus()\ny ~ x\n", &p);
    assert_eq!(msgs.len(), 1, "only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_skips_quoting_bodies() {
    // `quote`/`bquote`/`substitute`/`expression` do not evaluate their argument
    // bodies, so bare names inside are not reads to resolve.
    let p = CompositeProvider::base_only();
    for src in [
        "quote(xyz)\n",
        "bquote(foo + bar)\n",
        "substitute(a + b)\n",
        "expression(zzz)\n",
    ] {
        assert!(
            undefined_with(src, &p).is_empty(),
            "quoting body must not be flagged, got findings for {src:?}"
        );
    }
}

#[test]
fn undefined_symbol_skips_rlang_defusing_bodies() {
    // rlang's `quo`/`quos`/`expr`/`exprs` defuse their bodies the same way, so
    // the captured symbols are not reads to resolve. With base R only, the
    // callee itself is still unresolved — that is the one finding expected.
    let p = CompositeProvider::base_only();
    for (src, callee) in [
        ("quo(xyz)\n", "quo"),
        ("quos(xyz)\n", "quos"),
        ("expr(foo + bar)\n", "expr"),
        ("exprs(alpha, beta)\n", "exprs"),
    ] {
        let msgs = undefined_with(src, &p);
        assert_eq!(msgs.len(), 1, "only the callee, got {msgs:?} for {src:?}");
        assert!(
            msgs[0].contains(callee),
            "expected `{callee}`, got {msgs:?}"
        );
    }
}

#[test]
fn undefined_symbol_still_flags_unquoted_operands() {
    // `!!`, `!!!`, and `{{ }}` are evaluated when the quosure is built, so an
    // unresolved name there is genuinely undefined.
    let p = CompositeProvider::base_only();
    for src in [
        "quo(!!bogus)\n",
        "expr(length(!!!bogus))\n",
        "quo(mean({{ bogus }}))\n",
    ] {
        let msgs = undefined_with(src, &p);
        assert!(
            msgs.iter().any(|m| m.contains("bogus")),
            "unquoted operand must be flagged, got {msgs:?} for {src:?}"
        );
    }
}

#[test]
fn undefined_symbol_flags_bquote_dot_escape() {
    // `bquote` unquotes with `.()`, which evaluates; the rest of its body does
    // not. `.` itself is the escape, not a symbol to resolve.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("bquote(.(bogus))\n", &p);
    assert_eq!(msgs.len(), 1, "only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));

    assert!(
        undefined_with("bquote(bogus)\n", &p).is_empty(),
        "an unescaped bquote body stays defused"
    );
}

#[test]
fn undefined_symbol_still_flags_outside_quoting() {
    // Masking is confined to the quoting call's arguments.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("bogus()\nquote(xyz)\n", &p);
    assert_eq!(msgs.len(), 1, "only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_flags_dispatch_metadata_outside_methods() {
    // Dispatch metadata is supplied by a method call, not an ordinary function.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with(
        "f <- function(e1, e2) paste(.Generic, .Method, .Class)\nf(1, 2)\n",
        &p,
    );
    assert!(
        msgs.len() == 3,
        "ordinary functions do not acquire dispatch metadata: {msgs:?}"
    );
}

#[test]
fn undefined_symbol_skips_native_routine_head() {
    // A bare name in the head position of `.C`/`.Call`/`.Fortran`/`.External`/
    // `.External2` names a native routine registered via `useDynLib`, not a
    // scope read.
    let p = CompositeProvider::base_only();
    for src in [
        "f <- function(x) .C(VR_sammon, as.double(x))\n",
        "f <- function(expr, env) .External2(ffi_eval, expr, env)\n",
    ] {
        let msgs = undefined_with(src, &p);
        assert!(
            msgs.is_empty(),
            "native routine head must not be flagged in {src:?}, got {msgs:?}"
        );
    }
}

#[test]
fn undefined_symbol_still_flags_non_head_native_arg() {
    // Only the head is suppressed: a genuine typo in a later argument (with a
    // string routine name) is still flagged.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with(".Call(\"routine\", bogus)\n", &p);
    assert_eq!(msgs.len(), 1, "only `bogus`, got {msgs:?}");
    assert!(msgs[0].contains("bogus"));
}

#[test]
fn undefined_symbol_skips_data_loader_bindings() {
    // `data(sole)` binds `sole`, so the loader argument and later `sole$…`
    // reads resolve instead of being flagged undefined.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("data(sole)\nsole$off <- log(sole$a.1)\n", &p);
    assert!(
        msgs.is_empty(),
        "data()-introduced `sole` must not be flagged, got {msgs:?}"
    );
}

#[test]
fn undefined_symbol_resolves_quoted_data_loader_bindings() {
    let p = CompositeProvider::base_only();
    let msgs = undefined_with(
        "data(\"diabetes\", package = \"lars\")\nx <- scale(diabetes$x)\nprint(missing_name)\n",
        &p,
    );
    assert_eq!(
        msgs.len(),
        1,
        "only `missing_name` should be flagged: {msgs:?}"
    );
    assert!(msgs[0].contains("missing_name"));
}

#[test]
fn undefined_symbol_gated_by_attach() {
    // `attach(df)` puts a data frame's columns on the search path; their names
    // are statically unknowable, so the rule stays silent for the whole file.
    // (This deliberately also silences genuine typos in such files — the
    // accepted, conservative trade-off for a false-positive-only rule.)
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("attach(painters)\ntable(School)\n", &p);
    assert!(
        msgs.is_empty(),
        "attach() should gate the file, got {msgs:?}"
    );
}

#[test]
fn undefined_symbol_gated_by_load() {
    // `load("*.rda")` opaquely introduces bindings, so the file is gated.
    let p = CompositeProvider::base_only();
    let msgs = undefined_with("load(\"wages.rda\")\nprint(BankWages)\n", &p);
    assert!(msgs.is_empty(), "load() should gate the file, got {msgs:?}");
}

// ---------------------------------------------------------------------------
// Autofix
// ---------------------------------------------------------------------------

fn diagnostics(src: &str) -> Vec<arity::linter::Diagnostic> {
    check_document(Path::new("t.R"), src, &LintConfig::default()).expect("lint should succeed")
}

#[test]
fn partial_argument_match_reports_by_default_and_expands_only_the_name() {
    for (name, expanded) in [
        ("al", "alpha"),
        ("`al`", "`alpha`"),
        ("\"al\"", "\"alpha\""),
    ] {
        let src = format!("f <- function(alpha) alpha\nf({name} = # keep\n  1)\n");
        let findings: Vec<_> = diagnostics(&src)
            .into_iter()
            .filter(|d| d.rule == "partial-argument-match")
            .collect();
        assert_eq!(findings.len(), 1, "{src}: {findings:?}");
        let d = &findings[0];
        assert_eq!(
            &src[usize::from(d.range.start())..usize::from(d.range.end())],
            name
        );
        assert_eq!(d.severity, arity::linter::Severity::Warning);
        let fix = d.fix.as_ref().expect("name expansion");
        assert_eq!(fix.applicability, Applicability::Unsafe);
        assert_eq!(
            apply_fixes(&src, std::slice::from_ref(fix), false).output,
            src
        );
        let fixed = apply_fixes(&src, std::slice::from_ref(fix), true).output;
        assert_eq!(
            fixed,
            src.replace(&format!("f({name}"), &format!("f({expanded}"))
        );
        let parsed = arity::parser::parse(&fixed);
        assert!(parsed.diagnostics.is_empty());
        assert_eq!(parsed.cst.to_string(), fixed);
        assert!(
            diagnostics(&fixed)
                .iter()
                .all(|d| d.rule != "partial-argument-match")
        );
    }
}

#[test]
fn partial_argument_match_handles_exact_names_first_and_the_dots_boundary() {
    for src in [
        "f <- function(alpha, alpine) alpha\nf(al = 1, alpine = 2)\n",
        "f <- function(alpha, ..., omega = 1) alpha\nf(al = 1, om = 2)\n",
        "outer <- function() { f <- function(alpha) alpha; f(al = 1) }\n",
        "f <- function(alpha) alpha\ng <- function() f(al = 1)\n",
        "f <- function(`alpha beta`) 1\nf(`alpha b` = 1)\n",
    ] {
        assert_eq!(
            diagnostics(src)
                .iter()
                .filter(|d| d.rule == "partial-argument-match")
                .count(),
            1,
            "{src}"
        );
    }
}

#[test]
fn partial_argument_match_preserves_non_syntactic_formals() {
    for (formal, name, expanded) in [
        ("`alpha beta`", "al", "`alpha beta`"),
        ("`function`", "fun", "`function`"),
        ("`alpha beta`", "'al'", "'alpha beta'"),
    ] {
        let src = format!("f <- function({formal}) 1\nf({name} = 1)\n");
        let fix = diagnostics(&src)
            .into_iter()
            .find(|d| d.rule == "partial-argument-match")
            .and_then(|d| d.fix)
            .expect("partial match has a fix");
        let fixed = apply_fixes(&src, &[fix], true).output;
        assert_eq!(
            fixed,
            src.replace(&format!("f({name}"), &format!("f({expanded}"))
        );
        let parsed = arity::parser::parse(&fixed);
        assert!(parsed.diagnostics.is_empty(), "{fixed}");
        assert_eq!(parsed.cst.to_string(), fixed);
    }
}

#[test]
fn partial_argument_match_withholds_uncertain_or_invalid_calls() {
    for src in [
        "f <- function(alpha) alpha\nf(alpha = 1)\n",
        "f <- function(alpha) alpha\nf(1)\n",
        "f(al = 1)\n",
        "f <- function(alpha, alpine) alpha\nf(al = 1)\n",
        "f <- function(fumble, fooey) 1\nf(f = 1, fo = 2)\n",
        "f <- function(alpha) alpha\nf(a = 1, al = 2)\n",
        "f <- function(alpha) alpha\nf(alpha = 1, al = 2)\n",
        "f <- function(alpha) alpha\nf(alpha = 1, alpha = 2, al = 3)\n",
        "f <- function(alpha) alpha\nf(al = 1, extra = 2)\n",
        "f <- function(alpha) alpha\nf(al = 1, 2)\n",
        "f <- function(..., alpha = 1) alpha\nf(al = 1)\n",
        "f <- function(...) 1\nf(al = 1)\n",
        "f <- function(alpha) alpha\ng <- function(...) f(al = 1, ...)\n",
        "f <- function(alpha) alpha\n1 |> f(al = 2)\n",
        "f <- function(alpha) alpha\n1 %>% f(al = 2)\n",
        "f <- function(alpha) alpha\nf <- function(al) al\nf(al = 1)\n",
        "f <- function(alpha) alpha\ng <- function(f) f(al = 1)\n",
        "if (cond) f <- function(alpha) alpha\nf(al = 1)\n",
        "g <- function(x = (f <- function(alpha) alpha)) f(al = 1)\n",
        "g <- function(x = f <- function(alpha) alpha) f(al = 1)\n",
        "f(al = 1)\nf <- function(alpha) alpha\n",
        "f <- function(alpha) UseMethod(\"f\")\nf(al = 1)\n",
        "f <- function(alpha) base::UseMethod(\"f\")\nf(al = 1)\n",
        "f <- function(alpha) `UseMethod`(\"f\")\nf(al = 1)\n",
        "f <- function(alpha) { \"UseMethod\"(\"f\") }\nf(al = 1)\n",
        "f <- function(alpha) alpha\nassign(\"f\", other)\nf(al = 1)\n",
        "f <- function(alpha) alpha\n\"assign\"(\"f\", other)\nf(al = 1)\n",
        "f <- function(alpha) alpha\ng <- function() f <<- other\nf(al = 1)\n",
        "f <- function(alpha) alpha\nformals(f) <- alist(al = )\nf(al = 1)\n",
        "f <- function(`alpha\\x20beta`) 1\nf(al = 1)\n",
        "f <- function(alpha) alpha\nother::f(al = 1)\n",
    ] {
        let findings = diagnostics(src);
        assert!(
            findings.iter().all(|d| d.rule != "partial-argument-match"),
            "{src}: {findings:?}"
        );
    }
}

#[test]
fn partial_argument_match_resolves_package_local_signatures() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    std::fs::write(r_dir.join("a.R"), "helper <- function(alpha, ...) alpha\n").unwrap();
    std::fs::write(r_dir.join("b.R"), "caller <- function() helper(al = 1)\n").unwrap();
    let result = check_paths(&[dir.path().to_path_buf()]).unwrap();
    assert!(rules_for(&result, "b.R").contains(&"partial-argument-match"));
    for definition in [
        "helper <- function(alpha) UseMethod(\"helper\")\n",
        "if (cond) helper <- function(alpha) alpha\n",
        "helper <- function(alpha) alpha\nhelper <- other\n",
    ] {
        std::fs::write(r_dir.join("a.R"), definition).unwrap();
        let result = check_paths(&[dir.path().to_path_buf()]).unwrap();
        assert!(
            !rules_for(&result, "b.R").contains(&"partial-argument-match"),
            "{definition}"
        );
    }
    std::fs::write(r_dir.join("a.R"), "helper <- function(alpha) alpha\n").unwrap();
    std::fs::write(r_dir.join("c.R"), "assign(\"helper\", other)\n").unwrap();
    let result = check_paths(&[dir.path().to_path_buf()]).unwrap();
    assert!(!rules_for(&result, "b.R").contains(&"partial-argument-match"));
    std::fs::write(r_dir.join("c.R"), "helper <- function(al) al\n").unwrap();
    let result = check_paths(&[r_dir.join("a.R"), r_dir.join("b.R")]).unwrap();
    assert!(!rules_for(&result, "b.R").contains(&"partial-argument-match"));
}

/// A `LintConfig` carrying `[compat]` floors, as `Config::parse_str` would
/// mirror them onto the lint section.
fn compat_config(r: Option<&str>, roxygen2: Option<&str>) -> LintConfig {
    LintConfig {
        compat: arity::config::CompatConfig {
            r: r.map(str::to_string),
            roxygen2: roxygen2.map(str::to_string),
            s7: None,
        },
        ..LintConfig::default()
    }
}

fn diagnostics_with_compat(
    src: &str,
    r: Option<&str>,
    roxygen2: Option<&str>,
) -> Vec<arity::linter::Diagnostic> {
    check_document(Path::new("t.R"), src, &compat_config(r, roxygen2)).expect("lint should succeed")
}

#[test]
fn r_compat_flags_syntax_newer_than_the_floor() {
    let src = "f <- \\(x) x + 1\ny <- c(1, 2) |> sum()\nz <- r\"(a)\"\nprint(c(f, y, z))\n";
    let messages: Vec<String> = diagnostics_with_compat(src, Some("4.0"), None)
        .into_iter()
        .filter(|d| d.rule == "r-compat")
        .map(|d| d.message.body)
        .collect();
    // The lambda and the native pipe need R 4.1; the raw string (4.0) is at
    // the declared floor and passes.
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(messages[0].contains("4.1.0") && messages[0].contains("4.0"));
}

#[test]
fn r_compat_flags_pipe_placeholder_past_41() {
    // The `_` placeholder needs 4.2 even where `|>` itself (4.1) is fine.
    let src = "y <- c(2, 1) |> sort(decreasing = _)\nprint(y)\n";
    let compat: Vec<_> = diagnostics_with_compat(src, Some("4.1"), None)
        .into_iter()
        .filter(|d| d.rule == "r-compat")
        .collect();
    assert_eq!(compat.len(), 1, "{compat:?}");
    assert!(compat[0].message.body.contains("4.2.0"));
}

#[test]
fn r_compat_is_silent_without_a_floor_or_at_a_high_floor() {
    let src = "f <- \\(x) x + 1\ny <- c(1, 2) |> sum(x = _)\nz <- r\"(a)\"\nprint(c(f(1), y, z))\n";
    assert!(diagnostics(src).iter().all(|d| d.rule != "r-compat"));
    assert!(
        diagnostics_with_compat(src, Some("4.2"), None)
            .iter()
            .all(|d| d.rule != "r-compat")
    );
}

#[test]
fn r_compat_lambda_fix_rewrites_to_function() {
    // `\(x)` is exact sugar for `function(x)`, so the rewrite is safe and
    // version-portable; the other constructs have no textual equivalent and
    // carry no fix.
    let src = "f <- \\(x) x + 1\nprint(f(1))\n";
    let diags = diagnostics_with_compat(src, Some("4.0"), None);
    let d = diags
        .iter()
        .find(|d| d.rule == "r-compat")
        .expect("a lambda finding");
    let fix = d.fix.as_ref().expect("lambda carries a fix");
    assert_eq!(fix.applicability, Applicability::Safe);
    let fixed = arity::linter::apply_fixes(src, std::slice::from_ref(fix), false).output;
    assert_eq!(fixed, "f <- function(x) x + 1\nprint(f(1))\n");
    assert!(
        arity::parser::parse(&fixed).diagnostics.is_empty(),
        "fixed output must parse"
    );
    // The pipe finding has no fix.
    let pipe = diagnostics_with_compat("y <- c(1) |> sum()\nprint(y)\n", Some("4.0"), None);
    let pipe_finding = pipe.iter().find(|d| d.rule == "r-compat").unwrap();
    assert!(pipe_finding.fix.is_none());
}

#[test]
fn r_compat_derives_the_floor_from_description() {
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::create_dir(dir.path().join("R")).unwrap();
    std::fs::write(
        dir.path().join("DESCRIPTION"),
        "Package: mypkg\nDepends: R (>= 3.6)\n",
    )
    .unwrap();
    let file = dir.path().join("R/pipe.R");
    std::fs::write(&file, "y <- c(1, 2) |> sum()\nprint(y)\n").unwrap();
    let result = check_paths(std::slice::from_ref(&file)).expect("lint should succeed");
    assert!(
        rules_for(&result, "pipe.R").contains(&"r-compat"),
        "{result:?}"
    );
}

#[test]
fn roxygen2_compat_flags_800_syntax_below_800() {
    let src = "#' Title\n\
               #'\n\
               #' @md\n\
               #' @details Uses `Rd 1+1` inline.\n\
               #' @prop size The size.\n\
               #' @inheritParams other -x\n\
               #' @param `a b` spaced name\n\
               #' @param x plain\n\
               f <- function(`a b`, x) x\n";
    let compat: Vec<_> = diagnostics_with_compat(src, None, Some("7.3.2"))
        .into_iter()
        .filter(|d| d.rule == "roxygen2-compat")
        .collect();
    // `Rd ` span, @prop, @inheritParams filters, backtick-quoted name.
    assert_eq!(compat.len(), 4, "{compat:?}");
    assert!(compat.iter().all(|d| d.message.body.contains("8.0.0")));
    // At an 8.0.0 floor the same constructs are fine.
    assert!(
        diagnostics_with_compat(src, None, Some("8.0.0"))
            .iter()
            .all(|d| d.rule != "roxygen2-compat")
    );
}

#[test]
fn roxygen2_compat_flags_multiline_single_line_tags_at_800() {
    // roxygen2 8.0.0 warns when a single-line tag's value spans lines.
    let src = "#' Title\n\
               #'\n\
               #' @rdname one\n\
               #'   two\n\
               #' @export\n\
               f <- function(x) x\n";
    let compat: Vec<_> = diagnostics_with_compat(src, None, Some("8.0.0"))
        .into_iter()
        .filter(|d| d.rule == "roxygen2-compat")
        .collect();
    assert_eq!(compat.len(), 1, "{compat:?}");
    assert!(compat[0].message.body.contains("@rdname"));
    // Below 8.0.0 the shape is accepted silently by roxygen2 — no finding.
    assert!(
        diagnostics_with_compat(src, None, Some("7.3.2"))
            .iter()
            .all(|d| d.rule != "roxygen2-compat")
    );
    // And without any floor, silence.
    assert!(diagnostics(src).iter().all(|d| d.rule != "roxygen2-compat"));
}

#[test]
fn roxygen2_compat_new_tags_are_not_unknown() {
    // `@prop`/`@R6method` are real roxygen2 8.0.0 tags: the unknown-tag rule
    // must not flag them (version concerns are roxygen2-compat's job).
    let src = "#' Title\n\
               #'\n\
               #' @prop size The size.\n\
               #' @R6method Class$method\n\
               f <- function(x) x\n";
    assert!(
        diagnostics(src)
            .iter()
            .all(|d| d.rule != "roxygen-unknown-tag"),
        "{:?}",
        diagnostics(src)
    );
}

#[test]
fn assignment_in_condition_emits_safe_eq_fix() {
    let src = "if (x = 1) print(x)\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "assignment-in-condition")
        .expect("expected an assignment-in-condition finding");
    let fix = d.fix.as_ref().expect("should carry a fix");
    assert_eq!(fix.applicability, Applicability::Safe);
    assert_eq!(fix.content, "==");

    let out = apply_fixes(src, std::slice::from_ref(fix), false);
    assert_eq!(out.output, "if (x == 1) print(x)\n");
}

#[test]
fn unused_binding_sees_a_closure_read_of_a_reassigned_name() {
    // `h` runs when it is *called*, so the read reaches whichever `fit` is live
    // then — here the second one. Deleting it would change what `h()` prints.
    let src = "fit <- 1\nprint(fit)\n\nfit <- 2\nh <- function() print(fit)\nh()\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(!rules.contains(&"unused-binding"), "got: {rules:?}");
}

#[test]
fn unused_binding_emits_unsafe_deletion_fix() {
    let src = "x <- 1\nprint(2)\n";
    let diags = diagnostics(src);
    let d = diags
        .iter()
        .find(|d| d.rule == "unused-binding")
        .expect("expected an unused-binding finding");
    let fix = d.fix.as_ref().expect("should carry a fix");
    assert_eq!(fix.applicability, Applicability::Unsafe);

    // Safe-only application is a no-op; opting in deletes the whole statement,
    // leaving no orphaned blank line.
    assert_eq!(
        apply_fixes(src, std::slice::from_ref(fix), false).output,
        src
    );
    assert_eq!(
        apply_fixes(src, std::slice::from_ref(fix), true).output,
        "print(2)\n"
    );
}

/// `implicit-assignment` is default-off (opt-in), so exercise it through an
/// explicit `select` rather than the default rule set.
fn implicit_assignment_diags(src: &str) -> Vec<arity::linter::Diagnostic> {
    let config = LintConfig {
        select: Some(vec!["implicit-assignment".to_string()]),
        ..LintConfig::default()
    };
    check_document(Path::new("t.R"), src, &config).expect("lint should succeed")
}

#[test]
fn implicit_assignment_is_default_off() {
    // Idiomatic wrappers make it noisy on by default; it must stay opt-in.
    assert!(
        !diagnostics("mean(x <- 1:10)\n")
            .iter()
            .any(|d| d.rule == "implicit-assignment"),
        "implicit-assignment should not fire under the default rule set"
    );
}

#[test]
fn implicit_assignment_flags_assignment_in_call_arg() {
    // An assignment buried in a call argument is easy to miss; flag it.
    let d = implicit_assignment_diags("mean(x <- 1:10)\n")
        .into_iter()
        .find(|d| d.rule == "implicit-assignment")
        .expect("expected an implicit-assignment finding");
    // No autofix — extracting the assignment is a semantic restructuring.
    assert!(d.fix.is_none());
}

#[test]
fn implicit_assignment_flags_subscript_and_right_assign() {
    for src in ["x[y <- 2]\n", "foo(1:10 -> x)\n", "foo(a = b <- 1)\n"] {
        assert!(
            implicit_assignment_diags(src)
                .iter()
                .any(|d| d.rule == "implicit-assignment"),
            "expected implicit-assignment for {src:?}"
        );
    }
}

#[test]
fn implicit_assignment_ignores_statements_conditions_and_walrus() {
    // Top-level and block statements are not implicit; the `if`/`while`
    // condition case belongs to `assignment-in-condition`; the data.table /
    // rlang walrus (`:=`) and named args / default args are left alone.
    for src in [
        "x <- 1\n",
        "if (a) z <- 1\n",
        "if (x = 1) print(x)\n",
        "dt[, x := 1]\n",
        "foo(x = 1)\n",
        "function(x = 1) x\n",
    ] {
        assert!(
            !implicit_assignment_diags(src)
                .iter()
                .any(|d| d.rule == "implicit-assignment"),
            "did not expect implicit-assignment for {src:?}"
        );
    }
}

/// `undesirable-function` is default-off, so exercise it through an explicit
/// `select`. `rules` carries the `[lint.rules.undesirable-function]` table.
fn undesirable_diags(
    src: &str,
    rules: arity::config::RulesConfig,
) -> Vec<arity::linter::Diagnostic> {
    let config = LintConfig {
        select: Some(vec!["undesirable-function".to_string()]),
        rules,
        ..LintConfig::default()
    };
    check_document(Path::new("t.R"), src, &config)
        .expect("lint should succeed")
        .into_iter()
        .filter(|d| d.rule == "undesirable-function")
        .collect()
}

/// A `[lint.rules.undesirable-function]` table. `functions` of `None` keeps the
/// built-in default set (the `extend-functions`-only case). Deserialization of
/// the TOML itself is covered by the `src/config.rs` unit tests and end-to-end
/// by `tests/config.rs`.
fn undesirable_config(
    functions: Option<&[(&str, &str)]>,
    extend: &[(&str, &str)],
) -> arity::config::RulesConfig {
    fn map(pairs: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }
    let mut undesirable_function = arity::config::UndesirableFunctionConfig::default();
    if let Some(functions) = functions {
        undesirable_function.functions = map(functions);
    }
    undesirable_function.extend_functions = map(extend);
    arity::config::RulesConfig {
        undesirable_function,
        ..Default::default()
    }
}

#[test]
fn undesirable_function_is_default_off() {
    // Which functions are undesirable is a per-project policy, so the rule is
    // opt-in even though it ships a default set.
    assert!(
        !diagnostics("attach(mtcars)\n")
            .iter()
            .any(|d| d.rule == "undesirable-function"),
        "undesirable-function should not fire under the default rule set"
    );
}

#[test]
fn undesirable_function_flags_a_default_set_call() {
    let d = undesirable_diags("attach(mtcars)\n", Default::default())
        .into_iter()
        .next()
        .expect("expected an undesirable-function finding");
    assert!(d.message.body.contains("attach"), "{:?}", d.message);
    // The configured suggestion rides along on the diagnostic.
    assert!(
        d.message
            .suggestion
            .as_deref()
            .is_some_and(|s| s.contains("with()")),
        "{:?}",
        d.message
    );
    // No autofix: only the author knows what to call instead.
    assert!(d.fix.is_none());
}

#[test]
fn undesirable_function_span_covers_only_the_callee() {
    // Tight span: the caret points at the name, not the whole call.
    let src = "attach(mtcars)\n";
    let d = undesirable_diags(src, Default::default())
        .into_iter()
        .next()
        .expect("expected a finding");
    let (start, end) = (usize::from(d.range.start()), usize::from(d.range.end()));
    assert_eq!(&src[start..end], "attach");
}

#[test]
fn undesirable_function_functions_replaces_the_default_set() {
    // `functions` is a replacement, so a default name stops firing...
    let cfg = undesirable_config(Some(&[("sapply", "use `vapply()`")]), &[]);
    assert!(undesirable_diags("attach(mtcars)\n", cfg.clone()).is_empty());
    // ...and the configured one starts.
    let d = undesirable_diags("sapply(x, length)\n", cfg)
        .into_iter()
        .next()
        .expect("expected a finding for the configured name");
    assert!(
        d.message
            .suggestion
            .as_deref()
            .is_some_and(|s| s.contains("vapply()")),
        "{:?}",
        d.message
    );
}

#[test]
fn undesirable_function_extend_functions_keeps_the_defaults() {
    let cfg = undesirable_config(None, &[("sapply", "use `vapply()`")]);
    assert_eq!(undesirable_diags("attach(mtcars)\n", cfg.clone()).len(), 1);
    assert_eq!(undesirable_diags("sapply(x, length)\n", cfg).len(), 1);
}

#[test]
fn undesirable_function_empty_suggestion_yields_a_bare_message() {
    let cfg = undesirable_config(Some(&[("attach", "")]), &[]);
    let d = undesirable_diags("attach(mtcars)\n", cfg)
        .into_iter()
        .next()
        .expect("expected a finding");
    assert!(d.message.body.contains("attach"), "{:?}", d.message);
    // An empty suggestion is "no alternative", not an empty rendered clause.
    assert!(d.message.suggestion.is_none(), "{:?}", d.message);
}

#[test]
fn undesirable_function_empty_table_silences_the_rule() {
    let cfg = undesirable_config(Some(&[]), &[]);
    assert!(undesirable_diags("attach(mtcars)\n", cfg).is_empty());
}

#[test]
fn undesirable_function_ignores_a_locally_shadowed_callee() {
    // A user-defined `attach` is not base R's; flagging it would be a false
    // positive.
    let src = "attach <- function(x) x\nattach(1)\n";
    assert!(
        undesirable_diags(src, Default::default()).is_empty(),
        "a locally-defined `attach` is not the base one"
    );
}

#[test]
fn undesirable_function_ignores_a_namespace_qualified_call() {
    // v1 is bare-name only, consistent with arity's namespace-confirmation gate
    // everywhere else.
    for src in ["base::attach(mtcars)\n", "utils::attach(mtcars)\n"] {
        assert!(
            undesirable_diags(src, Default::default()).is_empty(),
            "expected no finding for {src:?}"
        );
    }
}

#[test]
fn undesirable_function_ignores_non_call_positions() {
    // A bare symbol read (`sapply(x, setwd)`) is not a call of the undesirable
    // function; lintr's `symbol_is_undesirable` behavior is out of scope for v1.
    assert!(undesirable_diags("f(setwd)\n", Default::default()).is_empty());
    // Nor is a same-named argument, list element, or string.
    for src in ["f(attach = 1)\n", "list(attach = 1)\n", "\"attach\"\n"] {
        assert!(
            undesirable_diags(src, Default::default()).is_empty(),
            "expected no finding for {src:?}"
        );
    }
}

#[test]
fn undesirable_function_flags_a_user_added_non_base_name() {
    // arity cannot attribute an arbitrary package function to a namespace, so a
    // user-added name is gated on the shadow check alone — otherwise user
    // config would silently no-op.
    let cfg = undesirable_config(None, &[("my_helper", "use `helper2()`")]);
    assert_eq!(undesirable_diags("my_helper(1)\n", cfg.clone()).len(), 1);
    // ...but a local definition still suppresses it.
    assert!(undesirable_diags("my_helper <- function(x) x\nmy_helper(1)\n", cfg).is_empty());
}

#[test]
fn undesirable_function_respects_lint_skip() {
    // Also checks the tight callee-only span still falls inside the suppressed
    // node's range (the whole `CALL_EXPR`).
    let src = "# arity-lint skip undesirable-function: deliberate, see #123\nattach(mtcars)\n";
    assert!(undesirable_diags(src, Default::default()).is_empty());
}

fn rule_diags(src: &str, rule: &'static str) -> Vec<arity::linter::Diagnostic> {
    diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == rule)
        .collect()
}

#[test]
fn for_loop_index_flags_a_reused_sequence_symbol() {
    let d = rule_diags("for (x in x) print(x)\n", "for-loop-index");
    assert_eq!(d.len(), 1, "got: {d:?}");
    // The span covers the whole `x in x` clause, not the enclosing statement.
    assert_eq!(
        &"for (x in x) print(x)\n"[usize::from(d[0].range.start())..usize::from(d[0].range.end())],
        "x in x"
    );
    assert!(d[0].fix.is_none(), "renaming an index is not mechanical");
}

#[test]
fn for_loop_index_flags_a_nested_sequence_symbol() {
    assert_eq!(
        rule_diags("for (i in seq_along(i)) print(i)\n", "for-loop-index").len(),
        1
    );
    assert_eq!(
        rule_diags("for (nm in names(nm)) print(nm)\n", "for-loop-index").len(),
        1
    );
    assert_eq!(
        rule_diags("for (x in rev(sort(x))) print(x)\n", "for-loop-index").len(),
        1
    );
}

#[test]
fn for_loop_index_ignores_a_distinct_sequence() {
    assert!(rule_diags("for (i in seq_along(x)) print(i)\n", "for-loop-index").is_empty());
    assert!(rule_diags("for (i in 1:10) print(i)\n", "for-loop-index").is_empty());
}

#[test]
fn for_loop_index_ignores_base_function_lookup() {
    let src = "strategy <- 1\n\
               for (class in class(strategy)) print(class)\n\
               print(class(strategy))\n";
    assert!(rule_diags(src, "for-loop-index").is_empty());
}

#[test]
fn for_loop_index_ignores_non_read_name_positions() {
    // `$`/`@` field names and named-argument names are not symbol reads, so the
    // index is not actually re-used. (jarl flags the `list(x = 1)` shape; the
    // semantic model's read set makes arity precise here.)
    assert!(rule_diags("for (x in df$x) print(x)\n", "for-loop-index").is_empty());
    assert!(rule_diags("for (x in obj@x) print(x)\n", "for-loop-index").is_empty());
    assert!(rule_diags("for (x in list(x = 1)) print(x)\n", "for-loop-index").is_empty());
    assert!(rule_diags("for (x in df[[\"x\"]]) print(x)\n", "for-loop-index").is_empty());
}

#[test]
fn for_loop_index_ignores_a_shadowing_lambda_parameter() {
    // The `f` read is the lambda's own parameter, evaluated while the sequence
    // is built — it never refers to the loop index.
    let src = "for (f in lapply(xs, function(f) f)) print(f)\n";
    assert!(rule_diags(src, "for-loop-index").is_empty());
}

#[test]
fn for_loop_dup_index_flags_a_nested_reuse() {
    let src = "for (i in 1:10) {\n  for (i in 1:5) {\n    print(i)\n  }\n}\n";
    let d = rule_diags(src, "for-loop-dup-index");
    assert_eq!(d.len(), 1, "only the inner loop is flagged; got: {d:?}");
    assert_eq!(
        &src[usize::from(d[0].range.start())..usize::from(d[0].range.end())],
        "i in 1:5"
    );
    assert!(d[0].fix.is_none(), "renaming an index is not mechanical");
}

#[test]
fn for_loop_dup_index_flags_the_innermost_of_a_triple_nest() {
    let src =
        "for (i in a) {\n  for (j in b) {\n    for (i in c) {\n      print(i)\n    }\n  }\n}\n";
    let d = rule_diags(src, "for-loop-dup-index");
    assert_eq!(d.len(), 1, "got: {d:?}");
    assert_eq!(
        &src[usize::from(d[0].range.start())..usize::from(d[0].range.end())],
        "i in c"
    );
}

#[test]
fn for_loop_dup_index_ignores_distinct_and_sequential_indices() {
    let nested = "for (i in a) {\n  for (j in b) {\n    print(i + j)\n  }\n}\n";
    assert!(rule_diags(nested, "for-loop-dup-index").is_empty());
    // Sibling loops reuse the name harmlessly — neither is live inside the other.
    let sequential = "for (i in a) print(i)\nfor (i in b) print(i)\n";
    assert!(rule_diags(sequential, "for-loop-dup-index").is_empty());
}

#[test]
fn for_loop_dup_index_stops_at_a_function_boundary() {
    // Confirmed against Rscript: the closure's `i` lives in its own frame, so
    // the outer index is untouched. (jarl flags this; arity does not.)
    let src = "for (i in 1:3) {\n  f <- function() {\n    for (i in 1:10) NULL\n  }\n  f()\n}\n";
    assert!(rule_diags(src, "for-loop-dup-index").is_empty());
}

/// The `(start, end)` byte offsets of the substring `needle` in `src`, for
/// asserting a finding's span.
fn span_of(src: &str, needle: &str, from: usize) -> (u32, u32) {
    let start = src[from..].find(needle).expect("needle in source") + from;
    (start as u32, (start + needle.len()) as u32)
}

#[test]
fn duplicated_function_definition_flags_the_redefinition() {
    let src = "f <- function(x) x\nf <- function(x) x + 1\nf(1)\n";
    let diags = rule_diags(src, "duplicated-function-definition");
    assert_eq!(diags.len(), 1, "{diags:?}");
    // The span is the *second* definition's name token, and the message points
    // back at the shadowed one.
    let (start, end) = span_of(src, "f", 19);
    assert_eq!(
        (
            u32::from(diags[0].range.start()),
            u32::from(diags[0].range.end())
        ),
        (start, end)
    );
    assert!(
        diags[0].message.body.contains("line 1"),
        "message should name the shadowed definition's line: {}",
        diags[0].message.body
    );
}

#[test]
fn duplicated_function_definition_reports_each_extra_definition() {
    let src = "f <- function() 1\nf <- function() 2\nf <- function() 3\nf()\n";
    let diags = rule_diags(src, "duplicated-function-definition");
    assert_eq!(diags.len(), 2, "{diags:?}");
}

#[test]
fn duplicated_function_definition_ignores_a_use_between_definitions() {
    // Redefinition after a genuine use is a deliberate (if unusual) rewrite,
    // not a duplicated definition: the first one did run.
    let src = "f <- function(x) x\nprint(f(1))\nf <- function(x) x + 1\nf(2)\n";
    assert!(rule_diags(src, "duplicated-function-definition").is_empty());
}

#[test]
fn duplicated_function_definition_flags_despite_a_recursive_self_reference() {
    // A recursive call inside the *first* definition's own body resolves at
    // call time — to the surviving second definition — so it is no evidence
    // that the first one was ever used.
    let src =
        "fact <- function(n) if (n <= 1) 1 else n * fact(n - 1)\nfact <- function(n) 2\nfact(3)\n";
    let diags = rule_diags(src, "duplicated-function-definition");
    assert_eq!(diags.len(), 1, "{diags:?}");
}

#[test]
fn duplicated_function_definition_ignores_conditional_definitions() {
    // Only one branch runs, so this is a legitimate definition-by-condition.
    let src = "if (cond) {\n  f <- function() 1\n} else {\n  f <- function() 2\n}\nf()\n";
    assert!(rule_diags(src, "duplicated-function-definition").is_empty());
}

#[test]
fn duplicated_function_definition_ignores_distinct_frames() {
    // A nested `f` is a different variable from the top-level `f`.
    let src = "f <- function() 1\ng <- function() {\n  f <- function() 2\n  f()\n}\nf()\ng()\n";
    assert!(rule_diags(src, "duplicated-function-definition").is_empty());
}

#[test]
fn duplicated_function_definition_flags_inside_a_function_body() {
    let src = "outer <- function() {\n  helper <- function() 1\n  helper <- function() 2\n  helper()\n}\nouter()\n";
    let diags = rule_diags(src, "duplicated-function-definition");
    assert_eq!(diags.len(), 1, "{diags:?}");
}

#[test]
fn duplicated_function_definition_ignores_non_function_values() {
    // Reassigning a function name to a value is not a duplicated *definition*;
    // neither is a name bound twice to non-function values.
    for src in [
        "f <- function() 1\nf <- 2\nprint(f)\n",
        "f <- 1\nf <- function() 2\nf()\n",
        "x <- 1\nx <- 2\nprint(x)\n",
    ] {
        assert!(
            rule_diags(src, "duplicated-function-definition").is_empty(),
            "should not flag: {src:?}"
        );
    }
}

#[test]
fn duplicated_function_definition_reports_without_a_fix() {
    // Report-only: which of the two definitions the author meant to keep is a
    // judgement call, so there is nothing mechanical to apply.
    let src = "f <- function() 1\nf <- function() 2\nf()\n";
    let diags = rule_diags(src, "duplicated-function-definition");
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert!(diags[0].fix.is_none());
}

#[test]
fn fix_output_parses_and_is_format_idempotent() {
    use arity::formatter::{FormatStyle, format_with_style};
    use arity::parser::parse;

    let src = "x <- 1\nprint(2)\n";
    let fixes: Vec<_> = diagnostics(src).into_iter().filter_map(|d| d.fix).collect();
    let fixed = apply_fixes(src, &fixes, true).output;
    assert_eq!(fixed, "print(2)\n");

    assert!(
        parse(&fixed).diagnostics.is_empty(),
        "fixed output must parse cleanly"
    );
    let formatted = format_with_style(&fixed, FormatStyle::default()).expect("formats");
    let twice = format_with_style(&formatted, FormatStyle::default()).expect("formats");
    assert_eq!(formatted, twice, "fixed output should be format-idempotent");
}

#[test]
fn cli_fix_applies_safe_fixes_and_leaves_unsafe() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("fix.R");
    std::fs::write(&path, "if (x = 1) {\n  y <- 2\n}\n").expect("failed to write file");

    let output = run_cli(["lint", "--fix", path.to_str().unwrap()]);
    // The `=`→`==` fix lands; the unused `y` (unsafe) remains, so exit is 1.
    assert_eq!(output.status.code(), Some(1));
    let content = std::fs::read_to_string(&path).expect("read back");
    assert_eq!(content, "if (x == 1) {\n  y <- 2\n}\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("1 fix applied"), "got: {stderr}");
}

#[test]
fn cli_fix_unsafe_clears_top_level_findings() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("fix.R");
    // `x` is bound so the only findings are the two this test exercises
    // (assignment-in-condition + the unused `unused`); otherwise the now-default
    // `undefined-symbol` rule would flag the read of `x`.
    std::fs::write(&path, "x <- 0\nif (x = 1) print(x)\nunused <- 2\n")
        .expect("failed to write file");

    let output = run_cli(["lint", "--fix", "--unsafe-fixes", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0));
    let content = std::fs::read_to_string(&path).expect("read back");
    // `=`→`==` (safe) and the top-level unused deletion (unsafe) both land.
    assert_eq!(content, "x <- 0\nif (x == 1) print(x)\n");
}

#[test]
fn cli_fix_withholds_unsafe_deletion_that_would_empty_a_block() {
    // Deleting the sole statement of a block would leave `{\n}`, which the
    // formatter rewrites to `{}` — withholding here is the autofix-correctness
    // discipline (correct-by-construction or withhold). The finding is still
    // reported (exit 1) and the file stays format-clean.
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("fix.R");
    std::fs::write(&path, "if (cond) {\n  unused <- 2\n}\n").expect("failed to write file");

    let output = run_cli(["lint", "--fix", "--unsafe-fixes", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    let content = std::fs::read_to_string(&path).expect("read back");
    assert_eq!(content, "if (cond) {\n  unused <- 2\n}\n");

    // The withheld result must pass `format --check`.
    let check = run_cli(["format", "--check", path.to_str().unwrap()]);
    assert!(
        check.status.success(),
        "withheld output should be format-clean; stderr: {}",
        String::from_utf8_lossy(&check.stderr)
    );
}

#[test]
fn unused_binding_withholds_fix_for_chained_assignment() {
    // `a <- b <- f()`: the outer target `a` is unused, but deleting the whole
    // statement would also drop the live inner `b <- f()` (read on the next
    // line), leaving `b` undefined — a semantic change. Withhold the fix; the
    // finding is still reported. (Reduced from MASS/R/corresp.R:141,
    // `vlab.real <- vlab <- paste("Var", 1L:p)`.)
    let src = "a <- b <- f()\nuse(b)\n";
    let unused: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "unused-binding")
        .collect();
    assert_eq!(unused.len(), 1, "only the outer target `a` is unused");
    assert!(
        unused[0].fix.is_none(),
        "chained-assignment deletion is unsafe: it drops the live inner binding"
    );
}

#[test]
fn cli_fix_fixpoint_clears_multiple_unused_bindings() {
    let dir = tempdir().expect("failed to create temp dir");
    let path = dir.path().join("fix.R");
    // Two independent unused bindings; both should be removed in one invocation.
    std::fs::write(&path, "a <- 1\nb <- 2\nprint(3)\n").expect("failed to write file");

    let output = run_cli(["lint", "--fix", "--unsafe-fixes", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(0));
    let content = std::fs::read_to_string(&path).expect("read back");
    assert_eq!(content, "print(3)\n");
}

// ---------------------------------------------------------------------------
// Phase 1 syntactic rules (built on §I1 matchers).
// ---------------------------------------------------------------------------

/// The fix carried by the single finding of `rule` in `src`, applied (safe-only).
fn fixed_output(src: &str, rule: &str) -> String {
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == rule)
        .unwrap_or_else(|| panic!("expected a {rule} finding"));
    let fix = d.fix.as_ref().expect("finding should carry a fix");
    assert_eq!(fix.applicability, Applicability::Safe);
    apply_fixes(src, std::slice::from_ref(fix), false).output
}

#[test]
fn undefined_symbol_ignores_reserved_constants() {
    // Reserved literal constants are not symbol references; `undefined-symbol`
    // must never flag them.
    let src = "print(c(TRUE, FALSE, NA, NULL, Inf, NaN, NA_integer_))\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(!rules.contains(&"undefined-symbol"), "got: {rules:?}");
}

#[test]
fn lint_flags_duplicated_arguments() {
    let src = "f(a = 1, a = 2)\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(rules.contains(&"duplicated-arguments"), "got: {rules:?}");
}

#[test]
fn duplicated_arguments_ignores_distinct_and_positional() {
    let rules: Vec<&str> = diagnostics("f(a = 1, b = 2, 3, 4)\n")
        .iter()
        .map(|d| d.rule)
        .collect();
    assert!(!rules.contains(&"duplicated-arguments"), "got: {rules:?}");
}

#[test]
fn duplicated_arguments_ignores_c_call() {
    // `c()` takes `...`, so repeated names are legal and idiomatic (e.g. cli
    // message vectors: `c("i" = ..., "i" = ...)`). See the tidyr survey.
    let src = "cli::cli_abort(c(i = \"one\", i = \"two\"))\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(!rules.contains(&"duplicated-arguments"), "got: {rules:?}");
}

#[test]
fn duplicated_arguments_still_flags_list_call() {
    // `list()` duplicate names are almost always a bug, so keep flagging them.
    let rules: Vec<&str> = diagnostics("list(a = 1, a = 2)\n")
        .iter()
        .map(|d| d.rule)
        .collect();
    assert!(rules.contains(&"duplicated-arguments"), "got: {rules:?}");
}

#[test]
fn missing_argument_flags_empty_call_slots() {
    let src = "paste(\"a\", , \"b\")\nf(, x)\ng(a,,b)\n";
    let findings: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "missing-argument")
        .collect();
    assert_eq!(findings.len(), 3, "got: {findings:?}");
    for finding in findings {
        let start: usize = finding.range.start().into();
        let end: usize = finding.range.end().into();
        assert_eq!(&src[start..end], ",");
        assert!(finding.fix.is_none(), "missing arguments have no safe fix");
    }
}

#[test]
fn missing_argument_ignores_trailing_commas_and_missing_formals() {
    let call_src = "f(a,)\ng(,)\nh()\n";
    let findings: Vec<_> = diagnostics(call_src)
        .into_iter()
        .filter(|d| d.rule == "missing-argument")
        .collect();
    // `g(,)` has a leading missing argument followed by a valid trailing comma.
    assert_eq!(findings.len(), 1, "got: {findings:?}");

    let formal_findings: Vec<_> = diagnostics("fun <- function(x, y = ) x\n")
        .into_iter()
        .filter(|d| d.rule == "missing-argument")
        .collect();
    assert!(formal_findings.is_empty(), "got: {formal_findings:?}");
}

#[test]
fn missing_argument_ignores_empty_subscripts() {
    let src = "x[, 1]\nx[1, , drop = FALSE]\nx[[, 1]]\n";
    let findings: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "missing-argument")
        .collect();
    assert!(findings.is_empty(), "got: {findings:?}");
}

#[test]
fn rep_times_ignored_flags_both_named_arguments_without_a_fix() {
    let src = "rep(x, times = 2, length.out = 10)\nrep(x, length.out = n, times = k)\n";
    let findings: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "rep-times-ignored")
        .collect();
    assert_eq!(findings.len(), 2, "got: {findings:?}");
    for finding in findings {
        let start: usize = finding.range.start().into();
        let end: usize = finding.range.end().into();
        assert_eq!(&src[start..end], "times");
        assert!(finding.fix.is_none(), "the rule must not remove `times`");
    }
}

#[test]
fn rep_times_ignored_requires_base_rep_and_both_named_arguments() {
    let src = "rep <- function(...) NULL\nrep(x, times = 2, length.out = 10)\nbase::rep(x, times = 2, length.out = 10)\nrep(x, times = 2)\nrep(x, length.out = 10)\n";
    let findings: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "rep-times-ignored")
        .collect();
    assert!(findings.is_empty(), "got: {findings:?}");
}

#[test]
fn redundant_equals_true_drops_comparison() {
    assert_eq!(
        unsafe_fixed_output("if (x == TRUE) f()\n", "redundant-equals"),
        "if (x) f()\n"
    );
    // Literal on either side.
    assert_eq!(
        unsafe_fixed_output("print(TRUE == x)\n", "redundant-equals"),
        "print(x)\n"
    );
}

#[test]
fn redundant_equals_false_negates() {
    assert_eq!(
        unsafe_fixed_output("print(x == FALSE)\n", "redundant-equals"),
        "print(!x)\n"
    );
}

#[test]
fn redundant_equals_fix_is_unsafe() {
    let d = diagnostics("stopifnot(v == TRUE)\n")
        .into_iter()
        .find(|d| d.rule == "redundant-equals")
        .expect("expected a redundant-equals finding");
    assert_eq!(
        d.fix.as_ref().expect("should carry a fix").applicability,
        Applicability::Unsafe
    );
}

#[test]
fn redundant_equals_withholds_fix_for_dropped_comment() {
    let d = diagnostics("stopifnot((v # keep me\n  == TRUE))\n")
        .into_iter()
        .find(|d| d.rule == "redundant-equals")
        .expect("expected a redundant-equals finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn redundant_equals_withholds_fix_for_complex_operand() {
    // `a + b == FALSE` parses as `(a + b) == FALSE`; `!a + b` would misparse, so
    // the fix is withheld — but the finding is still reported.
    let d = diagnostics("print(a + b == FALSE)\n")
        .into_iter()
        .find(|d| d.rule == "redundant-equals")
        .expect("expected a redundant-equals finding");
    assert!(d.fix.is_none(), "complex operand should withhold the fix");
}

#[test]
fn equals_na_rewrites_to_is_na() {
    assert_eq!(
        fixed_output("if (x == NA) f()\n", "equals-na"),
        "if (is.na(x)) f()\n"
    );
    assert_eq!(
        fixed_output("print(NA == y)\n", "equals-na"),
        "print(is.na(y))\n"
    );
}

#[test]
fn equals_nan_reports_comparisons_and_fixes_safe_shapes() {
    assert_eq!(
        fixed_output("if (x == NaN) f()\n", "equals-nan"),
        "if (is.nan(x)) f()\n"
    );
    assert_eq!(
        fixed_output("print(NaN != y)\n", "equals-nan"),
        "print(!is.nan(y))\n"
    );
    assert_eq!(
        fixed_output("print(x %in% NaN)\n", "equals-nan"),
        "print(is.nan(x))\n"
    );

    let reversed = diagnostics("print(NaN %in% x)\n")
        .into_iter()
        .find(|d| d.rule == "equals-nan")
        .expect("expected an equals-nan finding");
    assert!(
        reversed.fix.is_none(),
        "reversed membership is not equivalent"
    );
}

#[test]
fn equals_null_reports_comparisons_but_never_fixes_membership() {
    assert_eq!(
        fixed_output("if (x == NULL) f()\n", "equals-null"),
        "if (is.null(x)) f()\n"
    );
    assert_eq!(
        fixed_output("print(NULL != y)\n", "equals-null"),
        "print(!is.null(y))\n"
    );

    for source in ["print(x %in% NULL)\n", "print(NULL %in% x)\n"] {
        let finding = diagnostics(source)
            .into_iter()
            .find(|d| d.rule == "equals-null")
            .expect("expected an equals-null finding");
        assert!(finding.fix.is_none(), "NULL membership is not equivalent");
    }
}

#[test]
fn equals_special_constant_withholds_fix_when_helper_is_shadowed() {
    for (source, rule) in [
        (
            "is.nan <- function(x) FALSE\nprint(x == NaN)\n",
            "equals-nan",
        ),
        (
            "is.null <- function(x) FALSE\nprint(x == NULL)\n",
            "equals-null",
        ),
    ] {
        let finding = diagnostics(source)
            .into_iter()
            .find(|d| d.rule == rule)
            .expect("expected a special-constant comparison finding");
        assert!(
            finding.fix.is_none(),
            "shadowed helper must not be introduced"
        );
    }
}

#[test]
fn equals_special_constant_ignores_other_operators_and_double_constants() {
    let rules =
        diagnostics("print(x < NaN)\nprint(x + NULL)\nprint(NaN == NaN)\nprint(NULL != NULL)\n");
    assert!(!rules.iter().any(|d| d.rule == "equals-nan"));
    assert!(!rules.iter().any(|d| d.rule == "equals-null"));
}

#[test]
fn redundant_ifelse_collapses() {
    assert_eq!(
        fixed_output("print(ifelse(cond, TRUE, FALSE))\n", "redundant-ifelse"),
        "print(cond)\n"
    );
    assert_eq!(
        fixed_output("print(ifelse(cond, FALSE, TRUE))\n", "redundant-ifelse"),
        "print(!cond)\n"
    );
}

#[test]
fn redundant_ifelse_ignores_non_constant_branches() {
    let rules: Vec<&str> = diagnostics("print(ifelse(cond, a, b))\n")
        .iter()
        .map(|d| d.rule)
        .collect();
    assert!(!rules.contains(&"redundant-ifelse"), "got: {rules:?}");
}

#[test]
fn all_equal_flags_direct_truth_tests_with_unsafe_fixes() {
    let source = "if (all.equal(x, y)) f()\nwhile (all.equal(x, y)) g()\n!all.equal(x, y)\nisFALSE(all.equal(x, y))\n";
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "all-equal")
        .collect();
    assert_eq!(findings.len(), 4, "got: {findings:?}");
    for finding in findings {
        let fix = finding.fix.expect("truth tests should have a rewrite");
        assert_eq!(fix.applicability, Applicability::Unsafe);
        assert!(fix.content.contains("isTRUE(all.equal(x, y))"));
    }
}

#[test]
fn all_equal_requires_base_callees_and_direct_truth_testing() {
    let source = "all.equal <- function(x, y) TRUE\nif (all.equal(x, y)) f()\nbase::all.equal(x, y)\nprint(all.equal(x, y))\nisFALSE <- function(x) x\nisFALSE(base::all.equal(x, y))\n";
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "all-equal")
        .collect();
    assert!(findings.is_empty(), "got: {findings:?}");
}

#[test]
fn pipe_return_flags_direct_call_and_bare_name_stages_without_a_fix() {
    let source = "f <- function(x, y) {\n  x %>% sum() %>% return()\n  x %>% return(y)\n  x %>% return\n  FALSE\n}\n";
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "pipe-return")
        .collect();
    assert_eq!(findings.len(), 3, "got: {findings:?}");
    let spans: Vec<_> = findings
        .iter()
        .map(|d| &source[usize::from(d.range.start())..usize::from(d.range.end())])
        .collect();
    assert_eq!(spans, ["return()", "return(y)", "return"]);
    assert!(findings.iter().all(|finding| finding.fix.is_none()));
}

#[test]
fn pipe_return_requires_a_direct_base_return_on_a_magrittr_stage() {
    let source = "f <- function(x) {\n  return(x %>% sum())\n  x %>% wrapper(return())\n  x %T>% return()\n}\ng <- function(x) {\n  return <- function(value) value\n  x %>% return()\n}\nh <- function(x) {\n  `%>%` <- function(lhs, rhs) rhs\n  x %>% return()\n}\nbase::return(x %>% sum())\n";
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "pipe-return")
        .collect();
    assert!(findings.is_empty(), "got: {findings:?}");
}

#[test]
fn native_pipe_return_is_a_syntax_error() {
    let findings = diagnostics("f <- function(x) x |> return()\n");
    assert_eq!(findings.len(), 1, "got: {findings:?}");
    assert_eq!(findings[0].rule, "syntax-error");
    assert!(
        findings[0]
            .message
            .body
            .contains("function 'return' not supported in RHS call of a pipe")
    );
}

#[test]
fn function_return_assignment_flags_direct_assignments_without_a_fix() {
    let source = "f <- function() {\n  return(x <- value())\n}\ng <- function() {\n  return(value() -> x)\n}\n";
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "function-return-assignment")
        .collect();
    assert_eq!(findings.len(), 2, "got: {findings:?}");
    assert!(findings.iter().all(|finding| finding.fix.is_none()));
}

#[test]
fn function_return_assignment_requires_base_return_and_a_direct_assignment() {
    let source = "return <- function(x) x\nreturn(x <- 1)\nbase::return(y <- 2)\nreturn(f(z <- 3))\nreturn(value = 4)\n";
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "function-return-assignment")
        .collect();
    assert!(findings.is_empty(), "got: {findings:?}");
}

#[test]
fn sprintf_validates_literal_formats() {
    let findings: Vec<_> = diagnostics(
        "sprintf(\"%q\", x)\nsprintf(\"%s %d\", x)\nsprintf(\"%2$s\", x)\nsprintf(\"%s\", x, y)\n",
    )
    .into_iter()
    .filter(|d| d.rule == "sprintf")
    .collect();
    assert_eq!(findings.len(), 4, "{findings:?}");
    assert!(findings[0].message.body.contains("conversion"));
    assert!(findings[1].message.body.contains("missing"));
    assert!(findings[2].message.body.contains("missing"));
    assert!(findings[3].message.body.contains("excess"));
}

#[test]
fn sprintf_handles_percent_positions_stars_and_recycling() {
    let rules: Vec<_> = diagnostics(
        "sprintf(\"%% %2$*1$.*3$f\", 8, x, 2)\nsprintf(c(\"%s\", \"%d\"), x)\nsprintf(\"\\x25s\", x)\n",
    )
            .into_iter()
            .filter(|d| d.rule == "sprintf")
            .collect();
    assert!(rules.is_empty(), "{rules:?}");
}

#[test]
fn sprintf_counts_star_arguments() {
    let findings: Vec<_> = diagnostics("sprintf(\"%*.*f\", width, x)\n")
        .into_iter()
        .filter(|d| d.rule == "sprintf")
        .collect();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].message.body.contains("missing argument 3"));
}

#[test]
fn sprintf_collapses_literal_only_call() {
    assert_eq!(
        fixed_output("x <- sprintf(\"literal %% text\")\n", "sprintf"),
        "x <- \"literal % text\"\n"
    );
    assert_eq!(
        fixed_output("x <- sprintf(fm = \"literal %% text\")\n", "sprintf"),
        "x <- \"literal % text\"\n"
    );
}

#[test]
fn sprintf_withholds_fix_when_percent_escapes_need_evaluation() {
    let finding = diagnostics("sprintf(\"\\x25\\x25\")\n")
        .into_iter()
        .find(|d| d.rule == "sprintf")
        .expect("expected a sprintf finding");
    assert!(finding.fix.is_none());
}

#[test]
fn sprintf_ignores_dynamic_and_shadowed_calls() {
    let rules: Vec<_> = diagnostics(
        "sprintf <- function(...) NULL\nsprintf(\"%s\")\nbase::sprintf(fmt)\nsprintf(fmt, x)\n",
    )
    .into_iter()
    .filter(|d| d.rule == "sprintf")
    .collect();
    assert!(rules.is_empty(), "{rules:?}");
}

#[test]
fn sprintf_matches_partial_fmt_after_exact_names() {
    let source = r#"
sprintf(f = "%s %s", "x")
sprintf("x", fm = "%s %s")
sprintf(fmt = "%s", f = "x")
sprintf(fm = "x", fmt = "%s")
sprintf(f = "%s", fm = "%s")
sprintf(fmt = "%s", fmt = "%s")
"#;
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "sprintf")
        .collect();
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(
        findings
            .iter()
            .all(|d| d.message.body.contains("missing argument 2"))
    );
}

#[test]
fn sprintf_warns_on_zero_padded_strings_without_a_fix() {
    let cases = [
        ("%05s", "\"x\""),
        ("%0*s", "5, \"x\""),
        ("%1$05s", "\"x\""),
        ("%2$0*1$s", "5, \"x\""),
        ("%05.2s", "\"xxx\""),
        ("%05.*s", "2, \"xxx\""),
        ("%1$05.*2$s", "\"xxx\", 2"),
        ("%+05s", "\"x\""),
    ];
    for (field, values) in cases {
        for name in ["sprintf", "gettextf"] {
            let source = format!("{name}(\"prefix {field} suffix\", {values})\n");
            let findings: Vec<_> = diagnostics(&source)
                .into_iter()
                .filter(|d| d.rule == "sprintf")
                .collect();
            assert_eq!(findings.len(), 1, "{source}: {findings:?}");
            let finding = &findings[0];
            assert!(finding.message.body.contains("platform"), "{finding:?}");
            assert_eq!(finding.severity, arity::linter::Severity::Warning);
            assert_eq!(
                &source[std::ops::Range::<usize>::from(finding.range)],
                field
            );
            assert!(finding.fix.is_none());
            let suggestion = finding.message.suggestion.as_deref().unwrap();
            assert!(suggestion.contains("padding") && suggestion.contains("numeric"));
        }
    }
}

#[test]
fn sprintf_portability_keeps_decoded_source_spans() {
    let fields = [
        r"\x2505s",
        r"\04505s",
        r"\u002505s",
        r"\U0000002505s",
        r"\u{25}05s",
        r"%\x305s",
        r"%05\u0073",
    ];
    for field in fields {
        let source = format!("sprintf('é\\t {field}', 'x')\n");
        let findings: Vec<_> = diagnostics(&source)
            .into_iter()
            .filter(|d| d.rule == "sprintf")
            .collect();
        assert_eq!(findings.len(), 1, "{source}: {findings:?}");
        assert!(findings[0].message.body.contains("platform"));
        assert_eq!(
            &source[std::ops::Range::<usize>::from(findings[0].range)],
            field
        );
        assert!(findings[0].fix.is_none());
    }
}

#[test]
fn sprintf_portability_scans_each_field_and_literal_format() {
    let source = r#"sprintf(c("%%05s %05s %0*s", "%1$05.2s"), "x", 5, "y")
"#;
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "sprintf")
        .collect();
    assert_eq!(findings.len(), 3, "{findings:?}");
    let fields: Vec<_> = findings
        .iter()
        .map(|d| &source[std::ops::Range::<usize>::from(d.range)])
        .collect();
    assert_eq!(fields, ["%05s", "%0*s", "%1$05.2s"]);
}

#[test]
fn sprintf_portability_ignores_literal_text_and_numeric_fields() {
    let source = r#"
sprintf("05s %s %5s %0s %0.5s", "x", "x", "x", "x")
sprintf("%%05s %%0*s %%1$05s %s", "x")
sprintf("\x25\x2505s %s", "x")
sprintf("\045\0450*s %s", "x")
sprintf("\u0025\u002505s %s", "x")
sprintf("%05d %05i %05o %05x %05X %05f %05e %05g %05a", 1, 1, 1, 1, 1, 1, 1, 1, 1)
sprintf("%0*s", width, "x")
"#;
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "sprintf")
        .collect();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].message.body.contains("platform"));
}

#[test]
fn gettextf_matches_controls_exactly_and_preserves_translation() {
    let source = r#"
gettextf(f = "%05s", "x", domain = NA, trim = FALSE)
gettextf("%s", "x", domain = NA, trim = FALSE)
gettextf(fm = "%s %s", "x", domain = NA)
gettextf("%s %s", "x", dom = NA, tri = FALSE)
gettextf("%q", "x", domain = NA)
gettextf("literal %% text", domain = NA)
"#;
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "sprintf")
        .collect();
    assert_eq!(findings.len(), 4, "{findings:?}");
    assert!(findings[0].message.body.contains("platform"));
    assert!(findings[1].message.body.contains("missing argument 2"));
    assert!(findings[2].message.body.contains("excess"));
    assert!(findings[3].message.body.contains("conversion"));
    assert!(findings.iter().all(|d| d.fix.is_none()));
}

#[test]
fn sprintf_portability_requires_resolved_literal_formats() {
    let source = r#"
sprintf <- function(...) NULL
gettextf <- function(...) NULL
sprintf("%05s", "x")
gettextf("%05s", "x")
other::gettextf("%05s", "x")
"#;
    assert!(!diagnostics(source).iter().any(|d| d.rule == "sprintf"));
    let source = "sprintf(fmt, x)\ngettextf(fmt, x)\n";
    assert!(!diagnostics(source).iter().any(|d| d.rule == "sprintf"));
}

#[test]
fn sprintf_portability_accepts_explicit_base_calls_and_partial_formats() {
    let source = r#"
sprintf <- function(...) NULL
gettextf <- function(...) NULL
base::sprintf(f = "%05s", "x")
base::gettextf(fm = "%05s", "x", domain = NA)
base:::gettextf("%05s", "x")
"#;
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "sprintf")
        .collect();
    assert_eq!(findings.len(), 3, "{findings:?}");
    assert!(findings.iter().all(|d| d.message.body.contains("platform")));
}

#[test]
fn sprintf_forwarded_dots_do_not_prove_argument_counts() {
    let source = r#"
f <- function(...) {
  sprintf("%s %s", ...)
  gettextf("%s %s", ..., domain = NA)
  sprintf("%05s", ...)
  gettextf("%05s", ..., domain = NA)
}
"#;
    let findings: Vec<_> = diagnostics(source)
        .into_iter()
        .filter(|d| d.rule == "sprintf")
        .collect();
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(findings.iter().all(|d| d.message.body.contains("platform")));
}

#[test]
fn if_always_true_keeps_taken_branch() {
    // `TRUE` keeps the `then` branch; `FALSE` keeps the `else` branch.
    assert_eq!(
        unsafe_fixed_output("if (TRUE) f() else g()\n", "if-always-true"),
        "f()\n"
    );
    assert_eq!(
        unsafe_fixed_output("if (FALSE) f() else g()\n", "if-always-true"),
        "g()\n"
    );
    // In an operand position the branch is spliced in place.
    assert_eq!(
        unsafe_fixed_output("x <- if (TRUE) 1 else 2\n", "if-always-true"),
        "x <- 1\n"
    );
}

#[test]
fn if_always_false_without_else_becomes_null() {
    // The body never runs and there is no `else`, so the `if` is worth `NULL`;
    // deleting outright would break an operand position, so we splice `NULL`.
    assert_eq!(
        unsafe_fixed_output("if (FALSE) f()\n", "if-always-true"),
        "NULL\n"
    );
}

#[test]
fn if_always_true_ignores_non_literal_conditions() {
    // A variable, a folded constant (no const-folding), and the rebindable
    // symbols `T`/`F` are all left alone.
    for src in ["if (x) f()\n", "if (1 == 1) f()\n", "if (T) f()\n"] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"if-always-true"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn if_always_true_withholds_fix_on_dropped_comment() {
    // The discarded `then` branch carries a comment; splicing only the `else`
    // branch would drop it, so the fix is withheld (the finding still stands).
    let src = "if (FALSE) {\n  # keep me\n  f()\n} else g()\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "if-always-true")
        .expect("expected an if-always-true finding");
    assert!(d.fix.is_none(), "fix should be withheld: {:?}", d.fix);
}

#[test]
fn unnecessary_nesting_combines_conditions_with_and() {
    // A block-wrapped nested `if` and a braceless one both collapse to a single
    // `if` with the two conditions joined by `&&`.
    assert_eq!(
        unsafe_fixed_output("if (a) {\n  if (b) f()\n}\n", "unnecessary-nesting"),
        "if (a && b) f()\n"
    );
    assert_eq!(
        unsafe_fixed_output("if (a) if (b) f()\n", "unnecessary-nesting"),
        "if (a && b) f()\n"
    );
}

#[test]
fn unnecessary_nesting_parenthesizes_binary_conditions() {
    // Each non-primary condition is parenthesized so the combined `&&` keeps the
    // original grouping — `a || c` binds looser than `&&`, so it must not inline
    // bare.
    assert_eq!(
        unsafe_fixed_output("if (a || c) {\n  if (b) f()\n}\n", "unnecessary-nesting"),
        "if ((a || c) && b) f()\n"
    );
    assert_eq!(
        unsafe_fixed_output("if (a) {\n  if (b || c) f()\n}\n", "unnecessary-nesting"),
        "if (a && (b || c)) f()\n"
    );
}

#[test]
fn unnecessary_nesting_ignores_non_collapsible() {
    for src in [
        "if (a) f()\n",                         // body is not an `if`
        "if (a) {\n  if (b) f()\n} else g()\n", // outer has an `else`
        "if (a) {\n  if (b) f() else g()\n}\n", // inner has an `else`
        "if (a) {\n  f()\n  if (b) g()\n}\n",   // block holds more than the `if`
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"unnecessary-nesting"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn unnecessary_nesting_withholds_fix_on_dropped_comment() {
    // A comment lives in the outer block, outside the retained condition/body,
    // so collapsing would drop it: withhold the fix, still report.
    let src = "if (a) {\n  # note\n  if (b) f()\n}\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "unnecessary-nesting")
        .expect("expected an unnecessary-nesting finding");
    assert!(d.fix.is_none(), "fix should be withheld: {:?}", d.fix);
}

#[test]
fn unnecessary_nesting_fixed_output_parses() {
    // The collapse fix dedents the body, so its output is not necessarily
    // format-clean (that is the formatter's job, fix-then-format) — but it must
    // always still parse. Block and binary-condition shapes included.
    for src in [
        "if (a) {\n  if (b) {\n    f()\n  }\n}\n",
        "if (x > 0) {\n  if (y > 0) {\n    f()\n  }\n}\n",
        "if (a || c) {\n  if (b && d) f()\n}\n",
    ] {
        let out = unsafe_fixed_output(src, "unnecessary-nesting");
        assert!(
            arity::parser::parse(&out).diagnostics.is_empty(),
            "fixed output must parse:\n{out:?}"
        );
    }
}

#[test]
fn empty_assignment_flags_empty_block_value() {
    // Assigning `{}` is the same as assigning `NULL`; the empty block is dead.
    for src in ["x <- {}\n", "x = {}\n", "x <<- {}\n", "{} -> x\n"] {
        let d = diagnostics(src)
            .into_iter()
            .find(|d| d.rule == "empty-assignment")
            .unwrap_or_else(|| panic!("expected an empty-assignment finding for {src:?}"));
        // Span is the empty block, not the whole statement, and there is no fix.
        assert_eq!(&src[d.range], "{}");
        assert!(d.fix.is_none(), "empty-assignment ships no fix");
    }
    // A comment-only block is still statement-empty (mirrors lintr).
    let src = "x <- {\n  # nothing\n}\n";
    assert!(
        diagnostics(src)
            .iter()
            .any(|d| d.rule == "empty-assignment"),
        "a comment-only block should still flag"
    );
}

#[test]
fn empty_assignment_ignores_non_empty_and_non_assignment_blocks() {
    // Non-empty block value, empty function body, empty `if` branch, and a
    // bare empty block (no assignment) are all left alone.
    for src in [
        "x <- {\n  f()\n}\n",
        "f <- function() {}\n",
        "x <- if (a) {} else b\n",
        "{}\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"empty-assignment"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

/// Apply every `rule` fix in `src` (safe-only) in one pass.
fn fixed_output_all(src: &str, rule: &str) -> String {
    let diags = diagnostics(src);
    let fixes: Vec<_> = diags
        .iter()
        .filter(|d| d.rule == rule)
        .map(|d| d.fix.clone().expect("finding should carry a fix"))
        .collect();
    assert!(!fixes.is_empty(), "expected at least one {rule} finding");
    apply_fixes(src, &fixes, false).output
}

#[test]
fn true_false_symbol_rewrites_value_positions() {
    assert_eq!(fixed_output("x <- T\n", "true-false-symbol"), "x <- TRUE\n");
    assert_eq!(
        fixed_output("if (F) 1\n", "true-false-symbol"),
        "if (FALSE) 1\n"
    );
}

#[test]
fn true_false_symbol_rewrites_multiple_sites() {
    assert_eq!(
        fixed_output_all("c(T, F, T)\n", "true-false-symbol"),
        "c(TRUE, FALSE, TRUE)\n"
    );
}

#[test]
fn true_false_symbol_ignores_name_positions() {
    // Named-arg names, `$` members, and list names are not value reads.
    for src in ["f(T = 1)\n", "df$T\n", "list(F = 1)\n"] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"true-false-symbol"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn true_false_symbol_ignores_reserved_literals() {
    for src in ["x <- TRUE\n", "c(NA, NULL, FALSE)\n"] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"true-false-symbol"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn true_false_symbol_skips_locally_rebound() {
    // A read that resolves to a same-file binding is the user's variable, not
    // the boolean shorthand — flagging it would be a false positive.
    for src in ["T <- FALSE\nif (T) 1\n", "function(T) T\n"] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"true-false-symbol"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn true_false_symbol_flags_reads_in_unbound_scope() {
    // No local `T` in scope, so the function-body read is the base symbol.
    assert_eq!(
        fixed_output("f <- function() T\n", "true-false-symbol"),
        "f <- function() TRUE\n"
    );
}

#[test]
fn repeat_rewrites_while_true() {
    assert_eq!(fixed_output("while (TRUE) f()\n", "repeat"), "repeat f()\n");
    assert_eq!(
        fixed_output("while (TRUE) {\n  f()\n}\n", "repeat"),
        "repeat {\n  f()\n}\n"
    );
}

#[test]
fn repeat_ignores_conditional_loops() {
    for src in [
        "while (cond) f()\n",
        "while (x > 0) f()\n",
        "while (T) f()\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"repeat"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn repeat_withholds_fix_for_commented_condition() {
    // A comment inside the clause would be dropped by the rewrite, so the fix is
    // withheld — but the finding is still reported.
    let d = diagnostics("while ( # forever\n  TRUE\n) f()\n")
        .into_iter()
        .find(|d| d.rule == "repeat")
        .expect("expected a repeat finding");
    assert!(d.fix.is_none(), "commented clause should withhold the fix");
}

#[test]
fn browser_deletes_leftover_debug_call() {
    // A `browser()` statement in a block is deleted whole, leaving no orphaned
    // blank line.
    assert_eq!(
        fixed_output("f <- function() {\n  browser()\n  g()\n}\n", "browser"),
        "f <- function() {\n  g()\n}\n"
    );
    // Top-level statement.
    assert_eq!(fixed_output("g()\nbrowser()\n", "browser"), "g()\n");
}

#[test]
fn browser_flags_call_with_arguments() {
    // `browser()` accepts `condition`/`expr`/… arguments; it is still a debug
    // call and still flagged (and safe to delete).
    assert_eq!(
        fixed_output("browser(expr = TRUE)\ng()\n", "browser"),
        "g()\n"
    );
}

#[test]
fn browser_ignores_non_browser_and_redefinitions() {
    // A same-named user function is not base R's `browser`, so it is left alone.
    let src = "browser <- function() 1\nbrowser()\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(!rules.contains(&"browser"), "got: {rules:?}");

    // Unrelated call.
    let rules: Vec<&str> = diagnostics("print(1)\n").iter().map(|d| d.rule).collect();
    assert!(!rules.contains(&"browser"), "got: {rules:?}");
}

#[test]
fn browser_withholds_fix_at_expression_position() {
    // In a non-statement position, deleting the call whole would break syntax,
    // so the fix is withheld — but the finding is still reported.
    let d = diagnostics("if (x) browser()\n")
        .into_iter()
        .find(|d| d.rule == "browser")
        .expect("expected a browser finding");
    assert!(
        d.fix.is_none(),
        "a non-statement browser() should withhold the fix"
    );
}

#[test]
fn vector_logic_short_circuit_rewrite_requires_unsafe_fixes() {
    let input = "if (FALSE & stop(\"right\")) 1\n";
    assert_eq!(fixed_output_all(input, "vector-logic"), input);
    assert_eq!(
        unsafe_fixed_output(input, "vector-logic"),
        "if (FALSE && stop(\"right\")) 1\n"
    );
}

#[test]
fn vector_logic_rewrites_scalar_operators() {
    assert_eq!(
        unsafe_fixed_output("if (a & b) f()\n", "vector-logic"),
        "if (a && b) f()\n"
    );
    assert_eq!(
        unsafe_fixed_output("while (a | b) f()\n", "vector-logic"),
        "while (a || b) f()\n"
    );
}

#[test]
fn vector_logic_reaches_through_logical_scaffolding() {
    // `&`/`|` reachable through `&&`/`||`, `!`, and parens are all flagged; the
    // outer scalar operators are left alone.
    assert_eq!(
        unsafe_fixed_output("if (x && (a | b)) f()\n", "vector-logic"),
        "if (x && (a || b)) f()\n"
    );
    assert_eq!(
        unsafe_fixed_output("if (!(a & b)) f()\n", "vector-logic"),
        "if (!(a && b)) f()\n"
    );
    // Two operators in one condition → two fixes.
    let src = "if (a & b & c) f()\n";
    let fixes: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "vector-logic")
        .map(|d| d.fix.expect("finding should carry a fix"))
        .collect();
    assert_eq!(
        apply_fixes(src, &fixes, true).output,
        "if (a && b && c) f()\n"
    );
}

#[test]
fn vector_logic_ignores_function_call_context() {
    // Inside a call the value is no longer a scalar condition, so vector logic
    // is appropriate — don't flag it.
    for src in [
        "if (any(a | b)) f()\n",
        "if (all(a & b)) f()\n",
        "x <- a & b\n",
        "if (a && b) f()\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"vector-logic"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn comparison_negation_flips_operator() {
    assert_eq!(
        fixed_output("!(a == b)\n", "comparison-negation"),
        "a != b\n"
    );
    assert_eq!(
        fixed_output("if (!(x < y)) f()\n", "comparison-negation"),
        "if (x >= y) f()\n"
    );
    // Every comparison operator has a negation.
    assert_eq!(
        fixed_output("!(a != b)\n", "comparison-negation"),
        "a == b\n"
    );
    assert_eq!(
        fixed_output("!(a <= b)\n", "comparison-negation"),
        "a > b\n"
    );
    assert_eq!(
        fixed_output("!(a > b)\n", "comparison-negation"),
        "a <= b\n"
    );
    assert_eq!(
        fixed_output("!(a >= b)\n", "comparison-negation"),
        "a < b\n"
    );
}

#[test]
fn comparison_negation_flips_unparenthesized_form() {
    // R binds `!` looser than the comparison operators, so `!a == b` already
    // means `!(a == b)` — flag it too.
    assert_eq!(fixed_output("!a == b\n", "comparison-negation"), "a != b\n");
    assert_eq!(
        fixed_output("x <- !a < b\n", "comparison-negation"),
        "x <- a >= b\n"
    );
}

#[test]
fn comparison_negation_ignores_non_comparison() {
    // `!` of a non-comparison (logical, arithmetic, a bare paren) is not this
    // rule's business.
    for src in ["!(a & b)\n", "!(a + b)\n", "!(x)\n", "!x\n"] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"comparison-negation"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn comparison_negation_withholds_fix_for_commented_clause() {
    // A comment inside the parens would be dropped by the rewrite, so the fix is
    // withheld — but the finding is still reported.
    let d = diagnostics("!(a == b # note\n)\n")
        .into_iter()
        .find(|d| d.rule == "comparison-negation")
        .expect("expected a comparison-negation finding");
    assert!(d.fix.is_none(), "commented clause should withhold the fix");
}

#[test]
fn outer_negation_pulls_negation_out() {
    assert_eq!(
        fixed_output("if (any(!x)) f()\n", "outer-negation"),
        "if (!all(x)) f()\n"
    );
    assert_eq!(
        fixed_output("flag <- all(!x)\n", "outer-negation"),
        "flag <- !any(x)\n"
    );
    // Multiple negated args: every one loses its `!`.
    assert_eq!(
        fixed_output("z <- any(!a, !b)\n", "outer-negation"),
        "z <- !all(a, b)\n"
    );
    // `na.rm` is passed through untouched.
    assert_eq!(
        fixed_output("flag <- any(!x, na.rm = TRUE)\n", "outer-negation"),
        "flag <- !all(x, na.rm = TRUE)\n"
    );
}

#[test]
fn outer_negation_ignores_unnegated_and_mixed() {
    for src in [
        "if (any(x)) f()\n",      // nothing negated
        "z <- any(!a, b)\n",      // mixed: not a clean De Morgan
        "z <- any(x, !y)\n",      // mixed
        "z <- sum(!x)\n",         // not any/all
        "z <- any(other = !x)\n", // a non-`na.rm` named arg
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"outer-negation"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn outer_negation_withholds_fix_in_tight_context() {
    // `any(!x)` is a primary; `!all(x)` binds looser, so a parent that binds
    // tighter than `!` (here `==`) would misparse. Withhold the fix, still report.
    let d = diagnostics("z <- any(!x) == y\n")
        .into_iter()
        .find(|d| d.rule == "outer-negation")
        .expect("expected an outer-negation finding");
    assert!(
        d.fix.is_none(),
        "tight parent context should withhold the fix"
    );
}

// ---------------------------------------------------------------------------
// Phase 2 call-rewrite idioms (namespace-confirmed).
// ---------------------------------------------------------------------------

#[test]
fn any_is_na_rewrites_to_anyna() {
    assert_eq!(
        fixed_output("if (any(is.na(x))) f()\n", "any-is-na"),
        "if (anyNA(x)) f()\n"
    );
    // The inner argument is preserved verbatim, whatever its shape.
    assert_eq!(
        fixed_output("flag <- any(is.na(df$col))\n", "any-is-na"),
        "flag <- anyNA(df$col)\n"
    );
}

#[test]
fn any_is_na_ignores_other_shapes() {
    for src in [
        "anyNA(x)\n",                    // already the idiom
        "any(x)\n",                      // not is.na
        "is.na(x)\n",                    // is.na without any
        "any(is.na(x), na.rm = TRUE)\n", // extra arg — not the clean shape
        "any(is.na(x), y)\n",            // extra positional arg
        "any(is.na(x) | other)\n",       // arg is a binary expr, not is.na()
        "any(is.na(x, y))\n",            // is.na with two args
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"any-is-na"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn any_is_na_skips_shadowed_callees() {
    // A user redefinition of either callee means the call no longer invokes base
    // R, so the rewrite would be wrong — don't flag.
    for src in [
        "any <- function(...) TRUE\nany(is.na(x))\n",
        "is.na <- function(x) x\nany(is.na(x))\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"any-is-na"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn any_is_na_withholds_fix_for_dropped_comment() {
    // A comment outside the preserved inner argument would be dropped by the
    // rewrite, so the fix is withheld — but the finding is still reported.
    let d = diagnostics("any(is.na(x) # note\n)\n")
        .into_iter()
        .find(|d| d.rule == "any-is-na")
        .expect("expected an any-is-na finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn any_duplicated_rewrites_to_anyduplicated() {
    assert_eq!(
        fixed_output("if (any(duplicated(x))) f()\n", "any-duplicated"),
        "if (anyDuplicated(x) > 0) f()\n"
    );
    // The inner argument is preserved verbatim, whatever its shape.
    assert_eq!(
        fixed_output("flag <- any(duplicated(df$col))\n", "any-duplicated"),
        "flag <- anyDuplicated(df$col) > 0\n"
    );
}

#[test]
fn any_duplicated_ignores_other_shapes() {
    for src in [
        "anyDuplicated(x)\n",                 // already the idiom
        "any(x)\n",                           // not duplicated
        "duplicated(x)\n",                    // duplicated without any
        "any(duplicated(x), na.rm = TRUE)\n", // extra arg — not the clean shape
        "any(duplicated(x), y)\n",            // extra positional arg
        "any(duplicated(x) | other)\n",       // arg is a binary expr, not duplicated()
        "any(duplicated(x, y))\n",            // duplicated with two args
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"any-duplicated"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn any_duplicated_skips_shadowed_callees() {
    // A user redefinition of either callee means the call no longer invokes base
    // R, so the rewrite would be wrong — don't flag.
    for src in [
        "any <- function(...) TRUE\nany(duplicated(x))\n",
        "duplicated <- function(x) x\nany(duplicated(x))\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"any-duplicated"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn any_duplicated_withholds_fix_for_dropped_comment() {
    // A comment outside the preserved inner argument would be dropped by the
    // rewrite, so the fix is withheld — but the finding is still reported.
    let d = diagnostics("any(duplicated(x) # note\n)\n")
        .into_iter()
        .find(|d| d.rule == "any-duplicated")
        .expect("expected an any-duplicated finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn any_duplicated_withholds_fix_in_tight_context() {
    // The replacement `anyDuplicated(x) > 0` is a comparison, which binds looser
    // than arithmetic/indexing. In a parent that binds tighter than a comparison
    // the bare rewrite would misparse, so the fix is withheld there — but the
    // finding is still reported.
    for src in [
        "any(duplicated(x)) + 1\n", // arithmetic operand
        "-any(duplicated(x))\n",    // unary minus
        "any(duplicated(x))[1]\n",  // subset
    ] {
        let d = diagnostics(src)
            .into_iter()
            .find(|d| d.rule == "any-duplicated")
            .unwrap_or_else(|| panic!("expected an any-duplicated finding for {src:?}"));
        assert!(
            d.fix.is_none(),
            "{src:?}: tight context should withhold the fix"
        );
    }
}

#[test]
fn crossprod_rewrites_transposed_matmul() {
    // `t(x) %*% y` is `crossprod(x, y)`; `x %*% t(y)` is `tcrossprod(x, y)`.
    assert_eq!(
        fixed_output("t(x) %*% y\n", "crossprod"),
        "crossprod(x, y)\n"
    );
    assert_eq!(
        fixed_output("x %*% t(y)\n", "crossprod"),
        "tcrossprod(x, y)\n"
    );
    // The operands are preserved verbatim, whatever their shape.
    assert_eq!(
        fixed_output("out <- t(a$m) %*% b[[1]]\n", "crossprod"),
        "out <- crossprod(a$m, b[[1]])\n"
    );
}

#[test]
fn crossprod_collapses_same_symbol() {
    // When both operands are the same simple symbol, the single-argument form is
    // equivalent and more idiomatic.
    assert_eq!(fixed_output("t(x) %*% x\n", "crossprod"), "crossprod(x)\n");
    assert_eq!(fixed_output("x %*% t(x)\n", "crossprod"), "tcrossprod(x)\n");
}

#[test]
fn crossprod_fixes_inner_of_chain() {
    // `%*%` is left-associative, so `t(a) %*% b %*% c` parses as
    // `(t(a) %*% b) %*% c`; the rule fires on the inner expr and the call
    // replacement preserves associativity.
    assert_eq!(
        fixed_output("t(a) %*% b %*% c\n", "crossprod"),
        "crossprod(a, b) %*% c\n"
    );
}

#[test]
fn crossprod_both_transposed_prefers_crossprod() {
    // With `t()` on both sides the crossprod branch wins; the surviving `t()` is
    // left in the second argument (still correct, a partial win).
    assert_eq!(
        fixed_output("t(x) %*% t(y)\n", "crossprod"),
        "crossprod(x, t(y))\n"
    );
}

#[test]
fn crossprod_ignores_other_shapes() {
    for src in [
        "x %*% y\n",         // no transpose
        "crossprod(x, y)\n", // already the idiom
        "t(x) * y\n",        // elementwise, not matrix multiply
        "t(x, y) %*% z\n",   // t with two args — not the clean shape
        "x %o% t(y)\n",      // a different special operator
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"crossprod"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn crossprod_skips_shadowed_t() {
    // A user redefinition of `t` means the call no longer invokes base R's
    // transpose, so the rewrite would be wrong — don't flag.
    let src = "t <- function(z) z\nt(x) %*% y\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(
        !rules.contains(&"crossprod"),
        "{src:?} should not flag, got: {rules:?}"
    );
}

#[test]
fn crossprod_withholds_fix_for_dropped_comment() {
    // A comment inside the expression but outside the preserved operands would be
    // dropped by the rewrite, so the fix is withheld — the finding still reports.
    let d = diagnostics("t(x) %*% # note\n  y\n")
        .into_iter()
        .find(|d| d.rule == "crossprod")
        .expect("expected a crossprod finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn lengths_rewrites_sapply() {
    assert_eq!(
        fixed_output("n <- sapply(x, length)\n", "lengths"),
        "n <- lengths(x)\n"
    );
    // The first argument is preserved verbatim, whatever its shape.
    assert_eq!(
        fixed_output("n <- sapply(df$col, length)\n", "lengths"),
        "n <- lengths(df$col)\n"
    );
}

#[test]
fn lengths_ignores_other_shapes() {
    for src in [
        "lengths(x)\n",                           // already the idiom
        "sapply(x, sum)\n",                       // not length
        "sapply(x)\n",                            // no FUN argument
        "sapply(x, length, USE.NAMES = FALSE)\n", // extra arg — not the clean shape
        "sapply(x, length, y)\n",                 // extra positional arg
        "sapply(x, length(y))\n",                 // FUN is a call, not the bare name
        "sapply(x, \"length\")\n",                // string FUN — match.fun form
        "sapply(x, FUN = length)\n",              // named FUN — not the clean shape
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"lengths"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn lengths_skips_shadowed_names() {
    // A user redefinition of `sapply` or `length` means the call no longer
    // computes per-element base lengths, so the rewrite would be wrong.
    for src in [
        "sapply <- function(...) 1\nsapply(x, length)\n",
        "length <- function(x) 42\nsapply(x, length)\n",
        "f <- function() {\n  length <- function(x) 42\n  sapply(x, length)\n}\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"lengths"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn lengths_withholds_fix_for_dropped_comment() {
    // A comment outside the preserved first argument would be dropped by the
    // rewrite, so the fix is withheld — but the finding is still reported.
    let d = diagnostics("sapply(x, # note\n  length)\n")
        .into_iter()
        .find(|d| d.rule == "lengths")
        .expect("expected a lengths finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn rep_len_rewrite_that_can_drop_names_requires_unsafe_fixes() {
    let input = "rep(c(a = 1), length.out = 2)\n";
    assert_eq!(fixed_output_all(input, "rep-len"), input);
    assert_eq!(
        unsafe_fixed_output(input, "rep-len"),
        "rep_len(c(a = 1), 2)\n"
    );
}

#[test]
fn call_rewrite_batch_rewrites_clean_shapes() {
    let cases = [
        ("apply(x, 1, sum)\n", "matrix-apply", "rowSums(x)\n"),
        (
            "apply(x, 2, mean, na.rm = TRUE)\n",
            "matrix-apply",
            "colMeans(x, na.rm = TRUE)\n",
        ),
        (
            "which(grepl(\"^a\", x))\n",
            "which-grepl",
            "grep(\"^a\", x)\n",
        ),
        ("rep(x, length.out = n)\n", "rep-len", "rep_len(x, n)\n"),
        (
            "system.file(file.path(\"a\", \"b\"), package = \"p\")\n",
            "system-file",
            "system.file(\"a\", \"b\", package = \"p\")\n",
        ),
        (
            "file.path(system.file(package = \"p\"), \"a\", \"b\")\n",
            "system-file",
            "system.file(\"a\", \"b\", package = \"p\")\n",
        ),
        ("do.call(cbind.data.frame, x)\n", "list2df", "list2DF(x)\n"),
        ("length(levels(x))\n", "length-levels", "nlevels(x)\n"),
    ];
    for (input, rule, expected) in cases {
        let output = if matches!(rule, "matrix-apply" | "list2df" | "rep-len") {
            unsafe_fixed_output(input, rule)
        } else {
            fixed_output(input, rule)
        };
        assert_eq!(output, expected, "{rule}");
    }
}

#[test]
fn call_rewrite_batch_ignores_inexact_or_shadowed_shapes() {
    let cases = [
        ("apply(x, 3, sum)\n", "matrix-apply"),
        (
            "apply <- function(...) 1\napply(x, 1, sum)\n",
            "matrix-apply",
        ),
        ("which(grepl(\"a\", x) | grepl(\"b\", x))\n", "which-grepl"),
        ("rep(x, each = 2, length.out = n)\n", "rep-len"),
        (
            "system.file(file.path(\"a\", \"b\"), mustWork = TRUE)\n",
            "system-file",
        ),
        ("do.call(cbind.data.frame, x, quote = TRUE)\n", "list2df"),
        ("length(c(levels(x), levels(y)))\n", "length-levels"),
        (
            "levels <- function(x) x\nlength(levels(x))\n",
            "length-levels",
        ),
    ];
    for (input, rule) in cases {
        assert!(
            diagnostics(input).iter().all(|d| d.rule != rule),
            "{input:?} unexpectedly triggered {rule}"
        );
    }
}

#[test]
fn list2df_respects_the_r_floor() {
    assert!(
        diagnostics_with_compat("do.call(cbind.data.frame, x)\n", Some("3.6"), None)
            .iter()
            .all(|d| d.rule != "list2df")
    );
    assert!(
        diagnostics_with_compat("do.call(cbind.data.frame, x)\n", Some("4.0"), None)
            .iter()
            .any(|d| d.rule == "list2df")
    );
}

#[test]
fn call_rewrite_batch_withholds_a_lossy_comment_fix() {
    let d = diagnostics("which(# keep\n  grepl(\"a\", x))\n")
        .into_iter()
        .find(|d| d.rule == "which-grepl")
        .expect("finding");
    assert!(d.fix.is_none());
}

/// The (unsafe) fix carried by the single finding of `rule` in `src`, applied.
fn unsafe_fixed_output(src: &str, rule: &str) -> String {
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == rule)
        .unwrap_or_else(|| panic!("expected a {rule} finding"));
    let fix = d.fix.as_ref().expect("finding should carry a fix");
    assert_eq!(fix.applicability, Applicability::Unsafe);
    apply_fixes(src, std::slice::from_ref(fix), true).output
}

#[test]
fn boolean_arithmetic_rewrites_length_which_existence_tests() {
    let cases = [
        (
            "none <- length(which(p)) == 0\n",
            "none <- !any(p, na.rm = TRUE)\n",
        ),
        (
            "present <- length(which(p)) > 0L\n",
            "present <- any(p, na.rm = TRUE)\n",
        ),
        (
            "present <- 0 != length(which(df$ok))\n",
            "present <- any(df$ok, na.rm = TRUE)\n",
        ),
        (
            "none <- 1L > length(which(p))\n",
            "none <- !any(p, na.rm = TRUE)\n",
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(unsafe_fixed_output(input, "boolean-arithmetic"), expected);
    }
}

#[test]
fn boolean_arithmetic_rewrites_na_removed_logical_sums() {
    let cases = [
        (
            "none <- sum(x == y, na.rm = TRUE) == 0\n",
            "none <- !any(x == y, na.rm = TRUE)\n",
        ),
        (
            "present <- sum(!missing, na.rm = TRUE) >= 1L\n",
            "present <- any(!missing, na.rm = TRUE)\n",
        ),
        (
            "present <- 0L < sum(grepl(pattern, x), na.rm = TRUE)\n",
            "present <- any(grepl(pattern, x), na.rm = TRUE)\n",
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(unsafe_fixed_output(input, "boolean-arithmetic"), expected);
    }
}

#[test]
fn boolean_arithmetic_ignores_unproven_or_inexact_shapes() {
    for src in [
        "sum(x > 0) == 0\n",                       // `TRUE` plus `NA` diverges
        "sum(x > 0, na.rm = FALSE) == 0\n",        // missing values still propagate
        "sum(x, na.rm = TRUE) == 0\n",             // `x` is not known to be logical
        "sum(x > 0, y > 0, na.rm = TRUE) == 0\n",  // multiple vectors are deferred
        "length(which(p, arr.ind = TRUE)) == 0\n", // not the exact `which(p)` shape
        "length(which(p)) == 1\n",                 // not an existence test
        "length(which(p)) > 1\n",                  // not an existence test
        "any(p, na.rm = TRUE)\n",                  // already the direct spelling
    ] {
        assert!(
            diagnostics(src)
                .iter()
                .all(|d| d.rule != "boolean-arithmetic"),
            "{src:?} unexpectedly triggered boolean-arithmetic"
        );
    }
}

#[test]
fn boolean_arithmetic_requires_base_source_callees() {
    for src in [
        "which <- function(x) x\nlength(which(p)) == 0\n",
        "length <- function(x) 0\nlength(which(p)) == 0\n",
        "sum <- function(...) 0\nsum(x > 0, na.rm = TRUE) == 0\n",
        "grepl <- function(...) TRUE\nsum(grepl(p, x), na.rm = TRUE) == 0\n",
    ] {
        assert!(
            diagnostics(src)
                .iter()
                .all(|d| d.rule != "boolean-arithmetic"),
            "{src:?} unexpectedly triggered boolean-arithmetic"
        );
    }
}

#[test]
fn boolean_arithmetic_withholds_unsafe_splices_and_lossy_fixes() {
    for src in [
        "any <- function(...) FALSE\nlength(which(p)) == 0\n",
        "length(which(# keep\n  p)) == 0\n",
        "(sum(x > 0, na.rm = TRUE) # keep\n  == 0)\n",
        "length(which(p)) == 0 == flag\n",
    ] {
        let d = diagnostics(src)
            .into_iter()
            .find(|d| d.rule == "boolean-arithmetic")
            .unwrap_or_else(|| panic!("expected a boolean-arithmetic finding for {src:?}"));
        assert!(d.fix.is_none(), "{src:?} should withhold its fix");
    }
}

#[test]
fn string_boundary_rewrites_anchored_grepl() {
    // A leading `^` is a prefix test; a trailing `$` is a suffix test. The
    // subject moves to the first argument and the anchor is stripped from the
    // pattern (quote character preserved).
    assert_eq!(
        unsafe_fixed_output("grepl(\"^abc\", x)\n", "string-boundary"),
        "startsWith(x, \"abc\")\n"
    );
    assert_eq!(
        unsafe_fixed_output("grepl(\"xyz$\", y)\n", "string-boundary"),
        "endsWith(y, \"xyz\")\n"
    );
    assert_eq!(
        unsafe_fixed_output("grepl('a$', df$col)\n", "string-boundary"),
        "endsWith(df$col, 'a')\n"
    );
}

#[test]
fn string_boundary_fix_is_unsafe() {
    // `startsWith`/`endsWith` diverge from `grepl` on `NA`/non-character input,
    // so the fix must be unsafe (never applied on a plain `--fix`).
    let d = diagnostics("grepl(\"^abc\", x)\n")
        .into_iter()
        .find(|d| d.rule == "string-boundary")
        .expect("expected a string-boundary finding");
    assert_eq!(
        d.fix.as_ref().expect("should carry a fix").applicability,
        Applicability::Unsafe
    );
}

#[test]
fn string_boundary_ignores_non_boundary_shapes() {
    for src in [
        "grepl(\"^a.b\", x)\n",               // metacharacter after the anchor
        "grepl(\"a|b$\", x)\n",               // alternation is a real regex
        "grepl(\"^abc$\", x)\n",              // both ends anchored — an exact match
        "grepl(\"abc\", x)\n",                // no anchor at all
        "grepl(\"^\", x)\n",                  // anchor only, empty literal
        "grepl(\"^abc\", x, fixed = TRUE)\n", // extra (named) argument
        "grepl(\"^abc\", x, ignore.case = TRUE)\n",
        "grepl(pattern = \"^abc\", x)\n", // named pattern — not the clean shape
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"string-boundary"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn string_boundary_skips_shadowed_grepl() {
    // A user redefinition of `grepl` means the call no longer invokes base R, so
    // the rewrite would be wrong — don't flag.
    let src = "grepl <- function(p, x) TRUE\ngrepl(\"^abc\", x)\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(
        !rules.contains(&"string-boundary"),
        "{src:?} should not flag, got: {rules:?}"
    );
}

#[test]
fn string_boundary_withholds_fix_for_dropped_comment() {
    // A comment outside the preserved subject/pattern would be dropped, so the
    // fix is withheld — the finding still reports.
    let d = diagnostics("grepl(\"^abc\", # note\n  x)\n")
        .into_iter()
        .find(|d| d.rule == "string-boundary")
        .expect("expected a string-boundary finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn fixed_regex_adds_fixed_true_for_literal_pattern() {
    // A metacharacter-free pattern matches identically with `fixed = TRUE`, which
    // the fix inserts after the last argument.
    assert_eq!(
        fixed_output("grepl(\"abc\", x)\n", "fixed-regex"),
        "grepl(\"abc\", x, fixed = TRUE)\n"
    );
    assert_eq!(
        fixed_output("gsub(\"lit\", \"R\", s)\n", "fixed-regex"),
        "gsub(\"lit\", \"R\", s, fixed = TRUE)\n"
    );
}

#[test]
fn fixed_regex_ignores_metacharacter_patterns() {
    for src in [
        "grepl(\"a.b\", x)\n",     // `.` is a metacharacter
        "grepl(\"^abc\", x)\n",    // anchored — a real regex (and string-boundary's)
        "grepl(\"a\\\\.b\", x)\n", // an escaped literal dot — has a backslash
        "grepl(\"\", x)\n",        // empty pattern
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"fixed-regex"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn fixed_regex_skips_when_mode_flag_present() {
    // `fixed`/`ignore.case`/`perl` already govern matching mode; adding
    // `fixed = TRUE` would be redundant or contradictory.
    for src in [
        "grepl(\"abc\", x, fixed = TRUE)\n",
        "grepl(\"abc\", x, fixed = FALSE)\n",
        "grepl(\"abc\", x, ignore.case = TRUE)\n",
        "grepl(\"abc\", x, perl = TRUE)\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"fixed-regex"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn fixed_regex_skips_calls_that_cannot_be_rewritten_safely() {
    for src in [
        r#"grepl("a", "A", TRUE)"#,
        r#"grepl("a", "A", ign = TRUE)"#,
        r#"grepl(pattern = "a.", "ab")"#,
        r#"sub("abc", "\\1", "abc")"#,
        r#"gsub(repl = r"(\1)", pattern = "abc", x = x)"#,
        r#"gsub("abc", replacement, x)"#,
        r#"grep("abc", x, FALSE, FALSE, TRUE)"#,
        r#"grepl("abc", x, f = FALSE)"#,
        r#"grepl("abc", x, pe = FALSE)"#,
        r#"grepl("abc", x, p = TRUE)"#,
        r#"grepl("abc", x, x = x, unknown = TRUE)"#,
        r#"grepl("abc", x, x = x, x = x)"#,
        r#"grepl("abc")"#,
        r#"grepl("abc", , x = x)"#,
        r#"grepl("abc", x, )"#,
        r#"grepl("abc", x, ...)"#,
        r#"grepl("abc", x, `...`)"#,
        r#"x |> grepl("abc", x = _)"#,
    ] {
        assert!(
            diagnostics(src).iter().all(|d| d.rule != "fixed-regex"),
            "{src}"
        );
    }
}

#[test]
fn fixed_regex_matches_pattern_and_preserves_trivia() {
    for (src, expected) in [
        (
            "grepl(x = x, pat = \"abc\" # keep\n)\n",
            "grepl(x = x, pat = \"abc\", fixed = TRUE # keep\n)\n",
        ),
        (
            "grep(x = x, \"abc\", value = TRUE, inv = TRUE)\n",
            "grep(x = x, \"abc\", value = TRUE, inv = TRUE, fixed = TRUE)\n",
        ),
        (
            "sub(repl = \"a.b\", x = x, pattern = \"abc\")\n",
            "sub(repl = \"a.b\", x = x, pattern = \"abc\", fixed = TRUE)\n",
        ),
        (
            "gsub(\"abc\", \"\\n\", x)\n",
            "gsub(\"abc\", \"\\n\", x, fixed = TRUE)\n",
        ),
        (
            "regexpr(text = x, \"abc\")\n",
            "regexpr(text = x, \"abc\", fixed = TRUE)\n",
        ),
        (
            "gregexpr(\"abc\", x)\n",
            "gregexpr(\"abc\", x, fixed = TRUE)\n",
        ),
        (
            "regexec(\"abc\", text = x)\n",
            "regexec(\"abc\", text = x, fixed = TRUE)\n",
        ),
    ] {
        let finding = diagnostics(src)
            .into_iter()
            .find(|d| d.rule == "fixed-regex")
            .unwrap_or_else(|| panic!("expected fixed-regex on {src}"));
        assert_eq!(&src[finding.range], "\"abc\"");
        let fixed = fixed_output(src, "fixed-regex");
        assert_eq!(fixed, expected);
        assert!(arity::parser::parse(&fixed).diagnostics.is_empty());
    }
}

#[test]
fn fixed_regex_skips_shadowed_callee() {
    let src = "grepl <- function(p, x) TRUE\ngrepl(\"abc\", x)\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(
        !rules.contains(&"fixed-regex"),
        "{src:?} should not flag, got: {rules:?}"
    );
}

#[test]
fn nzchar_rewrites_nonempty_comparisons() {
    // Every "length is nonzero" spelling collapses to `nzchar(x)`, the mirrored
    // literal-first forms included.
    for src in [
        "flag <- nchar(x) > 0\n",
        "flag <- nchar(x) >= 1\n",
        "flag <- nchar(x) != 0\n",
        "flag <- 0 < nchar(x)\n",
        "flag <- 1 <= nchar(x)\n",
        "flag <- 0 != nchar(x)\n",
    ] {
        assert_eq!(
            unsafe_fixed_output(src, "nzchar"),
            "flag <- nzchar(x)\n",
            "from {src:?}"
        );
    }
}

#[test]
fn nzchar_rewrites_empty_comparisons_negated() {
    // The "length is zero" spellings negate: `!nzchar(x)`.
    for src in [
        "flag <- nchar(x) == 0\n",
        "flag <- nchar(x) <= 0\n",
        "flag <- nchar(x) < 1\n",
        "flag <- 0 == nchar(x)\n",
        "flag <- 0 >= nchar(x)\n",
        "flag <- 1 > nchar(x)\n",
    ] {
        assert_eq!(
            unsafe_fixed_output(src, "nzchar"),
            "flag <- !nzchar(x)\n",
            "from {src:?}"
        );
    }
}

#[test]
fn nzchar_fix_is_unsafe() {
    // `nzchar` diverges from the `nchar` comparison on `NA_character_` input
    // (`TRUE` vs `NA` under the default `keepNA`), so the fix must be unsafe.
    let d = diagnostics("flag <- nchar(x) > 0\n")
        .into_iter()
        .find(|d| d.rule == "nzchar")
        .expect("expected an nzchar finding");
    assert_eq!(
        d.fix.as_ref().expect("should carry a fix").applicability,
        Applicability::Unsafe
    );
}

#[test]
fn nzchar_ignores_non_emptiness_shapes() {
    for src in [
        "nchar(x) > 1\n", // a real length threshold, not an emptiness test
        "nchar(x) == 2\n",
        "nchar(x) >= 0\n",                  // vacuously true — not the shape
        "nchar(x, type = \"bytes\") > 0\n", // extra argument changes semantics
        "nchar(x, keepNA = TRUE) == 0\n",
        "nchar(x) + 0\n", // not a comparison
        "f(x) > 0\n",     // different callee
        "nchar(x) > y\n", // non-literal bound
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"nzchar"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn nzchar_skips_shadowed_nchar() {
    // A user redefinition of `nchar` means the comparison no longer tests string
    // length, so the rewrite would be wrong — don't flag.
    let src = "nchar <- function(x) 1\nnchar(x) > 0\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(
        !rules.contains(&"nzchar"),
        "{src:?} should not flag, got: {rules:?}"
    );
}

#[test]
fn nzchar_withholds_negating_fix_in_tight_context() {
    // The negated rewrite `!nzchar(x)` binds looser than the comparison it
    // replaces; chained into another comparison it would misparse
    // (`!nzchar(x) == y` is `!(nzchar(x) == y)`), so the fix is withheld — the
    // finding still reports.
    let d = diagnostics("z <- nchar(x) == 0 == y\n")
        .into_iter()
        .find(|d| d.rule == "nzchar")
        .expect("expected an nzchar finding");
    assert!(d.fix.is_none(), "tight context should withhold the fix");
}

#[test]
fn nzchar_withholds_fix_for_dropped_comment() {
    // A comment outside the preserved argument would be dropped by the rewrite,
    // so the fix is withheld — the finding is still reported.
    let d = diagnostics("flag <- nchar(x) > # note\n  0\n")
        .into_iter()
        .find(|d| d.rule == "nzchar")
        .expect("expected an nzchar finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn seq_rewrites_single_length_calls_with_an_unsafe_fix() {
    for (src, expected) in [
        ("seq(length(x))\n", "seq_along(x)\n"),
        ("idx <- seq(length(df$col))\n", "idx <- seq_along(df$col)\n"),
        ("seq(length(numeric(0)))\n", "seq_along(numeric(0))\n"),
        ("seq(length(x + y))\n", "seq_along(x + y)\n"),
    ] {
        let findings = rule_diags(src, "seq");
        assert_eq!(findings.len(), 1, "{src}: {findings:?}");
        let d = &findings[0];
        assert_eq!(
            &src[usize::from(d.range.start())..usize::from(d.range.end())],
            src.trim().strip_prefix("idx <- ").unwrap_or(src.trim()),
        );
        assert!(d.message.body.contains("empty input"), "{d:?}");
        let fix = d.fix.as_ref().expect("expected a fix");
        assert_eq!(fix.applicability, Applicability::Unsafe);
        assert_eq!(
            apply_fixes(src, std::slice::from_ref(fix), false).output,
            src
        );
        assert_eq!(unsafe_fixed_output(src, "seq"), expected);
    }
}

#[test]
fn seq_length_calls_require_the_narrow_positional_shape() {
    for src in [
        "seq(x)\n",
        "seq(0)\n",
        "seq(3)\n",
        "seq(numeric(0))\n",
        "seq(length())\n",
        "seq(length(...))\n",
        "seq(length(x, y))\n",
        "seq(length(x,))\n",
        "seq(length(,x))\n",
        "seq(length(x), 5)\n",
        "seq(length(x),)\n",
        "seq(,length(x))\n",
        "seq(from = length(x))\n",
        "seq(to = length(x))\n",
        "seq(along.with = length(x))\n",
        "seq(length(x = x))\n",
        "seq(length(x), by = 2)\n",
        "seq(length(x), length.out = 2)\n",
        "base::seq(length(x))\n",
        "other::seq(length(x))\n",
        "seq(base::length(x))\n",
        "seq(other::length(x))\n",
        "base:::seq(length(x))\n",
        "seq(base:::length(x))\n",
        "obj$seq(length(x))\n",
        "seq(obj$length(x))\n",
        "seq((length(x)))\n",
        "`seq`(`length`(x))\n",
        "x |> seq(length(y))\n",
        "x %>% seq(length(y))\n",
    ] {
        assert!(arity::parser::parse(src).diagnostics.is_empty(), "{src}");
        assert!(rule_diags(src, "seq").is_empty(), "{src}");
    }
}

#[test]
fn seq_length_calls_skip_shadowed_callees() {
    for src in [
        "seq <- function(x) x\nseq(length(x))\n",
        "length <- function(x) 2\nseq(length(x))\n",
        "f <- function(x, seq) seq(length(x))\n",
        "f <- function(x, length) seq(length(x))\n",
        "f <- function(x) { seq <- identity; seq(length(x)) }\n",
        "f <- function(x) { length <- identity; seq(length(x)) }\n",
    ] {
        assert!(rule_diags(src, "seq").is_empty(), "{src}");
    }
}

#[test]
fn seq_length_calls_respect_package_masks_and_replacement_shadowing() {
    let config = LintConfig {
        select: Some(vec!["seq".into()]),
        ..Default::default()
    };
    for name in ["seq", "length", "seq_along"] {
        let provider = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
            "custompkg",
            &[name],
        )]));
        let findings = check_document_with_provider(
            Path::new("t.R"),
            "library(custompkg)\nseq(length(x))\n",
            &config,
            &provider,
        )
        .expect("lint should succeed");
        if name == "seq_along" {
            assert_eq!(findings.len(), 1);
            assert!(findings[0].fix.is_none());
        } else {
            assert!(findings.is_empty(), "{name}: {findings:?}");
        }
    }
    for src in [
        "seq_along <- function(x) 42\nseq(length(x))\n",
        "f <- function(x, seq_along) seq(length(x))\n",
    ] {
        let findings = rule_diags(src, "seq");
        assert_eq!(findings.len(), 1);
        assert!(findings[0].fix.is_none(), "{src}: {findings:?}");
    }
}

#[test]
fn seq_length_calls_account_for_s3_dispatch() {
    // Verified with R: the original returns 99L, but seq_along(x) returns 1:3.
    // Both callees resolve to base; dispatch still makes this an unsafe fix.
    let src = "length.counted <- function(x) structure(3L, class = 'count')\n\
               seq.count <- function(...) 99L\n\
               x <- structure(1:3, class = 'counted')\n\
               seq(length(x))\n";
    let findings = rule_diags(src, "seq");
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].fix.as_ref().expect("fix").applicability,
        Applicability::Unsafe,
    );
}

#[test]
fn seq_length_calls_preserve_trivia_or_withhold_the_fix() {
    let src = "# before\nseq(length(f( # keep\n  x))) # after\n";
    let fixed = unsafe_fixed_output(src, "seq");
    assert_eq!(fixed, "# before\nseq_along(f( # keep\n  x)) # after\n");
    assert!(arity::parser::parse(&fixed).diagnostics.is_empty());
    assert_eq!(arity::parser::reconstruct(&fixed), fixed);

    for src in [
        "seq( # outer\n  length(x))\n",
        "seq(length( # inner\n  x))\n",
        "seq(length(x # trailing\n))\n",
    ] {
        let findings = rule_diags(src, "seq");
        assert_eq!(findings.len(), 1, "{src}: {findings:?}");
        assert!(findings[0].fix.is_none(), "{src}: {findings:?}");
    }
}

#[test]
fn seq_rewrites_colon_length_to_seq_along() {
    assert_eq!(
        fixed_output("for (i in 1:length(x)) print(i)\n", "seq"),
        "for (i in seq_along(x)) print(i)\n"
    );
    // The argument is preserved verbatim, whatever its shape; `1L` counts too.
    assert_eq!(
        fixed_output("idx <- 1:length(df$col)\n", "seq"),
        "idx <- seq_along(df$col)\n"
    );
    assert_eq!(
        fixed_output("idx <- 1L:length(x)\n", "seq"),
        "idx <- seq_along(x)\n"
    );
}

#[test]
fn seq_rewrites_colon_ident_to_seq_len() {
    assert_eq!(
        fixed_output("for (i in 1:n) f(i)\n", "seq"),
        "for (i in seq_len(n)) f(i)\n"
    );
}

#[test]
fn seq_rewrites_dim_calls_to_seq_len() {
    // `nrow`/`ncol`/`NROW`/`NCOL` share `length`'s zero hazard; the call is
    // preserved whole inside `seq_len(...)`.
    assert_eq!(
        fixed_output("for (i in 1:nrow(df)) f(i)\n", "seq"),
        "for (i in seq_len(nrow(df))) f(i)\n"
    );
    assert_eq!(
        fixed_output("idx <- 1:NCOL(m)\n", "seq"),
        "idx <- seq_len(NCOL(m))\n"
    );
}

#[test]
fn seq_ignores_other_shapes() {
    for src in [
        "1:10\n",           // literal range — well-defined and clear
        "2:n\n",            // does not start at 1
        "n:1\n",            // descending on purpose
        "-1:n\n",           // parses as `(-1):n` — not a from-1 range
        "1:(n)\n",          // parenthesized RHS — not the bare shape
        "1:n^2\n",          // RHS is an expression, not a bare name
        "1:NA\n",           // special constant, not a length variable
        "1:foo(x)\n",       // arbitrary call — nothing says it is a length
        "1:length(x, y)\n", // not the sole-positional-argument shape
        "seq_along(x)\n",   // already the idiom
        "x[2:length(x)]\n", // tail slice — `2:` is not the hazard shape
        "pkg::foo(1:3)\n",  // literal again, inside an argument
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"seq"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn seq_skips_shadowed_length() {
    // A user redefinition of `length` (or `nrow`, ...) means the range bound is
    // no longer base R's length, so the rewrite would be wrong.
    for src in [
        "length <- function(x) 42\nfor (i in 1:length(x)) f(i)\n",
        "nrow <- function(x) 2\nidx <- 1:nrow(df)\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"seq"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn seq_message_names_the_actual_range() {
    // The message quotes the code that is there, not a stand-in shape: a
    // `1:NCOL(a)` finding must not talk about `1:nrow(x)`.
    for (src, shape, replacement) in [
        ("idx <- 1:NCOL(a)\n", "1:NCOL(a)", "seq_len(NCOL(a))"),
        (
            "idx <- 1:length(df$col)\n",
            "1:length(df$col)",
            "seq_along(df$col)",
        ),
        ("idx <- 1:n\n", "1:n", "seq_len(n)"),
    ] {
        let d = diagnostics(src)
            .into_iter()
            .find(|d| d.rule == "seq")
            .expect("expected a seq finding");
        assert_eq!(
            d.message.body,
            format!(
                "`{shape}` counts down (`1:0`) when the length is zero; \
                 `{replacement}` handles empty input"
            )
        );
        assert_eq!(
            d.message.suggestion.as_deref(),
            Some(format!("Use `{replacement}`.").as_str())
        );
        assert_eq!(
            d.fix.expect("expected a fix").description,
            format!("Replace `{shape}` with `{replacement}`")
        );
    }
}

#[test]
fn seq_withholds_fix_for_dropped_comment() {
    // A comment outside the preserved operand would be dropped by the rewrite,
    // so the fix is withheld — the finding is still reported.
    let d = diagnostics("idx <- 1: # note\n  length(x)\n")
        .into_iter()
        .find(|d| d.rule == "seq")
        .expect("expected a seq finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn sort_rewrites_first_element_to_min() {
    // Taking the first element of an ascending sort is `min(x)`; the `1L`
    // spelling and an explicit `decreasing = FALSE` count too.
    for src in [
        "m <- sort(x)[1]\n",
        "m <- sort(x)[1L]\n",
        "m <- sort(x, decreasing = FALSE)[1]\n",
    ] {
        assert_eq!(
            unsafe_fixed_output(src, "sort"),
            "m <- min(x)\n",
            "from {src:?}"
        );
    }
    // The argument is preserved verbatim, whatever its shape.
    assert_eq!(
        unsafe_fixed_output("m <- sort(df$col)[1]\n", "sort"),
        "m <- min(df$col)\n"
    );
}

#[test]
fn sort_rewrites_decreasing_first_element_to_max() {
    assert_eq!(
        unsafe_fixed_output("m <- sort(x, decreasing = TRUE)[1]\n", "sort"),
        "m <- max(x)\n"
    );
}

#[test]
fn sort_fix_is_unsafe() {
    // `sort` drops `NA`s by default while `min`/`max` propagate them, and on an
    // empty vector `sort(x)[1]` is `NA` while `min(x)` warns and yields `Inf`,
    // so the fix must be unsafe.
    let d = diagnostics("m <- sort(x)[1]\n")
        .into_iter()
        .find(|d| d.rule == "sort")
        .expect("expected a sort finding");
    assert_eq!(
        d.fix.as_ref().expect("should carry a fix").applicability,
        Applicability::Unsafe
    );
}

#[test]
fn sort_ignores_other_shapes() {
    for src in [
        "sort(x)[2]\n",                 // not the first element
        "sort(x)[i]\n",                 // computed subscript
        "sort(x)[-1]\n",                // negative subscript
        "sort(x)[1, 2]\n",              // multiple subscripts
        "sort(x, na.last = TRUE)[1]\n", // extra argument changes semantics
        "sort(x, TRUE)[1]\n",           // positional decreasing — unclear
        "sort(x, decreasing = d)[1]\n", // non-literal decreasing
        "sort(x)\n",                    // no subscript at all
        "y[1]\n",                       // not a sort call
        "sort(x)[[1]]\n",               // `[[` — out of scope
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"sort"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn sort_skips_shadowed_sort() {
    // A user redefinition of `sort` means the subset is no longer a minimum at
    // all, so the rewrite would be wrong — don't flag.
    let src = "sort <- function(x) x\nm <- sort(x)[1]\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(
        !rules.contains(&"sort"),
        "{src:?} should not flag, got: {rules:?}"
    );
}

#[test]
fn sort_withholds_fix_for_dropped_comment() {
    // A comment outside the preserved argument would be dropped by the rewrite,
    // so the fix is withheld — the finding is still reported.
    let d = diagnostics("m <- sort( # note\n  x\n)[1]\n")
        .into_iter()
        .find(|d| d.rule == "sort")
        .expect("expected a sort finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn is_numeric_collapses_redundant_or() {
    // `is.numeric()` is already `TRUE` for integer vectors, so `||`-ing it with
    // `is.integer()` is redundant; either operand order collapses.
    assert_eq!(
        fixed_output("if (is.numeric(x) || is.integer(x)) f()\n", "is-numeric"),
        "if (is.numeric(x)) f()\n"
    );
    assert_eq!(
        fixed_output("if (is.integer(x) || is.numeric(x)) f()\n", "is-numeric"),
        "if (is.numeric(x)) f()\n"
    );
    // The vectorized `|` spelling counts too, and the argument is preserved
    // verbatim, whatever its shape.
    assert_eq!(
        fixed_output(
            "flag <- is.numeric(df$col) | is.integer(df$col)\n",
            "is-numeric"
        ),
        "flag <- is.numeric(df$col)\n"
    );
}

#[test]
fn is_numeric_ignores_other_shapes() {
    for src in [
        "is.numeric(x) || is.integer(y)\n",   // different arguments
        "is.numeric(x) && is.integer(x)\n",   // conjunction is not redundant
        "is.numeric(x) || is.character(x)\n", // a genuine two-type test
        "is.numeric(x)\n",                    // already the idiom
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"is-numeric"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn is_numeric_skips_shadowed_callee() {
    // A user redefinition of either callee means the disjunction is no longer
    // the base-R type test, so the rewrite would be wrong.
    for src in [
        "is.numeric <- function(x) FALSE\nis.numeric(x) || is.integer(x)\n",
        "is.integer <- function(x) TRUE\nis.numeric(x) || is.integer(x)\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"is-numeric"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn is_numeric_withholds_fix_for_dropped_comment() {
    // A comment outside the preserved argument would be dropped by the rewrite,
    // so the fix is withheld — the finding is still reported.
    let d = diagnostics("flag <- is.numeric(x) || # note\n  is.integer(x)\n")
        .into_iter()
        .find(|d| d.rule == "is-numeric")
        .expect("expected an is-numeric finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

// ---------------------------------------------------------------------------
// download-file
// ---------------------------------------------------------------------------

/// Only the `download-file` findings for `src`.
fn download_file_diags(src: &str) -> Vec<arity::linter::Diagnostic> {
    diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "download-file")
        .collect()
}

/// The one `download-file` finding for `src`, plus the source text it spans.
fn download_file_finding(src: &str) -> (arity::linter::Diagnostic, String) {
    let mut found = download_file_diags(src);
    assert_eq!(
        found.len(),
        1,
        "expected one finding for {src:?}: {found:?}"
    );
    let d = found.remove(0);
    let span = src[usize::from(d.range.start())..usize::from(d.range.end())].to_string();
    (d, span)
}

#[test]
fn download_file_flags_implicit_mode() {
    // The default `mode = "w"` is text mode, which corrupts binary downloads on
    // Windows. Span is the callee — there is no argument to point at.
    let (d, span) = download_file_finding("download.file(u, dest)\n");
    assert_eq!(span, "download.file");
    assert!(d.message.body.contains("default"), "{:?}", d.message);
    assert!(
        d.message
            .suggestion
            .as_deref()
            .is_some_and(|s| s.contains("\"wb\"")),
        "{:?}",
        d.message
    );
    // Report-only: adding an argument is not a textual edit the linter makes.
    assert!(d.fix.is_none(), "download-file ships no fix");
}

#[test]
fn download_file_flags_explicit_text_mode() {
    // `mode = "w"` / `"a"` are the text-mode spellings; the span is the argument.
    let (d, span) = download_file_finding("download.file(u, dest, mode = \"w\")\n");
    assert_eq!(span, "mode = \"w\"");
    assert!(
        d.message
            .suggestion
            .as_deref()
            .is_some_and(|s| s.contains("\"wb\"")),
        "{:?}",
        d.message
    );

    let (_, span) = download_file_finding("download.file(u, dest, mode = \"a\")\n");
    assert_eq!(span, "mode = \"a\"");
}

#[test]
fn download_file_flags_mode_ignored_by_method() {
    // `method = "curl"` / `"wget"` shell out, so `mode` is silently ignored.
    let (d, span) =
        download_file_finding("download.file(u, dest, method = \"curl\", mode = \"wb\")\n");
    assert_eq!(span, "mode = \"wb\"");
    assert!(d.message.body.contains("ignored"), "{:?}", d.message);

    let (_, span) =
        download_file_finding("download.file(u, dest, method = \"wget\", mode = \"w\")\n");
    assert_eq!(span, "mode = \"w\"");
}

#[test]
fn download_file_accepts_binary_and_ignoring_methods() {
    for src in [
        "download.file(u, dest, mode = \"wb\")\n",
        "download.file(u, dest, mode = \"ab\")\n",
        // `mode` is ignored by curl/wget, so omitting it is exactly right.
        "download.file(u, dest, method = \"curl\")\n",
        "download.file(u, dest, method = \"wget\")\n",
        // Partial matching: `mod` uniquely prefixes `mode`.
        "download.file(u, dest, mod = \"wb\")\n",
    ] {
        assert!(
            download_file_diags(src).is_empty(),
            "{src:?} should not flag"
        );
    }
}

#[test]
fn download_file_matches_method_positionally() {
    // `method` is `download.file`'s third formal, so this is `method = "curl"`
    // and the missing `mode` is not a finding.
    assert!(
        download_file_diags("download.file(u, dest, \"curl\")\n").is_empty(),
        "positional `method` should be matched"
    );
    // The fifth formal is `mode`, so this is the text-mode default spelled out.
    let (_, span) = download_file_finding("download.file(u, dest, \"libcurl\", FALSE, \"w\")\n");
    assert_eq!(span, "\"w\"");
}

#[test]
fn download_file_skips_unknowable_arguments() {
    // A non-literal `mode`/`method` can be anything, so no verdict is possible.
    for src in [
        "download.file(u, dest, mode = m)\n",
        "download.file(u, dest, method = m)\n",
        "download.file(u, dest, mode = if (bin) \"wb\" else \"w\")\n",
    ] {
        assert!(
            download_file_diags(src).is_empty(),
            "{src:?} should not flag"
        );
    }
}

#[test]
fn download_file_skips_shadowed_and_qualified_callees() {
    for src in [
        // A user redefinition is not `utils::download.file`.
        "download.file <- function(...) NULL\ndownload.file(u, dest)\n",
        // Namespace-qualified callees are out of scope, as everywhere in arity.
        "utils::download.file(u, dest)\n",
    ] {
        assert!(
            download_file_diags(src).is_empty(),
            "{src:?} should not flag"
        );
    }
}

// ---------------------------------------------------------------------------
// internal-function
// ---------------------------------------------------------------------------

/// Only the `internal-function` findings for `src`.
fn internal_function_diags(src: &str) -> Vec<arity::linter::Diagnostic> {
    diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "internal-function")
        .collect()
}

/// The one `internal-function` finding for `src`, plus the text it spans.
fn internal_function_finding(src: &str) -> (arity::linter::Diagnostic, String) {
    let mut found = internal_function_diags(src);
    assert_eq!(
        found.len(),
        1,
        "expected one finding for {src:?}: {found:?}"
    );
    let d = found.remove(0);
    let span = src[usize::from(d.range.start())..usize::from(d.range.end())].to_string();
    (d, span)
}

#[test]
fn internal_function_flags_triple_colon_access() {
    // A bare `:::` read: the span covers the whole access, not the statement.
    let (d, span) = internal_function_finding("x <- stats:::C_cor\n");
    assert_eq!(span, "stats:::C_cor");
    assert!(d.message.body.contains("stats:::C_cor"), "{:?}", d.message);
    assert!(d.fix.is_none(), "internal-function ships no fix");
}

#[test]
fn internal_function_flags_call_form_once() {
    // `pkg:::f(args)` parses as a call wrapping the `:::` binary, so the rule
    // must report the access once, spanning only `pkg:::f`.
    let (_, span) = internal_function_finding("utils:::.getHelpFile(path)\n");
    assert_eq!(span, "utils:::.getHelpFile");
}

#[test]
fn internal_function_flags_quoted_names() {
    // Either side may be written backticked or quoted; the span still covers
    // the access exactly, and the name is reported as `namespace_access`
    // resolves it (a quoted `STRING` unquoted, a backticked `IDENT` verbatim).
    let (d, span) = internal_function_finding("`my pkg`:::\"weird name\"\n");
    assert_eq!(span, "`my pkg`:::\"weird name\"");
    assert!(
        d.message.body.contains("`my pkg`:::weird name"),
        "{:?}",
        d.message
    );
}

/// The `internal-function` findings for `src` written at `rel` inside a package
/// named `pkg` (a real `DESCRIPTION` + `R/` on disk, which is what
/// `RuleContext::own_package` walks to).
fn internal_function_diags_in_package(pkg: &str, rel: &str, src: &str) -> Vec<String> {
    let dir = tempdir().expect("failed to create temp dir");
    let root = dir.path();
    std::fs::write(
        root.join("DESCRIPTION"),
        format!("Package: {pkg}\nVersion: 1.0\n"),
    )
    .expect("failed to write DESCRIPTION");
    std::fs::create_dir_all(root.join("R")).expect("failed to create R/");
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("failed to create dir");
    std::fs::write(&path, src).expect("failed to write file");

    check_document(&path, src, &LintConfig::default())
        .expect("lint should succeed")
        .into_iter()
        .filter(|d| d.rule == "internal-function")
        .map(|d| d.message.body.clone())
        .collect()
}

#[test]
fn internal_function_exempts_the_files_own_package() {
    // `mypkg:::helper` inside `mypkg` reaches nothing external: in `R/` it is a
    // redundant qualifier on a name already in scope, and in `tests/testthat/`
    // it is the idiomatic way to exercise an unexported function.
    for rel in ["R/util.R", "tests/testthat/test-util.R"] {
        assert!(
            internal_function_diags_in_package("mypkg", rel, "mypkg:::helper(x)\n").is_empty(),
            "{rel}: a self-reference should not flag"
        );
    }
}

#[test]
fn internal_function_still_flags_other_packages_inside_a_package() {
    // The exemption is keyed on the *name*, not on "we are in some package":
    // reaching into a third party's internals is the hazard the rule is about.
    let found = internal_function_diags_in_package("mypkg", "R/util.R", "otherpkg:::helper(x)\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("otherpkg:::helper"), "{found:?}");
}

#[test]
fn internal_function_flags_self_reference_outside_a_package() {
    // A loose script has no own-package name, so nothing is exempt — the
    // conservative direction for a report-only rule.
    let (_, span) = internal_function_finding("mypkg:::helper(x)\n");
    assert_eq!(span, "mypkg:::helper");
}

#[test]
fn internal_function_ignores_exported_access() {
    // `::` is the supported, exported interface — never flagged.
    for src in [
        "stats::median(x)\n",
        "x <- stats::median\n",
        "a:b\n",
        "x <- 1\nprint(x)\n",
    ] {
        assert!(
            internal_function_diags(src).is_empty(),
            "{src:?} should not flag"
        );
    }
}

#[test]
fn class_equals_rewrites_to_inherits() {
    // `class()` returns a vector, so `==` compares elementwise; `inherits()`
    // asks the intended question directly. Literal on either side.
    assert_eq!(
        unsafe_fixed_output("if (class(x) == \"factor\") f()\n", "class-equals"),
        "if (inherits(x, \"factor\")) f()\n"
    );
    assert_eq!(
        unsafe_fixed_output("if (\"factor\" == class(x)) f()\n", "class-equals"),
        "if (inherits(x, \"factor\")) f()\n"
    );
    // The original string token is preserved verbatim, quotes and all.
    assert_eq!(
        unsafe_fixed_output("flag <- class(df$col) == 'Date'\n", "class-equals"),
        "flag <- inherits(df$col, 'Date')\n"
    );
}

#[test]
fn class_equals_rewrites_not_equal_negated() {
    assert_eq!(
        unsafe_fixed_output("if (class(x) != \"factor\") f()\n", "class-equals"),
        "if (!inherits(x, \"factor\")) f()\n"
    );
}

#[test]
fn class_equals_rewrites_in_operator() {
    // `"cls" %in% class(x)` (and the mirrored membership) is the same question.
    assert_eq!(
        unsafe_fixed_output("if (\"factor\" %in% class(x)) f()\n", "class-equals"),
        "if (inherits(x, \"factor\")) f()\n"
    );
    assert_eq!(
        unsafe_fixed_output("if (class(x) %in% \"factor\") f()\n", "class-equals"),
        "if (inherits(x, \"factor\")) f()\n"
    );
}

#[test]
fn class_equals_fix_is_unsafe() {
    // `class()` returns a vector: on a multi-class object the comparison is
    // elementwise while `inherits()` is a scalar membership test, so the
    // rewrite can change behavior — the fix needs the `--unsafe-fixes` opt-in.
    let d = diagnostics("flag <- class(x) == \"factor\"\n")
        .into_iter()
        .find(|d| d.rule == "class-equals")
        .expect("expected a class-equals finding");
    let fix = d.fix.as_ref().expect("should carry a fix");
    assert_eq!(fix.applicability, Applicability::Unsafe);
}

#[test]
fn class_equals_ignores_other_shapes() {
    for src in [
        "class(x) == y\n",               // not a string literal
        "class(x) == c(\"a\", \"b\")\n", // vector comparand — deliberate
        "class(x) <- \"foo\"\n",         // assignment, not comparison
        "inherits(x, \"factor\")\n",     // already the idiom
        "typeof(x) == \"integer\"\n",    // different function
        "class(x, y) == \"foo\"\n",      // not the sole-positional shape
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"class-equals"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn class_equals_skips_shadowed_class() {
    // A user redefinition of `class` means the comparison no longer inspects
    // the class attribute, so the rewrite would be wrong.
    let src = "class <- function(x) \"a\"\nclass(x) == \"a\"\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(
        !rules.contains(&"class-equals"),
        "{src:?} should not flag, got: {rules:?}"
    );
}

#[test]
fn class_equals_withholds_negating_fix_in_tight_context() {
    // The negated rewrite `!inherits(...)` binds looser than the comparison it
    // replaces; chained into another comparison it would misparse, so the fix
    // is withheld — the finding still reports.
    let d = diagnostics("z <- class(x) != \"a\" == y\n")
        .into_iter()
        .find(|d| d.rule == "class-equals")
        .expect("expected a class-equals finding");
    assert!(d.fix.is_none(), "tight context should withhold the fix");
}

#[test]
fn class_equals_withholds_fix_for_dropped_comment() {
    // A comment outside the preserved argument and string would be dropped by
    // the rewrite, so the fix is withheld — the finding is still reported.
    let d = diagnostics("flag <- class(x) == # note\n  \"factor\"\n")
        .into_iter()
        .find(|d| d.rule == "class-equals")
        .expect("expected a class-equals finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn coalesce_rewrites_is_null_if_else() {
    // The canonical null-coalescing shape collapses to `x %||% y`.
    assert_eq!(
        unsafe_fixed_output("z <- if (is.null(x)) y else x\n", "coalesce"),
        "z <- x %||% y\n"
    );
}

#[test]
fn coalesce_rewrites_negated_is_null_if_else() {
    // The mirror `if (!is.null(x)) x else y` is the same `x %||% y`.
    assert_eq!(
        unsafe_fixed_output("z <- if (!is.null(x)) x else y\n", "coalesce"),
        "z <- x %||% y\n"
    );
}

#[test]
fn coalesce_fix_is_unsafe() {
    // `%||%` needs R >= 4.4 (or rlang), and the transform can drop a repeated
    // side-effecting evaluation of `x`, so the fix is unsafe.
    let d = diagnostics("z <- if (is.null(x)) y else x\n")
        .into_iter()
        .find(|d| d.rule == "coalesce")
        .expect("expected a coalesce finding");
    assert_eq!(
        d.fix.as_ref().expect("should carry a fix").applicability,
        Applicability::Unsafe
    );
}

#[test]
fn coalesce_ignores_non_coalescing_shapes() {
    // `else` branch differs from the tested value, no `else`, or a non-`is.null`
    // condition: none are null-coalescing.
    for src in [
        "z <- if (is.null(x)) y else w\n",
        "z <- if (is.null(x)) y\n",
        "z <- if (is.na(x)) y else x\n",
        "z <- if (!is.null(x)) w else y\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"coalesce"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn coalesce_skips_shadowed_is_null() {
    // A local `is.null` redefinition means the `if` is not a null check.
    let src = "is.null <- function(v) FALSE\nz <- if (is.null(x)) y else x\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(!rules.contains(&"coalesce"), "got: {rules:?}");
}

#[test]
fn coalesce_skips_the_definition_of_the_operator_itself() {
    // A polyfill `%||%` — common while a package's R floor is below 4.4 — *is*
    // the null-coalesce. Reporting it advises rewriting the operator as a call
    // to itself.
    let src = "`%||%` <- function(x, y) if (is.null(x)) y else x\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(!rules.contains(&"coalesce"), "got: {rules:?}");
}

#[test]
fn coalesce_skips_the_operator_definition_with_a_braced_body() {
    let src = "`%||%` <- function(a, b) {\n  if (is.null(a)) b else a\n}\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(!rules.contains(&"coalesce"), "got: {rules:?}");
}

#[test]
fn coalesce_skips_string_named_operator_definitions() {
    for src in [
        "\"%||%\" <- function(a, b) {\n  if (!is.null(a)) a else b\n}\n",
        "(function(a, b) if (is.null(a)) b else a) -> '%||%'\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(!rules.contains(&"coalesce"), "got: {rules:?} for {src}");
    }
}

#[test]
fn coalesce_withholds_fix_for_non_atom_operand() {
    // A non-atom fallback (`a + b`) would misbind under `%||%`, so the fix is
    // withheld while the finding still reports.
    let d = diagnostics("z <- if (is.null(x)) a + b else x\n")
        .into_iter()
        .find(|d| d.rule == "coalesce")
        .expect("expected a coalesce finding");
    assert!(d.fix.is_none(), "non-atom operand should withhold the fix");
}

#[test]
fn coalesce_withholds_fix_for_dropped_comment() {
    // A comment inside the `if` would be dropped by the rewrite.
    let d = diagnostics("z <- if (is.null(x)) y else # note\n  x\n")
        .into_iter()
        .find(|d| d.rule == "coalesce")
        .expect("expected a coalesce finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");
}

#[test]
fn unreachable_code_flags_after_return_and_stop() {
    // A statement after an unconditional `return()` in a function body can never
    // run; the finding spans it and the (unsafe) fix deletes it.
    let src = "f <- function() {\n  return(1)\n  2\n}\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "unreachable-code")
        .expect("expected an unreachable-code finding");
    let fix = d.fix.as_ref().expect("should carry a fix");
    assert_eq!(fix.applicability, Applicability::Unsafe);
    assert_eq!(
        apply_fixes(src, std::slice::from_ref(fix), true).output,
        "f <- function() {\n  return(1)\n}\n"
    );

    // `stop()` halts anywhere, so it works in a bare block too.
    let src = "{\n  stop()\n  f()\n}\n";
    let fix = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "unreachable-code")
        .and_then(|d| d.fix)
        .expect("expected an unreachable-code fix");
    assert_eq!(
        apply_fixes(src, std::slice::from_ref(&fix), true).output,
        "{\n  stop()\n}\n"
    );
}

#[test]
fn unreachable_code_confirms_use_method_and_keeps_next_method_returning() {
    for source in [
        "g <- function(x) { UseMethod('g'); tail() }",
        "g <- function(x) { base::UseMethod('g'); tail() }",
        "g <- function(x) { `UseMethod`('g'); tail() }",
        "g <- function(x) { if (x) UseMethod('g') else stop('bad'); tail() }",
    ] {
        let diagnostics = diagnostics_selecting(source, &["unreachable-code"]);
        assert_eq!(diagnostics.len(), 1, "{source}: {diagnostics:?}");
        let fixed = apply_fixes(source, &[diagnostics[0].fix.clone().unwrap()], true).output;
        assert!(
            arity::parser::parse(&fixed).diagnostics.is_empty(),
            "{fixed}"
        );
        assert_eq!(arity::parser::reconstruct(&fixed), fixed);
    }
    for source in [
        "UseMethod <- function(...) NULL; g <- function(x) { UseMethod('g'); tail() }",
        "UseMethod <- function(...) NULL; g <- function(x) { `UseMethod`('g'); tail() }",
        "UseMethod <- function(...) NULL; g <- function(x) { \"UseMethod\"('g'); tail() }",
        "g <- function(x) { NextMethod(); tail() }",
        "g <- function(x) { if (x) UseMethod('g'); tail() }",
        "g <- function(x) { UseMethod <- function(...) NULL; if (x) UseMethod('g') else stop('bad'); tail() }",
        "{ UseMethod('g'); tail() }",
    ] {
        assert!(
            diagnostics_selecting(source, &["unreachable-code"]).is_empty(),
            "{source}"
        );
    }
}

#[test]
fn unreachable_code_covers_all_trailing_statements() {
    // Every statement after the terminator is unreachable; one finding spans them
    // all and the fix removes the lot.
    let src = "f <- function() {\n  return(1)\n  a()\n  b()\n}\n";
    let fix = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "unreachable-code")
        .and_then(|d| d.fix)
        .expect("expected an unreachable-code fix");
    assert_eq!(
        apply_fixes(src, std::slice::from_ref(&fix), true).output,
        "f <- function() {\n  return(1)\n}\n"
    );
}

#[test]
fn unreachable_code_flags_both_branches_return() {
    // An `if`/`else` that exits in both branches leaves the tail unreachable (a
    // CFG verdict); the finding spans it and the unsafe fix deletes it.
    let src = "f <- function() {\n  if (x) return(1) else return(2)\n  3\n}\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "unreachable-code")
        .expect("expected an unreachable-code finding");
    assert!(
        d.message.body.contains("both branches"),
        "{:?}",
        d.message.body
    );
    let fix = d.fix.as_ref().expect("should carry a fix");
    assert_eq!(fix.applicability, Applicability::Unsafe);
    assert_eq!(
        apply_fixes(src, std::slice::from_ref(fix), true).output,
        "f <- function() {\n  if (x) return(1) else return(2)\n}\n"
    );

    // Braced arms and mixed `return`/`stop` also count.
    let src =
        "f <- function() {\n  if (x) {\n    stop(\"a\")\n  } else {\n    return(2)\n  }\n  3\n}\n";
    assert!(
        diagnostics(src)
            .iter()
            .any(|d| d.rule == "unreachable-code"),
        "braced both-branches exit should flag"
    );
}

#[test]
fn unreachable_code_both_branches_negatives() {
    for src in [
        // only one arm diverges — the tail is reachable
        "f <- function() {\n  if (x) return(1) else 2\n  3\n}\n",
        // no `else` — the false path falls through
        "f <- function() {\n  if (x) return(1)\n  3\n}\n",
        // both arms exit, but `return` is locally redefined — no longer terminates
        "f <- function() {\n  return <- identity\n  if (x) return(1) else return(2)\n  3\n}\n",
        // both arms `return` but outside any function — not the shape (needs `stop`)
        "if (x) return(1) else return(2)\n3\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"unreachable-code"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn unreachable_code_rejects_inherited_unreachability() {
    for terminator in ["UseMethod", "return", "stop"] {
        for branches in ["if (x) 1 else 2", "if (x) stop('bad') else 2"] {
            let source = format!(
                "{terminator} <- function(...) NULL; g <- function(x) {{ {terminator}('g'); {branches}; 3 }}"
            );
            assert!(
                diagnostics_selecting(&source, &["unreachable-code"]).is_empty(),
                "{source}"
            );
        }
    }
}

#[test]
fn unreachable_code_ignores_reachable_shapes() {
    for src in [
        // terminator is the last statement — nothing after it
        "f <- function() {\n  g()\n  return(1)\n}\n",
        // `return()` guarded by `if` is not a direct statement; the tail is reachable
        "f <- function() {\n  if (x) return(1)\n  2\n}\n",
        // `return()` outside any function is not the unreachable-after-return shape
        "{\n  return(1)\n  2\n}\n",
        // not a terminating call
        "f <- function() {\n  g()\n  2\n}\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"unreachable-code"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn unreachable_code_skips_shadowed_terminators() {
    // A user redefinition of `return`/`stop` means the call no longer terminates,
    // so the following code is reachable — don't flag.
    for src in [
        "stop <- function(...) NULL\nf <- function() {\n  stop()\n  g()\n}\n",
        "f <- function() {\n  return <- function(x) x\n  return(1)\n  2\n}\n",
    ] {
        let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
        assert!(
            !rules.contains(&"unreachable-code"),
            "{src:?} should not flag, got: {rules:?}"
        );
    }
}

#[test]
fn unreachable_code_withholds_fix_for_dropped_comment() {
    // Deleting the unreachable region would drop a comment between two of the
    // unreachable statements, so the fix is withheld — the finding still reports.
    let src = "f <- function() {\n  return(1)\n  a()\n  # mid\n  b()\n}\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "unreachable-code")
        .expect("expected an unreachable-code finding");
    assert!(d.fix.is_none(), "dropped comment should withhold the fix");

    // A comment between the terminator and the first unreachable statement is
    // preserved by the deletion (which starts at that statement), so the fix is
    // still offered there.
    let src = "f <- function() {\n  return(1)\n  # keep me\n  g()\n}\n";
    let fix = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "unreachable-code")
        .and_then(|d| d.fix)
        .expect("expected a fix that preserves the leading comment");
    assert_eq!(
        apply_fixes(src, std::slice::from_ref(&fix), true).output,
        "f <- function() {\n  return(1)\n  # keep me\n}\n"
    );
}

// ---------------------------------------------------------------------------
// Autofix correctness: a fix is a textual edit, so the bar is that applying it
// leaves code that still parses. It does NOT owe line-width — layout is the
// formatter's job (Tenet 1), the pipeline is fix-then-format. The curated cases
// below are all width-safe, so on them the stronger `format --check`-clean
// property also holds, which makes it a useful regression guard for *local*
// layout (spacing/indent) — but that is scoped to width-safe edits, not a
// universal guarantee.
// ---------------------------------------------------------------------------

/// Format `input` to canonical form, apply every available fix to a fixpoint,
/// then assert the result still parses. For these width-safe cases, also assert
/// it stays format-clean (a local-layout regression guard, not a width promise).
fn assert_fixed_output_is_clean(input: &str) {
    use arity::formatter::{FormatStyle, format_with_style};
    use arity::parser::parse;

    let style = FormatStyle::default();
    let clean = format_with_style(input, style).expect("input should format");

    let mut content = clean.clone();
    for _ in 0..10 {
        let diags = check_document(Path::new("t.R"), &content, &LintConfig::default())
            .expect("lint should succeed");
        let fixes: Vec<_> = diags.into_iter().filter_map(|d| d.fix).collect();
        if fixes.is_empty() {
            break;
        }
        let out = apply_fixes(&content, &fixes, true); // include unsafe
        if out.applied == 0 {
            break;
        }
        content = out.output;
    }

    // The guaranteed invariant: fixed output still parses.
    assert!(
        parse(&content).diagnostics.is_empty(),
        "fixed output must parse cleanly:\n{content:?}"
    );
    // Scoped check: on these width-safe cases, local layout stays clean too.
    let reformatted = format_with_style(&content, style).expect("fixed output should format");
    assert_eq!(
        content, reformatted,
        "a fix introduced a local-layout error on a width-safe case.\nstarted from:\n{clean}\n--- after fixes ---\n{content}\n--- but format produces ---\n{reformatted}"
    );
}

#[test]
fn fixed_output_is_parseable_and_clean() {
    let cases = [
        // list-comparison (no fix).
        "lapply(x, length) > 1\n",
        // terminal-close (opt-in, no fix).
        "f <- function(con) { print(con); close(con) }\nf(con)\n",
        "с <- 1\nprint(с)\n",
        "f <- function(alpha) alpha\nf(al = 1)\n",
        "f <- function(alpha, ...) alpha\nf(`al` = 1, extra = 2)\n",
        "f <- function(x) { print(x); return }; f(1)\n",
        "f <- function(x) if (x) return else 42; f(TRUE)\n",
        // meta/suppression rules (misnamed rename and outdated delete)
        "# arity-lint skip unusd-binding: typo\nx <- 1\nprint(x)\n",
        "# arity-lint skip browser: kept\nbrowser()\n",
        "# arity-lint skip browser: stale\nx <- 1\nprint(x)\n",
        "f <- function() {\n  # arity-lint skip browser: stale\n  x <- 1\n  print(x)\n}\n",
        "x <- 1  # arity-lint skip browser: stale\nprint(x)\n",
        "# arity-lint skip browser: a\n# arity-lint skip repeat: b\nx <- 1\nprint(x)\n",
        "# arity-lint skip-file: blanket\nx <- 1\nprint(x)\n",
        "# arity-lint skip\nx <- 1\nprint(x)\n",
        "x <- 1\nprint(x)\n# arity-lint skip browser: dangling\n",
        // assignment-in-condition (`=` → `==`)
        "if (x = 1) print(x)\n",
        "while (y = f()) g()\n",
        // unused-binding deletion — top level
        "unused <- 1\nprint(2)\n",
        "unused <- 1\n\nprint(2)\n",
        "print(2)\n\nunused <- 1\n",
        "a <- 1\nb <- 2\nprint(3)\n",
        "only <- 1\n",
        // unused-binding deletion — inside blocks (the dangerous shapes)
        "if (cond) {\n  unused <- 1\n}\n",
        "f <- function() {\n  unused <- 1\n  g()\n}\n",
        "f <- function() {\n  unused <- 1\n  a()\n  b()\n}\n",
        "for (i in xs) {\n  unused <- 1\n  use(i)\n}\n",
        // redundant-equals (`== TRUE` drop, `== FALSE` negate)
        "print(x == TRUE)\n",
        "print(x == FALSE)\n",
        "print(TRUE == f(x))\n",
        // empty-assignment (no fix — must not perturb the input)
        "x <- {}\n",
        // for-loop-index / for-loop-dup-index (no fix — must not perturb the input)
        "for (x in x) print(x)\n",
        "for (i in seq_along(i)) print(i)\n",
        "for (i in a) {\n  for (i in b) {\n    print(i)\n  }\n}\n",
        // download-file (no fix — must not perturb the input)
        "download.file(u, dest)\n",
        "download.file(u, dest, mode = \"w\")\n",
        "download.file(u, dest, method = \"curl\", mode = \"wb\")\n",
        // duplicated-function-definition (no fix — must not perturb the input)
        "f <- function() 1\nf <- function() 2\nf()\n",
        "g <- function() {\n  h <- function() 1\n  h <- function() 2\n  h()\n}\n",
        // missing-argument (no fix — must not perturb the input)
        "paste(\"a\", , \"b\")\n",
        // rep-times-ignored (no fix — `times` can matter for invalid length.out)
        "rep(x, times = 2, length.out = 10)\n",
        // sprintf (literal-only format collapse; validation findings have no fix)
        "x <- sprintf(\"ready: 100%%\")\n",
        "x <- sprintf(f = \"ready: 100%%\")\n",
        "sprintf(\"%s %d\", x)\n",
        "sprintf(\"%05s\", \"x\")\n",
        "gettextf(\"%0*s\", 5, \"x\", domain = NA)\n",
        // namespace-confirmed call rewrites
        "apply(x, 1, sum)\n",
        "which(grepl(\"a\", x))\n",
        "rep(x, length.out = n)\n",
        "system.file(file.path(\"a\", \"b\"), package = \"p\")\n",
        "file.path(system.file(package = \"p\"), \"a\")\n",
        "do.call(cbind.data.frame, x)\n",
        "length(levels(x))\n",
        // boolean-arithmetic (count tests -> any; unsafe for method dispatch)
        "none <- length(which(p)) == 0\n",
        "present <- length(which(p)) > 0\n",
        "none <- sum(x == y, na.rm = TRUE) == 0\n",
        "present <- sum(!missing, na.rm = TRUE) >= 1\n",
        // internal-function (no fix — must not perturb the input)
        "x <- stats:::C_cor\n",
        "utils:::.getHelpFile(path)\n",
        // equals-na (`== NA` → is.na)
        "print(x == NA)\n",
        "print(NA == g(y))\n",
        // equals-nan / equals-null (base helper confirmed; membership fixes are
        // limited to the one equivalent NaN shape)
        "print(x == NaN)\n",
        "print(NaN != y)\n",
        "print(x %in% NaN)\n",
        "print(x == NULL)\n",
        "print(NULL != y)\n",
        // redundant-ifelse collapse
        "print(ifelse(cond, TRUE, FALSE))\n",
        "print(ifelse(cond, FALSE, TRUE))\n",
        // all-equal (unsafe truth-test rewrites)
        "if (all.equal(x, y)) f()\n",
        "!all.equal(x, y)\n",
        "isFALSE(all.equal(x, y))\n",
        // pipe-return (report only)
        "f <- function(x) {\n  x %>% return()\n  FALSE\n}\n",
        // function-return-assignment (report only)
        "f <- function() return(x <- value())\nf()\n",
        // true-false-symbol (`T`/`F` → `TRUE`/`FALSE`)
        "x <- T\n",
        "if (F) g()\n",
        "c(T, F, T)\n",
        // repeat (`while (TRUE)` → `repeat`)
        "while (TRUE) f()\n",
        "while (TRUE) {\n  f()\n}\n",
        // vector-logic (`&`/`|` → `&&`/`||` in a condition, unsafe)
        "if (a & b) f()\n",
        "while (a | b) f()\n",
        "if (x && (a | b)) f()\n",
        "if (a & b & c) f()\n",
        // rep-len (unsafe because the replacement can drop names)
        "rep(c(a = 1), length.out = 2)\n",
        // comparison-negation (`!(a == b)` → `a != b`)
        "print(!(a == b))\n",
        "if (!(x < y)) f()\n",
        "flag <- !a == b\n",
        // outer-negation (`any(!x)` → `!all(x)`)
        "if (any(!x)) f()\n",
        "flag <- all(!x)\n",
        "z <- any(!a, !b)\n",
        // any-is-na (`any(is.na(x))` → `anyNA(x)`)
        "if (any(is.na(x))) f()\n",
        "flag <- any(is.na(df$col))\n",
        // any-duplicated (`any(duplicated(x))` → `anyDuplicated(x) > 0`)
        "if (any(duplicated(x))) f()\n",
        "flag <- any(duplicated(df$col))\n",
        // crossprod (`t(x) %*% y` → `crossprod`, `x %*% t(y)` → `tcrossprod`)
        "z <- t(x) %*% y\n",
        "z <- x %*% t(y)\n",
        "z <- t(x) %*% x\n",
        // lengths (`sapply(x, length)` → `lengths(x)`)
        "n <- sapply(x, length)\n",
        "n <- sapply(df$col, length)\n",
        // seq (`1:length(x)` → `seq_along(x)`, `1:n` → `seq_len(n)`)
        "for (i in 1:length(x)) print(i)\n",
        "for (i in 1:n) f(i)\n",
        "idx <- 1:nrow(df)\n",
        // seq(length(x)) -> seq_along(x), unsafe because of S3 dispatch.
        "seq(length(x))\n",
        "seq(length(numeric(0)))\n",
        "seq(length(df$col))\n",
        // nzchar (`nchar(x) > 0` → `nzchar(x)`; unsafe)
        "flag <- nchar(x) > 0\n",
        "flag <- nchar(x) == 0\n",
        "if (nchar(x) >= 1) f()\n",
        // is-numeric (`is.numeric(x) || is.integer(x)` → `is.numeric(x)`)
        "if (is.numeric(x) || is.integer(x)) f()\n",
        "flag <- is.integer(df$col) | is.numeric(df$col)\n",
        // class-equals (`class(x) == "cls"` → `inherits(x, "cls")`; unsafe)
        "if (class(x) == \"factor\") f()\n",
        "flag <- class(x) != \"factor\"\n",
        "if (\"data.frame\" %in% class(x)) f()\n",
        // sort (`sort(x)[1]` → `min(x)`; unsafe)
        "m <- sort(x)[1]\n",
        "m <- sort(x, decreasing = TRUE)[1]\n",
        // string-boundary (`grepl("^a", x)` → `startsWith`; unsafe)
        "flag <- grepl(\"^abc\", x)\n",
        "flag <- grepl(\"xyz$\", y)\n",
        // fixed-regex (add `fixed = TRUE` for a literal pattern)
        "flag <- grepl(\"abc\", x)\n",
        "out <- gsub(\"lit\", \"R\", s)\n",
        // unreachable-code deletion (after `return()`/`stop()`)
        "f <- function() {\n  g()\n  return(1)\n  2\n}\nf()\n",
        "{\n  stop()\n  f()\n}\n",
        // browser (safe-delete of a leftover debug call)
        "browser()\ng()\n",
        "f <- function() {\n  browser()\n  g()\n}\n",
        "g()\nbrowser(expr = TRUE)\n",
        // if-always-true (splice the taken branch; `if (FALSE) a` → `NULL`)
        "if (TRUE) f() else g()\n",
        "if (FALSE) f() else g()\n",
        "if (FALSE) f()\n",
        "x <- if (TRUE) 1 else 2\n",
        // coalesce (`if (is.null(x)) y else x` → `x %||% y`; unsafe)
        "z <- if (is.null(x)) y else x\n",
        "z <- if (!is.null(x)) x else y\n",
    ];
    for case in cases {
        assert_fixed_output_is_clean(case);
    }
}

fn run_cli<const N: usize>(args: [&str; N]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_arity"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("failed to run cli")
}

fn run_cli_stdin<const N: usize>(args: [&str; N], stdin_input: &str) -> std::process::Output {
    use std::io::Write as _;
    let mut child = Command::new(env!("CARGO_BIN_EXE_arity"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn cli");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(stdin_input.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("failed to wait for cli")
}

// --- roxygen documentation rules --------------------------------------------

#[test]
fn roxygen_unknown_tag_flags_misspelled_tag() {
    let src = "#' Title\n#' @exprot\nf <- function() 1\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "roxygen-unknown-tag")
        .expect("expected a roxygen-unknown-tag finding");
    // The span is the `@` + tag name, and there is no fix (the intended tag
    // is unknowable).
    assert_eq!(&src[d.range], "@exprot");
    assert!(d.fix.is_none());
}

#[test]
fn roxygen_unknown_tag_accepts_registry_tags() {
    let src = "#' Title\n#'\n#' Description.\n#'\n#' @md\n#' @param x X.\n#' @returns Value.\n#' @seealso [g()]\n#' @examples\n#' f(1)\n#' @export\nf <- function(x) x\n";
    assert!(
        diagnostics(src)
            .into_iter()
            .all(|d| d.rule != "roxygen-unknown-tag"),
        "registry tags must not be flagged"
    );
}

#[test]
fn roxygen_unknown_tag_uses_package_registrations() {
    let dir = tempdir().unwrap();
    let package = dir.path().join("package");
    let unrelated = dir.path().join("unrelated");
    let source =
        "#' Title\n#' @aesthetics GeomPoint\n#' @aesthetcs GeomPoint\nf <- function() NULL\n";
    for root in [&package, &unrelated] {
        std::fs::create_dir_all(root.join("R")).unwrap();
        std::fs::write(root.join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    }
    let doc = package.join("R/doc.R");
    let other_doc = unrelated.join("R/other.R");
    std::fs::write(&doc, source).unwrap();
    std::fs::write(&other_doc, source).unwrap();
    std::fs::write(
        package.join("R/zzz.R"),
        r#".onLoad <- function(...) {
  vctrs::s3_register(class = "roxy_tag_aesthetics", "roxygen2::roxy_tag_parse", handler)
  other::s3_register("roxygen2::roxy_tag_parse", "roxy_tag_aesthetcs", handler)
  vctrs::s3_register("other::roxy_tag_parse", "roxy_tag_aesthetcs", handler)
}
"#,
    )
    .unwrap();
    let result = check_paths(&[doc.clone(), other_doc]).unwrap();
    assert_eq!(
        rules_for(&result, "doc.R")
            .into_iter()
            .filter(|rule| *rule == "roxygen-unknown-tag")
            .count(),
        1
    );
    assert_eq!(
        rules_for(&result, "other.R")
            .into_iter()
            .filter(|rule| *rule == "roxygen-unknown-tag")
            .count(),
        2
    );

    let mut db = arity::incremental::IncrementalDatabase::default();
    let active = db.upsert_file(&doc, source);
    let provider = arity::semantic::StaticBaseR::new();
    let config = LintConfig {
        select: Some(vec!["roxygen-unknown-tag".into()]),
        ..LintConfig::default()
    };
    let lint_doc = |db: &mut _| {
        arity::linter::check_document_in_project(db, &doc, active, &config, &provider).unwrap()
    };
    let findings = lint_doc(&mut db);
    assert_eq!(findings.len(), 1);
    assert_eq!(&source[findings[0].range], "@aesthetcs");

    db.upsert_file(
        &package.join("R/zzz.R"),
        r#".onLoad <- function(...) vctrs::s3_register("roxygen2::roxy_tag_parse", paste0("roxy_tag_", "aesthetics"), handler)"#,
    );
    let findings = lint_doc(&mut db);
    assert_eq!(findings.len(), 2);
    assert_eq!(&source[findings[0].range], "@aesthetics");
}

#[test]
fn roxygen_unknown_tag_ignores_escaped_and_bare_at() {
    // `@@` is the escape for a literal `@`, and `@ ` / `@1` are prose — none
    // lex as tags, so none can be flagged.
    let src = "#' Send to a@@b.com @ home, @1st\nf <- function() 1\n";
    assert!(
        diagnostics(src)
            .into_iter()
            .all(|d| d.rule != "roxygen-unknown-tag")
    );
}

#[test]
fn roxygen_title_flags_tag_only_documented_function() {
    let src = "#' @param x A number.\n#' @export\nf <- function(x) x\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "roxygen-title")
        .expect("expected a roxygen-title finding");
    // The span is the block's first marker; no fix (the title is prose).
    assert_eq!(&src[d.range], "#'");
    assert_eq!(u32::from(d.range.start()), 0);
    assert!(d.fix.is_none());
}

#[test]
fn roxygen_title_flags_export_only_block() {
    // An `@export`ed function with no documentation at all: roxygen2 stays
    // silent (no Rd topic is generated), but `R CMD check` flags the export
    // as undocumented, so arity reports it here.
    let src = "#' @export\nf <- function(x) x\n";
    assert!(
        diagnostics(src)
            .into_iter()
            .any(|d| d.rule == "roxygen-title")
    );
}

#[test]
fn roxygen_title_negatives() {
    let cases: &[&str] = &[
        // A leading prose paragraph is the title.
        "#' Adds things.\n#' @export\nf <- function() 1\n",
        // Explicit @title.
        "#' @title Adds things.\n#' @export\nf <- function() 1\n",
        // @noRd blocks generate no topic.
        "#' @noRd\n#' @param x X.\nf <- function(x) x\n",
        // Merged/inherited topics can carry the title elsewhere.
        "#' @rdname topic\n#' @export\nf <- function() 1\n",
        "#' @describeIn topic Variant.\n#' @export\nf <- function() 1\n",
        // Import-attachment block: no topic, nothing exported.
        "#' @importFrom pkg fn\nf <- function() 1\n",
        // Unassociated block: not a classifiable function.
        "#' @param x X.\nsetMethod(\"show\", \"C\", function(object) 1)\n",
    ];
    for src in cases {
        assert!(
            diagnostics(src)
                .into_iter()
                .all(|d| d.rule != "roxygen-title"),
            "should not flag: {src:?}"
        );
    }
}

#[test]
fn roxygen_coverage_spans_ordinary_comments() {
    let src = "#' Add one\n\
               #' @param x A number.\n\
               ## This line is not documentation.\n\
               #' @return The result.\n\
               #\" Nor is this one.\n\
               #' @export\n\
               f <- function(x) x\n";
    let rules = ["roxygen-title", "roxygen-param", "roxygen-return"];
    let findings: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| rules.contains(&d.rule))
        .collect();
    assert!(findings.is_empty(), "unexpected findings: {findings:?}");
}

#[test]
fn roxygen_return_flags_exported_function_without_return() {
    let src = "#' Add one\n#' @param x A number.\n#' @export\nadd_one <- function(x) x + 1\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "roxygen-return")
        .expect("expected a roxygen-return finding");
    // The span is the `@export` tag; no fix (the value description is prose).
    assert_eq!(&src[d.range], "@export");
    assert!(d.fix.is_none());
}

#[test]
fn roxygen_return_negatives() {
    let cases: &[&str] = &[
        // @return / @returns satisfy the check.
        "#' Add one\n#' @return The sum.\n#' @export\nf <- function(x) x + 1\n",
        "#' Add one\n#' @returns The sum.\n#' @export\nf <- function(x) x + 1\n",
        // Not exported: internal helpers owe no @return.
        "#' Add one\n#' @param x X.\nf <- function(x) x + 1\n",
        // @noRd blocks generate no topic.
        "#' Add one\n#' @export\n#' @noRd\nf <- function(x) x + 1\n",
        // Inherited/merged topics may document the value elsewhere.
        "#' Add one\n#' @rdname topic\n#' @export\nf <- function(x) x + 1\n",
        "#' Add one\n#' @inherit other return\n#' @export\nf <- function(x) x + 1\n",
        // Not a classifiable function shape.
        "#' Add one\n#' @export\nsetMethod(\"show\", \"C\", function(object) 1)\n",
        "#' Data set docs\n#' @export\nx <- 1\n",
    ];
    for src in cases {
        assert!(
            diagnostics(src)
                .into_iter()
                .all(|d| d.rule != "roxygen-return"),
            "should not flag: {src:?}"
        );
    }
}

fn roxygen_param_findings(src: &str) -> Vec<arity::linter::Diagnostic> {
    diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "roxygen-param")
        .collect()
}

#[test]
fn roxygen_param_flags_undocumented_formal() {
    let src = "#' Add\n#' @param x X.\n#' @export\nf <- function(x, y) x + y\n";
    let findings = roxygen_param_findings(src);
    assert_eq!(findings.len(), 1);
    // The span is the undocumented formal's name token in the signature.
    assert_eq!(&src[findings[0].range], "y");
    assert!(u32::from(findings[0].range.start()) > src.find("function").unwrap() as u32);
    assert!(findings[0].fix.is_none());
}

#[test]
fn roxygen_param_flags_nonexistent_formal() {
    let src = "#' Add\n#' @param x X.\n#' @param z Z.\nf <- function(x) x\n";
    let findings = roxygen_param_findings(src);
    assert_eq!(findings.len(), 1);
    assert_eq!(&src[findings[0].range], "z");
}

#[test]
fn roxygen_param_flags_duplicate_name() {
    let src = "#' Add\n#' @param x X.\n#' @param x Again.\nf <- function(x) x\n";
    let findings = roxygen_param_findings(src);
    assert_eq!(findings.len(), 1);
    // The second occurrence is the duplicate.
    assert_eq!(&src[findings[0].range], "x");
    assert!(u32::from(findings[0].range.start()) > src.find("Again").unwrap() as u32 - 20);
}

#[test]
fn roxygen_param_duplicate_checked_even_in_merged_topics() {
    let src = "#' @rdname topic\n#' @param x X.\n#' @param x Again.\nf <- function(x) x\n";
    let findings = roxygen_param_findings(src);
    assert_eq!(findings.len(), 1, "duplicate is a per-block fact");
}

#[test]
fn roxygen_param_flags_missing_description() {
    let src = "#' Add\n#' @param x\nf <- function(x) x\n";
    let findings = roxygen_param_findings(src);
    assert_eq!(findings.len(), 1);
    assert_eq!(&src[findings[0].range], "@param x");
}

#[test]
fn roxygen_param_flags_bare_tag() {
    let src = "#' Add\n#' @param\n#' @export\nf <- function() 1\n";
    let findings = roxygen_param_findings(src);
    assert_eq!(findings.len(), 1);
    assert_eq!(&src[findings[0].range], "@param");
}

#[test]
fn roxygen_param_negatives() {
    let cases: &[&str] = &[
        // Exact coverage.
        "#' Add\n#' @param x X.\n#' @param y Y.\nf <- function(x, y) x\n",
        // Multi-name arg documents both formals.
        "#' Add\n#' @param a,b Both.\nf <- function(a, b) a\n",
        // `...` is documented like any formal.
        "#' Add\n#' @param ... Extra.\nf <- function(...) 1\n",
        // roxygen2 accepts the Rd spelling for the ellipsis formal.
        "#' Add\n#' @param \\ldots Extra.\nf <- function(...) 1\n",
        // Markdown tokenization may nest the description under inline nodes.
        "#' Add\n#' @md\n#' @param x     A *value*.\nf <- function(x) x\n",
        // Import-only blocks feed NAMESPACE without generating an Rd topic.
        "#' @importFrom stats median\nf <- function(x) x\n",
        // The name may sit on a continuation line (roxygen2 splits the folded
        // value on whitespace).
        "#' Add\n#' @param\n#' x The x value.\nf <- function(x) x\n",
        // @inheritParams pulls the missing docs in from elsewhere.
        "#' Add\n#' @inheritParams other\n#' @export\nf <- function(x, y) x\n",
        // Suppressing usage does not make the existing argument prose invalid.
        "#' Add\n#' @usage NULL\n#' @param x X.\nf <- function(x) x\n",
        // In a merged topic a param may belong to a sibling function.
        "#' @rdname topic\n#' @param extra E.\nf <- function(x) x\n",
        // @noRd blocks generate no topic, so there is no argument list to be
        // complete — in either direction. `roxygen-return` already skips them.
        "#' Title\n#' @keywords internal\n#' @noRd\nf <- function(x) x\n",
        "#' @noRd\n#' @param z Z.\nf <- function(x) x\n",
        // Unassociated block: no formals to judge.
        "#' Add\n#' @param x X.\nsetMethod(\"show\", \"C\", function(object) 1)\n",
        // No roxygen block at all.
        "f <- function(x) x\n",
    ];
    for src in cases {
        assert!(
            roxygen_param_findings(src).is_empty(),
            "should not flag: {src:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Merged topics: `@rdname`/`@describeIn` fold several blocks into one `.Rd`,
// and roxygen2 judges the topic, not the block. The block that *joins* a topic
// carries the tag and is skipped; the block that *owns* it carries nothing, so
// the topic has to be resolved across the file's blocks.
// ---------------------------------------------------------------------------

#[test]
fn roxygen_param_owner_block_sees_merged_topic_formals() {
    // rlang's shape: `missing_arg()` has no formals, but `is_missing(x)` joins
    // its topic and supplies `x`, so `man/missing_arg.Rd` documents it.
    let src = "#' Missing argument\n\
               #' @param x An object.\n\
               #' @export\n\
               missing_arg <- function() NULL\n\
               \n\
               #' @rdname missing_arg\n\
               #' @export\n\
               is_missing <- function(x) TRUE\n";
    assert!(
        roxygen_param_findings(src).is_empty(),
        "{:?}",
        roxygen_param_findings(src)
    );
}

#[test]
fn roxygen_param_merged_topic_negatives() {
    let cases: &[&str] = &[
        // The owner names its own topic with `@name`.
        "#' Missing argument\n#' @name missing_arg\n#' @param x An object.\nNULL\n\n\
         #' @rdname missing_arg\nis_missing <- function(x) TRUE\n",
        // `@describeIn` joins the same way.
        "#' Missing argument\n#' @param x An object.\nmissing_arg <- function() NULL\n\n\
         #' @describeIn missing_arg Test for it.\nis_missing <- function(x) TRUE\n",
        // The missing direction: the sibling documents the owner's formal.
        "#' Add\n#' @export\nf <- function(x) x\n\n\
         #' @rdname f\n#' @param x The x.\ng <- function(x) x\n",
        // A joiner whose statement is unclassifiable makes the union unknowable.
        "#' Add\n#' @param x X.\nf <- function() NULL\n\n\
         #' @rdname f\nsetMethod(\"show\", \"C\", function(object) 1)\n",
        // A joiner that inherits params moves the argument list out of the file.
        "#' Add\n#' @param x X.\nf <- function() NULL\n\n\
         #' @rdname f\n#' @inheritParams other\ng <- function(y) y\n",
    ];
    for src in cases {
        assert!(
            roxygen_param_findings(src).is_empty(),
            "should not flag: {src:?} -> {:?}",
            roxygen_param_findings(src)
        );
    }
}

#[test]
fn roxygen_param_inherited_joiner_preserves_owner_coverage() {
    for tag in ["inheritParams other", "inherit other", "template args"] {
        let src = format!(
            "#' Backend\n#' @param x X.\n#' @param bogus Unknown surface.\n\
             f <- function(x, hooks) x\n\n\
             #' @rdname f\n#' @{tag}\ng <- function(inherited) inherited\n"
        );
        let findings = roxygen_param_findings(&src);
        assert_eq!(findings.len(), 1, "{tag}: {findings:?}");
        assert_eq!(&src[findings[0].range], "hooks");
        assert!(findings[0].message.body.contains("not documented"));
    }
}

#[test]
fn roxygen_param_inherited_joiner_covers_shared_formal() {
    let src = "#' Backend\n#' @param x X.\nf <- function(x, shared) x\n\n\
               #' @rdname f\n#' @inheritParams other\ng <- function(shared) shared\n";
    for source in [src.to_owned(), src.replace("shared", "`shared`")] {
        assert!(roxygen_param_findings(&source).is_empty(), "{source}");
    }
}

#[test]
fn roxygen_param_merged_topic_resolves_under_markdown() {
    // Under `@md` an underscore inside a name is carved as an unresolved
    // markdown delimiter, so `@rdname missing_arg` is three leaves. Reading
    // only the first would resolve the topic to `missing` and lose the merge.
    let src = "#' @md\n\
               #' Missing argument\n\
               #' @param x An object.\n\
               missing_arg <- function() NULL\n\
               \n\
               #' @md\n\
               #' @rdname missing_arg\n\
               is_missing <- function(x) TRUE\n";
    assert!(
        roxygen_param_findings(src).is_empty(),
        "{:?}",
        roxygen_param_findings(src)
    );
}

#[test]
fn roxygen_param_merged_topic_still_flags_unknown_name() {
    // `z` is a formal of neither function in the topic.
    let src = "#' Missing argument\n\
               #' @param z An object.\n\
               missing_arg <- function() NULL\n\
               \n\
               #' @rdname missing_arg\n\
               is_missing <- function(x) TRUE\n";
    let findings = roxygen_param_findings(src);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(&src[findings[0].range], "z");
}

#[test]
fn roxygen_param_merged_topic_still_flags_undocumented_formal() {
    // Neither block documents the owner's `y`.
    let src = "#' Add\n\
               #' @param x X.\n\
               f <- function(x, y) x\n\
               \n\
               #' @rdname f\n\
               g <- function(x) x\n";
    let findings = roxygen_param_findings(src);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(&src[findings[0].range], "y");
}

#[test]
fn roxygen_return_owner_block_sees_merged_topic_value() {
    let src = "#' Add\n\
               #' @export\n\
               f <- function(x) x\n\
               \n\
               #' @rdname f\n\
               #' @return A number.\n\
               #' @export\n\
               g <- function(x) x\n";
    assert!(
        diagnostics(src)
            .into_iter()
            .all(|d| d.rule != "roxygen-return")
    );
}

#[test]
fn roxygen_return_still_flags_merged_topic_without_value() {
    let src = "#' Add\n\
               #' @export\n\
               f <- function(x) x\n\
               \n\
               #' @rdname f\n\
               #' @export\n\
               g <- function(x) x\n";
    let findings: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "roxygen-return")
        .collect();
    // Only the owner is judged; the joiner keeps skipping (its topic's owner
    // may live in another file).
    assert_eq!(findings.len(), 1, "{findings:?}");
}

#[test]
fn roxygen_title_owner_block_sees_merged_topic_title() {
    let src = "#' @param x X.\n\
               #' @export\n\
               f <- function(x) x\n\
               \n\
               #' Add things.\n\
               #' @rdname f\n\
               #' @export\n\
               g <- function(x) x\n";
    assert!(
        diagnostics(src)
            .into_iter()
            .all(|d| d.rule != "roxygen-title")
    );
}

#[test]
fn roxygen_title_still_flags_merged_topic_without_title() {
    let src = "#' @param x X.\n\
               #' @export\n\
               f <- function(x) x\n\
               \n\
               #' @rdname f\n\
               #' @export\n\
               g <- function(x) x\n";
    let findings: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "roxygen-title")
        .collect();
    assert_eq!(findings.len(), 1, "{findings:?}");
}

// ---------------------------------------------------------------------------
// Topic resolution across the package. roxygen2 merges `@rdname`/`@describeIn`
// blocks into one `.Rd` package-wide, not per file, so an owner in `R/a.R` must
// see a joiner in `R/b.R`. Only owners are judged; a joiner is still skipped,
// so none of these can *add* a finding.
// ---------------------------------------------------------------------------

/// The `rule` findings reported for `file_name` in a two-file package.
fn cross_file_findings(rule: &str, a_r: &str, b_r: &str, file_name: &str) -> Vec<String> {
    let result = lint_package_files(
        "export(nothing)\n",
        &[("a.R", a_r), ("b.R", b_r)],
        &LintConfig::default(),
    );
    result
        .reports
        .iter()
        .find(|r| r.path.file_name().and_then(|n| n.to_str()) == Some(file_name))
        .map(|r| {
            r.diagnostics
                .iter()
                .filter(|d| d.rule == rule)
                .map(|d| d.message.body.clone())
                .collect()
        })
        .unwrap_or_default()
}

const MANUAL_TOPIC: &str = "#' Manual documentation\n#' @name manual\n#' @aliases g\n#' @usage g(x)\n#' @param x Value.\n#' @return Value.\nNULL\n";

fn roxygen_coverage_findings(src: &str) -> Vec<arity::linter::Diagnostic> {
    diagnostics_selecting(src, &["roxygen-title", "roxygen-param", "roxygen-return"])
}

#[test]
fn roxygen_manual_alias_resolves_export_only_block() {
    for export in ["#' @export\n", "#' @export\n#' @keywords internal\n"] {
        let src = format!("{MANUAL_TOPIC}\n{export}g <- function(x) x\n");
        assert!(arity::parser::parse(&src).diagnostics.is_empty());
        assert_eq!(arity::parser::reconstruct(&src), src);
        let findings = roxygen_coverage_findings(&src);
        assert!(findings.is_empty(), "{findings:?}");
        for rule in ["roxygen-title", "roxygen-param", "roxygen-return"] {
            assert!(
                cross_file_findings(
                    rule,
                    MANUAL_TOPIC,
                    &format!("{export}g <- function(x) x\n"),
                    "b.R"
                )
                .is_empty(),
                "cross-file {rule}"
            );
        }
    }
}

#[test]
fn roxygen_manual_alias_does_not_add_a_helper_usage() {
    for usage in ["", "#' @usage NULL\n"] {
        let docs = MANUAL_TOPIC.replace("#' @usage g(x)\n", usage);
        let src = format!("{docs}\n#' @export\ng <- function(helper_only) helper_only\n");
        let findings = roxygen_coverage_findings(&src);
        assert!(findings.is_empty(), "{findings:?}");
    }
}

#[test]
fn roxygen_manual_alias_resolves_mode_toggles_and_backticks() {
    for toggle in ["md", "noMd"] {
        let docs = MANUAL_TOPIC
            .replace(
                "#' Manual documentation",
                &format!("#' @{toggle}\n#' @title Manual documentation"),
            )
            .replace("@aliases g", "@aliases g_name")
            .replace("g(x)", "`g_name`(x)");
        let src = format!("{docs}\n#' @export\n`g_name` <- function(x) x\n").replace('\n', "\r\n");
        let findings = roxygen_coverage_findings(&src);
        assert!(findings.is_empty(), "{findings:?}");
    }
}

#[test]
fn roxygen_manual_alias_preserves_missing_usage_parameter_and_span() {
    let docs = MANUAL_TOPIC.replace("g(x)", "g(x, extra)");
    let src = format!("{docs}\n#' @export\ng <- function(x, extra) x\n");
    let findings = roxygen_coverage_findings(&src);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].rule, "roxygen-param");
    assert_eq!(&src[findings[0].range], "extra");
    assert!(usize::from(findings[0].range.start()) > src.find("function").unwrap());
    let exported = "#' @export\ng <- function(x, extra) x\n";
    let result = lint_package_files(
        "export(g)\n",
        &[("a.R", docs.as_str()), ("b.R", exported)],
        &LintConfig::default(),
    );
    let report = result
        .reports
        .iter()
        .find(|report| report.path.ends_with("b.R"))
        .unwrap();
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|diag| diag.rule == "roxygen-param")
        .collect();
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(&exported[findings[0].range], "extra");
}

#[test]
fn roxygen_manual_usage_does_not_require_omitted_implementation_parameters() {
    let src = format!("{MANUAL_TOPIC}\n#' @export\ng <- function(x, helper_only = NULL) x\n");
    let findings = roxygen_coverage_findings(&src);
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn roxygen_manual_alias_does_not_supply_an_explicit_topics_missing_sections() {
    let src =
        format!("{MANUAL_TOPIC}\n#' @param x Value.\n#' @export\ng <- function(x, extra) x\n");
    let findings = roxygen_coverage_findings(&src);
    for rule in ["roxygen-title", "roxygen-param", "roxygen-return"] {
        assert!(
            findings.iter().any(|d| d.rule == rule),
            "{rule}: {findings:?}"
        );
    }
}

#[test]
fn roxygen_manual_alias_requires_a_rendered_topic_and_an_alias() {
    for docs in [
        MANUAL_TOPIC.replace("#' @aliases g\n", ""),
        MANUAL_TOPIC.replace("#' @aliases g", "#' @aliases NULL"),
        MANUAL_TOPIC.replace("#' @name manual", "#' @name manual\n#' @noRd"),
        MANUAL_TOPIC.replace("#' @name manual\n", ""),
        MANUAL_TOPIC.replace("#' Manual documentation\n", ""),
    ] {
        let src = format!("{docs}\n#' @export\ng <- function(x) x\n");
        let findings = roxygen_coverage_findings(&src);
        for rule in ["roxygen-title", "roxygen-param", "roxygen-return"] {
            assert!(
                findings.iter().any(|d| d.rule == rule),
                "{rule}: {findings:?}"
            );
        }
    }
}

#[test]
fn roxygen_manual_alias_collision_does_not_merge_topics() {
    let other = MANUAL_TOPIC
        .replace("@name manual", "@name other")
        .replace("#' @return Value.\n", "");
    let src = format!("{MANUAL_TOPIC}\n{other}\n#' @export\ng <- function(x) x\n");
    assert!(roxygen_coverage_findings(&src).is_empty());
}

#[test]
fn roxygen_manual_default_alias_and_null_work_for_a_same_named_topic() {
    let docs = MANUAL_TOPIC
        .replace("@name manual", "@name g")
        .replace("#' @aliases g\n", "");
    let src = format!("{docs}\n#' @export\ng <- function(x) x\n");
    assert!(roxygen_coverage_findings(&src).is_empty());
    let src = src.replace("@name g", "@name g\n#' @aliases NULL");
    let findings = roxygen_coverage_findings(&src);
    assert_eq!(findings.len(), 3, "{findings:?}");
}

#[test]
fn roxygen_manual_aliases_do_not_cross_packages() {
    let dir = tempdir().unwrap();
    for (pkg, src) in [
        ("pkg_a", "#' @export\ng <- function(x) x\n"),
        ("pkg_b", MANUAL_TOPIC),
    ] {
        let root = dir.path().join(pkg);
        std::fs::create_dir_all(root.join("R")).unwrap();
        std::fs::write(root.join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
        std::fs::write(root.join("NAMESPACE"), "export(g)\n").unwrap();
        std::fs::write(root.join("R/a.R"), src).unwrap();
    }
    let result = check_paths(&[dir.path().to_path_buf()]).unwrap();
    let report = result
        .reports
        .iter()
        .find(|report| {
            report.path.starts_with(dir.path().join("pkg_a")) && report.path.ends_with("a.R")
        })
        .unwrap();
    for rule in ["roxygen-title", "roxygen-param", "roxygen-return"] {
        assert!(
            report.diagnostics.iter().any(|diag| diag.rule == rule),
            "{rule}: {report:?}"
        );
    }
}

#[test]
fn roxygen_manual_unknown_usage_preserves_known_member_coverage() {
    let src = "#' Owner\n#' @param x Value.\nf <- function(x, extra) x\n\n#' @rdname f\n#' @usage \\method{g}{class}(other)\nNULL\n";
    let findings = roxygen_param_findings(src);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(&src[findings[0].range], "extra");
}

#[test]
fn roxygen_manual_usage_checks_recoverable_signatures() {
    let src = "#' Owner\n#' @usage f(x, extra = list(1, 2), ...)\n#' @param x Value.\n#' @param bogus Incorrect.\nf <- function(x, extra = NULL, ...) x\n";
    let findings = roxygen_param_findings(src);
    assert_eq!(findings.len(), 3, "{findings:?}");
    for name in ["bogus", "extra", "..."] {
        assert!(
            findings.iter().any(|d| &src[d.range] == name),
            "{findings:?}"
        );
    }
}

#[test]
fn roxygen_manual_infix_usage_and_multiline_aliases() {
    let src = "#' Assignment\n#' @md\n#' @name assignment\n#' @aliases NULL\n#'   %packages%\n#' @usage\n#' left \\%packages\\% packages\n#' @param left Assignment.\n#' @param packages Packages.\n#' @return The assignment.\nNULL\n\n#' @export\n`%packages%` <- function(left, packages) left\n";
    let findings = roxygen_coverage_findings(src);
    assert!(findings.is_empty(), "{findings:?}");
    let findings = roxygen_coverage_findings(&src.replace("#' @param packages Packages.\n", ""));
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(
        findings[0]
            .message
            .body
            .contains("`packages` is not documented")
    );
}

#[test]
fn roxygen_manual_aliases_cover_future_helpers_without_usage() {
    let src = "#' Mandelbrot\n#' @aliases as.raster.Mandelbrot plot.Mandelbrot mandelbrot_tiles\n#' @param ... Arguments.\n#' @return Counts.\nmandelbrot <- function(...) NULL\n\n#' @export\n#' @keywords internal\nas.raster.Mandelbrot <- function(x, ...) x\n\n#' @export\n#' @keywords internal\nplot.Mandelbrot <- function(x, y, ...) x\n\n#' @export\nmandelbrot_tiles <- function(xmid, nrow, ncol) xmid\n\n#' Globals\n#' @aliases as.FutureGlobals\n#' @param object Values.\n#' @return Globals.\nFutureGlobals <- function(object) object\n\n#' @export\nas.FutureGlobals <- function(x, ...) x\n";
    let findings = roxygen_coverage_findings(src);
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn roxygen_param_inherited_joiner_preserves_cross_file_owner_coverage() {
    let findings = cross_file_findings(
        "roxygen-param",
        "#' Backend\n#' @param x X.\nf <- function(x, hooks) x\n",
        "#' @rdname f\n#' @inheritParams other\ng <- function(inherited) inherited\n",
        "a.R",
    );
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains("formal argument `hooks` is not documented"));
}

#[test]
fn roxygen_param_owner_sees_joiner_in_another_file() {
    // `y` is documented by the `@rdname add` joiner in `R/b.R`, which roxygen2
    // merges into `man/add.Rd`.
    let findings = cross_file_findings(
        "roxygen-param",
        "#' Add\n#' @param x A number.\n#' @export\nadd <- function(x, y) x + y\n",
        "#' @rdname add\n#' @param y The other number.\nadd2 <- function(x, y) x + y\n",
        "a.R",
    );
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn roxygen_param_owner_sees_cross_file_joiner_formals() {
    // The mirror direction: the owner's `@param z` matches no formal of its own
    // function, but the cross-file joiner has one.
    let findings = cross_file_findings(
        "roxygen-param",
        "#' Add\n#' @param z An object.\nadd <- function() NULL\n",
        "#' @rdname add\nadd2 <- function(z) z\n",
        "a.R",
    );
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn roxygen_return_owner_sees_cross_file_value() {
    let findings = cross_file_findings(
        "roxygen-return",
        "#' Add\n#' @param x X.\n#' @export\nadd <- function(x) x\n",
        "#' @rdname add\n#' @return A number.\nadd2 <- function(x) x\n",
        "a.R",
    );
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn roxygen_title_owner_sees_cross_file_title() {
    let findings = cross_file_findings(
        "roxygen-title",
        "#' @param x X.\n#' @export\nadd <- function(x) x\n",
        "#' Add things.\n#' @rdname add\nadd2 <- function(x) x\n",
        "a.R",
    );
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn cross_file_topic_still_flags_what_no_member_documents() {
    // The joiner exists but documents neither `y`, nor a value, nor a title, so
    // every rule keeps firing on the owner. Widening the topic must not turn
    // into blanket amnesty.
    let a_r = "#' @param x X.\n#' @export\nadd <- function(x, y) x + y\n";
    let b_r = "#' @rdname add\nadd2 <- function(x) x\n";
    for rule in ["roxygen-param", "roxygen-return", "roxygen-title"] {
        let findings = cross_file_findings(rule, a_r, b_r, "a.R");
        assert_eq!(findings.len(), 1, "{rule}: {findings:?}");
    }
}

#[test]
fn cross_file_topic_still_flags_unknown_param_name() {
    // `w` is a formal of neither member of the topic.
    let findings = cross_file_findings(
        "roxygen-param",
        "#' Add\n#' @param w An object.\nadd <- function() NULL\n",
        "#' @rdname add\nadd2 <- function(z) z\n",
        "a.R",
    );
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert!(findings[0].contains('w'), "{findings:?}");
}

#[test]
fn cross_file_joiner_block_is_still_never_judged() {
    // `b.R`'s block joins someone else's topic, so it is not judged at all —
    // its own `y` stays unreported even though the owner is now resolvable.
    let findings = cross_file_findings(
        "roxygen-param",
        "#' Add\n#' @param x X.\n#' @param y Y.\n#' @export\nadd <- function(x, y) x + y\n",
        "#' @rdname add\nadd2 <- function(x, y, extra) x\n",
        "b.R",
    );
    assert!(findings.is_empty(), "{findings:?}");
}

#[test]
fn topics_do_not_merge_across_packages() {
    // Two packages under one root. `pkg_b`'s joiner documents `y`, but it is a
    // different package, so `pkg_a`'s `add` is still missing `@param y`.
    let dir = tempdir().expect("failed to create temp dir");
    for (pkg, src) in [
        (
            "pkg_a",
            "#' Add\n#' @param x A number.\n#' @export\nadd <- function(x, y) x + y\n",
        ),
        (
            "pkg_b",
            "#' @rdname add\n#' @param y The other number.\nadd2 <- function(x, y) x + y\n",
        ),
    ] {
        let root = dir.path().join(pkg);
        std::fs::create_dir_all(root.join("R")).unwrap();
        std::fs::write(root.join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
        std::fs::write(root.join("NAMESPACE"), "export(nothing)\n").unwrap();
        std::fs::write(root.join("R").join("a.R"), src).unwrap();
    }
    let result = check_paths(&[dir.path().to_path_buf()]).expect("lint should succeed");
    let flagged = result
        .reports
        .iter()
        .filter(|r| r.path.starts_with(dir.path().join("pkg_a")))
        .any(|r| r.diagnostics.iter().any(|d| d.rule == "roxygen-param"));
    assert!(
        flagged,
        "pkg_a's `y` must stay flagged: {:?}",
        result.reports
    );
}

// ---------------------------------------------------------------------------
// S3 methods: a bare `#' @export` on `generic.class` registers the method
// (`S3method(generic, class)`) rather than exporting it, so roxygen2 generates
// no Rd topic and `R CMD check` reports no undocumented export. Documenting
// the generic and leaving the methods bare is the standard idiom, so none of
// the three topic rules may fire on a method.
// ---------------------------------------------------------------------------

/// The idiomatic shape: a documented generic plus a bare `@export` method.
const S3_METHOD_SRC: &str = "\
#' Refit a model
#'
#' @param object An object.
#' @param ... Other args.
#' @return A refitted model.
#' @export
refit <- function(object, ...) {
  UseMethod(\"refit\")
}

#' @export
refit.TrainedSLOPE <- function(object, x = NULL, ...) {
  object
}
";

#[test]
fn roxygen_topic_rules_skip_s3_methods() {
    let result = lint_package(
        "S3method(refit,TrainedSLOPE)\nexport(refit)\n",
        S3_METHOD_SRC,
    );
    let rules = rules_for(&result, "a.R");
    for rule in ["roxygen-title", "roxygen-return", "roxygen-param"] {
        assert!(
            !rules.contains(&rule),
            "{rule} should not fire on an S3 method: {rules:?}"
        );
    }
}

#[test]
fn roxygen_title_skips_registered_s3_method_with_method_tag() {
    let result = lint_package(
        "S3method(print,widget)\n",
        "#' @export\n#' @method print widget\nprint.widget <- function(x, ...) invisible(x)\n",
    );
    let rules = rules_for(&result, "a.R");
    assert!(
        !rules.contains(&"roxygen-title"),
        "@method and @export produce only a NAMESPACE entry here: {rules:?}"
    );
}

#[test]
fn roxygen_topic_rules_still_flag_plain_export_in_a_package() {
    // The guard is scoped to registered methods: a genuine `export()` is still
    // an undocumented export, which is what these rules exist to catch.
    let result = lint_package(
        "S3method(refit,TrainedSLOPE)\nexport(plain_export)\n",
        "#' @export\nplain_export <- function(z) z\n",
    );
    let rules = rules_for(&result, "a.R");
    assert!(
        rules.contains(&"roxygen-title"),
        "a plain export is still undocumented: {rules:?}"
    );
}

#[test]
fn roxygen_title_still_flags_untitled_s3_method_that_asks_for_a_topic() {
    // Verified against roxygen2 8.0.0: a method block carrying `@param` but no
    // title gets "Skipping; no name and/or title" and writes no Rd. The title
    // is the real gap, so `roxygen-title` fires; the `@param` coverage rules
    // stay quiet because there is still no topic.
    let result = lint_package(
        "S3method(refit,TrainedSLOPE)\n",
        "#' @param object An object.\n#' @export\nrefit.TrainedSLOPE <- function(object, x) object\n",
    );
    let rules = rules_for(&result, "a.R");
    assert!(
        rules.contains(&"roxygen-title"),
        "roxygen2 warns here, so arity should too: {rules:?}"
    );
    assert!(
        !rules.contains(&"roxygen-param") && !rules.contains(&"roxygen-return"),
        "no topic is generated, so no section is owed: {rules:?}"
    );
}

#[test]
fn roxygen_param_still_flags_nonexistent_formal_on_an_s3_method() {
    // The missing direction is suppressed for a topicless method; a `@param`
    // naming nothing real is a block-vs-function mismatch either way.
    let result = lint_package(
        "S3method(refit,TrainedSLOPE)\n",
        "#' @param nope Not a formal.\n#' @export\nrefit.TrainedSLOPE <- function(object) object\n",
    );
    let messages: Vec<_> = result
        .reports
        .iter()
        .flat_map(|r| r.diagnostics.iter())
        .filter(|d| d.rule == "roxygen-param")
        .map(|d| d.message.body.clone())
        .collect();
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("nope"), "{messages:?}");
}

#[test]
fn roxygen_topic_rules_flag_documented_s3_method_gaps() {
    // A method that *does* open a topic (it has prose, so roxygen2 writes an
    // Rd) is judged like any other documented function: `@param` coverage and
    // the missing `@return` are real there.
    let result = lint_package(
        "S3method(refit,TrainedSLOPE)\n",
        "#' Refit a trained model\n#' @export\nrefit.TrainedSLOPE <- function(object, x) object\n",
    );
    let rules = rules_for(&result, "a.R");
    assert!(
        rules.contains(&"roxygen-param"),
        "an Rd-generating method still owes @param: {rules:?}"
    );
}

#[test]
fn roxygen_examples_flags_parse_error() {
    // An unclosed call: the same shape the parser diagnoses in plain R code.
    let src = "#' Add\n#' @examples\n#' add(1\n#' @export\nf <- function(x) x\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "roxygen-examples")
        .expect("expected a roxygen-examples finding");
    // The span maps back into the comment, at the offending code.
    let example_line = src.find("add(1").unwrap() as u32;
    assert!(
        u32::from(d.range.start()) >= example_line,
        "range: {:?}",
        d.range
    );
    assert!(u32::from(d.range.end()) <= src.find("@export").unwrap() as u32);
    assert!(d.fix.is_none());
}

#[test]
fn roxygen_examples_flags_error_under_md_fragmentation() {
    // Under `@md` the example body is tokenized as markdown; the rule must
    // reassemble the line and still see the stray brace.
    let src = "#' Add\n#' @md\n#' @examples\n#' x <- *emph* + 1}\nf <- function(x) x\n";
    assert!(
        diagnostics(src)
            .into_iter()
            .any(|d| d.rule == "roxygen-examples")
    );
}

#[test]
fn roxygen_examples_flags_bad_examples_if_condition() {
    let src = "#' Add\n#' @examplesIf interactive((\n#' f(1)\nf <- function(x) x\n";
    let d = diagnostics(src)
        .into_iter()
        .find(|d| d.rule == "roxygen-examples")
        .expect("expected a finding for the condition");
    assert!(u32::from(d.range.start()) >= src.find("interactive").unwrap() as u32);
    assert!(
        u32::from(d.range.end())
            <= src
                .find('\n')
                .map(|_| src.find("\n#' f(1)").unwrap())
                .unwrap() as u32
                + 1
    );
}

#[test]
fn roxygen_examples_negatives() {
    let cases: &[&str] = &[
        // Clean examples, including multi-line and blank separator lines.
        "#' Add\n#' @examples\n#' f(1)\n#'\n#' f(\n#'   2\n#' )\nf <- function(x) x\n",
        // Same-line code after the tag.
        "#' Add\n#' @examples f(1)\nf <- function(x) x\n",
        // \dontrun{} is valid R (a call with a braced arg).
        "#' Add\n#' @examples\n#' \\dontrun{\n#'   f(1)\n#' }\nf <- function(x) x\n",
        // Good condition and body.
        "#' Add\n#' @examplesIf interactive()\n#' f(1)\nf <- function(x) x\n",
        // Empty examples section: nothing to parse.
        "#' Add\n#' @examples\nf <- function(x) x\n",
    ];
    for src in cases {
        assert!(
            diagnostics(src)
                .into_iter()
                .all(|d| d.rule != "roxygen-examples"),
            "should not flag: {src:?}"
        );
    }
}

#[test]
fn roxygen_examples_multiline_error_range_stays_in_block() {
    // A diagnostic spanning extracted lines must map back inside the roxygen
    // block, not spill into the code that follows it.
    let src = "#' Add\n#' @examples\n#' f(1\n#' g(2\nf <- function(x) x\n";
    for d in diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "roxygen-examples")
    {
        assert!(
            u32::from(d.range.end()) <= src.rfind("f <- function").unwrap() as u32,
            "range {:?} escapes the block",
            d.range
        );
    }
}

/// A column-5 `@tag` line inside a `@details` section is never a tag, whatever
/// the package-wide roxygen markdown default says — so it never draws a
/// `roxygen-unknown-tag`.
///
/// roxygen2 decides tag-hood in its tokenizer, *before* any markdown pass, and
/// consumes at most one whitespace character after the `#'` marker before
/// demanding the `@` (the parser's `MAX_TAG_SEPARATOR_WS`). The wide separator
/// alone settles it: under markdown the line is indented-code text and Rd-first
/// it is ordinary prose, but neither is a tag. Both the `check_document` path and
/// the batch CLI path must agree, in both modes.
#[test]
fn lint_indented_tag_line_is_prose_in_both_markdown_modes() {
    let source = "#' Title\n#'\n#' @details\n#' Some prose before the code.\n#'\n#'     @nonexistenttag arg\nf <- function() NULL\n";

    let write_package = |markdown_field: &str| {
        let dir = tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("R")).expect("R/");
        std::fs::write(
            dir.path().join("DESCRIPTION"),
            format!("Package: p\n{markdown_field}"),
        )
        .expect("DESCRIPTION");
        let path = dir.path().join("R/doc.R");
        std::fs::write(&path, source).expect("doc.R");
        (dir, path)
    };

    // Rd-first package: the indented `@nonexistenttag` is prose, not a tag.
    let (_dir_rd, path_rd) = write_package("");
    let diags = check_document(&path_rd, source, &LintConfig::default()).expect("lint");
    assert!(
        !diags.iter().any(|d| d.rule == "roxygen-unknown-tag"),
        "Rd-first: the wide separator keeps the indented line prose: {diags:?}"
    );

    // Markdown-first package: the same line is indented-code text, still no tag.
    let (_dir_md, path_md) = write_package("Roxygen: list(markdown = TRUE)\n");
    let diags = check_document(&path_md, source, &LintConfig::default()).expect("lint");
    assert!(
        !diags.iter().any(|d| d.rule == "roxygen-unknown-tag"),
        "markdown mode makes the indented line code: {diags:?}"
    );

    // And the batch CLI path agrees, in both modes.
    for markdown_field in ["", "Roxygen: list(markdown = TRUE)\n"] {
        let (_dir_batch, path_batch) = write_package(markdown_field);
        let result = check_paths(std::slice::from_ref(&path_batch)).expect("lint");
        assert!(
            !rules_for(&result, "doc.R").contains(&"roxygen-unknown-tag"),
            "batch lint agrees for {markdown_field:?}"
        );
    }
}

// --- meta: suppression rules ------------------------------------------------

/// Lint `src` with a rule set chosen explicitly — the entry point for the
/// default-off rules and for isolating a meta rule from the rest.
fn diagnostics_selecting(src: &str, rules: &[&str]) -> Vec<arity::linter::Diagnostic> {
    let config = LintConfig {
        select: Some(rules.iter().map(|r| r.to_string()).collect()),
        ..LintConfig::default()
    };
    check_document(Path::new("t.R"), src, &config).expect("lint should succeed")
}

fn meta_rules(src: &str, rule: &str) -> Vec<arity::linter::Diagnostic> {
    diagnostics_selecting(src, &[rule])
}

#[test]
fn misnamed_suppression_flags_an_unknown_rule_id() {
    let d = meta_rules(
        "# arity-lint skip not-a-rule: r\nx <- 1\n",
        "misnamed-suppression",
    );
    assert_eq!(d.len(), 1, "got {d:?}");
    assert!(
        d[0].message.body.contains("not-a-rule"),
        "{:?}",
        d[0].message
    );
}

#[test]
fn misnamed_suppression_spans_only_the_rule_id() {
    let src = "# arity-lint skip not-a-rule: r\nx <- 1\n";
    let d = meta_rules(src, "misnamed-suppression");
    assert_eq!(&src[d[0].range], "not-a-rule");
}

#[test]
fn misnamed_suppression_accepts_a_shipped_rule_id() {
    for src in [
        "# arity-lint skip unused-binding: r\nx <- 1\n",
        "# arity-lint skip-file unused-binding: r\nx <- 1\n",
    ] {
        assert!(meta_rules(src, "misnamed-suppression").is_empty(), "{src}");
    }
}

#[test]
fn misnamed_suppression_covers_the_file_form() {
    let d = meta_rules(
        "# arity-lint skip-file unusd-binding: r\nx <- 1\n",
        "misnamed-suppression",
    );
    assert_eq!(d.len(), 1, "got {d:?}");
}

#[test]
fn misnamed_suppression_ignores_directive_less_comments() {
    let src = "# a plain comment\n#' @param x roxygen\n# arity-lint skip-file: blanket\nx <- 1\n";
    assert!(meta_rules(src, "misnamed-suppression").is_empty());
}

#[test]
fn misnamed_suppression_fixes_a_unique_close_match() {
    assert_eq!(
        fixed_output_selecting(
            "# arity-lint skip unusd-binding: r\nx <- 1\n",
            "misnamed-suppression",
        ),
        "# arity-lint skip unused-binding: r\nx <- 1\n",
    );
}

#[test]
fn misnamed_suppression_fix_leaves_the_reason_untouched() {
    assert_eq!(
        fixed_output_selecting(
            "# arity-lint skip-file browsr: see issue #123\nx <- 1\n",
            "misnamed-suppression",
        ),
        "# arity-lint skip-file browser: see issue #123\nx <- 1\n",
    );
}

#[test]
fn misnamed_suppression_withholds_the_fix_with_no_close_match() {
    let d = meta_rules(
        "# arity-lint skip zzzzzzzzzz: r\nx <- 1\n",
        "misnamed-suppression",
    );
    assert_eq!(d.len(), 1);
    assert!(
        d[0].fix.is_none(),
        "no candidate is close enough: {:?}",
        d[0].fix
    );
}

#[test]
fn misnamed_suppression_makes_a_comma_list_audible() {
    // `# arity-lint skip browser, repeat` parses the rule ID as `browser,` and silently
    // suppresses nothing. The rule is what makes that failure visible.
    let d = meta_rules(
        "# arity-lint skip browser, repeat: r\nx <- 1\n",
        "misnamed-suppression",
    );
    assert_eq!(d.len(), 1, "got {d:?}");
    assert!(d[0].message.body.contains("browser,"), "{:?}", d[0].message);
    // `browser,` is one edit from `browser`, but taking that fix would silently
    // drop ` repeat`. Explain instead of guessing.
    assert!(d[0].fix.is_none(), "a list must not be auto-repaired");
    assert!(
        d[0].message
            .suggestion
            .as_deref()
            .is_some_and(|s| s.contains("separate")),
        "{:?}",
        d[0].message
    );
}

/// `fixed_output`, but with the rule set restricted to `rule`.
fn fixed_output_selecting(src: &str, rule: &str) -> String {
    let d = meta_rules(src, rule)
        .into_iter()
        .find(|d| d.rule == rule)
        .unwrap_or_else(|| panic!("expected a {rule} finding"));
    let fix = d.fix.as_ref().expect("finding should carry a fix");
    assert_eq!(fix.applicability, Applicability::Safe);
    apply_fixes(src, std::slice::from_ref(fix), false).output
}

#[test]
fn canonical_spelling_suppresses_on_the_next_statement() {
    let src = "# arity-lint skip browser: debugging aid, kept\nbrowser()\n";
    assert!(rule_diags(src, "browser").is_empty(), "{src}");
    // ...and the statement after the target is still checked.
    let src = "# arity-lint skip browser: kept\nbrowser()\nbrowser()\n";
    assert_eq!(rule_diags(src, "browser").len(), 1);
}

#[test]
fn retired_spellings_do_not_suppress_r_findings() {
    for directive in [
        "# arity-ignore browser: debugging",
        "# arity-ignore-file browser: debugging",
    ] {
        let src = format!("{directive}\nbrowser()\n");
        assert_eq!(rule_diags(&src, "browser").len(), 1, "{src}");
    }
}

#[test]
fn lint_skip_in_arguments_suppresses_only_the_next_argument() {
    for directive in [
        "# arity-lint skip browser: next argument",
        "# arity-lint skip: next argument",
        "# arity skip: next argument",
    ] {
        for gap in [
            "\n",
            "\n, ",
            "\n# explanation\n",
            "\n, #' explanation\n",
            "\r\n, # explanation\r\n",
        ] {
            for (open, close) in [("f(", ")"), ("x[", "]"), ("x[[", "]]")] {
                let src = format!(
                    "{open}browser(), {directive}{gap}\
                     kept = list(browser(), browser()), browser(){close}\nbrowser()\n"
                );
                let parsed = arity::parser::parse(&src);
                assert!(
                    parsed.diagnostics.is_empty(),
                    "{src}: {:?}",
                    parsed.diagnostics
                );
                assert_eq!(parsed.cst.text().to_string(), src);
                let d = diagnostics_selecting(&src, &["browser", "outdated-suppression"]);
                let expected: Vec<_> = src.match_indices("browser()").map(|(i, _)| i).collect();
                assert_eq!(
                    d.iter()
                        .map(|d| (d.rule, usize::from(d.range.start())))
                        .collect::<Vec<_>>(),
                    vec![
                        ("browser", expected[0]),
                        ("browser", expected[3]),
                        ("browser", expected[4])
                    ],
                    "{src}: {d:?}"
                );
            }
        }
    }
}

#[test]
fn lint_skip_in_arguments_keeps_other_rules_enabled() {
    let src = "f(1, # arity-lint skip browser: next argument\n, list(browser(), T), browser())\n";
    let d = diagnostics_selecting(
        src,
        &["browser", "true-false-symbol", "outdated-suppression"],
    );
    assert_eq!(
        d.iter().map(|d| d.rule).collect::<Vec<_>>(),
        vec!["true-false-symbol", "browser"]
    );
}

#[test]
fn lint_skip_in_arguments_stacks_directives_on_the_same_argument() {
    let src = "f(1, # arity-lint skip browser: next argument\n\
        # arity-lint skip true-false-symbol: same argument\n\
        , list(browser(), T), browser(), T)\n";
    let d = diagnostics_selecting(
        src,
        &["browser", "true-false-symbol", "outdated-suppression"],
    );
    assert_eq!(
        d.iter().map(|d| d.rule).collect::<Vec<_>>(),
        vec!["browser", "true-false-symbol"]
    );
    assert_eq!(
        usize::from(d[0].range.start()),
        src.rfind("browser()").unwrap()
    );
    assert_eq!(usize::from(d[1].range.start()), src.rfind('T').unwrap());
}

#[test]
fn lint_skip_at_end_of_arguments_is_dangling() {
    for tail in ["\n", "\n,", "\n# explanation\n", "\n#' explanation\n"] {
        let src = format!(
            "f(browser(), g(browser(), # arity-lint skip browser: no next argument{tail}), browser())\nbrowser()\n"
        );
        let d = diagnostics_selecting(&src, &["browser", "outdated-suppression"]);
        assert_eq!(
            d.iter().filter(|d| d.rule == "browser").count(),
            4,
            "{src}: {d:?}"
        );
        assert_eq!(
            d.iter()
                .filter(|d| d.rule == "outdated-suppression")
                .count(),
            1,
            "{src}: {d:?}"
        );
        assert_eq!(meta_rules(&src, "outdated-suppression").len(), 1, "{src}");
    }
}

#[test]
fn canonical_file_spelling_suppresses_everywhere() {
    let src = "# arity-lint skip-file browser: generated\nbrowser()\nbrowser()\n";
    assert!(rule_diags(src, "browser").is_empty(), "{src}");
}

#[test]
fn a_region_suppresses_between_off_and_on() {
    let src = "browser()\n# arity-lint off browser: generated block\nbrowser()\nbrowser()\n# arity-lint on\nbrowser()\n";
    let d = rule_diags(src, "browser");
    assert_eq!(d.len(), 2, "only the two outside the region: {d:?}");
    assert!(usize::from(d[0].range.start()) < src.find("# arity-lint off").unwrap());
    assert!(usize::from(d[1].range.start()) > src.find("# arity-lint on").unwrap());
}

#[test]
fn an_unclosed_region_runs_to_the_end_of_the_file() {
    let src = "browser()\n# arity-lint off browser: rest is generated\nbrowser()\nbrowser()\n";
    assert_eq!(rule_diags(src, "browser").len(), 1);
}

#[test]
fn a_region_leaves_other_rules_alone() {
    // Scoped to one rule: a finding from another rule inside the region stands.
    let src = "# arity-lint off browser: r\nbrowser()\nx <- 1\n# arity-lint on\n";
    assert!(rule_diags(src, "browser").is_empty());
    assert_eq!(rule_diags(src, "unused-binding").len(), 1);
}

#[test]
fn a_blanket_region_suppresses_every_rule() {
    let src = "# arity off\nbrowser()\nx <- 1\n# arity on\nbrowser()\n";
    assert!(rule_diags(src, "unused-binding").is_empty());
    assert_eq!(
        rule_diags(src, "browser").len(),
        1,
        "only the one after `on`"
    );
}

#[test]
fn a_region_does_not_leak_out_of_a_block() {
    // Lint regions are byte ranges, not structural: an `off` inside a block
    // stays open past the closing brace until `on` or end of file.
    let src = "f <- function() {\n  # arity-lint off browser: r\n  browser()\n}\nbrowser()\n";
    assert!(rule_diags(src, "browser").is_empty(), "{src}");
}

#[test]
fn an_on_before_any_off_suppresses_nothing() {
    let src = "# arity-lint on\nbrowser()\n";
    assert_eq!(rule_diags(src, "browser").len(), 1);
}

#[test]
fn misplaced_suppression_flags_a_format_directive_in_an_argument_list() {
    let src = "f(\n  a = 1,\n  # arity-format skip: inert here\n  b = 2\n)\n";
    let d = meta_rules(src, "misplaced-suppression");
    assert_eq!(d.len(), 1, "got {d:?}");
    assert_eq!(&src[d[0].range], "# arity-format skip: inert here");
    assert!(d[0].fix.is_none(), "report-only");
}

#[test]
fn misplaced_suppression_accepts_a_format_directive_in_a_statement_list() {
    for src in [
        "# arity-format skip: fine\nx <- 1\n",
        "f <- function() {\n  # arity-format skip: fine\n  x <- 1\n}\n",
        "# arity-format skip-file: fine\nx <- 1\n",
    ] {
        assert!(
            meta_rules(src, "misplaced-suppression").is_empty(),
            "{src:?}"
        );
    }
}

#[test]
fn misplaced_suppression_ignores_a_lint_only_directive() {
    // The linter attaches by node, not by statement list, so a lint directive
    // inside an argument list still does something.
    let src = "f(\n  a = 1,\n  # arity-lint skip browser: r\n  b = 2\n)\n";
    assert!(meta_rules(src, "misplaced-suppression").is_empty());
}

#[test]
fn misplaced_suppression_flags_an_on_that_closes_nothing() {
    let d = meta_rules("# arity-lint on\nx <- 1\n", "misplaced-suppression");
    assert_eq!(d.len(), 1, "got {d:?}");
    assert!(d[0].fix.is_none(), "report-only");
}

#[test]
fn misplaced_suppression_accepts_a_matched_on() {
    let src = "# arity-lint off browser: r\nx <- 1\n# arity-lint on\n";
    assert!(meta_rules(src, "misplaced-suppression").is_empty());
}

#[test]
fn misplaced_suppression_flags_an_on_whose_off_used_another_prefix() {
    // `# arity off` and `# arity-lint off` open different regions.
    let src = "# arity off\nx <- 1\n# arity-lint on\n";
    assert_eq!(meta_rules(src, "misplaced-suppression").len(), 1);
}

#[test]
fn misnamed_suppression_flags_an_unknown_verb() {
    let src = "# arity-format skipp: typo\nx <- 1\n";
    let d = meta_rules(src, "misnamed-suppression");
    assert_eq!(d.len(), 1, "got {d:?}");
    assert_eq!(&src[d[0].range], "skipp");
}

#[test]
fn misnamed_suppression_flags_a_missing_verb() {
    let d = meta_rules("# arity-lint\nx <- 1\n", "misnamed-suppression");
    assert_eq!(d.len(), 1, "got {d:?}");
}

#[test]
fn misnamed_suppression_flags_a_rule_named_where_none_can_be() {
    let src = "# arity-format skip unused-binding: no rule slot\nx <- 1\n";
    let d = meta_rules(src, "misnamed-suppression");
    assert_eq!(d.len(), 1, "got {d:?}");
    assert_eq!(&src[d[0].range], "unused-binding");
}

#[test]
fn no_rule_id_collides_with_a_directive_verb() {
    // A verb sits where a rule ID would go, so such a rule could never be
    // named in a directive at all.
    for id in arity::linter::rules::all_rule_ids() {
        assert!(
            !matches!(id, "skip" | "skip-file" | "off" | "on"),
            "rule `{id}` collides with a directive verb"
        );
    }
}

#[test]
fn blanket_suppression_flags_the_unscoped_file_directive() {
    let src = "# arity-lint skip-file: generated, do not lint\nx <- 1\n";
    let d = meta_rules(src, "blanket-suppression");
    assert_eq!(d.len(), 1, "got {d:?}");
    assert_eq!(
        &src[d[0].range],
        "# arity-lint skip-file: generated, do not lint"
    );
    assert!(d[0].fix.is_none(), "report-only");
}

#[test]
fn blanket_suppression_flags_a_directive_naming_no_rule() {
    // A bare `# arity-lint skip` suppresses nothing.
    let d = meta_rules("# arity-lint skip\nx <- 1\n", "blanket-suppression");
    assert_eq!(d.len(), 1, "got {d:?}");
}

#[test]
fn blanket_suppression_ignores_a_rule_scoped_file_directive() {
    // Broad in *range*, but scoped to one rule — the legitimate idiom for a
    // generated file.
    let src = "# arity-lint skip-file unused-binding: generated\nx <- 1\n";
    assert!(meta_rules(src, "blanket-suppression").is_empty());
}

#[test]
fn blanket_suppression_ignores_an_ordinary_node_directive() {
    let src = "# arity-lint skip unused-binding: temp\nx <- 1\n";
    assert!(meta_rules(src, "blanket-suppression").is_empty());
}

#[test]
fn blanket_file_directive_does_not_suppress_its_own_finding() {
    // The directive suppresses every rule, including this one. If it silenced
    // the finding about itself the rule could never fire at all.
    let src = "# arity-lint skip-file: shush\nx <- 1\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(rules.contains(&"blanket-suppression"), "got {rules:?}");
}

#[test]
fn unexplained_suppression_is_disabled_by_default() {
    let src = "# arity-lint skip unused-binding\nx <- 1\n";
    let rules: Vec<&str> = diagnostics(src).iter().map(|d| d.rule).collect();
    assert!(!rules.contains(&"unexplained-suppression"), "got {rules:?}");
}

#[test]
fn unexplained_suppression_flags_a_reasonless_directive() {
    for src in [
        "# arity-lint skip unused-binding\nx <- 1\n",
        "# arity-lint skip-file unused-binding\nx <- 1\n",
        "# arity-lint skip-file:\nx <- 1\n",
    ] {
        let d = meta_rules(src, "unexplained-suppression");
        assert_eq!(d.len(), 1, "{src:?} -> {d:?}");
        assert!(d[0].fix.is_none(), "report-only");
    }
}

#[test]
fn unexplained_suppression_flags_an_empty_reason() {
    let src = "# arity-lint skip unused-binding:   \nx <- 1\n";
    assert_eq!(meta_rules(src, "unexplained-suppression").len(), 1);
}

#[test]
fn unexplained_suppression_accepts_a_written_reason() {
    for src in [
        "# arity-lint skip unused-binding: kept for the API\nx <- 1\n",
        "# arity-lint skip-file unused-binding: generated\nx <- 1\n",
        "# arity-lint skip-file: vendored\nx <- 1\n",
    ] {
        assert!(
            meta_rules(src, "unexplained-suppression").is_empty(),
            "{src:?}"
        );
    }
}

#[test]
fn unexplained_suppression_spans_the_whole_directive() {
    let src = "# arity-lint skip unused-binding\nx <- 1\n";
    let d = meta_rules(src, "unexplained-suppression");
    assert_eq!(&src[d[0].range], "# arity-lint skip unused-binding");
}

#[test]
fn outdated_suppression_flags_a_directive_that_matched_nothing() {
    // `unused-binding` runs and finds nothing (`x` is read), so the directive
    // is stale.
    let src = "# arity-lint skip unused-binding: no longer needed\nx <- 1\nprint(x)\n";
    let d = diagnostics_selecting(src, &["outdated-suppression", "unused-binding"]);
    assert_eq!(d.len(), 1, "got {d:?}");
    assert_eq!(d[0].rule, "outdated-suppression");
    assert_eq!(
        &src[d[0].range],
        "# arity-lint skip unused-binding: no longer needed"
    );
}

#[test]
fn outdated_suppression_ignores_a_directive_that_did_its_job() {
    let src = "# arity-lint skip unused-binding: intentional\nx <- 1\n";
    let d = diagnostics_selecting(src, &["outdated-suppression", "unused-binding"]);
    assert!(d.is_empty(), "got {d:?}");
}

#[test]
fn outdated_suppression_ignores_a_directive_for_a_rule_that_did_not_run() {
    // Without `unused-binding` in the rule set the directive is dormant, not
    // stale — reporting it would depend on the run's configuration.
    let src = "# arity-lint skip unused-binding: intentional\nx <- 1\nprint(x)\n";
    assert!(meta_rules(src, "outdated-suppression").is_empty());
}

#[test]
fn outdated_suppression_ignores_an_unknown_rule_id() {
    // `misnamed-suppression` owns that shape; the two must never both fire on
    // one comment.
    let src = "# arity-lint skip not-a-rule: r\nx <- 1\nprint(x)\n";
    let d = diagnostics_selecting(src, &["outdated-suppression", "misnamed-suppression"]);
    let rules: Vec<&str> = d.iter().map(|d| d.rule).collect();
    assert_eq!(rules, vec!["misnamed-suppression"], "got {d:?}");
}

#[test]
fn outdated_suppression_ignores_a_blanket_directive() {
    // Whether "every rule" found nothing is not answerable under a partial
    // `select`; `blanket-suppression` flags that shape with a better message.
    let src = "# arity-lint skip-file: shush\nx <- 1\nprint(x)\n";
    assert!(meta_rules(src, "outdated-suppression").is_empty());
}

#[test]
fn outdated_suppression_flags_a_dangling_directive() {
    // Nothing follows it, so it can never match — stale regardless of which
    // rules ran, hence reportable even with only this rule selected.
    let src = "x <- 1\nprint(x)\n# arity-lint skip unused-binding: dangling\n";
    let d = meta_rules(src, "outdated-suppression");
    assert_eq!(d.len(), 1, "got {d:?}");
}

#[test]
fn outdated_suppression_flags_an_unused_file_directive() {
    let src = "# arity-lint skip-file unused-binding: stale\nx <- 1\nprint(x)\n";
    let d = diagnostics_selecting(src, &["outdated-suppression", "unused-binding"]);
    assert_eq!(d.len(), 1, "got {d:?}");
}

#[test]
fn outdated_suppression_fix_deletes_the_whole_line() {
    let src = "# arity-lint skip unused-binding: stale\nx <- 1\nprint(x)\n";
    assert_eq!(
        fixed_output_selecting_all(src, &["outdated-suppression", "unused-binding"]),
        "x <- 1\nprint(x)\n",
    );
}

#[test]
fn outdated_suppression_fix_keeps_indentation_off_the_next_line() {
    let src = "f <- function() {\n  # arity-lint skip browser: stale\n  x <- 1\n  print(x)\n}\n";
    assert_eq!(
        fixed_output_selecting_all(src, &["outdated-suppression", "browser"]),
        "f <- function() {\n  x <- 1\n  print(x)\n}\n",
    );
}

#[test]
fn outdated_suppression_fix_trims_a_trailing_directive_to_the_code() {
    let src = "x <- 1  # arity-lint skip browser: stale\nprint(x)\n";
    assert_eq!(
        fixed_output_selecting_all(src, &["outdated-suppression", "browser"]),
        "x <- 1\nprint(x)\n",
    );
}

#[test]
fn outdated_suppression_fix_handles_crlf() {
    let src = "# arity-lint skip browser: stale\r\nx <- 1\r\nprint(x)\r\n";
    assert_eq!(
        fixed_output_selecting_all(src, &["outdated-suppression", "browser"]),
        "x <- 1\r\nprint(x)\r\n",
    );
}

#[test]
fn outdated_suppression_removes_two_adjacent_stale_directives() {
    // Adjacent (not overlapping) deletion spans, so `apply_fixes` keeps both.
    let src = "# arity-lint skip browser: a\n# arity-lint skip repeat: b\nx <- 1\nprint(x)\n";
    assert_eq!(
        fixed_output_selecting_all(src, &["outdated-suppression", "browser", "repeat"]),
        "x <- 1\nprint(x)\n",
    );
}

#[test]
fn meta_finding_is_suppressible_file_wide() {
    let src = "# arity-lint skip-file misnamed-suppression: known\n# arity-lint skip not-a-rule: r\nx <- 1\n";
    assert!(meta_rules(src, "misnamed-suppression").is_empty());
}

/// `fixed_output_all`, but with the rule set restricted to `rules`.
fn fixed_output_selecting_all(src: &str, rules: &[&str]) -> String {
    let diags = diagnostics_selecting(src, rules);
    let fixes: Vec<_> = diags.iter().filter_map(|d| d.fix.clone()).collect();
    assert!(
        !fixes.is_empty(),
        "expected at least one fix, got {diags:?}"
    );
    for fix in &fixes {
        assert_eq!(fix.applicability, Applicability::Safe);
    }
    apply_fixes(src, &fixes, false).output
}

#[test]
fn unexplained_suppression_exempts_an_on() {
    // The `off` above it carried the reason; the `on` just closes the region.
    let src = "# arity-lint off browser: debugging block\nbrowser()\n# arity-lint on\n";
    assert!(
        meta_rules(src, "unexplained-suppression").is_empty(),
        "{src}"
    );
}

#[test]
fn unexplained_suppression_covers_the_format_forms() {
    for src in [
        "# arity-format skip\nx <- 1\n",
        "# arity off\nx <- 1\n# arity on\n",
    ] {
        assert!(
            !meta_rules(src, "unexplained-suppression").is_empty(),
            "{src:?}"
        );
    }
}

#[test]
fn outdated_suppression_flags_a_region_that_silenced_nothing() {
    let src = "# arity-lint off browser: stale\nx <- 1\n# arity-lint on\nprint(x)\n";
    let d = diagnostics_selecting(src, &["outdated-suppression", "browser"]);
    assert_eq!(d.len(), 1, "got {d:?}");
    assert_eq!(d[0].rule, "outdated-suppression");
    assert_eq!(&src[d[0].range], "# arity-lint off browser: stale");
}

#[test]
fn outdated_suppression_accepts_a_region_that_fired() {
    let src = "# arity-lint off browser: needed\nbrowser()\n# arity-lint on\n";
    let d = diagnostics_selecting(src, &["outdated-suppression", "browser"]);
    assert!(d.is_empty(), "got {d:?}");
}

#[test]
fn outdated_suppression_ignores_a_format_directive() {
    // Whether the formatter would have changed those lines is a `format
    // --check` fact, not a semantic one.
    let src = "# arity-format skip: hand-aligned\nx <- 1\nprint(x)\n";
    assert!(meta_rules(src, "outdated-suppression").is_empty(), "{src}");
}

#[test]
fn misplaced_suppression_resolves_the_comment_at_every_token_boundary() {
    // The rule finds the directive's own `COMMENT` token by offset, so each of
    // these puts a different token to the *left* of that offset: none at all
    // (first byte), a newline, and code plus a space on the same line. Picking
    // the left-hand token instead of the comment would silently change every
    // answer here.
    for (src, expected) in [
        ("# arity-format skip: first byte\nx <- 1\n", 0),
        ("x <- 1\n# arity-format skip: after newline\ny <- 2\n", 0),
        ("x <- 1 # arity-format skip: trailing\n", 0),
        (
            "f <- function() {\n  # arity-format skip: nested\n  x <- 1\n}\n",
            0,
        ),
        // Not a statement list: the formatter acts on whole statements, so a
        // directive between two arguments is inert however deeply it nests.
        (
            "if (a) {\n  g(\n    b,\n    # arity-format skip: deep\n    c\n  )\n}\n",
            1,
        ),
    ] {
        assert_eq!(
            meta_rules(src, "misplaced-suppression").len(),
            expected,
            "{src:?}"
        );
    }
}

#[test]
fn undefined_symbol_suppresses_nested_package_local_forwards() {
    // `lazy` never forces its argument, so `eager(x)` is never evaluated and
    // `x` is never forced; one eager hop inside the nest proves nothing.
    let result = lint_pkg_with_test(
        "eager <- function(y) y + 1\nlazy <- function(a) 0\nouter <- function(x) lazy(eager(x))\n",
        "outer(never_forced)\n",
        IndexedProvider::empty(),
    );

    let messages: Vec<&str> = result
        .reports
        .iter()
        .flat_map(|report| &report.diagnostics)
        .filter(|diagnostic| diagnostic.rule == "undefined-symbol")
        .map(|diagnostic| diagnostic.message.body.as_str())
        .collect();
    assert!(
        messages
            .iter()
            .all(|message| !message.contains("never_forced")),
        "a nested forward proved eagerness: {messages:?}"
    );
}

#[test]
fn bare_return_flags_statements_and_control_flow_bodies() {
    for src in [
        "f <- function() { return; 42 }; f()\n",
        "f <- function() return\n",
        "f <- function(x) if (x) return else return\n",
        "f <- function(x) while (x) return\n",
        "f <- function(xs) for (x in xs) return\n",
        "f <- function() repeat return\n",
        "f <- function() { return # keep\n  42 }; f()\n",
    ] {
        let findings: Vec<_> = diagnostics(src)
            .into_iter()
            .filter(|d| d.rule == "bare-return")
            .collect();
        assert!(!findings.is_empty(), "{src}");
        for d in findings {
            assert_eq!(
                &src[usize::from(d.range.start())..usize::from(d.range.end())],
                "return"
            );
            let fix = d.fix.unwrap();
            assert_eq!(fix.applicability, Applicability::Unsafe);
            assert_eq!(
                apply_fixes(src, std::slice::from_ref(&fix), false).output,
                src
            );
            let out = apply_fixes(src, &[fix], true).output;
            let parsed = arity::parser::parse(&out);
            assert!(parsed.diagnostics.is_empty(), "{out}");
            assert_eq!(parsed.cst.text().to_string(), out);
        }
    }
    assert_eq!(
        unsafe_fixed_output("f <- function() { return; 42 }\n", "bare-return"),
        "f <- function() { return(); 42 }\n"
    );
}

#[test]
fn bare_return_ignores_values_shadowing_and_quoted_code() {
    for src in [
        "return\n",
        "f <- function() return()\n",
        "f <- function() { ret <- return; lapply(xs, return) }\n",
        "f <- function() if (return) 1\n",
        "f <- function(return) { return; 42 }\n",
        "return <- 1; f <- function() { return; 42 }\n",
        "f <- function() { return <- 1; return; 42 }\n",
        "quote(function() { return; 42 })\n",
        "f <- function() quote({ return; 42 })\n",
        "f <- function() substitute({ return; 42 })\n",
        "f <- function(df) dplyr::mutate(df, x = { return; 42 })\n",
        "f <- function() { g <- function(return) return; g(1) }\n",
    ] {
        assert!(
            !diagnostics(src).iter().any(|d| d.rule == "bare-return"),
            "{src}"
        );
    }
}

#[test]
fn missing_argument_respects_explicit_omission_checks() {
    for (src, count) in [
        ("f <- function(x, y, z) if (missing(y)) x + z; f(1, , 3)", 0),
        (
            "f <- function(x, value, z) if (!base::missing(value)) value; f(val = 1, 2, , 3)",
            1,
        ),
        ("f <- function(x, y, z) if (missing(y)) z; f(, , 3)", 1),
        (
            "f <- function(x, y, z) { function() missing(y); y }; f(1, , 3)",
            1,
        ),
        (
            "f <- function(x, y, z) { missing <- identity; if (missing(y)) z }; f(1, , 3)",
            1,
        ),
        ("f <- function(x, y, z) if (missing(y)) z; 1 |> f(, 3)", 1),
        ("f <- function(x, y, z) if (missing(y)) z; f(..., , 3)", 1),
        (
            "f <- function(x, value, z) if (!base::missing(value)) value else z; f(z = 3, 1, , xtra = )",
            1,
        ),
        (
            "f <- function(x, value, zebra, rest) if (!base::missing(value)) value else zebra; f(ze = 3, 1, , 4)",
            0,
        ),
        (
            "f <- function(x, value, z) if (missing(value)) z; f(z = 3, 1, , 4)",
            1,
        ),
    ] {
        let findings: Vec<_> = diagnostics_selecting(src, &["missing-argument"]);
        assert_eq!(findings.len(), count, "{src}: {findings:?}");
    }
}

#[test]
fn missing_argument_resolves_package_helpers_and_aliases() {
    let helpers = "row <- function(x, y, z) if (!missing(y)) y else z
col <- function(x, y, z) if (missing(y)) z";
    let calls = "f <- function(by_row) {
        if (by_row) weave <- row else weave <- col
        weave(1, , 3)
        row(1, , 3)
        col(, , 3)
    }";
    let result = lint_package_files(
        "export(f)\n",
        &[("helpers.R", helpers), ("calls.R", calls)],
        &LintConfig {
            select: Some(vec!["missing-argument".into()]),
            ..LintConfig::default()
        },
    );
    assert_eq!(rules_for(&result, "calls.R"), vec!["missing-argument"]);

    let findings = cross_file_findings(
        "missing-argument",
        "row <- function(x, y, z) if (missing(y)) z; col <- function(x, y, z) y",
        "f <- function(by_row) { if (by_row) weave <- row else weave <- col; weave(1, , 3) }",
        "b.R",
    );
    assert_eq!(findings.len(), 1);

    let findings = diagnostics_selecting(
        "helper <- function(x, y, z) if (missing(y)) z
         weave <- function(x, y, z) y
         f <- function(flag) { if (flag) weave <- helper; weave(1, , 3) }",
        &["missing-argument"],
    );
    assert_eq!(findings.len(), 1);
}

#[test]
fn missing_argument_allows_ggplot2_aes_spliced_mapping() {
    for (src, count) in [
        ("ggplot2::aes(,, !!!list(y = 1))", 0),
        ("library(ggplot2); aes(,, !!!list(y = 1))", 0),
        ("ggplot2::aes(,, !list(y = 1))", 2),
        ("ggplot2::aes(1, 2, , !!!list(z = 1))", 1),
        ("ggplot2::aes(y = 1, , , !!!list(z = 1))", 1),
        ("other::aes(,, !!!list(y = 1))", 2),
        (
            "library(ggplot2); aes <- identity; aes(,, !!!list(y = 1))",
            2,
        ),
        ("list(,, !!!list(y = 1))", 2),
    ] {
        let findings = diagnostics_selecting(src, &["missing-argument"]);
        assert_eq!(findings.len(), count, "{src}: {findings:?}");
    }
}

#[test]
fn missing_argument_resolves_ggplot2_aes_in_testthat_blocks() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("DESCRIPTION"),
        TEST_DESCRIPTION.replace("Package: testpkg", "Package: ggplot2"),
    )
    .unwrap();
    std::fs::write(root.join("NAMESPACE"), "export(aes)\n").unwrap();
    std::fs::create_dir(root.join("R")).unwrap();
    std::fs::write(root.join("R/aes.R"), "aes <- function(x, y, ...) NULL\n").unwrap();
    std::fs::create_dir_all(root.join("tests/testthat")).unwrap();
    std::fs::write(
        root.join("tests/testthat/test-aes.R"),
        "test_that('local mapping', { aes <- aes(1, 2) })
         test_that('splice', { aes(,, !!!list(y = 1)) })
         test_that('shadowed', { aes <- identity; aes(,, !!!list(y = 1)) })",
    )
    .unwrap();
    let result = check_paths_with_config(
        &[root.to_path_buf()],
        &LintConfig {
            select: Some(vec!["missing-argument".into()]),
            ..LintConfig::default()
        },
    )
    .unwrap();
    assert_eq!(
        rules_for(&result, "test-aes.R"),
        vec!["missing-argument"; 2]
    );
}

#[test]
fn missing_argument_rejecting_base_calls() {
    let src = "list(1,)\nbase::list(x = )\nc(1,)\nbase::c(x = )\n";
    let findings: Vec<_> = diagnostics(src)
        .into_iter()
        .filter(|d| d.rule == "missing-argument")
        .collect();
    assert_eq!(findings.len(), 4, "{findings:?}");
    assert!(findings.iter().all(|d| d.fix.is_none()));
}

#[test]
fn missing_argument_preserves_uncertain_trailing_holes() {
    for src in [
        "list <- function(...) 1; list(1,)",
        "c(x,)",
        "c(structure(1, class = 'custom'),)",
        "list(...,)",
        "expression(1,)",
        "quote(expr = )",
        "pkg::list(1,)",
        "1 |> list(1,)",
        "x %>% list(1,)",
        "function(x) missing(x)",
        "f(x = )",
    ] {
        let findings: Vec<_> = diagnostics(src)
            .into_iter()
            .filter(|d| d.rule == "missing-argument")
            .collect();
        assert!(findings.is_empty(), "{src}: {findings:?}");
    }
}

#[test]
fn missing_argument_rejecting_call_spans_and_duplicates() {
    for (src, spans) in [
        ("list(1, # comment\n)", vec![","]),
        ("list(x = , 1)", vec!["x = "]),
        ("list(1,,)", vec![",", ","]),
        ("c(1L, \"x\",)", vec![","]),
    ] {
        let findings: Vec<_> = diagnostics(src)
            .into_iter()
            .filter(|d| d.rule == "missing-argument")
            .collect();
        let actual: Vec<_> = findings
            .iter()
            .map(|d| &src[usize::from(d.range.start())..usize::from(d.range.end())])
            .collect();
        assert_eq!(actual, spans, "{src}");
    }
}

#[test]
fn routine_registration_flags_string_heads_in_packages() {
    let source = "f <- function(x) {\n.Call(\"ffi_enquo\", x)\n.C(.NAME = 'c_fun', x)\n.Fortran(\"f_fun\", x)\n.External(\"e_fun\", x)\n.Call(ffi_enquo, x)\n}\n";
    let result = lint_package_with_src(
        "useDynLib(testpkg, .registration = TRUE)\nexport(f)\n",
        source,
        &[("init.c", INIT_C)],
    );
    let findings: Vec<_> = result
        .reports
        .iter()
        .flat_map(|r| &r.diagnostics)
        .filter(|d| d.rule == "routine-registration")
        .collect();
    assert_eq!(findings.len(), 4);
    for finding in findings {
        assert!(finding.fix.is_none());
        let range = std::ops::Range::<usize>::from(finding.range);
        assert!(matches!(
            &source[range],
            "\"ffi_enquo\"" | "'c_fun'" | "\"f_fun\"" | "\"e_fun\""
        ));
    }
}

#[test]
fn routine_registration_skips_scripts_and_shadowed_or_dynamic_calls() {
    assert!(
        !diagnostics(".Call(\"foo\")")
            .iter()
            .any(|d| d.rule == "routine-registration")
    );
    let result = lint_package(
        "export(f)\n",
        "f <- function(.Call, name) { .Call(\"foo\"); .C(name); .External(ptr); other::.Call(\"foo\") }\n",
    );
    assert!(
        !result
            .reports
            .iter()
            .flat_map(|r| &r.diagnostics)
            .any(|d| d.rule == "routine-registration")
    );
}

#[test]
fn routine_registration_handles_qualified_calls_and_registered_prefixes() {
    let result = lint_package_with_src(
        "useDynLib(testpkg, .registration = TRUE, .fixes = \"C_\")\nexport(f)\n",
        "f <- function(x) { base::.Call(\"ffi_enquo\", x); base:::.C(.NAME = r\"(c_fun)\", x); .Call(C_ffi_enquo, x) }\n",
        &[("init.c", INIT_C)],
    );
    assert_eq!(
        rules_for(&result, "a.R")
            .iter()
            .filter(|&&rule| rule == "routine-registration")
            .count(),
        2
    );
    assert!(!rules_for(&result, "a.R").contains(&"undefined-symbol"));
}

#[test]
fn routine_registration_respects_package_sibling_shadowing() {
    let result = lint_package_files(
        "export(f)\n",
        &[
            ("a.R", "f <- function(x) .Call(\"foo\", x)\n"),
            ("b.R", ".Call <- function(...) NULL\n"),
        ],
        &LintConfig::default(),
    );
    assert!(!rules_for(&result, "a.R").contains(&"routine-registration"));
}

#[test]
fn routine_registration_is_limited_to_package_r_sources() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::create_dir(dir.path().join("tests")).unwrap();
    std::fs::write(dir.path().join("tests/test.R"), ".Call(\"foo\")\n").unwrap();
    let result = check_paths(&[dir.path().to_path_buf()]).unwrap();
    assert!(!rules_for(&result, "test.R").contains(&"routine-registration"));
}

#[test]
fn strings_as_factors_warns_when_supported_versions_cross_r_40() {
    for src in [
        "data.frame(x = \"a\")\n",
        "base::data.frame(x = c(\"a\", \"b\"))\n",
        "data.frame(x = c(\"a\", 1, TRUE, NA))\n",
    ] {
        let findings: Vec<_> = diagnostics_with_compat(src, Some("3.6"), None)
            .into_iter()
            .filter(|d| d.rule == "strings-as-factors")
            .collect();
        assert_eq!(findings.len(), 1, "{src}: {findings:?}");
        assert!(findings[0].fix.is_none());
        for floor in [None, Some("4.0"), Some("4.4")] {
            assert!(
                diagnostics_with_compat(src, floor, None)
                    .iter()
                    .all(|d| d.rule != "strings-as-factors"),
                "{src}: {floor:?}"
            );
        }
    }
}

#[test]
fn strings_as_factors_leaves_explicit_or_unknown_columns_alone() {
    for src in [
        "data.frame(x = \"a\", stringsAsFactors = FALSE)\n",
        "data.frame(x = \"a\", stringsAsFactors = TRUE)\n",
        "data.frame(x = \"a\", stringsAsFactors = option)\n",
        "data.frame(x = 1, row.names = \"a\")\n",
        "data.frame(x = 1)\n",
        "data.frame(x = unknown)\n",
        "data.frame(x = I(\"a\"))\n",
        "data.frame(x = c(\"a\", unknown))\n",
        "data.frame(x = c())\n",
        "data.frame <- function(...) NULL; data.frame(x = \"a\")\n",
        "c <- function(...) list(...); data.frame(x = c(\"a\"))\n",
        "other::data.frame(x = \"a\")\n",
    ] {
        assert!(
            diagnostics_with_compat(src, Some("3.6"), None)
                .iter()
                .all(|d| d.rule != "strings-as-factors"),
            "{src}"
        );
    }
}

#[test]
fn strings_as_factors_uses_description_floor_and_tight_span() {
    let dir = tempdir().unwrap();
    std::fs::create_dir(dir.path().join("R")).unwrap();
    let description = dir.path().join("DESCRIPTION");
    let file = dir.path().join("R/frame.R");
    let src = "data.frame(x = \"a\")\n";
    std::fs::write(&file, src).unwrap();
    for (floor, expected) in [("3.6", 1), ("4.0", 0)] {
        std::fs::write(
            &description,
            format!("Package: mypkg\nDepends: R (>= {floor})\n"),
        )
        .unwrap();
        let result = check_paths(std::slice::from_ref(&file)).unwrap();
        assert_eq!(
            rules_for(&result, "frame.R")
                .iter()
                .filter(|&&rule| rule == "strings-as-factors")
                .count(),
            expected
        );
    }
    let findings = diagnostics_with_compat(src, Some("3.6"), None);
    let finding = findings
        .iter()
        .find(|d| d.rule == "strings-as-factors")
        .unwrap();
    assert_eq!(
        &src[usize::from(finding.range.start())..usize::from(finding.range.end())],
        "\"a\""
    );
}

fn complexity_findings(body: &str, maximum: u32) -> Vec<arity::linter::Diagnostic> {
    let config: arity::config::Config = toml::from_str(
        &format!("[lint]\nselect = [\"cyclomatic-complexity\"]\n[lint.rules.cyclomatic-complexity]\nmax-complexity = {maximum}\n"),
    ).unwrap();
    check_document(Path::new("complexity.R"), body, &config.lint).unwrap()
}

#[test]
fn cyclomatic_complexity_scores_native_decisions() {
    for (body, score) in [
        ("1", 1),
        ("{}", 1),
        ("if (x) 1 else 2", 2),
        ("{ if (x) return(1); 2 }", 2),
        ("for (i in xs) print(i)", 2),
        ("while (x) x <- x - 1", 2),
        ("repeat 1", 1),
        ("repeat if (x) break", 2),
        ("{ if (a) next_fn(); if (b) other() }", 3),
        ("if (a && (b || c)) 1", 4),
        ("a && b || c", 3),
        ("if (a & b | c) 1", 2),
        ("{ value <- (if (x) 1 else 2); value }", 2),
        ("{ foo(if (x) return(1) else stop()); if (y) 2 }", 3),
        ("{ return(1); if (a && b) 2 }", 1),
        ("quote(if (a && b) 1)", 1),
        ("base::expression(if (a) 1)", 1),
        ("switch(x, a = 1, b = 2)", 3),
        ("base::switch(x, a = , b = if (y) 1, 2)", 4),
        ("{ switch <- identity; switch(x, a = 1, b = 2) }", 1),
        ("custom::switch(x, a = 1, b = 2)", 1),
        ("{ if (x) return(1) else stop(); if (y) 2 }", 2),
    ] {
        let source = format!("f <- function() {body}\n");
        let findings = complexity_findings(&source, score);
        assert!(findings.is_empty(), "{source}: {findings:?}");
        if score > 1 {
            let findings = complexity_findings(&source, score - 1);
            assert_eq!(findings.len(), 1, "{source}: {findings:?}");
            assert!(
                findings[0]
                    .message
                    .body
                    .contains(&format!("complexity of {score}")),
                "{findings:?}"
            );
            assert!(findings[0].fix.is_none());
        }
    }
}

#[test]
fn cyclomatic_complexity_functions_are_independent() {
    let source = "outer <- function(x = if (a) 1) { inner <- \\(x) if (x) 1; 2 }\n";
    let findings = complexity_findings(source, 1);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(
        &source[usize::from(findings[0].range.start())..usize::from(findings[0].range.end())],
        "\\"
    );
    assert!(complexity_findings("if (a) 1 else 2\n", 1).is_empty());
    assert!(complexity_findings("quote(function() if (a) 1)\n", 1).is_empty());
}

#[test]
fn cyclomatic_complexity_is_opt_in_and_suppressible() {
    for count in [19, 20] {
        let source = format!("f <- function() {{ {} }}\n", "if (x) 1; ".repeat(count));
        assert!(
            diagnostics(&source)
                .iter()
                .all(|d| d.rule != "cyclomatic-complexity")
        );
        let findings = diagnostics_selecting(&source, &["cyclomatic-complexity"]);
        assert_eq!(findings.len(), usize::from(count == 20));
        if let Some(finding) = findings.first() {
            assert_eq!(
                &source[usize::from(finding.range.start())..usize::from(finding.range.end())],
                "function"
            );
            assert_eq!(finding.severity, arity::linter::Severity::Warning);
        }
        let suppressed = format!("# arity-lint skip cyclomatic-complexity: dispatcher\n{source}");
        assert!(diagnostics_selecting(&suppressed, &["cyclomatic-complexity"]).is_empty());
    }
}

#[test]
fn cyclomatic_complexity_configuration_is_strict() {
    for value in ["0", "-1", "1.5", "\"20\"", "4294967296"] {
        let text = format!("[lint.rules.cyclomatic-complexity]\nmax-complexity = {value}");
        assert!(
            toml::from_str::<arity::config::Config>(&text).is_err(),
            "{text}"
        );
    }
    assert!(
        toml::from_str::<arity::config::Config>("[lint.rules.cyclomatic-complexity]\nmaximum = 20")
            .is_err()
    );
}

#[test]
fn cyclomatic_complexity_preserves_lazy_argument_reachability() {
    for source in [
        "f <- function() { if (x) foo(return(1)) else bar(stop()); after() }\n",
        "f <- function() { if (x) quote(return(1)) else quote(stop()); after() }\n",
    ] {
        assert!(diagnostics_selecting(source, &["unreachable-code"]).is_empty());
        assert_eq!(complexity_findings(source, 1).len(), 1);
    }
}

#[test]
fn list_comparison_reports_direct_list_calls_without_fixes() {
    for call in [
        "lapply(x, length)",
        "list(1, 2)",
        "pairlist(1, 2)",
        "Map(f, x)",
    ] {
        for op in ["==", "!=", "<", "<=", ">", ">="] {
            for src in [format!("({call}) {op} 1\n"), format!("1 {op} {call}\n")] {
                let findings = diagnostics_selecting(&src, &["list-comparison"]);
                assert_eq!(findings.len(), 1, "{src}: {findings:?}");
                let d = &findings[0];
                assert_eq!(
                    &src[usize::from(d.range.start())..usize::from(d.range.end())],
                    op
                );
                assert!(d.fix.is_none());
                assert_eq!(arity::parser::reconstruct(&src), src);
            }
        }
    }
}

#[test]
fn list_comparison_leaves_unknown_or_shadowed_results_alone() {
    for src in [
        "x > 1",
        "sapply(x, length) > 1",
        "vapply(x, length, 1L) > 1",
        "lapply(x, f) + 1",
        "length(lapply(x, f)) > 1",
        "f <- function(lapply) lapply(x, f) > 1",
        "list <- function(...) 1; list(1) > 1",
        "pkg::lapply(x, f) > 1",
        "quote(lapply(x, f) > 1)",
        "substitute(list(1) > 1)",
    ] {
        assert!(
            diagnostics_selecting(src, &["list-comparison"]).is_empty(),
            "{src}"
        );
    }
}

#[test]
fn list_comparison_is_default_enabled_and_suppressible() {
    let src = "lapply(x, length) > 1\n";
    assert!(diagnostics(src).iter().any(|d| d.rule == "list-comparison"));
    assert!(
        diagnostics_selecting(
            "# arity-lint skip list-comparison: intentional coercion\nlapply(x, length) > 1\n",
            &["list-comparison"],
        )
        .is_empty()
    );
}

#[test]
fn random_seed_requires_prior_unshadowed_initialization() {
    for (src, count) in [
        ("set.seed(2026); print(.Random.seed)", 0),
        ("set.seed(2026); print(`.Random.seed`)", 0),
        ("print(.Random.seed); set.seed(2026)", 1),
        ("f <- function() { set.seed(1); print(.Random.seed) }", 0),
        ("f <- function() set.seed(1); print(.Random.seed)", 1),
        ("if (TRUE) set.seed(1); print(.Random.seed)", 1),
        (
            "set.seed <- function(x) x; set.seed(1); print(.Random.seed)",
            1,
        ),
        (
            "f <- function(set.seed) { set.seed(1); print(.Random.seed) }",
            1,
        ),
        ("base::set.seed(1); print(.Random.seed)", 0),
    ] {
        let findings = diagnostics_selecting(src, &["undefined-symbol"]);
        let seeds = findings
            .iter()
            .filter(|d| d.message.body.contains(".Random.seed"))
            .count();
        assert_eq!(seeds, count, "{src}: {findings:?}");
    }
}

#[test]
fn random_seed_survives_ordinary_statements_but_not_removal() {
    for (src, count) in [
        (
            "set.seed(1); before <- .Random.seed; print(1); identical(.Random.seed, before); print(.Random.seed)",
            0,
        ),
        (
            "local({ set.seed(1); before <- .Random.seed; print(1); identical(.Random.seed, before); print(.Random.seed) })",
            0,
        ),
        ("{ set.seed(1) }; print(.Random.seed)", 0),
        ("set.seed(1); { print(.Random.seed) }", 0),
        ("set.seed(1); if (TRUE) print(.Random.seed)", 0),
        (
            "set.seed(1); rm('.Random.seed', envir = .GlobalEnv); print(.Random.seed)",
            1,
        ),
        (
            "set.seed(1); if (TRUE) rm('.Random.seed', envir = .GlobalEnv); print(.Random.seed)",
            1,
        ),
        (
            "set.seed(1); eval(quote(rm('.Random.seed', envir = .GlobalEnv))); print(.Random.seed)",
            1,
        ),
        (
            "set.seed(1); f <- function() rm('.Random.seed', envir = .GlobalEnv); print(.Random.seed)",
            0,
        ),
        ("set.seed(1); f <- function() print(.Random.seed)", 1),
        ("f <- function() set.seed(1); f(); print(.Random.seed)", 1),
        ("print(set.seed(1)); print(.Random.seed)", 1),
        ("f <- function() { print(.Random.seed); set.seed(1) }", 1),
        (
            "f <- function(set.seed) NULL; set.seed(1); print(.Random.seed)",
            0,
        ),
        (
            "set.seed(1); print(.Random.seed); set.seed <- function(x) x",
            1,
        ),
        (
            "set.seed <- function(x) x; base :: `set.seed`(1); print(.Random.seed)",
            0,
        ),
        ("other::set.seed(1); print(.Random.seed)", 1),
        (
            "set.seed(1); if (rm('.Random.seed', envir = .GlobalEnv)) print(.Random.seed)",
            1,
        ),
        (
            "set.seed(1); list(rm('.Random.seed', envir = .GlobalEnv), .Random.seed)",
            1,
        ),
    ] {
        assert!(arity::parser::parse(src).diagnostics.is_empty(), "{src}");
        assert_eq!(arity::parser::reconstruct(src), src);
        let findings = diagnostics_selecting(src, &["undefined-symbol"]);
        let seeds = findings
            .iter()
            .filter(|d| d.message.body.contains(".Random.seed"))
            .count();
        assert_eq!(seeds, count, "{src}: {findings:?}");
    }
}

#[test]
fn random_seed_initializer_respects_package_sibling_masks() {
    for (initializer, count) in [("set.seed(1)", 1), ("base::set.seed(1)", 0)] {
        let result = lint_package_files(
            "export(f)\n",
            &[
                (
                    "a.R",
                    &format!("f <- function() {{ {initializer}; print(.Random.seed) }}\n"),
                ),
                ("b.R", "set.seed <- function(...) NULL\n"),
            ],
            &LintConfig::default(),
        );
        let seeds = result
            .reports
            .iter()
            .flat_map(|r| &r.diagnostics)
            .filter(|d| d.rule == "undefined-symbol" && d.message.body.contains(".Random.seed"))
            .count();
        assert_eq!(seeds, count, "{initializer}");
    }
}

#[test]
fn random_seed_initializer_respects_attached_package_masks() {
    let provider = CompositeProvider::with_index(IndexedProvider::from_indices([indexed_pkg(
        "custompkg",
        &["set.seed"],
    )]));
    for (initializer, count) in [("set.seed(1)", 1), ("base::set.seed(1)", 0)] {
        let source = format!("library(custompkg); {initializer}; print(.Random.seed)");
        let findings = check_document_with_provider(
            Path::new("t.R"),
            &source,
            &LintConfig::default(),
            &provider,
        )
        .unwrap();
        assert_eq!(
            findings
                .iter()
                .filter(|d| d.rule == "undefined-symbol" && d.message.body.contains(".Random.seed"))
                .count(),
            count
        );
    }
}

#[test]
fn random_seed_reads_remain_occurrence_specific_in_project_analysis() {
    let source = "f <- function() { print(.Random.seed); set.seed(2026); before <- .Random.seed; print(1); identical(.Random.seed, before); print(.Random.seed) }\n";
    let result = lint_package_files("export(f)\n", &[("a.R", source)], &LintConfig::default());
    let seeds: Vec<_> = result
        .reports
        .iter()
        .flat_map(|r| &r.diagnostics)
        .filter(|d| d.rule == "undefined-symbol" && d.message.body.contains(".Random.seed"))
        .collect();
    assert_eq!(seeds.len(), 1, "{seeds:?}");
    assert_eq!(
        usize::from(seeds[0].range.start()),
        source.find(".Random.seed").unwrap()
    );
}

#[test]
fn random_seed_initializer_respects_namespace_and_dependency_masks() {
    for (namespace, dependency, count) in [
        ("importFrom(custompkg, set.seed)\n", "Imports", 1),
        ("import(custompkg)\n", "Imports", 1),
        ("", "Depends", 1),
        ("", "Imports", 0),
    ] {
        let dir = tempdir().unwrap();
        std::fs::create_dir(dir.path().join("R")).unwrap();
        std::fs::write(
            dir.path().join("DESCRIPTION"),
            format!("{TEST_DESCRIPTION}{dependency}: custompkg\n"),
        )
        .unwrap();
        std::fs::write(dir.path().join("NAMESPACE"), namespace).unwrap();
        std::fs::write(
            dir.path().join("R/use.R"),
            "f <- function() { set.seed(1); print(.Random.seed) }\n",
        )
        .unwrap();
        let result = check_paths_with_index(
            &[dir.path().to_owned()],
            &LintConfig::default(),
            &ExcludeFilter::none(),
            IndexedProvider::from_indices([indexed_pkg("custompkg", &["set.seed"])]),
        )
        .unwrap();
        let seeds = result
            .reports
            .iter()
            .flat_map(|r| &r.diagnostics)
            .filter(|d| d.rule == "undefined-symbol" && d.message.body.contains(".Random.seed"))
            .count();
        assert_eq!(seeds, count, "{namespace} {dependency}");
    }
}

#[test]
fn s3_registration_strings_keep_nonconventional_implementations_live() {
    for call in [
        ".S3method('g', 'C', 'handler')",
        "base::registerS3method('g', 'C', 'handler')",
    ] {
        let source = format!("g <- function(x) UseMethod('g')\nhandler <- function(x) x\n{call}\n");
        let config = arity::config::LintConfig {
            select: Some(vec!["unused-binding".into()]),
            ..Default::default()
        };
        let diagnostics = check_document(Path::new("test.R"), &source, &config).unwrap();
        assert!(diagnostics.is_empty(), "{call}: {diagnostics:?}");
    }
}

#[test]
fn deprecated_function_entry() {
    let src = "old <- function() { # note\n .Deprecated(package='p', new='fresh') }\ngone <- function() base::.Defunct(x)\nold()\ngone()\n";
    let ds = diagnostics(src);
    for (id, name, level) in [
        ("deprecated-function", "old", "Warning"),
        ("defunct-function", "gone", "Error"),
    ] {
        let d = ds.iter().find(|d| d.rule == id).unwrap();
        assert_eq!(&src[std::ops::Range::<usize>::from(d.range)], name);
        assert_eq!(format!("{:?}", d.severity), level);
        assert_eq!(
            d.message.suggestion.as_deref(),
            (name == "old").then_some("use `fresh` instead")
        );
        assert!(d.fix.is_none());
    }
    for body in [
        "if (x) .Deprecated()",
        "quote(.Deprecated())",
        "function() .Deprecated()",
        "{1; .Deprecated()}",
    ] {
        assert!(
            !diagnostics(&format!("old <- function() {body}\nold()\n"))
                .iter()
                .any(|d| d.rule == "deprecated-function")
        );
    }
    for src in [
        ".Deprecated <- function() 1\nold <- function() .Deprecated()\nold()",
        "old <- function() .Deprecated()\nf <- function(old) old()\nquote(old())\nx <- old",
        "old <- function() .Deprecated()\nold <- other\nold()",
    ] {
        assert!(
            !diagnostics(src)
                .iter()
                .any(|d| d.rule == "deprecated-function")
        );
    }
}

#[test]
fn deprecated_function_project() {
    let dir = tempdir().unwrap();
    let p = dir.path();
    std::fs::write(p.join("a.R"), "old <- function() .Deprecated('new')\n").unwrap();
    std::fs::write(p.join("b.R"), "old()\nsource('a.R')\nold()\n").unwrap();
    let result = check_paths(&[p.to_owned()]).unwrap();
    assert_eq!(
        rules_for(&result, "b.R")
            .iter()
            .filter(|id| **id == "deprecated-function")
            .count(),
        1
    );
    std::fs::write(p.join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    let r = p.join("R");
    std::fs::create_dir(&r).unwrap();
    std::fs::write(r.join("a.R"), "old <- function() .Deprecated()\n").unwrap();
    std::fs::write(r.join("b.R"), "f <- function() old()\n").unwrap();
    for shadow in [false, true] {
        if shadow {
            std::fs::write(r.join("c.R"), ".Deprecated <- function() 1\n").unwrap();
        }
        assert_eq!(
            rules_for(&check_paths(&[r.join("b.R")]).unwrap(), "b.R")
                .contains(&"deprecated-function"),
            !shadow
        );
    }
}

#[test]
fn deprecated_function_source_shadow() {
    let dir = tempdir().unwrap();
    let p = dir.path();
    std::fs::write(p.join("a.R"), "old <- function() 1\n").unwrap();
    std::fs::write(
        p.join("b.R"),
        "old <- function() .Deprecated()\nold()\nsource('a.R')\nold()\n",
    )
    .unwrap();
    let result = check_paths(&[p.to_owned()]).unwrap();
    assert_eq!(
        rules_for(&result, "b.R")
            .iter()
            .filter(|id| **id == "deprecated-function")
            .count(),
        1
    );
}

#[test]
fn deprecated_function_namespaces() {
    let dir = tempdir().unwrap();
    let p = dir.path();
    std::fs::write(p.join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::write(p.join("NAMESPACE"), "export(old)\n").unwrap();
    std::fs::create_dir(p.join("R")).unwrap();
    std::fs::write(
        p.join("R/a.R"),
        "old <- function() base::.Deprecated()\nhidden <- function() .Defunct()\n",
    )
    .unwrap();
    std::fs::write(p.join("R/b.R"),"testpkg::old()\ntestpkg::hidden()\ntestpkg:::hidden()\nother::old()\nquote(testpkg::old())\n").unwrap();
    let result = check_paths(&[p.to_owned()]).unwrap();
    for rule in ["deprecated-function", "defunct-function"] {
        assert_eq!(
            rules_for(&result, "b.R")
                .iter()
                .filter(|id| **id == rule)
                .count(),
            1
        );
    }
}

#[test]
fn deprecated_function_selection_and_suppression() {
    let source = "old <- function(x) { .Deprecated('new'); UseMethod('old') }\ngone <- function() .Defunct()\n# arity-lint skip deprecated-function\nold(1)\nold(2)\ngone()\n";
    for rule in ["deprecated-function", "defunct-function"] {
        let config: LintConfig = toml::from_str(&format!("select = ['{rule}']")).unwrap();
        let findings = check_document(Path::new("test.R"), source, &config).unwrap();
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].rule, rule);
        let fixes: Vec<_> = findings.into_iter().filter_map(|d| d.fix).collect();
        for unsafe_fixes in [false, true] {
            assert_eq!(apply_fixes(source, &fixes, unsafe_fixes).output, source);
        }
    }
}

#[test]
fn deprecated_function_review_regressions() {
    let source = "old <- function(...) .Deprecated('fresh', ...)\n\"old\"(new = 'actual')\n";
    let findings = diagnostics(source);
    let finding = findings
        .iter()
        .find(|d| d.rule == "deprecated-function")
        .unwrap();
    assert!(finding.message.suggestion.is_none());

    let source = "library(unindexed_custom_package)\nold <- function() .Defunct()\nold()\n";
    assert!(
        !diagnostics(source)
            .iter()
            .any(|d| d.rule == "defunct-function")
    );

    let dir = tempdir().unwrap();
    let p = dir.path();
    std::fs::write(p.join("helper.R"), "old()\n").unwrap();
    std::fs::write(p.join("replace.R"), "assign('old', function() 42)\n").unwrap();
    for body in [
        "f <- function() { old <- function() 42; source('helper.R', local = TRUE) }\nf()",
        "source(path)\nold()",
        "source('replace.R')\nold()",
    ] {
        std::fs::write(
            p.join("main.R"),
            format!("old <- function() .Defunct()\n{body}\n"),
        )
        .unwrap();
        let result = check_paths(&[p.to_path_buf()]).unwrap();
        for file in ["main.R", "helper.R"] {
            assert!(
                !rules_for(&result, file).contains(&"defunct-function"),
                "{body}"
            );
        }
    }
}

#[test]
fn deprecated_function_ignores_unsourced_test_helpers() {
    let dir = tempdir().unwrap();
    let p = dir.path();
    std::fs::write(p.join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::create_dir(p.join("tests")).unwrap();
    std::fs::create_dir(p.join("R")).unwrap();
    std::fs::write(
        p.join("tests/helper.R"),
        "identity <- function(x) .Defunct()\n",
    )
    .unwrap();
    std::fs::write(p.join("R/empty.R"), "").unwrap();
    std::fs::write(
        p.join("R/caller.R"),
        format!(
            "source({:?})\nidentity(42)\n",
            p.join("R/empty.R").to_str().unwrap()
        ),
    )
    .unwrap();
    let result = check_paths(&[p.to_path_buf()]).unwrap();
    assert!(!rules_for(&result, "caller.R").contains(&"defunct-function"));
}
