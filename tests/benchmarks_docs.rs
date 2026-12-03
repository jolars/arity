//! Tests for the benchmark docs renderer (`arity::bench_docs`), the single
//! source of truth shared by the docs generator (`examples/docgen.rs`) that
//! writes the documentation benchmark partials from `benches/benchmark_results.json`.

use arity::bench_docs::render_cli_partial;

/// A representative v2 artifact: a formatter section (single-file tiers vs
/// `air`/`styler`, plus a project) and a linter section (single files vs
/// `jarl`), including a project measured by a single tool.
const SAMPLE: &str = r#"{
  "schema_version": 2,
  "meta": {
    "generated_at": "2026-07-10T09:00:00Z",
    "host": {"os": "linux", "arch": "x86_64", "cpu": "Test CPU"},
    "backend": "hyperfine",
    "min_runs": 3,
    "tools": {
      "arity": {"version": "0.4.0"},
      "air": {"version": "0.10.0"},
      "styler": {"version": "1.11.0"},
      "jarl": {"version": "0.5.0"}
    }
  },
  "sections": [
    {
      "id": "formatter",
      "title": "Formatter",
      "charts": [
        {
          "id": "formatter-files",
          "title": "Single files",
          "caption": "Formatting speed on single files.",
          "documents": [
            {"id": "small", "name": "small", "size_bytes": 1000, "lines": 100},
            {"id": "large", "name": "large", "size_bytes": 12000, "lines": 1200}
          ],
          "results": [
            {"document": "small", "tool": "arity", "mean_ms": 10.0, "stddev_ms": 1.0, "min_ms": 9.0, "max_ms": 12.0, "runs": 50},
            {"document": "small", "tool": "air", "mean_ms": 20.0, "stddev_ms": 1.0, "min_ms": 18.0, "max_ms": 22.0, "runs": 50},
            {"document": "small", "tool": "styler", "mean_ms": 200.0, "stddev_ms": 5.0, "min_ms": 190.0, "max_ms": 210.0, "runs": 5},
            {"document": "large", "tool": "arity", "mean_ms": 100.0, "stddev_ms": 2.0, "min_ms": 96.0, "max_ms": 104.0, "runs": 5},
            {"document": "large", "tool": "air", "mean_ms": 80.0, "stddev_ms": 2.0, "min_ms": 76.0, "max_ms": 84.0, "runs": 5}
          ]
        },
        {
          "id": "formatter-projects",
          "title": "Projects",
          "caption": "Formatting speed on a real R package.",
          "documents": [
            {"id": "tidyr", "name": "tidyr", "size_bytes": 500000, "lines": 20000}
          ],
          "results": [
            {"document": "tidyr", "tool": "air", "mean_ms": 250.0, "stddev_ms": 5.0, "min_ms": 240.0, "max_ms": 260.0, "runs": 10}
          ]
        }
      ]
    },
    {
      "id": "linter",
      "title": "Linter",
      "charts": [
        {
          "id": "linter-files",
          "title": "Single files",
          "caption": "Linting speed on single files.",
          "documents": [
            {"id": "small", "name": "small", "size_bytes": 1000, "lines": 100}
          ],
          "results": [
            {"document": "small", "tool": "arity", "mean_ms": 15.0, "stddev_ms": 1.0, "min_ms": 14.0, "max_ms": 16.0, "runs": 50},
            {"document": "small", "tool": "jarl", "mean_ms": 30.0, "stddev_ms": 1.0, "min_ms": 28.0, "max_ms": 32.0, "runs": 50}
          ]
        }
      ]
    }
  ]
}"#;

#[test]
fn each_comparison_lists_its_tools_and_measurement_details() {
    let formatter = render_cli_partial(Some(SAMPLE), "formatter");
    let linter = render_cli_partial(Some(SAMPLE), "linter");
    for (body, tool, version) in [(&formatter, "air", "0.10.0"), (&linter, "jarl", "0.5.0")] {
        let (versions, setup) = body.split_once("<details>").expect("collapsed setup");
        assert!(versions.starts_with("- **arity**: `0.4.0`"));
        assert!(versions.contains(&format!("- **{tool}**: `{version}`")));
        assert!(!versions.contains("hyperfine"));
        let (setup, charts) = setup.split_once("</details>").expect("end of setup");
        assert!(setup.contains("hyperfine"));
        assert!(setup.contains("Test CPU"));
        assert!(setup.contains("2026-07-10T09:00:00Z"));
        assert!(charts.contains("### Single files"));
    }
    assert!(formatter.contains("1.11.0"));
    assert!(!formatter.contains("jarl"));
    assert!(!linter.contains("styler"));
    assert!(formatter.contains("### Projects"));
    assert_eq!(formatter.matches("bench-chart-block").count(), 2);
    assert_eq!(linter.matches("bench-chart-block").count(), 1);
}

#[test]
fn comparison_uses_its_own_run_metadata() {
    let mut sample: serde_json::Value = serde_json::from_str(SAMPLE).unwrap();
    let mut formatter_meta = sample["meta"].clone();
    formatter_meta["tools"]["arity"]["version"] = "0.6.0".into();
    formatter_meta["host"]["cpu"] = "New CPU".into();
    sample["sections"][0]["meta"] = formatter_meta;
    let json = sample.to_string();
    let formatter = render_cli_partial(Some(&json), "formatter");
    let linter = render_cli_partial(Some(&json), "linter");
    assert!(formatter.contains("`0.6.0`"));
    assert!(formatter.contains("New CPU"));
    assert!(linter.contains("`0.4.0`"));
    assert!(linter.contains("Test CPU"));
}

