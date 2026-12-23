//! drift: diff two tabular datasets.

mod csv;
mod diff;
mod external;
mod json;

use diff::{Change, Key, List, Report};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
drift: diff two tabular datasets

usage:
  drift <before.csv> <after.csv> --key <column> [options]

options:
  -k, --key <columns>  column(s) that identify a row, comma-separated (required)
  -i, --ignore <cols>  columns to leave out of the comparison, comma-separated
  -e, --epsilon <n>    treat numbers within n of each other as unchanged
  -d, --delimiter <c>  field separator; a single character, or the word tab
                       (also \\t) for a tab. defaults to a comma
      --max-memory <n> sort on disk and use about this much memory: 500M, 2G
      --temp-dir <dir> where --max-memory puts its temporary files
      --summary        print only the counts, not the per-field detail
      --json           write the report as JSON instead of for a person
      --quiet          print nothing; use the exit code
      --no-color       plain output
  -h, --help           this
  -V, --version        version

exit codes:
  0  identical      1  differences found      2  could not run

Rows are matched on the key, not by position, so a row that only moved is
unchanged. Comparing exit code 1 is how a pipeline asks \"did this data move\".

--epsilon compares numerically where both sides are numbers, so a pipeline that
rewrites 0.1000001 as 0.1000002 stops reporting every row as changed. Text is
still compared exactly: a value that does not parse is never waved through.
";

struct Args {
    before: String,
    after: String,
    keys: Vec<String>,
    ignore: Vec<String>,
    quiet: bool,
    color: bool,
    json: bool,
    summary: bool,
    delimiter: char,
    tol: diff::Tolerance,
    max_memory: Option<usize>,
    temp_dir: Option<PathBuf>,
}

/// Resolve a `--delimiter` argument to a single character.
///
/// A literal tab is awkward to type at a shell, so the word `tab` and the
/// two-character spelling `\t` both mean one. Anything else must be exactly one
/// character; a longer string is rejected rather than having its first
/// character used, which would silently ignore the rest.
fn parse_delimiter(raw: &str) -> Result<char, String> {
    match raw {
        "tab" | "\\t" => Ok('\t'),
        _ => {
            let mut chars = raw.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Ok(c),
                (None, _) => Err("--delimiter needs a character".into()),
                _ => Err(format!(
                    "--delimiter wants a single character, got {raw:?}; use the word tab for a tab"
                )),
            }
        }
    }
}

/// Read a `--max-memory` value: bytes, or a number of K, M or G (1024s).
fn parse_size(raw: &str) -> Result<usize, String> {
    let (digits, unit) = match raw.char_indices().last() {
        Some((i, 'k' | 'K')) => (&raw[..i], 1 << 10),
        Some((i, 'm' | 'M')) => (&raw[..i], 1 << 20),
        Some((i, 'g' | 'G')) => (&raw[..i], 1 << 30),
        _ => (raw, 1),
    };
    digits
        .parse::<usize>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .filter(|&n| n > 0)
        .ok_or_else(|| format!("--max-memory wants a size like 500M or 2G, got {raw:?}"))
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut positional = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    let mut ignore: Vec<String> = Vec::new();
    let mut epsilon: Option<f64> = None;
    let mut quiet = false;
    // Colour off when the output is redirected: escape codes in a file someone
    // then diffs are noise. There is no isatty in std, so honour NO_COLOR and
    // let --no-color cover the rest.
    let mut color = std::env::var_os("NO_COLOR").is_none();
    let mut json = false;
    let mut summary = false;
    let mut delimiter = ',';
    let mut max_memory = None;
    let mut temp_dir = None;

    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("drift {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--quiet" => quiet = true,
            "--no-color" => color = false,
            "--json" => json = true,
            "--summary" => summary = true,
            "--max-memory" => {
                let raw = it.next().ok_or("--max-memory needs a size")?;
                max_memory = Some(parse_size(&raw)?);
            }
            "--temp-dir" => {
                let raw = it.next().ok_or("--temp-dir needs a directory")?;
                temp_dir = Some(PathBuf::from(raw));
            }
            "-d" | "--delimiter" => {
                let raw = it.next().ok_or("--delimiter needs a character")?;
                delimiter = parse_delimiter(&raw)?;
            }
            "-k" | "--key" => {
                let raw = it.next().ok_or("--key needs a column name")?;
                keys.extend(split_columns(&raw));
            }
            "-i" | "--ignore" => {
                let raw = it.next().ok_or("--ignore needs a column name")?;
                ignore.extend(split_columns(&raw));
            }
            "-e" | "--epsilon" => {
                let raw = it.next().ok_or("--epsilon needs a number")?;
                let v: f64 = raw
                    .parse()
                    .map_err(|_| format!("--epsilon wants a number, got {raw:?}"))?;
                if !v.is_finite() || v < 0.0 {
                    return Err(format!("--epsilon must be zero or more, got {raw}"));
                }
                epsilon = Some(v);
            }
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(format!("unknown option {s}"));
            }
            s => positional.push(s.to_string()),
        }
    }

    if positional.len() != 2 {
        return Err(format!(
            "expected two files, got {}\n\n{USAGE}",
            positional.len()
        ));
    }
    if keys.is_empty() {
        return Err("--key is required: drift needs to know what identifies a row".into());
    }
    // A key column that is also ignored would be compared as identity and not
    // as a field, which is not wrong so much as a sign the command says
    // something its author did not mean.
    if let Some(k) = keys.iter().find(|k| ignore.contains(k)) {
        return Err(format!(
            "{k:?} is both a key and ignored; a key is never compared anyway"
        ));
    }

    if temp_dir.is_some() && max_memory.is_none() {
        return Err("--temp-dir only applies with --max-memory".into());
    }

    Ok(Some(Args {
        before: positional[0].clone(),
        after: positional[1].clone(),
        keys,
        ignore,
        quiet,
        color,
        json,
        summary,
        delimiter,
        tol: match epsilon {
            Some(e) => diff::Tolerance::Absolute(e),
            None => diff::Tolerance::Exact,
        },
        max_memory,
        temp_dir,
    }))
}

