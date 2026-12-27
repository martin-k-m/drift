//! End-to-end tests that run the compiled `drift` binary.
//!
//! The unit tests cover the diff and CSV logic directly. These cover the parts
//! only the binary exercises: argument parsing, the three exit codes, and the
//! human-readable output, including the duplicate-key warning that must survive
//! even when nothing else moved.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_drift");

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A scratch directory unique to one test, removed when it drops.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new() -> Scratch {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("drift-it-{}-{}", std::process::id(), n));
        fs::create_dir_all(&dir).unwrap();
        Scratch { dir }
    }

    /// Write a file and return its path as a string.
    fn write(&self, name: &str, contents: &str) -> String {
        let p = self.dir.join(name);
        fs::write(&p, contents).unwrap();
        p.to_str().unwrap().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Run the binary and return (exit code, stdout, stderr).
fn run(args: &[&str]) -> (i32, String, String) {
    // NO_COLOR keeps stdout plain so assertions can match on text.
    let out = Command::new(BIN)
        .args(args)
        .env("NO_COLOR", "1")
        .output()
        .expect("failed to run drift");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn identical_files_exit_zero() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,a\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("no differences"), "{out}");
}

#[test]
fn a_blank_line_mid_file_is_not_an_added_row() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,x\n");
    let b = s.write("b.csv", "id,v\n\n1,x\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("no differences · 1 row matches"), "{out}");
}

#[test]
fn a_difference_exits_one() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,z\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("changed"), "{out}");
    assert!(out.contains("a → z"), "{out}");
}

#[test]
fn a_missing_file_exits_two() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let (code, _, err) = run(&[&a, "does-not-exist.csv", "--key", "id"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("drift:"), "{err}");
}

#[test]
fn a_missing_key_flag_exits_two() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,a\n");
    let (code, _, err) = run(&[&a, &b]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--key is required"), "{err}");
}

#[test]
fn a_key_that_is_also_ignored_is_rejected() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,a\n");
    let (code, _, err) = run(&[&a, &b, "--key", "id", "--ignore", "id"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("both a key and ignored"), "{err}");
}

#[test]
fn an_unknown_option_exits_two() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,a\n");
    let (code, _, err) = run(&[&a, &b, "--key", "id", "--bogus"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("unknown option"), "{err}");
}

#[test]
fn quiet_prints_nothing_but_keeps_the_exit_code() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,z\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--quiet"]);
    assert_eq!(code, 1);
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn json_wins_over_quiet() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,z\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--quiet", "--json"]);
    assert_eq!(code, 1);
    assert!(out.contains("\"identical\": false"), "{out}");
    assert!(out.trim_end().ends_with('}'), "{out}");
}

#[test]
fn duplicate_keys_are_warned_about_even_when_nothing_else_moved() {
    // Regression: the human printer returned early on "no differences" and hid
    // this warning. JSON always carried it; the person-facing output must too.
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,a\n1,a\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id"]);
    // The data is identical, so the exit code stays 0.
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("duplicate key"), "{out}");
}

#[test]
fn a_composite_key_matches_on_both_parts() {
    let s = Scratch::new();
    let a = s.write("a.csv", "region,id,v\nus,1,a\neu,1,b\n");
    let b = s.write("b.csv", "region,id,v\nus,1,a\neu,1,Z\n");
    let (code, out, _) = run(&[&a, &b, "--key", "region,id"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("eu · 1"), "{out}");
}

#[test]
fn ignore_drops_a_column_from_the_comparison() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v,updated\n1,a,09:00\n");
    let b = s.write("b.csv", "id,v,updated\n1,a,17:00\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--ignore", "updated"]);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn epsilon_absorbs_float_noise_from_the_command_line() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,0.1000001\n");
    let b = s.write("b.csv", "id,v\n1,0.1000002\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--epsilon", "1e-6"]);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn a_bad_epsilon_exits_two() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,a\n");
    let (code, _, err) = run(&[&a, &b, "--key", "id", "--epsilon", "-1"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("epsilon"), "{err}");
}

