//! CLI-level tests for lint output and `arity lint --fix`, exercising the built binary.
//!
//! The fix loop must see the same project scope the reporting pass does.
//! Anything less lets `--fix` delete a binding that `lint` deliberately never
//! reported — silent data loss, not a formatting difference.

use std::ffi::OsStr;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use tempfile::tempdir;

const TEST_DESCRIPTION: &str = "Package: testpkg\n\
     Version: 0.1.0\n\
     Title: Test\n\
     Description: A test package.\n\
     Author: A B\n\
     Maintainer: A B <a@b.com>\n\
     License: MIT\n";

fn run_lint(args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_arity"))
        .arg("lint")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("failed to run cli")
}

fn run_lint_stdin(args: &[impl AsRef<OsStr>], input: &str) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_arity"))
        .arg("lint")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to run cli");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn tinytest_runner_bindings_resolve_in_files_walks_and_stdin() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::create_dir(root.join("R")).unwrap();
    let tests = root.join("inst/tinytest");
    std::fs::create_dir_all(&tests).unwrap();
    let file = tests.join("test-runner.R");
    let source = "expect_true(TRUE)\ncheckTrue(TRUE)\nat_home()\nexpect_made_up(TRUE)\nrun_test_file('x.R')\n";
    std::fs::write(&file, source).unwrap();
    let assert_findings = |output: std::process::Output| {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        let findings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let names: Vec<_> = findings
            .as_array()
            .unwrap()
            .iter()
            .map(|d| {
                let start = d["range"]["start"].as_u64().unwrap() as usize;
                let end = d["range"]["end"].as_u64().unwrap() as usize;
                &source[start..end]
            })
            .collect();
        assert_eq!(names, ["expect_made_up", "run_test_file"]);
    };
    for target in [file.as_path(), root] {
        assert_findings(run_lint([
            "--no-config",
            "--select",
            "undefined-symbol",
            "--output",
            "json",
            target.to_str().unwrap(),
        ]));
    }
    assert_findings(run_lint_stdin(
        &[
            "--no-config",
            "--select",
            "undefined-symbol",
            "--output",
            "json",
            "--stdin-filename",
            file.to_str().unwrap(),
            "-",
        ],
        source,
    ));
}

#[test]
fn clean_json_files_and_directories_emit_empty_array() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("clean.R");
    std::fs::write(&path, "print(1)\n").unwrap();
    for target in [path.as_path(), dir.path()] {
        for verbosity in ["--quiet", "--verbose"] {
            let output = run_lint([
                "--no-config",
                "--select",
                "seq",
                "--output",
                "json",
                verbosity,
                target.to_str().unwrap(),
            ]);
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            assert_eq!(output.stdout, b"[]\n", "{output:?}");
            if verbosity == "--verbose" {
                assert!(
                    String::from_utf8_lossy(&output.stderr).contains("no findings"),
                    "{output:?}"
                );
            } else {
                assert!(output.stderr.is_empty(), "{output:?}");
            }
        }
    }
}

#[test]
fn clean_json_stdin_emits_empty_array() {
    // Both explicit and implicit stdin, including an empty buffer.
    for input in ["print(1)\n", ""] {
        for explicit in [false, true] {
            let mut args = vec!["--no-config", "--select", "seq", "--output", "json"];
            if explicit {
                args.push("-");
            }
            let output = run_lint_stdin(&args, input);
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            assert_eq!(output.stdout, b"[]\n", "{output:?}");
            assert!(output.stderr.is_empty(), "{output:?}");
        }
    }
}

