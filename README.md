# drift

**A command line tool that compares two CSV files by key instead of by line, and tells you which columns, rows and fields changed.** A row that only moved counts as unchanged. Written in Rust with no dependencies. Built with Claude Code.

[![CI](https://github.com/martin-k-m/drift/actions/workflows/ci.yml/badge.svg)](https://github.com/martin-k-m/drift/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/drift-tabular.svg)](https://crates.io/crates/drift-tabular)

## Quick start

You need Rust 1.74 or newer.

```bash
cargo install drift-tabular     # installs the `drift` command
drift --version
```

The crate is named `drift-tabular` because `drift` was taken. This page describes 0.3.0. If `drift --version` prints something older, build the current source instead with `cargo install --git https://github.com/martin-k-m/drift`.

Say you have `before.csv`:

```
id,status,total
1001,shipped,10.00
1002,pending,5.00
1041,pending,7.50
```

and `after.csv`, in a different order:

```
id,status,total
1041,shipped,7.50
1001,shipped,10.00
1090,pending,3.00
```

Name the column that identifies a row with `--key`:

```bash
drift before.csv after.csv --key id
```

```
changed · 1
  1041
    status: pending → shipped

removed · 1
  − 1002

added · 1
  + 1090

1 unchanged · 1 changed · 1 added · 1 removed
```

Row `1001` only moved, so it is not listed. The exit code is `0` for no differences, `1` for differences and `2` if drift could not run.

**Tested by** unit tests, tests that run the built program, and a comparison with a second, simpler diff on 300 small random table pairs. [Details](#how-it-was-tested).

**Limits:** both files are held in memory. A repeated key can hide a changed row without changing the exit code. [All limits](#limits).

**Versions:** this page describes 0.3.0. 0.2.0 can answer "no differences" when there are some, so upgrade if you have it.

## Two-minute demo

You need git and Rust 1.74 or newer.

```bash
git clone https://github.com/martin-k-m/drift && cd drift
cargo build --release

printf 'id,status,total\n1001,shipped,10.00\n1002,pending,5.00\n1041,pending,7.50\n' > before.csv
printf 'id,status,total\n1041,shipped,7.50\n1001,shipped,10.00\n1090,pending,3.00\n' > after.csv
./target/release/drift before.csv after.csv --key id; echo "exit $?"

printf 'id,status\n7,paid\n7,paid\n' > a.csv
printf 'id,status\n7,refunded\n7,paid\n' > b.csv
./target/release/drift a.csv b.csv --key id; echo "exit $?"

cargo test --all
```

What to look for:

1. **First run.** Row `1001` moved and is not reported. `1041` shows `status: pending → shipped`. `1002` is removed, `1090` is added. Exit `1`.
2. **Second run, a limit on purpose.** A `refunded` row is gone, yet it prints `0 changed` and exit `0`. Only the duplicate key warning tells you. drift compares the last row of each key.
3. **Tests.** All pass.

From clone to the last test took about 10 seconds on 25 December 2026 (Intel Core Ultra 9 285H laptop, Ubuntu in WSL2, Rust 1.100.1, toolchain already installed).

<img src="docs/img/diff.png" width="560" alt="Terminal session: two CSV files with rows in a different order, and drift reporting one new column, two changed rows, one removed and one added">

*Output from 0.3.0. The second file is re-sorted and has a new timestamp on every row.*

## Options

| Option | What it does |
|---|---|
| `-k`, `--key <cols>` | Column or columns that identify a row, comma separated. Required |
| `-i`, `--ignore <cols>` | Leave these columns' values out of the comparison. Adding, removing or moving one is still reported as a schema change |
| `-e`, `--epsilon <n>` | Treat numbers within `n` of each other as unchanged. Spaces around a number are ignored |
| `-d`, `--delimiter <c>` | Field separator: one character, or the word `tab`. Default is a comma |
| `--no-quoting` | Treat the quote character as an ordinary character, for raw TSV exports |
| `--summary` | Print only the counts |
| `--json` | Write the report as JSON |
| `--quiet` | Print nothing. Use the exit code. `--json` still prints |
| `--no-color` | No colour. Setting `NO_COLOR` does the same. Output that is not a terminal, such as a pipe or a file, never has colour |

Exit codes: `0` no differences found, `1` differences found, `2` could not run.

```bash
drift yesterday.csv today.csv --key id --quiet || echo "data changed or could not be read"
drift before.csv after.csv --key region,id --ignore updated_at
drift before.tsv after.tsv --key id --delimiter tab
drift before.tsv after.tsv --key id --delimiter tab --no-quoting
drift before.csv after.csv --key id --epsilon 1e-6
```

For the two files in the picture, `--summary` prints:

```
columns · 1 added · 0 removed
rows · 1 added · 1 removed · 2 changed · 1 unchanged
```

and `--json` prints the whole report:

```json
{
  "identical": false,
  "keys": ["id"],
  "addedColumns": ["region"],
  "removedColumns": [],
  "columnsReordered": false,
  "addedRows": [["1090"]],
  "removedRows": [["1002"]],
  "duplicateKeys": [],
  "changed": [
    {
      "key": ["1041"],
      "fields": [
        { "column": "status", "before": "pending", "after": "shipped" }
      ]
    },
    {
      "key": ["1077"],
      "fields": [
        { "column": "total", "before": "19.99", "after": "24.99" }
      ]
    }
  ],
  "unchanged": 1
}
```

## How it works

```mermaid
flowchart LR
    B["before.csv"] --> P1["csv.rs<br/>parse"]
    A["after.csv"] --> P2["csv.rs<br/>parse"]
    P1 --> I1["index rows by key"]
    P2 --> I2["index rows by key"]
    I1 --> C["diff.rs<br/>compare shared columns"]
    I2 --> C
    C --> R["report: columns, added, removed,<br/>changed, duplicate keys"]
    R --> T["text<br/>main.rs"]
    R --> J["JSON<br/>json.rs"]
    R --> E["exit code"]
```

- **Rows are matched on the key.** Sorting a file, or exporting it in a different order, produces no difference.
- **Composite keys stay as separate parts.** Joining them into one string would make `("a,b", "c")` and `("a", "b,c")` the same key and pair unrelated rows.
- **A column that exists on one side only is reported once,** as a schema change. It is not reported again on every row.
- **Reordered columns are flagged** and count as a difference, though no row counts as changed.
- **Ignored columns' values are never compared.** Adding, removing or moving an ignored column is still a schema change. Naming a column as both a key and ignored is an error.
- **`--epsilon` only applies where both values are numbers.** Spaces around a number are ignored. Text is compared exactly.
- **Spaces at either end are spelled out** when they are all that tells two names or values apart, as in `status: paid → paid\u{20}`.
- **Output is sorted,** so two runs over the same input are identical and the result can be saved as a fixture.
- **Long lists in the text output are cut at 20 entries,** and it still says how many there are. JSON is not cut.
- **The CSV reader is written by hand,** about 110 lines of code, not counting comments and tests. It handles quoted fields, doubled quotes, commas and newlines inside quotes, `\r\n` and `\n`, short and long rows (values past the header are compared too), columns that share a name, a leading byte order mark and a missing final newline.

### Quotes and line breaks

- **A field is quoted only when its first character is a quote.** Its closing quote must be followed by the delimiter, a line break or the end of the file. A quote inside it is written twice, `""`.
- **Badly quoted input is refused,** with exit `2` and a message naming the file and line. That covers `"a"b`, `"a" ` with a space after the quote, and a quote that is never closed.
- **A quote later in an unquoted field is plain data,** as in `5" pipe` or `a "b" c`. A space before a quote also makes it data: `a, "b"` holds ` "b"`, space and quotes included.
- **Raw TSV needs `--no-quoting`.** Such exports do not quote anything. Without the option, a field that starts with `"abc` and a later one that ends with `def"` read as one field, and the rows between them are merged into it with no error. With it, the quote is an ordinary character: every delimiter and line break ends a field, and `""` is two quote characters.
- **Line breaks inside quotes are part of the value.** A value with `\r\n` in one file and `\n` in the other is reported as changed. Line breaks between rows can differ freely.

The hard part is deciding what counts as the same row. The key rules above are the answer to that.

## How it was tested

| What | Result |
|---|---|
| Unit tests: diff logic, CSV reader, JSON writer | 78 pass |
| Tests that run the built binary and check output and exit codes | 55 pass (two run on Linux only) |
| Comparison with a second diff, on 300 random pairs of tables from a fixed seed | Counts match on every pair |
| Platforms | CI runs the tests on Linux, Windows and macOS, and again on Rust 1.74, the minimum version |

The counts are from `cargo test --all` on Linux, 26 December 2026. CI also runs `cargo fmt --check` and `clippy` with warnings as errors.

The second diff (`tests/oracle.rs`) shares no code with drift. It is narrow: at most 8 rows per table, unique keys, no quoted fields, and it compares counts, not which rows or values. Real bugs that it could not see were fixed after it was written. See [CHANGELOG.md](CHANGELOG.md).

## Speed when keys repeat

A file where many keys repeat used to take time growing with the square of its size. drift kept the repeated keys in a list and searched the whole list for every repeat. It now keeps them in a set.

![Line chart: before the fix the time climbs to 114 seconds at 200,000 rows, after the fix it stays under half a second](docs/img/scaling.svg)

Both files hold every key twice. Release builds, measured 25 December 2026 on the laptop above. "Before" is commit `73a8588`.

| Rows in each file | 25,000 | 50,000 | 100,000 | 200,000 |
|---|---|---|---|---|
| Before | 0.48 s | 2.35 s | 16.62 s | 113.83 s |
| After | 0.03 s | 0.10 s | 0.27 s | 0.44 s |

The times vary a lot between runs. Three runs at 200,000 rows (one about 23 December, two on 25 December) gave 58 to 114 s before and 0.28 to 0.44 s after. Trust the shape, not the digits.

The same day, 20,000 random pairs of files, each in five output modes, gave matching output and exit codes from the old build and the new one. 18,293 of the pairs had repeated keys. The script allows for one later change in how text output spells a line break inside a value.

```bash
git worktree add ../before 73a8588 && cargo build --release --manifest-path ../before/Cargo.toml
cargo build --release
python3 scripts/compare_builds.py --old ../before/target/release/drift --new target/release/drift --pairs 20000
python3 scripts/scaling.py --old ../before/target/release/drift --new target/release/drift
```

[EXPLAIN.md](EXPLAIN.md) goes through the change in plain words.

## Limits

- Both files are read fully into memory. It is not a streaming diff for very large files.
- Files must be UTF-8. For one that is not, the error names the first bad line, or says the file is UTF-16.
- A repeated key is compared against its last occurrence, so the result depends on row order. drift warns about every repeated key, but it does not resolve them.
- A repeated key alone does not change the exit code. With `--quiet` there is no warning, so a dropped duplicate row can exit `0`.
- Text output can print the same thing on both sides when two values differ only in how Unicode builds a letter, such as two forms of `é`. `--json` keeps the exact characters.
- The CSV reader does not handle comments or detect encodings.
- It compares rows and fields of delimited text. It does not read nested data or other file formats.
- `--key` and `--ignore` split on commas, so a column with a comma in its name cannot be named.
- 0.2.0 does not have the fixes in 0.3.0. For example it exits `0` when only a value past the last header column changed, when only the second of two same-named columns changed, or, with `--epsilon 0`, when `9007199254740993` became `9007199254740992`. See [CHANGELOG.md](CHANGELOG.md).

## License

[MIT](LICENSE)