#[test]
fn help_and_version_exit_zero() {
    let (hc, hout, _) = run(&["--help"]);
    assert_eq!(hc, 0);
    assert!(hout.contains("usage"), "{hout}");

    let (vc, vout, _) = run(&["--version"]);
    assert_eq!(vc, 0);
    assert!(vout.contains("drift"), "{vout}");
}

#[test]
fn a_tab_delimited_file_diffs_with_delimiter_tab() {
    let s = Scratch::new();
    let a = s.write("a.tsv", "id\tv\n1\ta\n");
    let b = s.write("b.tsv", "id\tv\n1\tz\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--delimiter", "tab"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("a → z"), "{out}");
}

#[test]
fn a_quoted_tab_in_a_tsv_field_is_not_a_column_break() {
    // The value has a tab inside quotes, so the two files match on their single
    // data column and nothing moved.
    let s = Scratch::new();
    let a = s.write("a.tsv", "id\tv\n1\t\"x\ty\"\n");
    let b = s.write("b.tsv", "id\tv\n1\t\"x\ty\"\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "-d", "tab"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("no differences"), "{out}");
}

#[test]
fn a_semicolon_delimiter_is_accepted() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id;v\n1;a\n");
    let b = s.write("b.csv", "id;v\n1;z\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "-d", ";"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("a → z"), "{out}");
}

#[test]
fn a_multi_character_delimiter_is_rejected() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,a\n");
    let (code, _, err) = run(&[&a, &b, "--key", "id", "--delimiter", "::"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("single character"), "{err}");
}

#[test]
fn summary_prints_counts_not_per_field_detail() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n2,b\n");
    let b = s.write("b.csv", "id,v\n1,z\n3,c\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--summary"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("rows · 1 added · 1 removed · 1 changed"),
        "{out}"
    );
    // The per-field detail is not printed in summary mode.
    assert!(!out.contains("a → z"), "{out}");
}

#[test]
fn summary_of_identical_files_exits_zero() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,a\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--summary"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("0 changed · 1 unchanged"), "{out}");
}

#[test]
fn summary_reports_duplicate_key_counts() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,a\n1,a\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--summary"]);
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("duplicate key"), "{out}");
}

#[test]
fn summary_says_when_columns_were_reordered() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,a,b\n1,x,y\n");
    let b = s.write("b.csv", "id,b,a\n1,y,x\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--summary"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("columns reordered"), "{out}");
}

#[test]
fn summary_json_emits_just_the_counts_object() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n2,b\n");
    let b = s.write("b.csv", "id,v\n1,z\n3,c\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--summary", "--json"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("\"rowsChanged\": 1"), "{out}");
    assert!(out.contains("\"rowsAdded\": 1"), "{out}");
    assert!(out.contains("\"rowsRemoved\": 1"), "{out}");
    // The full report's per-row detail is absent.
    assert!(!out.contains("\"before\""), "{out}");
    assert!(out.trim_end().ends_with('}'), "{out}");
}

#[test]
fn a_bom_in_the_export_does_not_hide_the_key_column() {
    // Excel writes a UTF-8 BOM; without stripping it, --key id fails over a file
    // that plainly has an id column.
    let s = Scratch::new();
    let a = s.write("a.csv", "\u{feff}id,v\n1,a\n");
    let b = s.write("b.csv", "\u{feff}id,v\n1,z\n");
    let (code, out, err) = run(&[&a, &b, "--key", "id"]);
    assert_eq!(code, 1, "out={out} err={err}");
    assert!(out.contains("a → z"), "{out}");
}

