//! `--max-memory` must give the same answer as comparing in memory.
//!
//! Random pairs of files are run both ways and standard output, standard error
//! and the exit code are compared byte for byte. The limits are tiny on purpose:
//! at 1 byte every row is its own sorted run and only two runs are merged at a
//! time, so every part of the sort and merge is used on a few rows.
//! `scripts/compare_modes.py` does the same with far more and larger pairs.

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_drift");

/// A directory for one test, with an empty one inside for drift's temporary
/// files. Removed when it drops.
struct Folder {
    dir: PathBuf,
}

impl Folder {
    fn new() -> Folder {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("drift-ext-{}-{n}", std::process::id()));
        fs::create_dir_all(dir.join("temp")).unwrap();
        Folder { dir }
    }

    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().to_string()
    }

    fn write(&self, name: &str, contents: &[u8]) -> String {
        fs::write(self.dir.join(name), contents).unwrap();
        self.path(name)
    }

    fn temp_is_empty(&self) -> bool {
        fs::read_dir(self.dir.join("temp"))
            .unwrap()
            .next()
            .is_none()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn run<S: AsRef<OsStr>>(args: &[S]) -> Output {
    Command::new(BIN).args(args).output().unwrap()
}

/// Run both ways and require the same result. Returns the in-memory one.
fn same(folder: &Folder, args: &[&str], limit: &str) -> Output {
    let expected = run(args);
    let temp = folder.path("temp");
    let mut bounded = args.to_vec();
    bounded.extend(["--max-memory", limit, "--temp-dir", &temp]);
    let got = run(&bounded);
    let show = |o: &Output| {
        format!(
            "{:?}\n{}{}",
            o.status.code(),
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    };
    let input = || {
        let read =
            |i: usize| String::from_utf8_lossy(&fs::read(args[i]).unwrap_or_default()).into_owned();
        format!("first:\n{:?}\nsecond:\n{:?}", read(0), read(1))
    };
    assert_eq!(
        show(&got),
        show(&expected),
        "{args:?} with --max-memory {limit}\n{}",
        input()
    );
    assert!(folder.temp_is_empty(), "temporary files left behind");
    expected
}

/// xorshift64*, so the cases are reproducible without a dependency.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        (x.wrapping_mul(0x2545_F491_4F6C_DD1D) % n as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

const VALUES: [&str; 16] = [
    "",
    "a",
    "b",
    "ab",
    "1",
    "1.0",
    "NaN",
    "x,y",
    "say \"hi\"",
    "line\nbreak",
    "é",
    "漢字",
    "a · b",
    "\0",
    "a\0",
    "\u{1}",
];

fn quoted(value: &str) -> String {
    if value.contains(&[',', '"', '\n', '\r'][..]) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// A file of `rows` rows whose keys repeat often, with short and long rows and
/// the odd blank line.
fn table(rng: &mut Rng, header: &[&str], rows: usize) -> Vec<u8> {
    let ending = rng.pick(&["\n", "\n", "\r\n", "\r"]);
    let mut lines = vec![header.join(",")];
    for _ in 0..rows {
        let mut fields: Vec<String> = header
            .iter()
            .map(|&column| match column {
                "id" if rng.below(4) > 0 => rng.below(rows.max(1)).to_string(),
                _ => quoted(rng.pick(&VALUES)),
            })
            .collect();
        if rng.below(20) == 0 {
            fields.truncate(1);
        }
        let line = fields.join(",");
        lines.push(if line.is_empty() { "\"\"".into() } else { line });
        if rng.below(30) == 0 {
            lines.push(String::new());
        }
    }
    let mut text = lines.join(ending);
    if rng.below(5) > 0 {
        text.push_str(ending);
    }
    if rng.below(10) == 0 {
        text.insert(0, '\u{feff}');
    }
    text.into_bytes()
}

#[test]
fn random_pairs_give_the_same_bytes_in_both_modes() {
    let folder = Folder::new();
    let mut rng = Rng(0x0d17_f00d);
    let (mut differed, mut repeated) = (0, 0);
    for case in 0..80 {
        let columns = ["id", "v", "w"];
        let second_columns: &[&str] = match rng.below(8) {
            0 => &["id", "w", "v"],
            1 => &["id", "v", "new"],
            _ => &columns,
        };
        let rows = if case % 20 == 0 { 400 } else { rng.below(30) };
        let first = table(&mut rng, &columns, rows);
        let a = folder.write("a.csv", &first);
        // Half the time the second file is the first with a few rows changed,
        // so that unchanged rows are common.
        let b = if rng.below(2) == 0 && second_columns == columns {
            let mut copy = first.clone();
            copy.extend_from_slice(&table(&mut rng, &columns, 4));
            folder.write("b.csv", &copy)
        } else {
            let rows = rng.below(rows + 5);
            folder.write("b.csv", &table(&mut rng, second_columns, rows))
        };

        let mut options = vec![a.as_str(), b.as_str(), "--key"];
        options.push(if rng.below(4) == 0 { "id,v" } else { "id" });
        if rng.below(6) == 0 {
            options.extend(["--ignore", "w"]);
        }
        if rng.below(6) == 0 {
            options.extend(["--epsilon", "0.5"]);
        }
        let limit = ["1", "200", "5k", "2M"][case % 4];
        for mode in [&["--no-color"][..], &["--json"], &["--json", "--summary"]] {
            let mut args = options.clone();
            args.extend_from_slice(mode);
            let out = same(&folder, &args, limit);
            if mode == ["--json", "--summary"] {
                differed += usize::from(out.status.code() == Some(1));
                let text = String::from_utf8_lossy(&out.stdout);
                repeated += usize::from(!text.contains("\"duplicateKeys\": 0"));
            }
        }
    }
    // The cases must reach the paths they are here for.
    assert!(differed > 20, "{differed}");
    assert!(repeated > 20, "{repeated}");
}

#[test]
fn errors_are_the_same_in_both_modes() {
    let folder = Folder::new();
    let good = folder.write("good.csv", b"id,v\n1,a\n");
    let empty = folder.write("empty.csv", b"");
    let blank = folder.write("blank.csv", b"\n\n");
    let quote = folder.write("quote.csv", b"id,v\n1,\"never closed\n");
    let binary = folder.write("binary.csv", b"id,v\n1,\xff\n");
    let cut = folder.write("cut.csv", b"id,v\n1,\xc3");
    let other = folder.write("other.csv", b"name\nx\n");
    let missing = folder.path("missing.csv");
    let directory = folder.path("temp");

    let bad = [
        &empty, &blank, &quote, &binary, &cut, &other, &missing, &directory,
    ];
    for first in bad.iter().copied().chain([&good]) {
        for second in bad.iter().copied().chain([&good]) {
            let args = [first.as_str(), second.as_str(), "--key", "id"];
            // The directory case reads nothing, so there is no input to show.
            let expected = run(&args);
            let temp = folder.path("temp");
            let got = run(&[&args[..], &["--max-memory", "1", "--temp-dir", &temp]].concat());
            assert_eq!(got.status.code(), expected.status.code(), "{args:?}");
            assert_eq!(
                String::from_utf8_lossy(&got.stderr),
                String::from_utf8_lossy(&expected.stderr),
                "{args:?}"
            );
            assert_eq!(got.stdout, expected.stdout, "{args:?}");
            assert!(folder.temp_is_empty());
        }
    }
}

#[test]
fn a_row_larger_than_the_limit_allows_is_refused() {
    let folder = Folder::new();
    let big = format!("id,v\n1,{}\n", "x".repeat(200_000));
    let a = folder.write("a.csv", big.as_bytes());
    let temp = folder.path("temp");
    let args = [&a, &a, "--key", "id", "--temp-dir", &temp, "--max-memory"];

    let out = run(&[&args[..], &["1M"]].concat());
    let message = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{message}");
    assert!(
        message.contains("larger than the memory limit"),
        "{message}"
    );
    assert!(folder.temp_is_empty());

    // The largest row is a sixteenth of the limit, so a larger limit takes it.
    let out = run(&[&args[..], &["8M"]].concat());
    assert_eq!(out.status.code(), Some(0));
}

#[test]
fn a_temporary_directory_that_cannot_be_used_is_an_error() {
    let folder = Folder::new();
    let a = folder.write("a.csv", b"id\n1\n");
    let nowhere = folder.path("no/such/directory");
    let out = run(&[
        a.as_str(),
        a.as_str(),
        "--key",
        "id",
        "--max-memory",
        "1M",
        "--temp-dir",
        &nowhere,
    ]);
    let message = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{message}");
    assert!(message.contains("temporary file in"), "{message}");
    assert!(out.stdout.is_empty());
}

#[test]
fn options_that_make_no_sense_are_refused() {
    let folder = Folder::new();
    let a = folder.write("a.csv", b"id\n1\n");
    for size in ["0", "", "M", "-1", "1.5G", "10T", "99999999999999999999G"] {
        let out = run(&[a.as_str(), a.as_str(), "--key", "id", "--max-memory", size]);
        let message = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{size}");
        assert!(
            message.contains("--max-memory wants a size"),
            "{size}: {message}"
        );
    }
    let out = run(&[a.as_str(), a.as_str(), "--key", "id", "--temp-dir", "."]);
    assert_eq!(out.status.code(), Some(2));
}

/// `/dev/full` fails every write with "no space left on device".
#[cfg(target_os = "linux")]
#[test]
fn a_report_that_cannot_be_written_is_an_error_in_both_modes() {
    let folder = Folder::new();
    let a = folder.write("a.csv", b"id,v\n1,a\n");
    let b = folder.write("b.csv", b"id,v\n1,b\n");
    let temp = folder.path("temp");
    for mode in [&["--json"][..], &["--no-color"], &["--summary"]] {
        for bounded in [false, true] {
            let mut command = Command::new(BIN);
            command.args([&a, &b, "--key", "id"]).args(mode);
            if bounded {
                command.args(["--max-memory", "1M", "--temp-dir", &temp]);
            }
            let full = fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap();
            let out = command.stdout(full).output().unwrap();
            let message = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{mode:?} {message}");
            assert!(message.contains("writing the report"), "{message}");
        }
    }
}

/// Kill drift while it holds sorted runs. Nothing may be left on disk.
///
/// The second file is a named pipe. drift sorts the first file, then waits on
/// the pipe, so the moment it opens the pipe is known without any timing.
#[cfg(unix)]
#[test]
fn a_killed_run_leaves_no_files_behind() {
    let folder = Folder::new();
    let rows: String = (0..2000).map(|i| format!("{i},{i}\n")).collect();
    let a = folder.write("a.csv", format!("id,v\n{rows}").as_bytes());
    let pipe = folder.path("pipe");
    assert!(Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());

    let temp = folder.path("temp");
    let mut child = Command::new(BIN)
        .args([
            &a,
            &pipe,
            "--key",
            "id",
            "--max-memory",
            "4k",
            "--temp-dir",
            &temp,
        ])
        .spawn()
        .unwrap();
    // Returns once drift has opened the other end.
    let writer = fs::OpenOptions::new().write(true).open(&pipe).unwrap();

    if cfg!(target_os = "linux") {
        // The runs are there: open files whose names are already gone.
        let open = fs::read_dir(format!("/proc/{}/fd", child.id())).unwrap();
        let held = open
            .filter_map(|fd| fs::read_link(fd.ok()?.path()).ok())
            .filter(|target| target.starts_with(&temp))
            .count();
        assert!(held > 0, "drift held no temporary file");
    }
    assert!(folder.temp_is_empty());
    child.kill().unwrap();
    child.wait().unwrap();
    drop(writer);
    assert!(folder.temp_is_empty());
}
