//! Rendering the documentation benchmark page from the committed benchmark artifact.
//!
//! The docs generator uses the committed benchmark artifact to render tool
//! versions, measurement details, and charts for each benchmark section.

mod lsp;

pub use lsp::render_lsp_partial;

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// The committed benchmark artifact, deserialized straight from
/// `benches/benchmark_results.json`. See `scripts/bench.sh` for the producer and
/// the schema.
#[derive(Deserialize)]
struct Benchmarks {
    meta: Option<Meta>,
    sections: Vec<Section>,
}

#[derive(Deserialize)]
struct Meta {
    generated_at: String,
    host: Host,
    backend: String,
    min_runs: u32,
    /// Version per tool, keyed by tool name. Kept as a free-form map so a new
    /// tool needs no code change.
    tools: std::collections::BTreeMap<String, Tool>,
}

#[derive(Deserialize)]
struct Host {
    os: String,
    arch: String,
    cpu: String,
}

#[derive(Deserialize)]
struct Tool {
    version: String,
}

/// One section on the page (e.g. the formatter), holding one chart per
/// scope.
#[derive(Deserialize)]
struct Section {
    id: String,
    meta: Option<Meta>,
    charts: Vec<Chart>,
}

/// One chart within a section (e.g. single files or projects).
#[derive(Deserialize)]
struct Chart {
    title: String,
    /// The `<figcaption>` prose (verb differs by operation: "Formatting speed…"
    /// vs "Linting speed…"), supplied by the producing script.
    caption: String,
    documents: Vec<Document>,
    results: Vec<BenchResult>,
}

#[derive(Deserialize)]
struct Document {
    id: String,
    name: String,
    size_bytes: u64,
    lines: u64,
}

#[derive(Deserialize)]
struct BenchResult {
    document: String,
    tool: String,
    mean_ms: f64,
    stddev_ms: Option<f64>,
    min_ms: Option<f64>,
    max_ms: Option<f64>,
}

/// One dot in a chart, with the measured timings for a document and tool.
/// Serialized inline into the page
/// for `docs/.vitepress/theme/bench-charts.mjs` to plot with Vega-Lite.
#[derive(Serialize)]
struct ChartPoint {
    document: String,
    tool: String,
    mean_ms: f64,
    stddev_ms: Option<f64>,
    min_ms: Option<f64>,
    max_ms: Option<f64>,
}

/// Render the formatter or linter partial from the benchmark artifact.
pub fn render_cli_partial(json: Option<&str>, section_id: &str) -> String {
    let Some(b) = json.and_then(|s| serde_json::from_str::<Benchmarks>(s).ok()) else {
        return "_Benchmark data unavailable; run `task bench`._\n".to_string();
    };
    let Some(section) = b.sections.iter().find(|section| section.id == section_id) else {
        return "_No benchmark results recorded._\n".to_string();
    };

    let Some(meta) = section.meta.as_ref().or(b.meta.as_ref()) else {
        return "_Benchmark metadata unavailable._\n".to_string();
    };
    let mut out = String::new();
    let mut names: Vec<_> = section
        .charts
        .iter()
        .flat_map(|chart| &chart.results)
        .map(|result| &result.tool)
        .collect();
    names.sort_by_key(|name| (name.as_str() != "arity", *name));
    names.dedup();
    for name in names {
        if let Some(tool) = meta.tools.get(name) {
            let _ = writeln!(out, "- **{name}**: `{}`", tool.version);
        }
    }
    out.push_str("\n<details>\n<summary>Measurement details</summary>\n\n");
    let _ = writeln!(
        out,
        "- **backend**: {} (min runs: {})",
        meta.backend, meta.min_runs
    );
    let _ = writeln!(
        out,
        "- **host**: {}/{}, {}",
        meta.host.os, meta.host.arch, meta.host.cpu
    );
    let _ = writeln!(out, "- **generated**: {}", meta.generated_at);
    out.push_str("\n</details>\n");

    let mut charts = section
        .charts
        .iter()
        .filter(|chart| !chart.results.is_empty())
        .peekable();
    if charts.peek().is_none() {
        out.push_str("\n_No benchmark results recorded._\n");
    }
    for chart in charts {
        let _ = writeln!(out, "\n### {}\n", chart.title);
        out.push_str(&render_chart(chart));
    }
    out
}