/// Many repeated keys must not make the comparison slow. Collecting them in a
/// list did: each repeat searched the whole list, so time grew with the square
/// of the number of repeated keys and these files took minutes. They take
/// seconds at most in a debug build, so the limit is far from both and a slow
/// CI machine will not trip it.
#[test]
fn many_repeated_keys_do_not_take_quadratic_time() {
    let s = Scratch::new();
    let mut csv = String::from("id\n");
    for i in 0..200_000 {
        csv.push_str(&format!("{}\n", i / 2));
    }
    let a = s.write("a.csv", &csv);

    let mut child = Command::new(BIN)
        .args([&a, &a, "--key", "id", "--summary"])
        .env("NO_COLOR", "1")
        .stdout(Stdio::piped())
        .spawn()
        .expect("failed to run drift");
    let limit = Duration::from_secs(60);
    let started = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > limit {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("still comparing after {limit:?}: repeated keys are slow again");
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let out = String::from_utf8_lossy(&out.stdout);
    assert!(out.contains("100000 duplicate key(s)"), "{out}");
}

#[test]
fn a_reader_that_goes_away_is_not_a_crash() {
    let s = Scratch::new();
    let rows = |v: &str| {
        let body: String = (0..20_000).map(|i| format!("{i},{v}\n")).collect();
        format!("id,v\n{body}")
    };
    let a = s.write("a.csv", &rows("a"));
    let b = s.write("b.csv", &rows("b"));
    let mut child = Command::new(BIN)
        .args([&a, &b, "--key", "id", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Close the read end first, as `| head` does.
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_is_not_utf8_still_opens() {
    use std::os::unix::ffi::OsStrExt;
    let s = Scratch::new();
    let path = s.dir.join(std::ffi::OsStr::from_bytes(b"f\xff.csv"));
    fs::write(&path, "id\n1\n").unwrap();
    let out = Command::new(BIN)
        .arg(&path)
        .arg(&path)
        .args(["--key", "id"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_quote_or_line_break_is_not_a_delimiter() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    for d in ["\"", "\n", "\r"] {
        let (code, _, err) = run(&[&a, &a, "--key", "id", "--delimiter", d]);
        assert_eq!(code, 2, "{d:?} {err}");
    }
}

#[test]
fn epsilon_sees_a_difference_in_the_last_digits_of_a_long_decimal() {
    let s = Scratch::new();
    // Each pair reads as one f64.
    for (x, y) in [
        ("12345678901234.5678", "12345678901234.5679"),
        ("0.30000000000000000001", "0.30000000000000000009"),
        ("-9007199254740993.0", "-9007199254740992.0"),
        ("1.2345678901234567e400", "1.2345678901234568e400"),
    ] {
        let a = s.write("a.csv", &format!("id,v\n1,{x}\n"));
        let b = s.write("b.csv", &format!("id,v\n1,{y}\n"));
        let eps = if x.starts_with("0.3") {
            "1e-21"
        } else {
            "0.000001"
        };
        let (code, out, err) = run(&[&a, &b, "--key", "id", "--epsilon", eps]);
        assert_eq!(code, 1, "{x} {y} {out} {err}");
    }
}

#[test]
fn epsilon_includes_a_difference_of_exactly_epsilon() {
    let s = Scratch::new();
    for (x, y, eps) in [
        ("10.1", "10.2", "0.1"),
        ("12345678901234.567801", "12345678901234.567802", "0.000001"),
        ("-0.05", "0.05", "0.1"),
        ("0.1", "0.4", "0.3"),
        ("1.5e3", "1500.000", "0"),
        (".5", "+5e-1", "0"),
        ("0e999999999999999999999", "-0.0", "0"),
        ("1e-999999999", "0", "1e-9"),
    ] {
        let a = s.write("a.csv", &format!("id,v\n1,{x}\n"));
        let b = s.write("b.csv", &format!("id,v\n1,{y}\n"));
        let (code, out, err) = run(&[&a, &b, "--key", "id", "--epsilon", eps]);
        assert_eq!(code, 0, "{x} {y} {eps} {out} {err}");
    }
}

/// No control character but the line ends drift writes itself.
fn assert_no_control(text: &str) {
    assert!(
        !text.chars().any(|c| c.is_control() && c != '\n'),
        "{text:?}"
    );
}

#[test]
fn text_output_does_not_pass_control_characters_to_the_terminal() {
    let s = Scratch::new();
    let e = "\u{1b}[2J\u{7}\u{9b}\u{7f}\r";
    // In a column name, a key, a value on each side and a duplicate key.
    let a = s.write(
        "a.csv",
        &format!("id,\"v{e}\",\"old{e}\"\n\"k{e}\",\"x{e}\",1\n\"r{e}\",1,1\n\"r{e}\",1,1\n"),
    );
    let b = s.write(
        "b.csv",
        &format!("id,\"v{e}\",\"new{e}\"\n\"k{e}\",\"y{e}\",1\n\"n{e}\",1,1\n"),
    );
    let (code, out, _) = run(&[&a, &b, "--key", "id"]);
    assert_eq!(code, 1);
    assert_no_control(&out);
    assert!(out.contains("\\u{1b}[2J"), "{out}");

    // A header echoed back in an error.
    let (code, _, err) = run(&[&a, &b, "--key", "nosuch"]);
    assert_eq!(code, 2);
    assert_no_control(&err);
}

#[test]
fn a_line_break_in_a_cell_cannot_forge_a_line_of_output() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,\"b\nadded · 9\"\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id"]);
    assert_eq!(code, 1);
    assert!(out.contains("v: a → b\\nadded · 9"), "{out}");
}

#[test]
fn json_output_has_no_raw_control_characters() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,\"\u{1b}\u{7f}\u{9b}\"\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--json"]);
    assert_eq!(code, 1);
    assert_no_control(&out);
    assert!(out.contains("\\u001b\\u007f\\u009b"), "{out}");
}

