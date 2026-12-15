use std::{
    env,
    hint::black_box,
    process::ExitCode,
    time::{Duration, Instant},
};

use zipline::{
    commands::{
        Grammar,
        contract::{CommandResolver, Resolution},
        ranker::{LayaError, LayaResolver},
    },
    uia::contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
};

const BUTTON: Role = Role::Button;
const CHECKBOX: Role = Role::Checkbox;
const OTHER: Role = Role::Other;

struct Fixture {
    controls: &'static [(Role, &'static str)],
    cases: &'static [(&'static str, Option<u64>)],
}

const FIXTURES: &[Fixture] = &[
    Fixture {
        controls: &[
            (BUTTON, "Save"),
            (BUTTON, "Save As"),
            (BUTTON, "Cancel"),
            (Role::Edit, "File name"),
        ],
        cases: &[
            ("click save", Some(1)),
            ("click save as", Some(2)),
            ("click abort", Some(3)),
            ("click save a copy", Some(2)),
            ("click rename file", None),
            ("click cancel printing", None),
        ],
    },
    Fixture {
        controls: &[
            (CHECKBOX, "Show file extensions"),
            (CHECKBOX, "Hidden items"),
            (BUTTON, "Apply"),
        ],
        cases: &[
            ("toggle hidden items", Some(2)),
            ("toggle display hidden files", Some(2)),
            ("toggle show filename suffixes", Some(1)),
            ("toggle dark mode", None),
            ("toggle apply", None),
            ("click apply", Some(3)),
        ],
    },
    Fixture {
        controls: &[
            (OTHER, "Downloads"),
            (OTHER, "Documents"),
            (OTHER, "Pictures"),
            (OTHER, "Music"),
        ],
        cases: &[
            ("select downloads", Some(1)),
            ("select photos folder", Some(3)),
            ("select downloaded files folder", Some(1)),
            ("select videos", None),
            ("select documentation help", None),
            ("select music", Some(4)),
        ],
    },
    Fixture {
        controls: &[
            (BUTTON, "Print"),
            (BUTTON, "Print"),
            (BUTTON, "Print Preview"),
            (BUTTON, "Back"),
        ],
        cases: &[
            ("click print", None),
            ("click print preview", Some(3)),
            ("click see how the page will print", Some(3)),
            ("click return to previous page", Some(4)),
            ("click settings", None),
            ("click print the document", None),
        ],
    },
];

struct Scenario {
    snapshot: Snapshot,
    command: &'static str,
    expected: Option<u64>,
    exact: bool,
}

fn scenarios() -> Vec<Scenario> {
    FIXTURES
        .iter()
        .flat_map(|fixture| {
            let snapshot = Snapshot {
                version: 1,
                quality: TreeQuality::Usable,
                elements: fixture
                    .controls
                    .iter()
                    .enumerate()
                    .map(|(index, &(role, name))| Element {
                        reference: ElementRef {
                            snapshot: 1,
                            id: index as u64 + 1,
                        },
                        name: name.into(),
                        role,
                    })
                    .collect(),
            };
            fixture
                .cases
                .iter()
                .map(move |&(command, expected)| Scenario {
                    exact: Grammar.resolve(command, &snapshot) != Resolution::Unmatched,
                    snapshot: snapshot.clone(),
                    command,
                    expected,
                })
        })
        .collect()
}

fn selected(result: Resolution) -> Option<u64> {
    match result {
        Resolution::Action(proposal) => Some(proposal.action.target.id),
        Resolution::Unmatched | Resolution::Ambiguous => None,
    }
}

fn evaluate(
    name: &str,
    resolve: impl Fn(&str, &Snapshot) -> Result<Resolution, LayaError>,
    cases: &[Scenario],
    iterations: usize,
) -> Result<(), (&'static str, LayaError)> {
    let mut correct = 0;
    let mut picks = 0;
    let mut correct_picks = 0;
    let mut false_accepts = 0;
    let mut times = Vec::new();
    let mut fallback_times = Vec::new();
    let mut misses = Vec::new();
    for trial in 0..iterations {
        for case in cases {
            let start = Instant::now();
            let result = black_box(resolve(black_box(case.command), black_box(&case.snapshot)))
                .map_err(|error| (case.command, error))?;
            let elapsed = start.elapsed().as_secs_f64() * 1_000.0;
            times.push(elapsed);
            if !case.exact {
                fallback_times.push(elapsed);
            }
            let predicted = selected(result);
            correct += usize::from(predicted == case.expected);
            picks += usize::from(predicted.is_some());
            correct_picks += usize::from(predicted.is_some() && predicted == case.expected);
            false_accepts += usize::from(predicted.is_some() && case.expected.is_none());
            if trial == 0 && predicted != case.expected {
                misses.push((case.command, case.expected, predicted));
            }
        }
    }
    let total = times.len();
    let negatives = cases.iter().filter(|case| case.expected.is_none()).count() * iterations;
    for (command, expected, predicted) in misses {
        println!("{name} miss: {command:?}: expected {expected:?}, got {predicted:?}");
    }
    println!(
        "{name}: accuracy {correct}/{total}; selective accuracy {correct_picks}/{picks}; coverage {picks}/{total}; false accepts {false_accepts}/{negatives}"
    );
    print_latency("all", &mut times);
    print_latency("grammar miss", &mut fallback_times);
    Ok(())
}

fn print_latency(group: &str, samples: &mut [f64]) {
    samples.sort_unstable_by(f64::total_cmp);
    let p = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
    println!(
        "  {group} resolver latency (n={}): p50 {:.3} ms, p95 {:.3} ms",
        samples.len(),
        p(50),
        p(95)
    );
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let address = args.next().and_then(|address| address.parse().ok());
    let iterations = args
        .next()
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|&n| (1..=100).contains(&n));
    let Some((resolver, iterations)) = address
        .and_then(|address| LayaResolver::new(address, Duration::from_secs(30)))
        .zip(iterations)
        .filter(|_| args.next().is_none())
    else {
        eprintln!("Usage: zipline-rank-bench <loopback-address:port> <iterations:1-100>");
        return ExitCode::FAILURE;
    };

    let cases = scenarios();
    println!(
        "{} labeled synthetic UIA cases; {iterations} iteration(s)",
        cases.len()
    );
    let first = cases.iter().find(|case| !case.exact).unwrap();
    let start = Instant::now();
    let first_result = match black_box(resolver.try_resolve(first.command, &first.snapshot)) {
        Ok(result) => result,
        Err(error) => return model_failure(first.command, error),
    };
    println!(
        "First Laya-path call (excluded from percentiles): {:.3} ms, target {:?}",
        start.elapsed().as_secs_f64() * 1_000.0,
        selected(first_result)
    );
    evaluate(
        "grammar",
        |command, snapshot| Ok(Grammar.resolve(command, snapshot)),
        &cases,
        iterations,
    )
    .expect("the grammar resolver is infallible");
    if let Err((command, error)) = evaluate(
        "grammar + Laya",
        |command, snapshot| resolver.try_resolve(command, snapshot),
        &cases,
        iterations,
    ) {
        return model_failure(command, error);
    }
    ExitCode::SUCCESS
}

fn model_failure(command: &str, error: LayaError) -> ExitCode {
    let reason = match error {
        LayaError::RequestFailed => "request to local Ollama failed",
        LayaError::InvalidResponse => "local Ollama returned an invalid model response",
    };
    eprintln!("Laya benchmark failed for {command:?}: {reason}");
    ExitCode::FAILURE
}
