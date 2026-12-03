# Performance

These benchmarks compare Arity's formatter, linter, and language server with
other R tools. The tools differ in formatting style, lint coverage, and editor
features. The timing charts show milliseconds on a logarithmic scale. Lower
values mean shorter waits.

<a id="formatter-and-linter"></a>

## Formatter

How long does it take to format an R file or check a whole package? We compare
Arity with [Air] and [styler] on two synthetic files and the largest R source
file from each of [tidyr] and [MASS]. For the project benchmark, Arity and Air
check the source files in each package's `R/` directory. The charts show mean
wall-clock times, including startup, which can account for much of styler's time
on small files.

<a id="corpus"></a> <a id="setup"></a> <a id="results"></a>

<!--@include: ./benchmarks_formatter.md -->

## Linter

We run Arity, [Jarl], and [lintr] on the same files and package directories as
in the formatter benchmarks. The charts show the mean time to run the checks,
including startup. This matters particularly for lintr on small files, where
starting R can take up much of the run.

<!--@include: ./benchmarks_linter.md -->

## Language server

Opening a project and jumping to a definition put different demands on a
language server. We open the same five files in tidyr with Arity,
[languageserver], and [Ark] and measure how long each server takes to start,
become ready, respond to editor requests, and find the correct definition after
an edit. The charts show medians. The request tooltips and tables give the 95th
percentile (p95) and result counts.

<a id="language-server-latency-and-memory"></a>
<a id="what-the-session-measures"></a>

The memory chart includes each server and its child processes. **RSS** counts
shared pages in every process that uses them. **PSS** divides those pages among
the processes and appears in the tooltips and tables.

<!--@include: ./benchmarks_lsp.md -->

<a id="reproducibility"></a> <a id="how-it-is-measured"></a>
<a id="run-the-comparison"></a>

The [benchmark README] lists the prerequisites, commands, and measurement
details.

[air]: https://github.com/posit-dev/air
[ark]: https://github.com/posit-dev/ark
[benchmark readme]: https://github.com/jolars/arity/blob/main/benches/README.md
[jarl]: https://github.com/etiennebacher/jarl
[languageserver]: https://github.com/REditorSupport/languageserver
[lintr]: https://lintr.r-lib.org/
[mass]: https://cran.r-project.org/package=MASS
[styler]: https://styler.r-lib.org/
[tidyr]: https://tidyr.tidyverse.org/