#[test]
fn epsilon_compares_whole_numbers_of_any_length() {
    let s = Scratch::new();
    // Past what an i128 holds, where each pair reads as one f64.
    let long = "1234567890123456789012345678901234567890";
    let mut next = long.to_string();
    next.replace_range(long.len() - 1.., "2");
    let mut last = long.to_string();
    last.replace_range(long.len() - 1.., "1");
    for (x, y, eps, want) in [
        (last.clone(), next.clone(), "0", 1),
        (last.clone(), next.clone(), "1", 0),
        (format!("-{last}"), format!("-{next}"), "0", 1),
        (last.clone(), format!("-{last}"), "1", 1),
        (last.clone(), format!("+00{last}"), "0", 0),
        (format!("1{}", "0".repeat(40)), "9".repeat(40), "0", 1),
        (format!("1{}", "0".repeat(40)), "9".repeat(40), "1", 0),
    ] {
        let a = s.write("a.csv", &format!("id,v\n1,{x}\n"));
        let b = s.write("b.csv", &format!("id,v\n1,{y}\n"));
        let (code, out, err) = run(&[&a, &b, "--key", "id", "--epsilon", eps]);
        assert_eq!(code, want, "{x} {y} {eps} {out} {err}");
    }
}

#[test]
fn a_line_break_and_a_literal_backslash_n_print_differently() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v,w\n1,\"a\nb\",a\\tb\n2,c\\d,x\n");
    let b = s.write("b.csv", "id,v,w\n1,a\\nb,\"a\tb\"\n2,c\\e,x\n");
    let done = Command::new(BIN)
        .args([&a, &b, "--key", "id", "--no-color"])
        .output()
        .unwrap();
    let out = String::from_utf8(done.stdout).unwrap();
    assert!(out.contains("v: a\\nb → a\\\\nb\n"), "{out}");
    assert!(out.contains("w: a\\\\tb → a\\tb\n"), "{out}");
    // Nothing to tell apart, so a backslash is printed as it is.
    assert!(out.contains("v: c\\d → c\\e\n"), "{out}");
}

