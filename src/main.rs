//! drift: diff two tabular datasets.

mod csv;
mod diff;
mod json;

use std::ffi::OsString;
use std::io::{ErrorKind, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;

/// Write a line to stderr. `eprintln!` panics when stderr cannot be written,
/// so this ignores that: the exit code is the answer either way.
fn complain(text: std::fmt::Arguments) {
    let _ = writeln!(std::io::stderr(), "drift: {text}");
}

/// Write to stdout without the panic `println!` raises when the reader has gone
/// away, as under `| head`. The exit code still says whether the data moved.
/// Any other failure, such as a full disk, is exit 2.
fn emit(text: std::fmt::Arguments) {
    if let Err(e) = std::io::stdout().write_fmt(text) {
        if e.kind() != ErrorKind::BrokenPipe {
            complain(format_args!("cannot write output: {e}"));
            std::process::exit(2);
        }
    }
}

macro_rules! out {
    () => {
        emit(format_args!("\n"))
    };
    ($($arg:tt)*) => {
        emit(format_args!("{}\n", format_args!($($arg)*)))
    };
}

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
      --no-quoting     treat the quote character as an ordinary character,
                       for raw TSV exports
      --summary        print only the counts, not the per-field detail
      --json           write the report as JSON instead of for a person
      --quiet          print nothing; use the exit code
      --no-color       no colour; output that is not a terminal has none
  -h, --help           this
  -V, --version        version

exit codes:
  0  no differences found   1  differences found   2  could not run

Rows are matched on the key, not by position, so a row that only moved is
unchanged. Comparing exit code 1 is how a pipeline asks \"did this data move\".

--epsilon compares numerically where both sides are numbers, so a pipeline that
rewrites 0.1000001 as 0.1000002 stops reporting every row as changed. Text is
still compared exactly: a value that does not parse is never waved through.
";

struct Args {
    before: OsString,
    after: OsString,
    keys: Vec<String>,
    ignore: Vec<String>,
    quiet: bool,
    color: bool,
    json: bool,
    summary: bool,
    delimiter: char,
    quoting: bool,
    tol: diff::Tolerance,
}

/// Resolve a `--delimiter` argument to a single character.
///
/// A literal tab is awkward to type at a shell, so the word `tab` and the
/// two-character spelling `\t` both mean one. Anything else must be exactly one
/// character; a longer string is rejected rather than having its first
/// character used, which would silently ignore the rest.
fn parse_delimiter(raw: &str) -> Result<char, String> {
    match raw {
        "\"" | "\n" | "\r" => Err(format!("--delimiter cannot be {raw:?}")),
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

/// The value that follows an option, which has to be text.
fn value(next: Option<OsString>, missing: &str) -> Result<String, String> {
    next.ok_or(missing)?
        .into_string()
        .map_err(|v| format!("{v:?} is not valid UTF-8"))
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut positional = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    let mut ignore: Vec<String> = Vec::new();
    let mut epsilon: Option<String> = None;
    let mut quiet = false;
    // Colour off when the output is redirected: escape codes in a file someone
    // then diffs are noise.
    let mut color = std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal();
    let mut json = false;
    let mut summary = false;
    let mut delimiter = ',';
    let mut quoting = true;

    // `args_os`, because `args` panics on a file name that is not UTF-8.
    let mut it = std::env::args_os().skip(1);
    while let Some(raw_arg) = it.next() {
        let a = raw_arg.to_string_lossy();
        match a.as_ref() {
            "-h" | "--help" => {
                emit(format_args!("{USAGE}"));
                return Ok(None);
            }
            "-V" | "--version" => {
                out!("drift {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--quiet" => quiet = true,
            "--no-color" => color = false,
            "--json" => json = true,
            "--summary" => summary = true,
            "--no-quoting" => quoting = false,
            "-d" | "--delimiter" => {
                let raw = value(it.next(), "--delimiter needs a character")?;
                delimiter = parse_delimiter(&raw)?;
            }
            "-k" | "--key" => {
                let raw = value(it.next(), "--key needs a column name")?;
                keys.extend(split_columns(&raw));
            }
            "-i" | "--ignore" => {
                let raw = value(it.next(), "--ignore needs a column name")?;
                ignore.extend(split_columns(&raw));
            }
            "-e" | "--epsilon" => {
                let raw = value(it.next(), "--epsilon needs a number")?;
                let v: f64 = raw
                    .parse()
                    .map_err(|_| format!("--epsilon wants a number, got {raw:?}"))?;
                if !v.is_finite() || v < 0.0 {
                    return Err(format!("--epsilon must be zero or more, got {raw}"));
                }
                if diff::Decimal::parse(&raw).is_none() {
                    return Err(format!("--epsilon wants a number, got {raw:?}"));
                }
                epsilon = Some(raw);
            }
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(format!("unknown option {}", diff::printable(s)));
            }
            _ => positional.push(raw_arg.clone()),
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
        quoting,
        tol: match epsilon {
            Some(e) => diff::Tolerance::Absolute(e),
            None => diff::Tolerance::Exact,
        },
    }))
}

fn read(path: &OsString, delimiter: char, quoting: bool) -> Result<csv::Table, String> {
    let path = Path::new(path);
    let name = diff::printable(&path.display().to_string());
    let bytes = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|e| {
        let valid = e.utf8_error().valid_up_to();
        format!("{name}: {}", not_utf8(e.as_bytes(), valid))
    })?;
    csv::parse_with(&text, delimiter, quoting).map_err(|e| format!("{name}: {e}"))
}

/// What to say about a file that is not UTF-8, given how much of it was.
fn not_utf8(bytes: &[u8], valid: usize) -> String {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        return "the file is UTF-16; save it as UTF-8".into();
    }
    // Lines end at \n, or at a \r with no \n after it, as in the CSV reader.
    let line = 1
        + (0..valid)
            .filter(|&i| {
                bytes[i] == b'\n' || (bytes[i] == b'\r' && bytes.get(i + 1) != Some(&b'\n'))
            })
            .count();
    format!("line {line}: not valid UTF-8; save the file as UTF-8")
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
            complain(format_args!("{e}"));
            return ExitCode::from(2);
        }
    };

    let (before, after) = match (
        read(&args.before, args.delimiter, args.quoting),
        read(&args.after, args.delimiter, args.quoting),
    ) {
        (Ok(b), Ok(a)) => (b, a),
        (Err(e), _) | (_, Err(e)) => {
            complain(format_args!("{e}"));
            return ExitCode::from(2);
        }
    };

    let report = match diff::compare(&before, &after, &args.keys, &args.ignore, args.tol) {
        Ok(r) => r,
        Err(e) => {
            complain(format_args!("{e}"));
            return ExitCode::from(2);
        }
    };

    if !args.quiet {
        for name in &args.ignore {
            if [&before, &after]
                .iter()
                .all(|t| diff::named(t, name).is_none())
            {
                complain(format_args!(
                    "warning: --ignore {name:?} does not name one column in either file, so nothing is ignored for it"
                ));
            }
        }
    }

    if args.json {
        // --json wins over --quiet: a caller asking for the report in a form a
        // script can read has said what they want, and silence is not it.
        // --summary narrows that report to the counts object.
        if args.summary {
            emit(format_args!("{}", json::summary(&report)));
        } else {
            emit(format_args!("{}", json::report(&report, &args.keys)));
        }
    } else if !args.quiet {
        if args.summary {
            print_summary(&report, args.color);
        } else {
            print(&report, args.color);
        }
    }

    if report.any() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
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
fn print_summary(r: &diff::Report, color: bool) {
    let c = Paint(color);
    out!(
        "columns · {} added · {} removed",
        r.added_columns.len(),
        r.removed_columns.len()
    );
    // Order alone makes the exit code 1, so the counts must not look clean.
    if r.reordered {
        out!("columns reordered");
    }
    out!(
        "rows · {} added · {} removed · {} changed · {} unchanged",
        r.added_rows.len(),
        r.removed_rows.len(),
        r.changed.len(),
        r.unchanged
    );
    if !r.duplicate_keys.is_empty() {
        // Never hidden, same as the full output: with a repeated key the
        // comparison used one row each, and the reader has to know.
        out!(
            "{}",
            c.yellow(&format!(
                "warning · {} duplicate key(s); comparison used one row each",
                r.duplicate_keys.len()
            ))
        );
    }
}

