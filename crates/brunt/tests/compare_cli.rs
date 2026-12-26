use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use brunt_report::{LoadModelReport, LoadReport, RunConfigReport};
use brunt_stats::{ErrorKind, Stats};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "brunt-compare-test-{prefix}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn build_report(latency_ms: u64, failures: usize) -> LoadReport {
    let mut cart = Stats::default();
    let mut order = Stats::default();
    for _ in 0..50 {
        cart.record_success(Duration::from_millis(latency_ms / 2));
    }
    for _ in 0..(50 - failures) {
        order.record_success(Duration::from_millis(latency_ms));
    }
    for _ in 0..failures {
        order.record_failure(ErrorKind::Timeout);
    }

    let mut summary = Stats::default();
    summary.merge(&cart);
    summary.merge(&order);

    LoadReport::from_stats(
        RunConfigReport {
            target: "checkout".to_owned(),
            scenario: Some("checkout".to_owned()),
            environment: Some("staging".to_owned()),
            load_model: LoadModelReport::FixedConcurrency { vus: 20 },
            configured_duration_ms: 60_000,
            warmup_ms: 5_000,
            elapsed_ms: 10_000,
        },
        &summary,
        &[("cart.yml", &cart), ("order.yml", &order)],
    )
}

#[test]
fn compare_subcommand_outputs_diff_and_evaluates_fail_if_exit_codes() {
    let dir = temp_dir("gate");
    let baseline_path = dir.join("baseline.json");
    let current_path = dir.join("current.json");

    build_report(100, 0)
        .write_json_file(&baseline_path)
        .unwrap();
    build_report(150, 2).write_json_file(&current_path).unwrap();

    let bin = env!("CARGO_BIN_EXE_brunt");

    // Plain text comparison without thresholds exits 0.
    let ok = Command::new(bin)
        .arg("compare")
        .arg(&baseline_path)
        .arg(&current_path)
        .output()
        .unwrap();
    assert_eq!(ok.status.code(), Some(0));
    let stdout = String::from_utf8(ok.stdout).unwrap();
    assert!(stdout.contains("Comparison: checkout"), "{stdout}");
    assert!(stdout.contains("p99"), "{stdout}");
    assert!(stdout.contains("order.yml"), "{stdout}");

    // Breached relative threshold exits 1 and prints threshold breakdown.
    let fail = Command::new(bin)
        .args(["compare"])
        .arg(&baseline_path)
        .arg(&current_path)
        .args(["--fail-if", "p99 > +20%", "--fail-if=error_rate > 5%"])
        .output()
        .unwrap();
    assert_eq!(fail.status.code(), Some(1));
    let fail_stdout = String::from_utf8(fail.stdout).unwrap();
    assert!(fail_stdout.contains("[FAIL] p99 > +20%"), "{fail_stdout}");
    assert!(
        fail_stdout.contains("[PASS] error_rate > 5%"),
        "{fail_stdout}"
    );

    // JSON output includes both comparison and thresholds.
    let json_out = Command::new(bin)
        .args(["compare", "--json"])
        .arg(&baseline_path)
        .arg(&current_path)
        .args(["--fail-if", "p99 > +100%"])
        .output()
        .unwrap();
    assert_eq!(json_out.status.code(), Some(0));
    let json_stdout = String::from_utf8(json_out.stdout).unwrap();
    assert!(json_stdout.contains("\"summary\""), "{json_stdout}");
    assert!(json_stdout.contains("\"thresholds\""), "{json_stdout}");
    assert!(json_stdout.contains("\"passed\""), "{json_stdout}");

    // Invalid threshold expression exits 2.
    let bad_expr = Command::new(bin)
        .args(["compare"])
        .arg(&baseline_path)
        .arg(&current_path)
        .args(["--fail-if", "p99 > 20%"])
        .output()
        .unwrap();
    assert_eq!(bad_expr.status.code(), Some(2));
    let stderr = String::from_utf8(bad_expr.stderr).unwrap();
    assert!(stderr.contains("invalid threshold"), "{stderr}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn compare_subcommand_exits_2_on_missing_file_or_wrong_arity() {
    let bin = env!("CARGO_BIN_EXE_brunt");

    let missing_arg = Command::new(bin)
        .args(["compare", "only-one.json"])
        .output()
        .unwrap();
    assert_eq!(missing_arg.status.code(), Some(2));

    let missing_file = Command::new(bin)
        .args(["compare", "does-not-exist-a.json", "does-not-exist-b.json"])
        .output()
        .unwrap();
    assert_eq!(missing_file.status.code(), Some(2));
}