#[test]
fn charts_carry_data_and_fallback_tables() {
    let body = render_cli_partial(Some(SAMPLE), "formatter");

    assert!(
        body.contains("class=\"bench-data\""),
        "inline data script missing"
    );
    assert!(body.contains("<table>"), "fallback table missing");
    assert!(body.contains("<details"), "collapsed table missing");
    assert!(body.contains("tidyr"), "project document missing");

    let mut data = body.split("class=\"bench-data\">").skip(1).map(|block| {
        serde_json::from_str::<serde_json::Value>(block.split("</script>").next().unwrap())
            .expect("chart JSON")
    });
    let files = data.next().unwrap();
    assert_eq!(files[1]["mean_ms"], 20.0);
    let projects = data.next().unwrap();
    assert_eq!(projects[0]["tool"], "air");
    assert_eq!(projects[0]["mean_ms"], 250.0);
    assert!(body.contains("<td>250.0000</td>"));
    assert!(!body.contains("\"ratio\""));
    assert!(!body.contains("<th>Relative</th>"));
}

#[test]
fn missing_or_bad_json_degrades_to_a_note() {
    for input in [None, Some("{ not json")] {
        for section in ["formatter", "linter"] {
            assert!(render_cli_partial(input, section).contains("unavailable"));
        }
    }
}

#[test]
fn lsp_partial_uses_its_own_metadata_and_exposes_work_counts() {
    use arity::bench_docs::render_lsp_partial;
    use serde_json::json;

    let aggregate = json!({
        "timings": {"init_seconds": 0.1},
        "milestones": {"settled": {"rss_mb": 20.0, "pss_mb": 15.0, "processes": 2}},
        "request_latencies": [{
            "key": "hover", "label": "Hover </script>", "median_ms": 2.0,
            "p95_ms": 4.0, "samples": 60, "empty_results": 3,
            "result_count_min": 0, "result_count_max": 1,
            "payload_bytes_min": 4, "payload_bytes_max": 100,
            "stale_responses": 7
        }]
    });
    let mut slower = aggregate.clone();
    slower["timings"]["workspace_ready_seconds"] = json!(0.25);
    slower["milestones"]["settled"]["rss_mb"] = json!(40.0);
    slower["request_latencies"][0]["median_ms"] = json!(6.0);
    let mut definition = slower["request_latencies"][0].clone();
    definition["key"] = json!("definition");
    definition["label"] = json!("Definition");
    slower["request_latencies"]
        .as_array_mut()
        .unwrap()
        .push(definition);
    let artifact = json!({"lsp": {
        "meta": {
            "generated_at": "2026-09-20", "host": {"os": "Linux", "arch": "x86_64", "cpu": "LSP CPU"},
            "runs": 3, "edit_count": 1000, "latency_runs": 20, "latency_warmups": 2,
            "quiet_seconds": 5.0, "sample_interval_seconds": 0.15
        },
        "corpus": {"name": "tidyr", "revision": "abc"},
        "session": {"files": ["R/file.R"], "opened_bytes": 2000},
        "servers": [
            {"key": "arity", "version": "arity test", "aggregate": aggregate},
            {"key": "another-server", "version": "server test", "aggregate": slower}
        ]
    }});
    let body = render_lsp_partial(Some(&artifact.to_string()));
    assert!(body.contains("LSP CPU"));
    let (versions, setup) = body.split_once("<details>").expect("collapsed setup");
    assert!(versions.contains("another-server"));
    assert!(!versions.contains("LSP CPU"));
    let (setup, charts) = setup.split_once("</details>").expect("end of setup");
    assert!(setup.contains("R/file.R"));
    assert!(charts.contains("### Startup and workload"));
    assert!(body.contains("2026-09-20"));
    assert!(body.contains("R/file.R"));
    assert!(body.contains("p95: 4.000 ms; samples: 60; empty: 3"));
    assert!(body.contains("stale responses: 7"));
    assert!(body.contains("PSS: 15.0 MiB"));
    assert!(!body.contains("\"ratio\""));
    assert!(!body.contains("<th>Relative</th>"));
    assert!(body.contains("<td>Workspace ready</td><td>another-server</td><td>250.000</td>"));
    assert!(body.contains("<td>Definition</td><td>another-server</td><td>6.000</td>"));
    assert!(body.contains("<td>Files open</td><td>another-server</td><td>40.000</td>"));
    assert!(body.contains("Hover &lt;/script&gt;"));
    assert!(!body.contains("Hover </script>"));
    assert_eq!(body.matches("<table>").count(), 3);
    assert_eq!(body.matches("</script>").count(), 3);
    // Each inline payload remains valid JSON after escaping HTML-sensitive text.
    for block in body.split("class=\"bench-data\">").skip(1) {
        let data = block.split("</script>").next().unwrap();
        serde_json::from_str::<serde_json::Value>(data).expect("chart JSON");
    }
}

#[test]
fn missing_lsp_measurements_do_not_reuse_cli_numbers() {
    use arity::bench_docs::render_lsp_partial;
    for input in [None, Some("not json"), Some(SAMPLE)] {
        let body = render_lsp_partial(input);
        assert!(body.contains("unavailable"));
        assert!(body.contains("task bench-lsp"));
    }
}

#[test]
fn committed_benchmark_partials_match_the_artifact() {
    use arity::bench_docs::render_lsp_partial;
    let json = include_str!("../benches/benchmark_results.json");
    assert_eq!(
        render_cli_partial(Some(json), "formatter"),
        include_str!("../docs/src/guide/benchmarks_formatter.md")
    );
    assert_eq!(
        render_cli_partial(Some(json), "linter"),
        include_str!("../docs/src/guide/benchmarks_linter.md")
    );
    assert_eq!(
        render_lsp_partial(Some(json)),
        include_str!("../docs/src/guide/benchmarks_lsp.md")
    );
}