/// One chart: an interactive Vega-Lite dot plot (driven by
/// `docs/.vitepress/theme/bench-charts.mjs`, mounted by the VitePress theme) plus a
/// collapsed HTML table with the same numbers as a no-JS/print fallback.
///
/// The chart data rides inline in a `<script type="application/json">`; the JS
/// plots mean time in milliseconds on a log axis, one dot per document and tool.
/// Kept as raw HTML (not a Markdown pipe table) so the fallback renders inside
/// `<details>`.
fn render_chart(chart: &Chart) -> String {
    let points = chart_points(chart);
    let data_json = serde_json::to_string(&points)
        .unwrap_or_else(|_| "[]".to_string())
        .replace('<', "\\u003c");

    let mut out = String::new();
    out.push_str("<div class=\"bench-chart-block\">\n");
    out.push_str("<figure class=\"bench-figure\">\n");
    out.push_str("<div class=\"bench-chart\"></div>\n");
    out.push_str("<script type=\"application/json\" class=\"bench-data\">");
    out.push_str(&data_json);
    out.push_str("</script>\n");
    let _ = writeln!(out, "<figcaption>{}</figcaption>", esc(&chart.caption));
    out.push_str("</figure>\n");
    out.push_str(
        "<noscript>Enable JavaScript for the interactive chart; \
         the data table below has the same numbers.</noscript>\n",
    );
    out.push_str("<details class=\"bench-table\">\n<summary>Data table</summary>\n");
    out.push_str(&render_chart_tables_html(chart));
    out.push_str("</details>\n");
    out.push_str("</div>\n");
    out
}

/// One dot per measured document and tool, in document order.
fn chart_points(chart: &Chart) -> Vec<ChartPoint> {
    let mut points = Vec::new();
    for doc in &chart.documents {
        for r in chart.results.iter().filter(|r| r.document == doc.id) {
            points.push(ChartPoint {
                document: doc.name.clone(),
                tool: r.tool.clone(),
                mean_ms: r.mean_ms,
                stddev_ms: r.stddev_ms,
                min_ms: r.min_ms,
                max_ms: r.max_ms,
            });
        }
    }
    points
}

/// One `<h5>` + HTML `<table>` per document in a chart, in document order; rows
/// follow the order tools appear in `results`.
fn render_chart_tables_html(chart: &Chart) -> String {
    let order = tool_order(&chart.results);
    let mut out = String::new();
    for doc in &chart.documents {
        let _ = writeln!(
            out,
            "<h5>{} ({} bytes, {} lines)</h5>",
            esc(&doc.name),
            doc.size_bytes,
            doc.lines
        );
        out.push_str(
            "<table>\n<thead><tr><th>Tool</th><th>Mean (ms)</th>\
             <th>Min (ms)</th><th>Max (ms)</th></tr></thead>\n<tbody>\n",
        );
        // Walk tools in artifact order so rows read arity-first, skipping any a
        // tool did not run on this document.
        for tool in &order {
            let Some(r) = chart
                .results
                .iter()
                .find(|r| r.document == doc.id && &r.tool == tool)
            else {
                continue;
            };
            let _ = writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                esc(&r.tool),
                fmt_ms(Some(r.mean_ms)),
                fmt_ms(r.min_ms),
                fmt_ms(r.max_ms),
            );
        }
        out.push_str("</tbody>\n</table>\n");
    }
    out
}

/// Tools in the order they first appear across a chart's `results` (arity
/// first). This is the row order for the fallback table, matching the chart's
/// legend order.
fn tool_order(results: &[BenchResult]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut order = Vec::new();
    for r in results {
        if seen.insert(r.tool.clone()) {
            order.push(r.tool.clone());
        }
    }
    order
}

/// Minimal HTML text escaping for the fallback table's cell text.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Format a millisecond figure to four decimals, or an em dash when absent
/// (the shell-loop fallback reports no min/max).
fn fmt_ms(v: Option<f64>) -> String {
    match v {
        Some(x) => format!("{x:.4}"),
        None => "—".to_string(),
    }
}