#[test]
fn json_stdin_findings_preserve_exit_code_and_routing() {
    let output = run_lint_stdin(
        &["--no-config", "--select", "seq", "--output", "json", "-"],
        "1:length(x)\n",
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let findings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(findings.as_array().unwrap().len(), 1);
    assert_eq!(findings[0]["rule"], "seq");
    assert!(output.stderr.is_empty(), "{output:?}");
}

#[test]
fn json_findings_use_utf8_byte_ranges_and_include_fix_details() {
    let output = run_lint_stdin(
        &["--no-config", "--select", "seq", "--output", "json", "-"],
        "# café\n1:length(é)\nseq(length(é))\n",
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let findings: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        findings,
        json!([
            {
                "rule": "seq",
                "severity": "Warning",
                "path": "-",
                "range": { "start": 8, "end": 20 },
                "message": {
                    "name": "seq",
                    "body": "`1:length(é)` counts down (`1:0`) when the length is zero; `seq_along(é)` handles empty input",
                    "suggestion": "Use `seq_along(é)`."
                },
                "fix": {
                    "content": "seq_along(é)",
                    "start": 8,
                    "end": 20,
                    "applicability": "safe",
                    "description": "Replace `1:length(é)` with `seq_along(é)`"
                }
            },
            {
                "rule": "seq",
                "severity": "Warning",
                "path": "-",
                "range": { "start": 21, "end": 36 },
                "message": {
                    "name": "seq",
                    "body": "`seq(length(é))` counts down (`1:0`) when the length is zero; `seq_along(é)` handles empty input",
                    "suggestion": "Use `seq_along(é)`."
                },
                "fix": {
                    "content": "seq_along(é)",
                    "start": 21,
                    "end": 36,
                    "applicability": "unsafe",
                    "description": "Replace `seq(length(é))` with `seq_along(é)`"
                }
            }
        ])
    );
}

#[test]
fn json_syntax_error_has_null_suggestion_and_no_fix() {
    let output = run_lint_stdin(
        &["--no-config", "--select", "seq", "--output", "json", "-"],
        "# café\n\u{a0}\n",
    );
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let findings: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        findings,
        json!([{
            "rule": "syntax-error",
            "severity": "Error",
            "path": "-",
            "range": { "start": 8, "end": 10 },
            "message": {
                "name": "syntax-error",
                "body": "unexpected Unicode space U+00A0 in R code; use an ASCII space",
                "suggestion": null
            }
        }])
    );
}

#[cfg(unix)]
#[test]
fn json_serialization_failure_reports_exit_two_and_no_stdout() {
    use std::os::unix::ffi::OsStrExt;

    let output = run_lint_stdin(
        &[
            OsStr::new("--no-config"),
            OsStr::new("--select"),
            OsStr::new("seq"),
            OsStr::new("--output"),
            OsStr::new("json"),
            OsStr::new("--stdin-filename"),
            OsStr::from_bytes(b"bad-\xff.R"),
            OsStr::new("-"),
        ],
        "1:length(x)\n",
    );
    assert_json_serialization_failure(output);
}

// macOS runners reject invalid UTF-8 filenames when creating files.
#[cfg(target_os = "linux")]
#[test]
fn json_serialization_failure_in_file_mode_reports_exit_two_and_no_stdout() {
    use std::os::unix::ffi::OsStrExt;

    let dir = tempdir().unwrap();
    let source = "1:length(x)\n";
    let invalid_path = dir.path().join(OsStr::from_bytes(b"bad-\xff.R"));
    // The UTF-8 path sorts first, so a failed run must leave no partial array.
    std::fs::write(dir.path().join("a.R"), source).unwrap();
    std::fs::write(&invalid_path, source).unwrap();
    let flags = ["--no-config", "--select", "seq", "--output", "json"].map(OsStr::new);
    for output in [
        run_lint(flags.into_iter().chain([dir.path().as_os_str()])),
        run_lint(flags.into_iter().chain([invalid_path.as_os_str()])),
    ] {
        assert_json_serialization_failure(output);
    }
}

#[cfg(unix)]
fn assert_json_serialization_failure(output: std::process::Output) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("failed to serialize lint diagnostics") && stderr.contains("UTF-8"),
        "{output:?}"
    );
}

#[test]
fn json_fix_reports_empty_array_after_clearing_last_finding() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("fix.R");
    std::fs::write(&path, "1:length(x)\n").unwrap();
    let args = [
        "--no-config",
        "--select",
        "seq",
        "--output",
        "json",
        path.to_str().unwrap(),
    ];
    let before = run_lint(args);
    assert_eq!(before.status.code(), Some(1), "{before:?}");
    let findings: serde_json::Value = serde_json::from_slice(&before.stdout).unwrap();
    assert_eq!(findings.as_array().unwrap().len(), 1);
    assert_eq!(findings[0]["rule"], "seq");
    assert!(before.stderr.is_empty(), "{before:?}");

    let output = run_lint([
        "--no-config",
        "--select",
        "seq",
        "--output",
        "json",
        "--fix",
        path.to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(output.stdout, b"[]\n", "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("1 fix applied"),
        "{output:?}"
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), "seq_along(x)\n");
}

#[test]
fn stdin_fix_rejects_json_output() {
    for explicit in [false, true] {
        // Reject both clean input and input with findings.
        for input in ["print(1)\n", "1:length(x)\n"] {
            let mut args = vec![
                "--no-config",
                "--select",
                "seq",
                "--fix",
                "--output",
                "json",
            ];
            if explicit {
                args.push("-");
            }
            let output = run_lint_stdin(&args, input);
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
            assert!(
                String::from_utf8_lossy(&output.stderr)
                    .contains("--fix cannot be combined with --output json when reading stdin"),
                "{output:?}"
            );
        }
    }
}

