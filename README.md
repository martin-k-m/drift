# drift

**drift is a command line tool that compares two CSV files by key instead of by line, and tells you which columns, rows and fields changed.** A re-sorted export looks almost entirely changed to `diff`; drift matches rows on a key column, so a row that only moved is unchanged.

[![CI](https://github.com/martin-k-m/drift/actions/workflows/ci.yml/badge.svg)](https://github.com/martin-k-m/drift/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/drift-tabular.svg)](https://crates.io/crates/drift-tabular)

**Measured:** with every key present twice and 200,000 rows per file, a fix cut the run from 58.08 s to 0.28 s with the same output (release builds on one laptop). The fix is on `main`, not in 0.2.0 on crates.io. [Details](#speed-when-keys-repeat).

<img src="docs/img/diff.png" width="560" alt="Terminal session: two CSV files with rows in a different order, and drift reporting one new column, two changed rows, one removed and one added">

*Real output. The second file is re-sorted and has a new timestamp on every row. drift reports only what moved.*

## Run it

You need Rust 1.74 or newer.

```bash
cargo install drift-tabular     # installs the `drift` command
drift before.csv after.csv --key id
```

The crate is named `drift-tabular` because `drift` was taken. The command is still `drift`.

From a checkout of this repository, `cargo build --release` builds `target/release/drift`, with the speed fix.

Claude Code helped build this project. drift is written in Rust with no dependencies.

## Options

| Option | What it does |
|---|---|
| `-k`, `--key <cols>` | Column or columns that identify a row, comma separated. Required |
| `-i`, `--ignore <cols>` | Leave these columns out of the comparison |
| `-e`, `--epsilon <n>` | Treat numbers within `n` of each other as unchanged |
| `-d`, `--delimiter <c>` | Field separator: one character, or the word `tab`. Default is a comma |
| `--summary` | Print only the counts |
| `--json` | Write the report as JSON |
| `--quiet` | Print nothing. Use the exit code |
| `--no-color` | Plain output. Setting `NO_COLOR` does the same |

Exit codes: `0` identical, `1` differences found, `2` could not run.

```bash
drift yesterday.csv today.csv --key id --quiet || echo "data changed or could not be read"
drift before.csv after.csv --key region,id --ignore updated_at
drift before.tsv after.tsv --key id --delimiter tab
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
- **Ignored columns are never compared.** Naming a column as both a key and ignored is an error.
- **`--epsilon` only applies where both values are numbers.** Text is compared exactly.
- **Output is sorted,** so two runs over the same input are identical and the result can be saved as a fixture.
- **Long lists are cut at 20 entries,** and the output still says how many there are.
- **The CSV reader is written by hand,** about a hundred lines of code. It handles quoted fields, doubled quotes, commas and newlines inside quotes, `\r\n` and `\n`, short and long rows, a leading byte order mark and a missing final newline.

The hard part is deciding what counts as the same row. The key rules above are the answer to that.

## How it was tested

| What | Result |
|---|---|
| Unit tests: diff logic, CSV reader, JSON writer | 69 pass |
| Tests that run the built binary and check output and exit codes | 25 pass |
| Comparison with a second diff, on 300 random pairs of tables from a fixed seed | Counts match on every pair |
| Platforms | CI runs the tests on Linux, Windows and macOS, and again on Rust 1.74, the minimum version |

The second diff (`tests/oracle.rs`) is deliberately simple and shares no code with drift, so agreement means two implementations reached the same answer. The counts above were run on Linux with `cargo test --all`. CI also runs `cargo fmt --check` and `clippy` with warnings as errors.

```bash
cargo test --all
```

## Speed when keys repeat

A file where many keys repeat used to take time growing with the square of its size. drift kept the repeated keys in a list and searched the whole list for every repeat. It now keeps them in a set.

![Line chart: before the fix the time climbs to 58 seconds at 200,000 rows, after the fix it stays under 0.3 seconds](docs/img/scaling.svg)

Both files hold every key twice. Release builds on one laptop. "Before" is commit `73a8588`.

| Rows in each file | 25,000 | 50,000 | 100,000 | 200,000 |
|---|---|---|---|---|
| Before | 0.38 s | 1.61 s | 8.90 s | 58.08 s |
| After | 0.02 s | 0.05 s | 0.12 s | 0.28 s |

The output did not change. 20,000 random pairs of files, each in five output modes, gave the same bytes and exit codes from both builds. 18,331 of the pairs had repeated keys.

```bash
git worktree add ../before 73a8588 && cargo build --release --manifest-path ../before/Cargo.toml
cargo build --release
python3 scripts/compare_builds.py --old ../before/target/release/drift --new target/release/drift --pairs 20000
python3 scripts/scaling.py --old ../before/target/release/drift --new target/release/drift
```

[EXPLAIN.md](EXPLAIN.md) goes through the change in plain words. Claude Code helped build it.

## Limits

- Both files are read fully into memory and must be valid UTF-8. It is not a streaming diff for very large files.
- A repeated key is compared against its last occurrence, so the result depends on row order. drift warns about every repeated key, but it does not resolve them.
- A repeated key alone does not change the exit code. With `--quiet` there is no warning, so a dropped duplicate row can exit `0`.
- Colour codes are written even when the output is piped or redirected. Use `--no-color` or `NO_COLOR`.
- The CSV reader does not handle comments or detect encodings.
- It compares rows and fields of delimited text. It does not read nested data or other file formats.
- Version 0.2.0 on crates.io is older than `main`. It reads a blank line in the middle of a file as a row with an empty key. `main` skips it. See [CHANGELOG.md](CHANGELOG.md).

## Related

Four small tools that each do one thing to a table of data:

- [csvpeek](https://github.com/martin-k-m/csvpeek) profiles a file: column types, null counts, statistics.
- [sift](https://github.com/martin-k-m/sift) queries one: filter, sort, aggregate. Filtering streams row by row.
- **drift** compares two of them. It is the one written in Rust.
- [quarry](https://github.com/martin-k-m/quarry) is a hand-written SQL parser and executor, meant to be read.

## License

[MIT](LICENSE)
