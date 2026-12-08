#[path = "benchmark_summary/allocator.rs"]
mod allocator;
#[path = "benchmark_summary/config.rs"]
mod config;
#[path = "benchmark_summary/criterion.rs"]
mod criterion;
#[path = "benchmark_summary/csv.rs"]
mod csv;
#[path = "benchmark_summary/metadata.rs"]
mod metadata;
#[path = "benchmark_summary/repeat.rs"]
mod repeat;
#[path = "benchmark_summary/report.rs"]
mod report;
#[path = "benchmark_summary/threshold.rs"]
mod threshold;

use config::{
    BASELINE_PATH, COMPARISON_PATH, CRITERION_ROOT, CURRENT_EXCERPT_PATH, ENFORCE_THRESHOLDS_FLAG,
    METADATA_PATH, REFRESH_BASELINE_FLAG, REPEAT_SPREAD_FLAG, SUMMARY_PATH, VARIANCE_PATH,
    baseline_benchmarks,
};
use criterion::collect_estimates;
use report::{
    SummaryRow, comparison_rows, missing_selected_benchmarks_message, read_summary,
    write_comparison, write_summary, write_summary_iter, write_variance_report,
};
use std::fs;
use std::io;
use std::path::Path;
use threshold::get_regression_threshold;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct SummaryFlags {
    refresh_baseline: bool,
    enforce_thresholds: bool,
    /// Criterion output roots of repeated identical runs, collected from the
    /// positional arguments that follow [`REPEAT_SPREAD_FLAG`].
    repeat_spread_roots: Vec<String>,
}

fn parse_flags(args: impl IntoIterator<Item = String>) -> SummaryFlags {
    let mut flags = SummaryFlags::default();
    let mut collecting_roots = false;
    for arg in args {
        match arg.as_str() {
            REFRESH_BASELINE_FLAG => {
                flags.refresh_baseline = true;
                collecting_roots = false;
            }
            ENFORCE_THRESHOLDS_FLAG => {
                flags.enforce_thresholds = true;
                collecting_roots = false;
            }
            REPEAT_SPREAD_FLAG => collecting_roots = true,
            _ if collecting_roots => flags.repeat_spread_roots.push(arg),
            _ => {}
        }
    }
    flags
}