#[test]
fn human_stdin_output_preserves_source_and_diagnostic_routing() {
    for format in ["pretty", "concise"] {
        for fix in [false, true] {
            let mut args = vec!["--no-config", "--select", "seq", "--output", format, "-"];
            if fix {
                args.push("--fix");
            }
            let output = run_lint_stdin(&args, "1:length(x)\n");
            if fix {
                assert_eq!(output.status.code(), Some(0), "{output:?}");
                assert_eq!(output.stdout, b"seq_along(x)\n", "{output:?}");
                assert!(output.stderr.is_empty(), "{output:?}");
            } else {
                assert_eq!(output.status.code(), Some(1), "{output:?}");
                assert!(output.stdout.is_empty(), "{output:?}");
                assert!(
                    String::from_utf8_lossy(&output.stderr).contains("seq"),
                    "{output:?}"
                );
            }
            let clean = run_lint_stdin(&args, "print(1)\n");
            assert_eq!(clean.status.code(), Some(0), "{clean:?}");
            assert_eq!(
                clean.stdout,
                if fix { b"print(1)\n".as_slice() } else { b"" },
                "{clean:?}"
            );
            assert!(clean.stderr.is_empty(), "{clean:?}");
        }
    }
}

#[test]
fn invalid_unicode_reports_syntax_errors_before_lint() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("unicode.R");
    for (src, point) in [
        ("с <- 1\nx\u{200b} <- 1\n", "U+200B"),
        ("с <- 1\nx\u{a0}<- 1\n", "U+00A0"),
        ("с <- 1\nx <- 1\u{2212}2\n", "U+2212"),
    ] {
        std::fs::write(&path, src).unwrap();
        let output = run_lint([
            "--no-config",
            "--select",
            "confusable-identifier",
            "--output",
            "concise",
            path.to_str().unwrap(),
        ]);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let rendered = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(rendered.contains("syntax-error"), "{rendered}");
        assert!(rendered.contains(point), "{rendered}");
        assert!(!rendered.contains("confusable-identifier"), "{rendered}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), src);
    }
}