/// How many individual rows to name before summarising the rest.
const SHOWN: usize = 20;

fn print(r: &diff::Report, color: bool) {
    let c = Paint(color);

    if !r.any() {
        // Nothing moved, but duplicate keys are still a warning the reader
        // needs: the comparison quietly used one row per key, and README
        // promises that is never hidden. Fall through to print it rather than
        // returning here; otherwise say there are no differences and stop.
        if r.duplicate_keys.is_empty() {
            out!(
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
            );
            return;
        }
    }

    // Invisible characters are spelled out, and typed backslashes doubled, in
    // every key, or every column name, when two of those listed would otherwise
    // look the same. One rule per list, so that a doubled name cannot then match
    // a third one.
    let listed: Vec<&Vec<String>> = r
        .changed
        .iter()
        .take(SHOWN)
        .map(|ch| &ch.key)
        .chain(r.removed_rows.iter().take(SHOWN))
        .chain(r.added_rows.iter().take(SHOWN))
        .chain(r.duplicate_keys.iter().take(SHOWN))
        .collect();
    let key_style = diff::style_for(listed.iter().map(|k| diff::show_key(k)));
    // Keys of several columns can also match because a value holds the " · "
    // that joins them, or differ only by spaces at the ends of a part. Then every
    // part is quoted.
    let mut seen = std::collections::HashMap::new();
    let mut trimmed = std::collections::HashMap::new();
    let quote_keys = listed.iter().any(|&k| {
        let shown = diff::shown_name(&diff::show_key(k), key_style);
        let bare: Vec<&str> = k.iter().map(|p| p.trim_matches(' ')).collect();
        seen.insert(shown, k).is_some_and(|other| other != k)
            || k.len() > 1 && trimmed.insert(bare, k).is_some_and(|other| other != k)
    });
    let col_style = diff::style_for(
        r.removed_columns
            .iter()
            .chain(&r.added_columns)
            .chain(
                r.changed
                    .iter()
                    .take(SHOWN)
                    .flat_map(|ch| ch.fields.iter().map(|f| &f.0)),
            )
            .cloned(),
    );
    let shown_key = |k: &[String]| {
        if quote_keys {
            diff::quoted_key(k, key_style)
        } else {
            diff::shown_name(&diff::show_key(k), key_style)
        }
    };
    let shown_col = |s: &str| diff::shown_name(s, col_style);

    if !r.added_columns.is_empty() || !r.removed_columns.is_empty() || r.reordered {
        out!("schema");
        for col in &r.removed_columns {
            out!("  {} column {}", c.red("−"), shown_col(col));
        }
        for col in &r.added_columns {
            out!("  {} column {}", c.green("+"), shown_col(col));
        }
        if r.reordered {
            out!("  {} columns reordered", c.yellow("~"));
        }
        out!();
    }

    if !r.changed.is_empty() {
        out!("changed · {}", r.changed.len());
        for ch in r.changed.iter().take(SHOWN) {
            out!("  {}", c.yellow(&shown_key(&ch.key)));
            for (col, b, a) in &ch.fields {
                // The two sides must not look the same, as a real line break
                // and a typed \n would, or two values apart only by a
                // zero-width space.
                let style = diff::style_for([b, a].into_iter().cloned());
                let (before, after) = (diff::shown_name(b, style), diff::shown_name(a, style));
                out!(
                    "    {}: {} → {}",
                    shown_col(col),
                    c.red(&before),
                    c.green(&after)
                );
            }
        }
        if r.changed.len() > SHOWN {
            // Never silently truncate: a diff that hides rows without saying so
            // reads as a complete answer and is not one.
            out!(
                "  {}",
                c.dim(&format!("… and {} more", r.changed.len() - SHOWN))
            );
        }
        out!();
    }

    for (label, keys, mark) in [
        ("removed", &r.removed_rows, c.red("−")),
        ("added", &r.added_rows, c.green("+")),
    ] {
        if keys.is_empty() {
            continue;
        }
        out!("{label} · {}", keys.len());
        for k in keys.iter().take(SHOWN) {
            out!("  {mark} {}", shown_key(k));
        }
        if keys.len() > SHOWN {
            out!("  {}", c.dim(&format!("… and {} more", keys.len() - SHOWN)));
        }
        out!();
    }

    if !r.duplicate_keys.is_empty() {
        out!(
            "{}",
            c.yellow(&format!(
                "warning · {} duplicate key(s); comparison used one row each",
                r.duplicate_keys.len()
            ))
        );
        for k in r.duplicate_keys.iter().take(SHOWN) {
            out!("  {}", shown_key(k));
        }
        out!();
    }

    out!(
        "{}",
        c.dim(&format!(
            "{} unchanged · {} changed · {} added · {} removed",
            r.unchanged,
            r.changed.len(),
            r.added_rows.len(),
            r.removed_rows.len()
        ))
    );
}