fn validate_benchmark_inputs(
    flags: &SummaryFlags,
    baseline: &[SummaryRow<'_>],
    current: &[SummaryRow<'_>],
) -> io::Result<()> {
    if !flags.refresh_baseline && !flags.enforce_thresholds {
        return Ok(());
    }
    validate_selected_rows(current, "the current Criterion run")?;
    if !flags.refresh_baseline {
        validate_selected_rows(baseline, BASELINE_PATH)?;
    }
    Ok(())
}

fn validate_selected_rows(rows: &[SummaryRow<'_>], source: &str) -> io::Result<()> {
    if let Some(missing) = missing_selected_benchmarks_message(rows) {
        return Err(io::Error::other(format!(
            "Missing selected benchmark rows in {source}: {missing}"
        )));
    }
    for row in rows
        .iter()
        .filter(|row| config::gate_row(&row.benchmark).is_some())
    {
        for (estimate, value) in [("mean", row.mean_ns), ("median", row.median_ns)] {
            if !value.is_finite() || value <= 0.0 {
                return Err(io::Error::other(format!(
                    "Invalid {estimate} for '{}' in {source}: expected positive finite nanoseconds, got {value}",
                    row.benchmark
                )));
            }
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let flags = parse_flags(std::env::args().skip(1));
    // Repeat agreement reads several runs' roots and reports nothing about a
    // single run, so it is its own mode rather than an extra section here.
    if !flags.repeat_spread_roots.is_empty() {
        return repeat::check_repeat_agreement(&flags.repeat_spread_roots);
    }
    let root = Path::new(CRITERION_ROOT);
    let baseline_content = if Path::new(BASELINE_PATH).exists() {
        fs::read_to_string(BASELINE_PATH)?
    } else {
        String::new()
    };
    let previous_baseline = read_summary(&baseline_content)?;
    let mut rows = Vec::new();
    collect_estimates(root, &mut rows)?;
    rows.retain(|row| config::is_active_benchmark(&row.benchmark));
    rows.sort_by(|a, b| a.benchmark.cmp(&b.benchmark));
    validate_benchmark_inputs(&flags, &previous_baseline, &rows)?;

    write_summary(SUMMARY_PATH, &rows)?;
    write_variance_report(VARIANCE_PATH, &rows)?;
    let comparison_count =
        write_comparison(COMPARISON_PATH, comparison_rows(&previous_baseline, &rows))?;

    let current_excerpt_count = write_summary_iter(
        CURRENT_EXCERPT_PATH,
        baseline_benchmarks()
            .filter_map(|benchmark| rows.iter().find(|row| row.benchmark == benchmark)),
    )?;
    if flags.refresh_baseline {
        fs::create_dir_all("benchmarks")?;
        write_summary_iter(
            BASELINE_PATH,
            baseline_benchmarks()
                .filter_map(|benchmark| rows.iter().find(|row| row.benchmark == benchmark)),
        )?;
    }

    metadata::write_metadata_json(METADATA_PATH)?;

    println!(
        "wrote {}, rows={}; wrote {}, rows={}; wrote {}, rows={}; wrote {}; baseline_refresh={}",
        SUMMARY_PATH,
        rows.len(),
        COMPARISON_PATH,
        comparison_count,
        CURRENT_EXCERPT_PATH,
        current_excerpt_count,
        VARIANCE_PATH,
        flags.refresh_baseline
    );

    allocator::print_and_save_allocator_comparison(&rows)?;

    let mut regression_detected = false;
    for comp in comparison_rows(&previous_baseline, &rows) {
        let threshold = get_regression_threshold(comp.benchmark);
        if comp.mean_ratio > threshold {
            eprintln!(
                "REGRESSION DETECTED: Benchmark '{}' mean ratio is {:.3} (exceeded threshold of {:.2})",
                comp.benchmark, comp.mean_ratio, threshold
            );
            regression_detected = true;
        }
    }

    if regression_detected && flags.enforce_thresholds && !flags.refresh_baseline {
        return Err(io::Error::other(
            "Performance regression detected. Gating threshold exceeded.",
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn complete_benchmark_run() -> Vec<SummaryRow<'static>> {
        baseline_benchmarks()
            .map(|benchmark| SummaryRow {
                benchmark: benchmark.into(),
                mean_ns: 1.0,
                median_ns: 1.0,
                mean_ci_lower_ns: None,
                mean_ci_upper_ns: None,
            })
            .collect()
    }

    #[test]
    fn enforcement_requires_complete_baseline_and_current_runs() {
        let flags = parse_flags([ENFORCE_THRESHOLDS_FLAG.to_owned()]);
        let mut complete = complete_benchmark_run();
        assert!(validate_benchmark_inputs(&flags, &complete, &complete).is_ok());
        let missing = complete.pop().expect("at least one selected benchmark");
        let mut baseline = complete.clone();
        baseline.push(missing.clone());

        for incomplete in [&[][..], &complete[..]] {
            let error = validate_benchmark_inputs(&flags, incomplete, &baseline)
                .expect_err("incomplete baseline must fail the threshold gate");
            assert!(error.to_string().contains(BASELINE_PATH));
            assert!(error.to_string().contains(missing.benchmark.as_ref()));
        }
        let error = validate_benchmark_inputs(&flags, &baseline, &complete)
            .expect_err("incomplete current run must fail the threshold gate");
        assert!(error.to_string().contains("current Criterion run"));
        assert!(error.to_string().contains(missing.benchmark.as_ref()));
    }

    #[test]
    fn refresh_requires_complete_current_results_and_can_create_a_baseline() {
        let flags = parse_flags([REFRESH_BASELINE_FLAG.to_owned()]);
        let mut current = complete_benchmark_run();
        assert!(validate_benchmark_inputs(&flags, &[], &current).is_ok());
        current.pop();
        let error = validate_benchmark_inputs(&flags, &[], &current)
            .expect_err("partial results must not replace the baseline");
        assert!(error.to_string().contains("current Criterion run"));
        assert!(validate_benchmark_inputs(&SummaryFlags::default(), &[], &current).is_ok());
    }

    #[test]
    fn enforcement_and_refresh_reject_invalid_selected_timings() {
        let enforce = parse_flags([ENFORCE_THRESHOLDS_FLAG.to_owned()]);
        let refresh = parse_flags([REFRESH_BASELINE_FLAG.to_owned()]);
        let complete = complete_benchmark_run();
        let mut invalid = complete.clone();
        for value in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            invalid[0].mean_ns = value;
            let error = validate_benchmark_inputs(&enforce, &invalid, &complete)
                .expect_err("invalid baseline estimate must fail the gate");
            assert!(error.to_string().contains("Invalid mean"));
            assert!(error.to_string().contains(BASELINE_PATH));

            invalid[0].mean_ns = complete[0].mean_ns;
            invalid[0].median_ns = value;
            for flags in [&enforce, &refresh] {
                let error = validate_benchmark_inputs(flags, &complete, &invalid)
                    .expect_err("invalid current estimate must fail validation");
                assert!(error.to_string().contains("Invalid median"));
                assert!(error.to_string().contains("current Criterion run"));
            }
            invalid[0].median_ns = complete[0].median_ns;
        }
    }

    #[test]
    fn parses_summary_flags_without_order_dependency() {
        let flags = parse_flags([
            String::from("--ignored"),
            String::from(ENFORCE_THRESHOLDS_FLAG),
            String::from(REFRESH_BASELINE_FLAG),
        ]);

        assert_eq!(
            flags,
            SummaryFlags {
                refresh_baseline: true,
                enforce_thresholds: true,
                repeat_spread_roots: Vec::new(),
            }
        );
    }

    #[test]
    fn unknown_summary_flags_are_ignored() {
        let flags = parse_flags([String::from("--ignored")]);

        assert_eq!(flags, SummaryFlags::default());
    }

    #[test]
    fn repeat_spread_collects_the_roots_that_follow_it() {
        let flags = parse_flags([
            String::from(REPEAT_SPREAD_FLAG),
            String::from("run1/target/criterion"),
            String::from("run2/target/criterion"),
        ]);

        assert_eq!(
            flags.repeat_spread_roots,
            vec![
                String::from("run1/target/criterion"),
                String::from("run2/target/criterion"),
            ]
        );
    }

    /// A later flag ends root collection, so the two modes cannot silently
    /// swallow each other's arguments.
    #[test]
    fn a_following_flag_ends_root_collection() {
        let flags = parse_flags([
            String::from(REPEAT_SPREAD_FLAG),
            String::from("run1/target/criterion"),
            String::from(ENFORCE_THRESHOLDS_FLAG),
            String::from("stray"),
        ]);

        assert_eq!(
            flags.repeat_spread_roots,
            vec![String::from("run1/target/criterion")]
        );
        assert!(flags.enforce_thresholds);
    }
}