#[test]
fn keys_and_columns_that_would_print_alike_are_told_apart() {
    let s = Scratch::new();
    let out = |a: &str, b: &str| {
        let a = s.write("a.csv", a);
        let b = s.write("b.csv", b);
        let done = Command::new(BIN)
            .args([&a, &b, "--key", "id", "--no-color"])
            .output()
            .unwrap();
        String::from_utf8(done.stdout).unwrap()
    };

    // One key removed and another added, apart only by a typed \n.
    let keys = out("id,v\n\"a\nb\",1\n", "id,v\na\\nb,1\n");
    assert!(keys.contains("\u{2212} a\\nb\n"), "{keys}");
    assert!(keys.contains("+ a\\\\nb\n"), "{keys}");

    // The same for column names.
    let cols = out("id,\"a\nb\"\n1,x\n", "id,a\\nb\n1,x\n");
    assert!(cols.contains("\u{2212} column a\\nb\n"), "{cols}");
    assert!(cols.contains("+ column a\\\\nb\n"), "{cols}");

    // And in the error that lists the columns there are.
    let a = s.write("a.csv", "id,\"a\nb\",a\\nb\n1,x,y\n");
    let (code, _, err) = run(&[&a, &a, "--key", "nope"]);
    assert_eq!(code, 2);
    assert!(err.contains("it has id, a\\nb, a\\\\nb"), "{err}");

    // A third key that looks like the doubled form stays different from it.
    let three = out("id,v\n\"a\nb\",1\n", "id,v\na\\nb,1\na\\\\nb,1\n");
    assert!(three.contains("+ a\\\\nb\n"), "{three}");
    assert!(three.contains("+ a\\\\\\\\nb\n"), "{three}");

    // Nothing to tell apart, so a backslash is printed as it is.
    let plain = out("id,v\nc\\d,1\n", "id,v\nc\\e,1\n");
    assert!(plain.contains("\u{2212} c\\d\n"), "{plain}");
    assert!(plain.contains("+ c\\e\n"), "{plain}");
}

#[test]
fn composite_keys_that_would_print_alike_are_quoted() {
    let s = Scratch::new();
    let out = |a: &str, b: &str| {
        let a = s.write("a.csv", a);
        let b = s.write("b.csv", b);
        let done = Command::new(BIN)
            .args([&a, &b, "--key", "x,y", "--no-color"])
            .output()
            .unwrap();
        String::from_utf8(done.stdout).unwrap()
    };

    let alike = out("x,y,v\na \u{b7} b,c,1\n", "x,y,v\na,b \u{b7} c,1\n");
    assert!(
        alike.contains("\u{2212} \"a \u{b7} b\" \u{b7} \"c\"\n"),
        "{alike}"
    );
    assert!(alike.contains("+ \"a\" \u{b7} \"b \u{b7} c\"\n"), "{alike}");

    // Nothing to tell apart, so no quotes.
    let plain = out("x,y,v\na \u{b7} b,c,1\n", "x,y,v\nd,e,1\n");
    assert!(plain.contains("\u{2212} a \u{b7} b \u{b7} c\n"), "{plain}");
    assert!(plain.contains("+ d \u{b7} e\n"), "{plain}");
}

#[test]
fn composite_keys_apart_only_by_end_spaces_are_quoted() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,k\n1,x\n");
    let b = s.write("b.csv", "id,k\n1 ,x\n");
    let done = Command::new(BIN)
        .args([&a, &b, "--key", "id,k", "--no-color"])
        .output()
        .unwrap();
    let out = String::from_utf8(done.stdout).unwrap();
    assert!(out.contains("\u{2212} \"1\" \u{b7} \"x\"\n"), "{out}");
    assert!(out.contains("+ \"1 \" \u{b7} \"x\"\n"), "{out}");
}

#[test]
fn a_badly_quoted_field_exits_two_and_names_the_file_and_line() {
    // `"a"b` used to read as `ab`, so these two files "matched".
    let s = Scratch::new();
    let good = s.write("good.csv", "id,v\n1,ab\n");
    let cases = [
        ("id,v\n1,\"a\"b\n", "line 2"),
        ("id,v\n1,\"a\" \n", "line 2"),
        ("id,v\n1,\"a\nb\"c\n", "line 3"),
        ("id,v\n1,\"ab\n2,c\n3,d\n", "line 2"),
    ];
    for (text, line) in cases {
        let bad = s.write("bad.csv", text);
        for pair in [[&bad, &good], [&good, &bad]] {
            let (code, out, err) = run(&[pair[0], pair[1], "--key", "id"]);
            assert_eq!(code, 2, "{text:?} {out}{err}");
            assert!(out.is_empty(), "{out}");
            assert!(err.contains("bad.csv") && err.contains(line), "{err}");
        }
    }
}

