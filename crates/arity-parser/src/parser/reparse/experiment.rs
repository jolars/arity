//! Opt-in differential fuzzing and work measurements for incremental reparsing.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::ops::Range;
use std::panic::catch_unwind;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{
    Edit, ReparseKind, apply_edits, diff_edit, reparse_edits_with_options, reparse_with_options,
};
use crate::parser::lexer::{Token, lex_with_md};
use crate::parser::{ParseDiagnostic, ParseOptions, parse_with_options};
use crate::syntax::SyntaxNode;

#[derive(Debug, Default)]
struct Work {
    lexed_bytes: usize,
    largest_lex: usize,
    splices: Vec<(ReparseKind, Range<usize>)>,
}

thread_local! {
    static WORK: RefCell<Option<Work>> = const { RefCell::new(None) };
}

pub(super) fn lex_fragment(text: &str, md_default: bool) -> Vec<Token<'_>> {
    WORK.with_borrow_mut(|work| {
        if let Some(work) = work {
            work.lexed_bytes += text.len();
            work.largest_lex = work.largest_lex.max(text.len());
        }
    });
    lex_with_md(text, md_default)
}

pub(super) fn record_splice(kind: ReparseKind, range: Range<usize>) {
    WORK.with_borrow_mut(|work| {
        if let Some(work) = work {
            work.splices.push((kind, range));
        }
    });
}

fn measure<T>(f: impl FnOnce() -> T) -> (T, Work) {
    WORK.replace(Some(Work::default()));
    let result = f();
    (result, WORK.take().unwrap())
}

#[derive(Serialize, Deserialize)]
struct Case {
    origin: String,
    source: String,
    markdown: bool,
    edits: Vec<Change>,
}

#[derive(Serialize, Deserialize)]
struct Change {
    range: Range<usize>,
    insert: String,
}

impl Case {
    fn changed_bytes(&self) -> usize {
        self.edits
            .iter()
            .map(|edit| edit.range.len().max(edit.insert.len()))
            .sum()
    }
}

// SplitMix64 keeps the workload repeatable without a dependency or platform RNG.
struct Random(u64);

impl Random {
    fn index(&mut self, len: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut bits = self.0;
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((bits ^ (bits >> 31)) % len as u64) as usize
    }
}

fn generate(origin: &str, source: &str, random: &mut Random) -> Case {
    const INSERTS: &[&str] = &[
        "x",
        "9",
        "日本語",
        "\u{200b}",
        " ",
        "\t",
        "\n",
        "\r\n",
        ";",
        "#",
        "#' @md\n",
        "\"",
        "'",
        "`",
        "\\",
        "(",
        ")",
        "{",
        "}",
        "[[",
        "]]",
        ", ",
        "=",
        "<-",
        "|>",
        "+",
        "%op%",
        "\nf(1, NULL)\n",
    ];
    let mut buffer = source.to_string();
    let mut edits = Vec::new();
    let mut cursor = 0;
    let count = if random.index(4) == 0 {
        2 + random.index(4)
    } else {
        1
    };
    while edits.len() < count {
        // Mix typing near the previous change with edits at unrelated offsets.
        let mut start = if !edits.is_empty() && random.index(2) == 0 {
            cursor
        } else {
            random.index(buffer.len() + 1)
        };
        while !buffer.is_char_boundary(start) {
            start -= 1;
        }
        let width = match random.index(8) {
            0..=3 => 0,
            4..=6 => 1,
            _ => 2 + random.index(8),
        };
        let end = buffer[start..]
            .char_indices()
            .nth(width)
            .map_or(buffer.len(), |(offset, _)| start + offset);
        let insert = if start < end && random.index(2) == 0 {
            ""
        } else {
            INSERTS[random.index(INSERTS.len())]
        };
        if buffer[start..end] == *insert {
            continue;
        }
        let range = start..end;
        buffer.replace_range(range.clone(), insert);
        cursor = start + insert.len();
        edits.push(Change {
            range,
            insert: insert.to_string(),
        });
    }
    if buffer == source {
        // The editor can reuse the old parse when a batch cancels itself out.
        // Keep its first real change so this case exercises a reparse instead.
        edits.truncate(1);
    }
    Case {
        origin: origin.to_string(),
        source: source.to_string(),
        markdown: random.index(2) == 0,
        edits,
    }
}

fn read_sources(path: &Path, sources: &mut Vec<(String, String)>) {
    if path.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(path)
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            if !entry.file_name().to_string_lossy().starts_with('.')
                && !entry.file_type().unwrap().is_symlink()
            {
                read_sources(&entry.path(), sources);
            }
        }
    } else if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("r"))
    {
        match fs::read_to_string(path) {
            Ok(text) => sources.push((path.display().to_string(), text)),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                eprintln!("Skipping non-UTF-8 source {}", path.display());
            }
            Err(error) => panic!("{}: {error}", path.display()),
        }
    }
}

#[derive(Debug)]
struct Measurement {
    route: &'static str,
    kind: Option<ReparseKind>,
    staged: Work,
    diff: Option<Work>,
    file_bytes: usize,
    clean: bool,
}

