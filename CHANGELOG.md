# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the project aims
to follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

0.1.0 was never tagged or released; it describes the work rather than a
downloadable artefact. 0.2.0 is the first release.

## 0.3.0 - 2026-12-26

Some inputs that 0.2.0 accepted are now refused, and some exit codes change.

### Added
- `--no-quoting` treats the quote character as an ordinary character, for raw
  TSV exports. The default is unchanged. The error for a badly quoted field now
  names the option.

### Changed
- Text output and error messages now spell out control characters in column
  names, keys, values and file names, such as `\n`, `\t` and `\u{1b}`. A cell
  with a line break now prints on one line. Exit codes do not change.
- Colour is now written only to a terminal. Output to a pipe or a file is
  plain.
- `--json` writes DEL and the characters U+0080 to U+009F as `\u` escapes. It
  decodes to the same strings.
- `--epsilon` now compares decimals digit by digit, with no rounding. Some exit
  codes change. A difference of exactly epsilon is now always unchanged, so
  `0.1` and `0.4` at `0.3` now match. A difference a little over epsilon, which
  rounding used to hide, is now reported.

### Fixed
- A badly quoted field was read as something else: `"a"b` became `ab`, so two
  different files could report no differences. Text after a closing quote is now
  refused with exit 2, naming the file and line. This includes a space, as in
  `"a" ,b`. A quote inside an unquoted field is still plain data.
- The error for a quote that is never closed named the last line of the file. It
  now names the line where the quote opened.
- In text output, a change between a line break (or a tab or other control
  character) and the same thing typed out, such as `\n`, printed two identical
  sides. When the two sides would look the same, typed backslashes are now
  doubled: `a\nb → a\\nb`. No other output changes.
- In text output, two different keys, or two different column names, could
  print as the same text for the same reason. When two of those listed would,
  typed backslashes are doubled in all the keys, or all the column names.
- With several key columns, two different keys could print as the same text
  when a value held ` · `. When two of those listed would, each part of every
  key is printed in quotes.
- With `--epsilon`, long decimals that differ by more than epsilon, such as
  `12345678901234.5678` and `12345678901234.5679` at `0.000001`, were reported
  as unchanged.
- A cell could send escape codes to the terminal through the text output.
- A file name that is not UTF-8 crashed the program. `--delimiter` now refuses
  a quote or a line break, which gave nonsense.
- `drift ... --json | head` panicked and exited 101 once the reader closed the
  pipe. It now exits with the usual code.
- A failed write, such as to a full disk, panicked and exited 101. It now
  prints the error and exits 2.
- With `--epsilon`, different integers past 2^53, such as long ids, could be
  reported as unchanged. Whole numbers are now compared exactly.
- Values past the last header column were never compared, so a change there was
  reported as no difference. They now show as `extra field 1`, `2` and so on.
- Columns that share a name were all read from the first one, so a change in
  a later one was reported as no difference. They are now paired in order.
- A blank line in the middle of a file was read as a row with an empty key, so
  it showed up in the diff as an added or removed row keyed by nothing. Blank
  lines are now skipped wherever they fall, as trailing ones already were. A
  line holding only `""` is still a row with one empty value.
- `--summary` did not say that columns were reordered, so it could show all
  zero counts and still exit 1. It now prints `columns reordered`.
- "1 rows match" now reads "1 row matches".
- Files where many keys repeat took time growing with the square of the number
  of repeated keys, so 200,000 rows could run for minutes. The repeated keys are
  now kept in a set. The output is the same, byte for byte.
- A header like `id, updated_at` gave a name that `--key` and `--ignore` could
  not match. When no name matches exactly, spaces around names are now ignored.
  An `--ignore` name that does not name one column now prints a warning.
- When stderr could not be written, drift panicked and exited 101. The exit
  code is now the usual one.
- Text output could print two sides, keys or column names that looked the same
  when they differed only by invisible characters, such as a zero-width or
  non-breaking space. Those are now spelled out, as in `\u{200b}`.
- The same for an ordinary space at either end: `paid` and `paid ` printed as
  `paid → paid`. It now prints `paid\u{20}`.
- A file that is not UTF-8 gave `stream did not contain valid UTF-8`. The error
  now names the first bad line, or says the file is UTF-16.
- `--help` said exit 0 means `identical`. It means no differences found, which
  repeated keys, `--ignore` and `--epsilon` can give for files that differ.

## 0.2.0 - 2026-08-16

The first published version. It goes to crates.io as `drift-tabular`, because
`drift` was taken and so was the `drift-diff` this package used to declare: an
unrelated crate claimed it in August 2026, which meant `cargo install
drift-diff` fetched a different tool. The binary, the repository and every
command a user types stay `drift`.

### Added
- Composite keys (`--key region,id`) and ignored columns (`--ignore updated_at`).
- Numeric comparison with a tolerance, so a negligible float difference is not
  reported as a change.
- JSON report output, for piping the diff into other tools.
- A configurable delimiter and a summary-only mode.
- A quiet mode (`--quiet`) that sets the exit code without printing, for use in
  scripts (`drift a.csv b.csv --key id --quiet || echo changed`).

### Fixed
- A duplicate key in the input is no longer silently hidden; it is warned about.
- A leading byte-order mark is stripped rather than becoming part of the first
  column name.
- README, SECURITY and CHANGELOG no longer point at a crates.io package and
  release tags that did not exist.

### Also in this release
- Contribution, security and changelog documentation, and status badges in the
  README.
- A CI job that builds and tests on the declared minimum supported Rust version.

## 0.1.0

### Added
- Initial version: keyed diff of two tabular files reporting schema changes,
  added and removed rows, and per-field changes, with a hand-written
  RFC 4180 CSV reader and zero dependencies. MIT licensed.