#[test]
fn a_quote_inside_an_unquoted_field_is_still_data() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v,w\n1,5\" pipe, \"x\"\n2,a\"b\",c\"\n");
    let b = s.write(
        "b.csv",
        "id,v,w\n1,\"5\"\" pipe\",\" \"\"x\"\"\"\n2,a\"b\",c\"\n",
    );
    let (code, out, err) = run(&[&a, &b, "--key", "id"]);
    assert_eq!(code, 0, "{out}{err}");
}

#[test]
fn a_line_break_inside_quotes_is_compared_byte_for_byte() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\r\n1,\"x\r\ny\"\r\n");
    let b = s.write("b.csv", "id,v\n1,\"x\ny\"\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("x\\r\\ny → x\\ny"), "{out}");
}

#[test]
fn with_no_quoting_a_quote_is_an_ordinary_character() {
    // With quoting on, the quote opened on row 1 closes on row 3 and the three
    // rows read as one field, so the change to row 2 is never named.
    let s = Scratch::new();
    let a = s.write("a.tsv", "id\tv\n1\t\"abc\n2\tx\n3\tdef\"\n");
    let b = s.write("b.tsv", "id\tv\n1\t\"abc\n2\ty\n3\tdef\"\n");
    let args = [&a, &b, "--key", "id", "-d", "tab", "--no-quoting"];
    let (code, out, err) = run(&args);
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("v: x → y"), "{out}");
    assert!(out.contains("2 unchanged · 1 changed"), "{out}");
}

#[test]
fn with_no_quoting_nothing_about_quotes_is_refused() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v,w\n1,\"a\"b,\"open\n2,\"\",x\n");
    let (code, out, err) = run(&[&a, &a, "--key", "id", "--no-quoting"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("2 rows match"), "{out}");
    // The quotes are part of the value, so `""` is not the empty string.
    let b = s.write("b.csv", "id,v,w\n1,\"a\"b,\"open\n2,,x\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--no-quoting"]);
    assert_eq!(code, 1, "{out}");
}

#[test]
fn a_refused_quote_names_the_no_quoting_option() {
    let s = Scratch::new();
    for text in ["id,v\n1,\"a\"b\n", "id,v\n1,\"abc\n"] {
        let a = s.write("a.csv", text);
        let (code, _, err) = run(&[&a, &a, "--key", "id"]);
        assert_eq!(code, 2, "{err}");
        assert!(err.contains("--no-quoting"), "{err}");
    }
    let (_, help, _) = run(&["--help"]);
    assert!(help.contains("--no-quoting"), "{help}");
}

#[test]
fn a_header_name_with_spaces_around_it_can_be_keyed_and_ignored() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id, updated_at\n1, 09:00\n");
    let b = s.write("b.csv", "id, updated_at\n1, 17:00\n");
    for name in ["updated_at", " updated_at"] {
        let (code, out, err) = run(&[&a, &b, "--key", "id", "--ignore", name]);
        assert_eq!(code, 0, "{name:?} {out}{err}");
        assert!(err.is_empty(), "{err}");
    }
    let c = s.write("c.csv", " id,v\n1,a\n");
    for name in ["id", " id"] {
        let (code, out, err) = run(&[&c, &c, "--key", name]);
        assert_eq!(code, 0, "{name:?} {out}{err}");
    }
}