impl Measurement {
    fn lexed_bytes(&self) -> usize {
        let full = if self.kind.is_none() {
            self.file_bytes
        } else {
            0
        };
        self.staged.lexed_bytes + self.diff.as_ref().map_or(0, |work| work.lexed_bytes) + full
    }
}

struct Failure {
    kind: &'static str,
    detail: String,
}

fn sorted_diagnostics(diagnostics: &[ParseDiagnostic]) -> Vec<(usize, usize, &str)> {
    let mut sorted: Vec<_> = diagnostics
        .iter()
        .map(|d| (d.start, d.end, d.message.as_str()))
        .collect();
    sorted.sort_unstable();
    sorted
}

fn run(case: &Case) -> Result<Measurement, Failure> {
    let edits: Vec<_> = case
        .edits
        .iter()
        .map(|change| Edit {
            range: change.range.clone(),
            insert: change.insert.clone(),
        })
        .collect();
    let target = apply_edits(&case.source, &edits);
    let options = ParseOptions::default().with_roxygen_markdown_default(case.markdown);
    let old = parse_with_options(&case.source, &options);
    let full = parse_with_options(&target, &options);
    for (version, root, text) in [
        ("original", &old.cst, case.source.as_str()),
        ("edited", &full.cst, target.as_str()),
    ] {
        if root.text() != text {
            let reconstructed = root.text().to_string();
            let first_byte = text
                .bytes()
                .zip(reconstructed.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            return Err(Failure {
                kind: "full-losslessness",
                detail: format!(
                    "Full parse changed the {version} source at byte {first_byte} ({} input bytes, {} reconstructed)",
                    text.len(),
                    reconstructed.len()
                ),
            });
        }
    }

    // Follow the editor's staged edits → contiguous diff → full parse ladder.
    let (staged, staged_work) = measure(|| {
        reparse_edits_with_options(
            &old.cst,
            &case.source,
            &old.diagnostics,
            &edits,
            &target,
            &options,
        )
    });
    let (result, diff_work, route, kind) = if let Some(result) = staged {
        let kind = if edits.len() == 1 {
            staged_work.splices[0].0
        } else {
            result.kind
        };
        (Some(result), None, "staged", Some(kind))
    } else {
        let (result, work) = measure(|| {
            let edit = diff_edit(&case.source, &target);
            reparse_with_options(&old.cst, &case.source, &old.diagnostics, &edit, &options)
        });
        let kind = result.as_ref().map(|result| result.kind);
        (
            result,
            Some(work),
            if kind.is_some() { "diff" } else { "full" },
            kind,
        )
    };

    let measurement = Measurement {
        route,
        kind,
        staged: staged_work,
        diff: diff_work,
        file_bytes: target.len(),
        clean: old.diagnostics.is_empty() && full.diagnostics.is_empty(),
    };
    if let Some(result) = result {
        if full.cst.green() != &*result.green {
            let root = SyntaxNode::new_root(result.green);
            if root.text() != target.as_str() {
                return Err(Failure {
                    kind: "reparse-losslessness",
                    detail: format!("{measurement:#?}"),
                });
            }
            let actual = root
                .preorder_with_tokens()
                .map(|event| format!("{event:?}"));
            let expected = full
                .cst
                .preorder_with_tokens()
                .map(|event| format!("{event:?}"));
            let first_difference = actual
                .zip(expected)
                .find(|(actual, expected)| actual != expected);
            return Err(Failure {
                kind: "cst",
                detail: format!(
                    "First different CST event (actual, expected) {first_difference:?}\n{measurement:#?}"
                ),
            });
        }
        let actual = sorted_diagnostics(&result.diagnostics);
        let expected = sorted_diagnostics(&full.diagnostics);
        if actual != expected {
            let index = actual
                .iter()
                .zip(&expected)
                .position(|(a, b)| a != b)
                .unwrap_or(actual.len().min(expected.len()));
            return Err(Failure {
                kind: "diagnostics",
                detail: format!(
                    "First different diagnostic (actual, expected) {:?}\n{measurement:#?}",
                    (actual.get(index), expected.get(index))
                ),
            });
        }
    }
    Ok(measurement)
}

fn check(case: &Case) -> Result<Measurement, Failure> {
    let result = catch_unwind(|| run(case));
    WORK.take();
    result.unwrap_or_else(|panic| {
        let detail = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap_or("Parser panicked");
        Err(Failure {
            kind: "panic",
            detail: detail.into(),
        })
    })
}

#[derive(Default)]
struct Counts {
    cases: usize,
    clean: usize,
    work_percent: Vec<f64>,
}

struct Example {
    index: u64,
    case: Case,
    detail: String,
}

fn save(output: &Path, label: &str, example: Example) {
    let path = output.join(format!("{label}-{}.json", example.index));
    let json = serde_json::to_string_pretty(&example.case).unwrap();
    fs::write(&path, json).unwrap();
    println!(
        "\n{label} #{} from {}\n{}\nReplay {}",
        example.index,
        example.case.origin,
        example.detail,
        path.display()
    );
}

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |value| {
        value
            .parse()
            .unwrap_or_else(|_| panic!("{name} must be a nonnegative integer"))
    })
}