fn read(path: &str, delimiter: char) -> Result<csv::Table, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    csv::parse_with(&text, delimiter).map_err(|e| format!("{path}: {e}"))
}

/// Split a comma-separated column list, dropping blanks so `--key id,` and a
/// stray double comma are not silently turned into an empty column name.
fn split_columns(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(None) => return ExitCode::SUCCESS,
        Ok(Some(a)) => a,
        Err(e) => {
            eprintln!("drift: {e}");
            return ExitCode::from(2);
        }
    };

    match run(&args) {
        Ok(true) => ExitCode::from(1),
        Ok(false) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("drift: {e}");
            ExitCode::from(2)
        }
    }
}

/// Compare the two files and write the report. True if they differ.
fn run(args: &Args) -> Result<bool, String> {
    let Some(max_memory) = args.max_memory else {
        let (before, after) = match (
            read(&args.before, args.delimiter),
            read(&args.after, args.delimiter),
        ) {
            (Ok(b), Ok(a)) => (b, a),
            (Err(e), _) | (_, Err(e)) => return Err(e),
        };
        let report = diff::compare(&before, &after, &args.keys, &args.ignore, args.tol)?;
        return emit(args, &report);
    };

    let options = external::Options {
        max_memory,
        temp_dir: args.temp_dir.clone().unwrap_or_else(std::env::temp_dir),
        // Only the full JSON report lists everything.
        keep: match (args.json, args.summary, args.quiet) {
            (true, false, _) => usize::MAX,
            (false, false, false) => SHOWN,
            _ => 0,
        },
    };
    let report = external::compare(
        &args.before,
        &args.after,
        args.delimiter,
        &args.keys,
        &args.ignore,
        args.tol,
        &options,
    )?;
    emit(args, &report)
}

/// Write the report in the form the options ask for.
fn emit<K: List<Key>, C: List<Change>>(args: &Args, report: &Report<K, C>) -> Result<bool, String> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    let written = if args.json {
        // --json wins over --quiet: a caller asking for the report in a form a
        // script can read has said what they want, and silence is not it.
        // --summary narrows that report to the counts object.
        if args.summary {
            out.write_all(json::summary(report).as_bytes())
        } else {
            json::write_report(&mut out, report, &args.keys)
        }
    } else if args.quiet {
        Ok(())
    } else if args.summary {
        print_summary(&mut out, report, args.color)
    } else {
        print(&mut out, report, args.color)
    };
    written
        .and_then(|()| out.flush())
        .map_err(|e| format!("writing the report: {e}"))?;
    Ok(report.any())
}

struct Paint(bool);

