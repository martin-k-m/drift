# drift

**drift is a command line tool that compares two CSV files by key instead of by line, and tells you which columns, rows and fields changed.**

[![CI](https://github.com/martin-k-m/drift/actions/workflows/ci.yml/badge.svg)](https://github.com/martin-k-m/drift/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/drift-tabular.svg)](https://crates.io/crates/drift-tabular)

![Terminal session: two CSV files with rows in a different order, and drift reporting one new column, two changed rows, one removed and one added](docs/img/diff.png)

*Real output. The second file is re-sorted and has a new timestamp on every row. drift reports only what moved.*

`diff` on two data exports reports a re-sorted file as almost entirely changed. That is true of the text and useless about the data. drift matches rows on a key column, so a row that only moved is unchanged. It is written in Rust with no dependencies.

## Quick start

You need Rust 1.74 or newer.

```bash
cargo install drift-tabular     # installs the `drift` command
drift before.csv after.csv --key id
```

The crate is named `drift-tabular` because `drift` was taken. The command is still `drift`.

From a checkout, `cargo build --release` builds `target/release/drift`.

## Options

| Option | What it does |
|---|---|
| `-k`, `--key <cols>` | Column or columns that identify a row, comma separated. Required |
| `-i`, `--ignore <cols>` | Leave these columns out of the comparison |
| `-e`, `--epsilon <n>` | Treat numbers within `n` of each other as unchanged |
| `-d`, `--delimiter <c>` | Field separator: one character, or the word `tab`. Default is a comma |
| `--max-memory <size>` | Compare on disk, using about this much memory: `500M`, `2G`. For files that do not fit |
| `--temp-dir <dir>` | Where `--max-memory` puts its temporary files. Default is the system temporary directory |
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

## Files larger than memory

By default drift holds both files in memory, which takes about twelve times their size. With `--max-memory` it sorts them on disk and prints the same bytes. This is on `main` and not yet in the release on crates.io.

```bash
drift before.csv after.csv --key id --max-memory 256M
drift before.csv after.csv --key id --max-memory 256M --temp-dir /mnt/scratch
```

![Bar chart of peak memory and time for a pair of 1,000,000 row files, comparing the in-memory mode with two memory limits](docs/img/memory.svg)

Two files of 1,000,000 rows, 92 MB of CSV together, full JSON report. All three runs printed the same bytes. One run each, on a shared machine with other work running, so compare the times loosely.

| Mode | Peak memory | Time | Temporary disk |
|---|---|---|---|
| In memory | 1,093 MB | 16.7 s | none |
| `--max-memory 64M` | 47 MB | 4.2 s | 151 MB |
| `--max-memory 256M` | 86 MB | 3.9 s | 151 MB |

```bash
python3 scripts/memory.py --drift target/release/drift --work DIR --rows 1000000
```

Each file is read a row at a time. Rows are sorted by key in batches that fit the limit, written out, and merged. Then both files are read in key order side by side. [EXPLAIN.md](EXPLAIN.md) goes through it in plain words.

What it needs and where it stops:

- **Disk space.** Temporary files took about 1.7 times the size of the two inputs in the run above. A merge in more than one pass can need more for a moment.
- **A real disk.** On some Linux systems `/tmp` is held in memory. Point `--temp-dir` somewhere else there.
- **Rows that fit.** A row larger than a sixteenth of the limit (never less than 64 KB) is refused. A quote that never closes usually shows up this way.
- **A limit that is approximate.** It sizes drift's buffers. It is not enforced by the system. Below a few megabytes the program itself is the floor.
- A full disk ends with a message and exit code `2`. Temporary files have no name once open, so none are left behind, even if drift is killed. Windows deletes them when they close.

How it was checked:

| What | Result |
|---|---|
| Random pairs of files, the in-memory build from before this change against `--max-memory` at limits from 1 byte to 64 MB | 20,000 pairs, 300,000 comparisons, none different |
| Full disk: a cap on file size, and a real 8 MB filesystem | 48 and 36 runs, each either the right report or exit `2` with the reason and no output |
| Address space capped at 160 MB, 400,000 rows | In memory fails to allocate. `--max-memory 64M` gives the same report |
| Bugs planted on purpose in a copy of the sort and merge | 10 of 10 caught |

```bash
cargo build --release
python3 scripts/compare_modes.py --drift target/release/drift --pairs 20000
python3 scripts/disk_full.py --drift target/release/drift
python3 scripts/memory.py --drift target/release/drift --check
python3 scripts/plant_bugs.py
```

Claude Code helped build it.

## How it was tested

| What | Result |
|---|---|
| Unit tests: diff logic, CSV reader, JSON writer, stored keys | 71 pass |
| Tests that run the built binary and check output and exit codes | 25 pass |
| Tests of `--max-memory` against the in-memory mode, full disk, killed process | 7 pass |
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

- Files must be valid UTF-8. Without `--max-memory` both are read fully into memory.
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