#[test]
#[ignore = "opt-in incremental reparse experiment"]
fn fuzz_incremental_reparse() {
    let parser_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = parser_dir.parent().unwrap().parent().unwrap();
    if let Some(path) = std::env::var_os("ARITY_REPARSE_REPLAY") {
        let case: Case = serde_json::from_slice(&fs::read(workspace.join(path)).unwrap()).unwrap();
        match check(&case) {
            Ok(data) => println!(
                "{} bytes changed, {} bytes lexed\n{data:#?}",
                case.changed_bytes(),
                data.lexed_bytes()
            ),
            Err(failure) => panic!("{}\n{}", failure.kind, failure.detail),
        }
        return;
    }

    let seed = setting("ARITY_REPARSE_SEED", 42);
    let cases = setting("ARITY_REPARSE_CASES", 10_000);
    let mut random = Random(seed);
    let mut sources = Vec::new();
    let mut large = Vec::new();
    if let Some(path) = std::env::var_os("ARITY_REPARSE_CORPUS") {
        read_sources(&workspace.join(path), &mut sources);
    } else {
        read_sources(&parser_dir.join("tests/fixtures/parser"), &mut sources);
        let lines = "value <- f(café, n = 1)\n".repeat(256);
        large.push((
            "large block".into(),
            format!("n <- f(1)\nf <- function() {{\n{lines}}}\n"),
        ));
        large.push(("flat statements".into(), lines.replace('\n', "\r\n")));
        read_sources(
            &parser_dir.join("../arity-formatter/tests/fixtures/formatter/air_call/input.R"),
            &mut large,
        );
    }
    assert!(!sources.is_empty(), "No UTF-8 R sources found");
    assert!(cases > 0, "ARITY_REPARSE_CASES must be positive");
    println!(
        "Seed {seed}, {cases} cases, {} corpus files",
        sources.len() + large.len()
    );

    let mut counts = BTreeMap::<_, Counts>::new();
    let mut failures = BTreeMap::<_, usize>::new();
    let mut errors = Vec::new();
    let mut widest = BTreeMap::<_, (usize, Example)>::new();
    for index in 1..=cases {
        let pool = if !large.is_empty() && random.index(8) == 0 {
            &large
        } else {
            &sources
        };
        let (origin, source) = &pool[random.index(pool.len())];
        let case = generate(origin, source, &mut random);
        match check(&case) {
            Ok(data) => {
                let key = (
                    data.route,
                    data.kind.map_or("-", |kind| match kind {
                        ReparseKind::Token => "token",
                        ReparseKind::Block => "block",
                        ReparseKind::TopLevel => "top-level",
                        ReparseKind::Multi => "batch",
                    }),
                );
                let work = data.lexed_bytes();
                let count = counts.entry(key).or_default();
                count.cases += 1;
                count.clean += usize::from(data.clean);
                if data.file_bytes > 0 {
                    count
                        .work_percent
                        .push(100.0 * work as f64 / data.file_bytes as f64);
                }

                let changed = case.changed_bytes();
                if data.clean
                    && changed <= 16
                    && data.file_bytes >= 1024
                    && work >= data.file_bytes.div_ceil(2)
                    && widest
                        .get(&key)
                        .is_none_or(|(previous, _)| work > *previous)
                {
                    let detail = format!("{changed} bytes changed, {work} bytes lexed\n{data:#?}");
                    widest.insert(
                        key,
                        (
                            work,
                            Example {
                                index,
                                case,
                                detail,
                            },
                        ),
                    );
                }
            }
            Err(failure) => {
                let count = failures.entry(failure.kind).or_default();
                *count += 1;
                if *count <= 3 {
                    errors.push((
                        failure.kind,
                        Example {
                            index,
                            case,
                            detail: failure.detail,
                        },
                    ));
                }
            }
        }
    }

    println!("\nRoute      Strategy      Cases    Clean     p50     p95 (% of full-file lex)");
    for ((route, kind), mut count) in counts {
        count.work_percent.sort_by(f64::total_cmp);
        let percentile = |p: usize| {
            count
                .work_percent
                .get(
                    (count.work_percent.len() * p)
                        .div_ceil(100)
                        .saturating_sub(1),
                )
                .copied()
                .unwrap_or_default()
        };
        println!(
            "{route:10} {kind:10} {:8} {:8} {:6.1}% {:6.1}%",
            count.cases,
            count.clean,
            percentile(50),
            percentile(95)
        );
    }
    println!("\nCorrectness failures {failures:?}");
    if !errors.is_empty() || !widest.is_empty() {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let output = workspace.join(format!("target/reparse-fuzz/{seed}-{timestamp}"));
        fs::create_dir_all(&output).unwrap();
        for (kind, example) in errors {
            save(&output, kind, example);
        }
        for ((route, kind), (_, example)) in widest {
            save(
                &output,
                format!("wide-{route}-{kind}").trim_end_matches('-'),
                example,
            );
        }
    }
    assert!(
        failures.is_empty(),
        "Incremental parser experiment found correctness failures"
    );
}