/// Write a package whose `R/` holds `files`, returning the temp dir.
fn write_package(namespace: &str, files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempdir().expect("failed to create temp dir");
    std::fs::write(dir.path().join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::write(dir.path().join("NAMESPACE"), namespace).unwrap();
    let r_dir = dir.path().join("R");
    std::fs::create_dir(&r_dir).unwrap();
    for (name, src) in files {
        std::fs::write(r_dir.join(name), src).unwrap();
    }
    dir
}

fn read(dir: &Path, name: &str) -> String {
    std::fs::read_to_string(dir.join("R").join(name)).expect("file should still exist")
}

#[test]
fn fix_does_not_delete_a_namespace_exported_binding() {
    // `lint` never reports an exported binding as unused, so `--fix` must not
    // delete it. Before the fix loop built project scope it deleted the whole
    // package.
    let dir = write_package(
        "export(exported_fn)\n",
        &[("a.R", "exported_fn <- function(x) {\n  x + 1\n}\n")],
    );
    let out = run_lint(["--fix", "--unsafe-fixes", dir.path().to_str().unwrap()]);
    assert!(
        out.status.success(),
        "lint --fix failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        read(dir.path(), "a.R").contains("exported_fn <- function"),
        "exported binding was deleted: {:?}",
        read(dir.path(), "a.R")
    );
}

#[test]
fn fix_does_not_delete_a_binding_read_by_a_sibling() {
    // Cross-file use is the other project-scope signal `--fix` has to honor.
    let dir = write_package(
        "export(caller)\n",
        &[
            ("a.R", "helper <- function(x) {\n  x + 1\n}\n"),
            ("b.R", "caller <- function() {\n  helper(1)\n}\n"),
        ],
    );
    let out = run_lint(["--fix", "--unsafe-fixes", dir.path().to_str().unwrap()]);
    assert!(out.status.success());
    assert!(
        read(dir.path(), "a.R").contains("helper <- function"),
        "sibling-read binding was deleted: {:?}",
        read(dir.path(), "a.R")
    );
}

#[test]
fn fix_still_deletes_a_genuinely_unused_binding() {
    // The exemptions must not disarm the rule: a private, unread, unexported
    // binding is still deleted under `--unsafe-fixes`.
    let dir = write_package(
        "export(kept)\n",
        &[(
            "a.R",
            "kept <- function() 1\n\ndead_helper <- function(x) {\n  x + 1\n}\n",
        )],
    );
    let out = run_lint(["--fix", "--unsafe-fixes", dir.path().to_str().unwrap()]);
    assert!(out.status.success());
    let after = read(dir.path(), "a.R");
    assert!(
        !after.contains("dead_helper"),
        "genuinely dead binding survived: {after:?}"
    );
    assert!(after.contains("kept <- function"), "{after:?}");
}

#[test]
fn readme_link_outside_package_reports_links_in_monorepo() {
    let dir = tempdir().unwrap();
    let pkg = dir.path().join("packages/r");
    let cli = dir.path().join("packages/cli");
    std::fs::create_dir_all(pkg.join("R")).unwrap();
    std::fs::create_dir_all(&cli).unwrap();
    std::fs::write(pkg.join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    std::fs::write(cli.join("README.md"), "# CLI").unwrap();
    std::fs::write(dir.path().join("README.md"), "[Outside](../repo)").unwrap();
    let readme = pkg.join("README.md");
    let source = r#"[CLI](../cli/README.md)
[Guide][guide]
[Escaped dots](%2e%2E/other)
![Image](assets/../../logo.png)

[Local](docs/../NEWS.md)
[External](https://example.com/../file)
[Website](//example.com/docs)
[Root-relative](/site/docs)
[Section](#section)
[Query](?file=../cli/README.md)
`[Code](../example)`

```md
[Example](../example)
```

[guide]: <../guide.md#start>
"#;
    std::fs::write(&readme, source).unwrap();

    let assert_findings = |output: std::process::Output| {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let findings: Vec<Value> = serde_json::from_slice(&output.stdout).unwrap();
        let links: Vec<_> = findings
            .iter()
            .map(|finding| {
                assert_eq!(finding["rule"], "readme-link-outside-package");
                assert_eq!(Path::new(finding["path"].as_str().unwrap()), readme);
                assert_eq!(finding["severity"], "Warning");
                assert!(finding["fix"].is_null());
                let start = finding["range"]["start"].as_u64().unwrap() as usize;
                let end = finding["range"]["end"].as_u64().unwrap() as usize;
                &source[start..end]
            })
            .collect();
        assert_eq!(
            links,
            [
                "[CLI](../cli/README.md)",
                "[Guide][guide]",
                "[Escaped dots](%2e%2E/other)",
                "![Image](assets/../../logo.png)",
            ]
        );
    };
    for target in [dir.path(), readme.as_path()] {
        assert_findings(run_lint([
            "--no-config",
            "--select",
            "readme-link-outside-package",
            "--output",
            "json",
            target.to_str().unwrap(),
        ]));
    }
    assert_findings(run_lint_stdin(
        &[
            "--no-config",
            "--output",
            "json",
            "--stdin-filename",
            readme.to_str().unwrap(),
            "-",
        ],
        source,
    ));
    assert_findings(run_lint([
        "--no-config",
        "--fix",
        "--unsafe-fixes",
        "--output",
        "json",
        readme.to_str().unwrap(),
    ]));
    assert_eq!(std::fs::read_to_string(&readme).unwrap(), source);

    let output = run_lint([
        "--no-config",
        "--ignore",
        "readme-link-outside-package",
        readme.to_str().unwrap(),
    ]);
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn readme_link_outside_package_honors_discovery_and_config() {
    let dir = tempdir().unwrap();
    let pkg = dir.path();
    let fixture = pkg.join("tests/fixture");
    for root in [pkg, fixture.as_path()] {
        std::fs::create_dir_all(root.join("R")).unwrap();
        std::fs::write(root.join("DESCRIPTION"), TEST_DESCRIPTION).unwrap();
    }
    let source = "[Outside](../other.md)";
    std::fs::write(fixture.join("README.md"), source).unwrap();
    let pkg = pkg.to_str().unwrap();
    let args = ["--select", "readme-link-outside-package", pkg];
    let output = run_lint(args);
    assert!(output.status.success(), "{output:?}");

    let readme = dir.path().join("README.md");
    std::fs::write(&readme, source).unwrap();
    std::fs::write(
        dir.path().join("arity.toml"),
        "[lint.per-file-ignores]\n'README.md' = ['readme-link-outside-package']\n",
    )
    .unwrap();
    let output = run_lint(args);
    assert!(output.status.success(), "{output:?}");

    let output = run_lint([
        "--no-config",
        "--exclude",
        "README.md",
        "--select",
        "readme-link-outside-package",
        pkg,
    ]);
    assert!(output.status.success(), "{output:?}");
}