impl Paint {
    fn red(&self, s: &str) -> String {
        self.wrap("31", s)
    }
    fn green(&self, s: &str) -> String {
        self.wrap("32", s)
    }
    fn yellow(&self, s: &str) -> String {
        self.wrap("33", s)
    }
    fn dim(&self, s: &str) -> String {
        self.wrap("2", s)
    }
    fn wrap(&self, code: &str, s: &str) -> String {
        if self.0 {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
}

/// Print only the counts, for scripting and files too large to want the detail.
///
/// Same facts as the footer of the full output, plus the schema and duplicate
/// counts, and nothing per-row. The exit code is unchanged, so this is a
/// narrower view of the same answer rather than a different one.
fn print_summary<K: List<Key>, C: List<Change>>(
    out: &mut impl Write,
    r: &Report<K, C>,
    color: bool,
) -> io::Result<()> {
    let c = Paint(color);
    writeln!(
        out,
        "columns · {} added · {} removed",
        r.added_columns.len(),
        r.removed_columns.len()
    )?;
    writeln!(
        out,
        "rows · {} added · {} removed · {} changed · {} unchanged",
        r.added_rows.len(),
        r.removed_rows.len(),
        r.changed.len(),
        r.unchanged
    )?;
    if !r.duplicate_keys.is_empty() {
        // Never hidden, same as the full output: with a repeated key the
        // comparison used one row each, and the reader has to know.
        writeln!(
            out,
            "{}",
            c.yellow(&format!(
                "warning · {} duplicate key(s); comparison used one row each",
                r.duplicate_keys.len()
            ))
        )?;
    }
    Ok(())
}

/// How many individual rows to name before summarising the rest.
const SHOWN: usize = 20;

fn print<K: List<Key>, C: List<Change>>(
    out: &mut impl Write,
    r: &Report<K, C>,
    color: bool,
) -> io::Result<()> {
    let c = Paint(color);

    if !r.any() {
        // Nothing moved, but duplicate keys are still a warning the reader
        // needs: the comparison quietly used one row per key, and README
        // promises that is never hidden. Fall through to print it rather than
        // returning here; otherwise say there are no differences and stop.
        if r.duplicate_keys.is_empty() {
            writeln!(
                out,
                "{}",
                c.dim(&format!(
                    "no differences · {} {}",
                    r.unchanged,
                    if r.unchanged == 1 {
                        "row matches"
                    } else {
                        "rows match"
                    }
                ))
            )?;
            return Ok(());
        }
    }

    if !r.added_columns.is_empty() || !r.removed_columns.is_empty() || r.reordered {
        writeln!(out, "schema")?;
        for col in &r.removed_columns {
            writeln!(out, "  {} column {col}", c.red("−"))?;
        }
        for col in &r.added_columns {
            writeln!(out, "  {} column {col}", c.green("+"))?;
        }
        if r.reordered {
            writeln!(out, "  {} columns reordered", c.yellow("~"))?;
        }
        writeln!(out)?;
    }

    if !r.changed.is_empty() {
        writeln!(out, "changed · {}", r.changed.len())?;
        r.changed.each(SHOWN, &mut |ch| {
            writeln!(out, "  {}", c.yellow(&diff::show_key(&ch.key)))?;
            for (col, b, a) in &ch.fields {
                writeln!(out, "    {col}: {} → {}", c.red(b), c.green(a))?;
            }
            Ok(())
        })?;
        if r.changed.len() > SHOWN {
            // Never silently truncate: a diff that hides rows without saying so
            // reads as a complete answer and is not one.
            writeln!(
                out,
                "  {}",
                c.dim(&format!("… and {} more", r.changed.len() - SHOWN))
            )?;
        }
        writeln!(out)?;
    }

    for (label, keys, mark) in [
        ("removed", &r.removed_rows, c.red("−")),
        ("added", &r.added_rows, c.green("+")),
    ] {
        if keys.is_empty() {
            continue;
        }
        writeln!(out, "{label} · {}", keys.len())?;
        keys.each(SHOWN, &mut |k| {
            writeln!(out, "  {mark} {}", diff::show_key(k))
        })?;
        if keys.len() > SHOWN {
            writeln!(
                out,
                "  {}",
                c.dim(&format!("… and {} more", keys.len() - SHOWN))
            )?;
        }
        writeln!(out)?;
    }

    if !r.duplicate_keys.is_empty() {
        writeln!(
            out,
            "{}",
            c.yellow(&format!(
                "warning · {} duplicate key(s); comparison used one row each",
                r.duplicate_keys.len()
            ))
        )?;
        r.duplicate_keys
            .each(SHOWN, &mut |k| writeln!(out, "  {}", diff::show_key(k)))?;
        writeln!(out)?;
    }

    writeln!(
        out,
        "{}",
        c.dim(&format!(
            "{} unchanged · {} changed · {} added · {} removed",
            r.unchanged,
            r.changed.len(),
            r.added_rows.len(),
            r.removed_rows.len()
        ))
    )?;
    Ok(())
}