#[test]
fn a_trimmed_column_name_is_used_only_when_it_is_not_a_guess() {
    let s = Scratch::new();
    // The exact name wins.
    let a = s.write("a.csv", "id, v,v\n1,a,b\n");
    let b = s.write("b.csv", "id, v,v\n1,A,B\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id", "--ignore", "v"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains(" v: a → A"), "{out}");
    assert!(!out.contains("b → B"), "{out}");
    // Two names trim to it and neither is exact, so neither is picked.
    let a = s.write("a.csv", "id, v,v \n1,a,b\n");
    let b = s.write("b.csv", "id, v,v \n1,A,B\n");
    let (code, out, err) = run(&[&a, &b, "--key", "id", "--ignore", "v"]);
    assert_eq!(code, 1, "{out}{err}");
    assert!(out.contains("a → A") && out.contains("b → B"), "{out}");
    assert!(err.contains("--ignore \"v\""), "{err}");
    let (code, _, err) = run(&[&a, &b, "--key", "v"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("no column \"v\""), "{err}");
}

#[test]
fn an_ignore_name_that_matches_no_column_is_warned_about() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v,new\n1,a,x\n");
    let warning = "drift: warning: --ignore \"nosuch\" does not name one column in either file, so nothing is ignored for it\n";
    for (after, want) in [(&a, 0), (&b, 1)] {
        let (code, out, err) = run(&[&a, after, "--key", "id", "--ignore", "nosuch"]);
        assert_eq!(code, want, "{out}{err}");
        assert_eq!(err, warning);
    }
    // A column in one file only is still a match.
    let (_, _, err) = run(&[&a, &b, "--key", "id", "--ignore", "new"]);
    assert!(err.is_empty(), "{err}");
    let (code, out, err) = run(&[&a, &a, "--key", "id", "--ignore", "nosuch", "--quiet"]);
    assert_eq!(code, 0);
    assert!(out.is_empty() && err.is_empty(), "{out}{err}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_stderr_that_cannot_be_written_is_not_a_crash() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,z\n");
    let full = || {
        Stdio::from(
            fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap(),
        )
    };
    let exit = |args: &[&str], stdout: Stdio| {
        Command::new(BIN)
            .args(args)
            .stdout(stdout)
            .stderr(full())
            .status()
            .unwrap()
            .code()
    };
    assert_eq!(exit(&[&a, &a, "--key", "id"], full()), Some(2));
    for args in [
        &[&a, "does-not-exist.csv", "--key", "id"][..],
        &[&a, &a],
        &[&a, &a, "--key", "nosuch"],
    ] {
        assert_eq!(exit(args, Stdio::null()), Some(2), "{args:?}");
    }
    // A warning that cannot be written leaves the answer as it was.
    for (after, want) in [(&a, 0), (&b, 1)] {
        let args = [&a, after, "--key", "id", "--ignore", "nosuch"];
        assert_eq!(exit(&args, Stdio::null()), Some(want));
    }
}

#[test]
fn values_that_differ_only_by_invisible_characters_print_differently() {
    let s = Scratch::new();
    for (x, y, shown) in [
        ("abc", "abc\u{200b}", "abc → abc\\u{200b}"),
        ("a b", "a\u{a0}b", "a b → a\\u{a0}b"),
        ("abc\u{a0}", "abc", "abc\\u{a0} → abc"),
        ("\u{202e}abc", "abc", "\\u{202e}abc → abc"),
        ("a\u{a0}b", "a\u{2009}b", "a\\u{a0}b → a\\u{2009}b"),
        // The same escape typed out on one side of the real character.
        (
            "\\u{200b}\u{200b}",
            "\u{200b}\\u{200b}",
            "\\\\u{200b}\\u{200b} → \\u{200b}\\\\u{200b}",
        ),
        // These already look different, so they are printed as they are.
        ("a\u{a0}b", "ab", "a\u{a0}b → ab"),
        ("x\u{200b}", "y", "x\u{200b} → y"),
    ] {
        let a = s.write("a.csv", &format!("id,v\n1,{x}\n"));
        let b = s.write("b.csv", &format!("id,v\n1,{y}\n"));
        let (code, out, _) = run(&[&a, &b, "--key", "id"]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains(&format!("v: {shown}\n")), "{x:?} {y:?} {out}");
    }
}

#[test]
fn keys_and_columns_that_differ_only_by_invisible_characters_are_told_apart() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,name\nab,1\n");
    let b = s.write("b.csv", "id,name\u{200b}\nab\u{200b},1\n");
    let (code, out, _) = run(&[&a, &b, "--key", "id"]);
    assert_eq!(code, 1, "{out}");
    for line in [
        "\u{2212} column name\n",
        "+ column name\\u{200b}\n",
        "\u{2212} ab\n",
        "+ ab\\u{200b}\n",
    ] {
        assert!(out.contains(line), "{line:?} {out}");
    }
    // JSON holds the strings as they are.
    let (_, json, _) = run(&[&a, &b, "--key", "id", "--json"]);
    assert!(json.contains("\"ab\u{200b}\""), "{json}");
    // And the error that lists the columns there are.
    let c = s.write("c.csv", "id\u{200b},v\n1,x\n");
    let (code, _, err) = run(&[&c, &c, "--key", "id"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("it has id\\u{200b}, v"), "{err}");
}

#[test]
fn a_space_at_either_end_is_spelled_out_when_two_would_look_alike() {
    let s = Scratch::new();
    let cases = [
        // A value, a key and a column name.
        ("id,v\n1,paid\n", "id,v\n1,paid \n", "v: paid → paid\\u{20}"),
        ("id,v\n1,x\n", "id,v\n1 ,x\n", "+ 1\\u{20}"),
        ("id,v\n1,x\n", "id, v\n1,x\n", "+ column \\u{20}v"),
    ];
    for (before, after, want) in cases {
        let a = s.write("a.csv", before);
        let b = s.write("b.csv", after);
        let (code, out, _) = run(&[&a, &b, "--key", "id", "--no-color"]);
        assert_eq!(code, 1, "{out}");
        assert!(out.contains(want), "{want:?} not in {out}");
    }

    // A real line break and a typed \n also look alike. That is no reason to
    // spell out the spaces around an unrelated key.
    let a = s.write("a.csv", "id,v\n x ,1\n\"a\nb\",1\na\\nb,1\n");
    let b = s.write("b.csv", "id,v\n x ,2\n\"a\nb\",2\na\\nb,2\n");
    let (_, out, _) = run(&[&a, &b, "--key", "id", "--no-color"]);
    assert!(out.contains("\n   x \n"), "{out}");
}

#[test]
fn output_that_is_not_a_terminal_has_no_colour_codes() {
    let s = Scratch::new();
    let a = s.write("a.csv", "id,v\n1,a\n");
    let b = s.write("b.csv", "id,v\n1,z\n");
    // Without `run`, which sets NO_COLOR.
    let out = Command::new(BIN)
        .args([&a, &b, "--key", "id"])
        .env_remove("NO_COLOR")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let out = String::from_utf8(out.stdout).unwrap();
    assert!(!out.contains('\x1b'), "{out:?}");
}

#[test]
fn a_file_that_is_not_utf8_says_where() {
    let s = Scratch::new();
    let good = s.write("good.csv", "id,v\n1,a\n");
    let bad = s.write("bad.csv", "");
    // Latin-1, then the same with old Mac line breaks, then UTF-16.
    let cases: [(&[u8], &str); 3] = [
        (b"id,v\r\n1,a\r\n2,Jos\xe9\r\n", "line 3: not valid UTF-8"),
        (b"id,v\r1,a\r2,Jos\xe9\r", "line 3: not valid UTF-8"),
        (b"\xff\xfei\x00d\x00\n\x00", "UTF-16"),
    ];
    for (bytes, want) in cases {
        fs::write(&bad, bytes).unwrap();
        let (code, _, err) = run(&[&good, &bad, "--key", "id"]);
        assert_eq!(code, 2, "{err}");
        assert!(err.contains("bad.csv") && err.contains(want), "{err}");
    }
}

#[test]
fn help_does_not_promise_that_exit_zero_means_identical() {
    let (code, out, _) = run(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("0  no differences found"), "{out}");
}
