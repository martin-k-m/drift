#!/usr/bin/env python3
"""Check that --max-memory prints the same bytes and exits the same way.

Random pairs of files are compared in memory and then again on disk under
several memory limits, some so small that every row becomes its own sorted run.
Standard output, standard error and the exit code must all match.

    python3 scripts/compare_modes.py --drift target/release/drift --pairs 2000

--reference takes a second build, for example one made before --max-memory
existed, to supply the in-memory answers.
"""

import argparse
import pathlib
import random
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

MODES = [["--no-color"], ["--json"], ["--summary", "--no-color"], ["--json", "--summary"], ["--quiet"]]
# 1 byte means one row to a run and two runs merged at a time.
SMALL_LIMITS = ["1", "300", "4k"]
LIMITS = ["40k", "600k", "64M"]
VALUES = [
    "", "", "a", "b", "A", "ab", "1", "1.0", "1.00", "2.5", "-0", "NaN", "nan", "inf", " x ", "x,y", "x;y", "t\tt",
    'say "hi"', '"', "line\nbreak", "crlf\r\nbreak", "é", "漢字", "a · b", "\0", "a\0", "a\x01", "\x01", "~", "z" * 300,
]


def field(value, delimiter, rng):
    must = any(c in value for c in (delimiter, '"', "\n", "\r"))
    if must or rng.random() < 0.03:
        return '"' + value.replace('"', '""') + '"'
    return value


def document(rng, header, rows, delimiter):
    """One file, with the line endings and oddities a real export can have."""
    ending = rng.choice(["\n"] * 6 + ["\r\n", "\r\n", "\r"])
    lines = []
    for row in [header, *rows]:
        lines.append(delimiter.join(field(v, delimiter, rng) for v in row) or '""')
        if rng.random() < 0.01:
            lines.append("")
    text = ending.join(lines)
    if rng.random() < 0.85:
        text += ending
    if rng.random() < 0.05:
        text = "\ufeff" + text
    return text.encode()


def make_case(seed):
    """Two files, the options to compare them with and the limits to try."""
    rng = random.Random(seed)
    columns = ["id", "part", "v", "w", "x"][: rng.randint(1, 5)]
    keys = columns[:2] if len(columns) > 1 and rng.random() < 0.3 else ["id"]
    delimiter = rng.choice([","] * 7 + ["\t", ";", "|"])

    # Mostly small files; some thousands of rows; a few large enough that a file
    # is read in several blocks and a character can straddle two of them.
    roll = rng.random()
    if roll < 0.003:
        size = rng.randint(8000, 20000)
    elif roll < 0.04:
        size = rng.randint(200, 3000)
    else:
        size = rng.randint(0, 50)
    ids = [str(i) for i in range(max(1, int(size * rng.choice([0.02, 0.2, 0.5, 1.0, 3.0]))))]
    if rng.random() < 0.35:
        ids += rng.sample(VALUES, 6)

    def row(names):
        values = [rng.choice(ids) if n in keys else rng.choice(VALUES) for n in names]
        if rng.random() < 0.03:
            values = values[: rng.randint(1, len(values))]  # a short row
        elif rng.random() < 0.02:
            values += [rng.choice(VALUES)]  # a long one
        return values

    before = [row(columns) for _ in range(size)]

    # The second file: the same rows with some gone, changed and added, and
    # sometimes different columns.
    after_columns = list(columns)
    if rng.random() < 0.15:
        after_columns.insert(rng.randint(0, len(after_columns)), rng.choice(["new", "v"]))
    if rng.random() < 0.1 and len(after_columns) > 1:
        after_columns.pop(rng.randrange(len(after_columns)))
    if rng.random() < 0.15:
        rng.shuffle(after_columns)
    after = []
    for old in before:
        if rng.random() < 0.1:
            continue
        named = dict(zip(columns, old))
        new = [named.get(n, rng.choice(VALUES)) for n in after_columns]
        for i, name in enumerate(after_columns):
            if name not in keys and rng.random() < 0.15:
                new[i] = rng.choice(VALUES)
        after.append(new)
    after += [row(after_columns) for _ in range(rng.randint(0, 8))]
    if rng.random() < 0.7:
        rng.shuffle(after)

    options = ["--key", ",".join(keys)]
    if delimiter != ",":
        options += ["--delimiter", "tab" if delimiter == "\t" else delimiter]
    others = [c for c in columns if c not in keys]
    if others and rng.random() < 0.15:
        options += ["--ignore", rng.choice(others)]
    if rng.random() < 0.15:
        options += ["--epsilon", rng.choice(["0", "0.5", "10"])]

    first = document(rng, columns, before, delimiter)
    second = document(rng, after_columns, after, delimiter)

    # Now and then, something both modes must refuse with the same words.
    fault = rng.random()
    if fault < 0.01:
        options = ["--key", "nothing"]
    elif fault < 0.06 and size <= 50:
        kind = rng.choice(["empty", "quote", "utf8", "cut utf8", "missing"])
        broken = {
            "empty": b"",
            "quote": first + b'"never closed',
            "utf8": first + b"\xff\xfe\n",
            "cut utf8": first + "é".encode()[:1],
            "missing": None,
        }[kind]
        if rng.random() < 0.5:
            first = broken
        else:
            second = broken
        if rng.random() < 0.3:
            options = ["--key", "nothing"]

    limits = LIMITS if size > 3000 else SMALL_LIMITS + LIMITS
    return first, second, options, rng.sample(limits, 3)


def run_pair(reference, drift, folder, seed):
    first, second, options, limits = make_case(seed)
    a, b = folder / f"{seed}-a.csv", folder / f"{seed}-b.csv"
    for path, data in ((a, first), (b, second)):
        if data is not None:
            path.write_bytes(data)
    scratch = folder / "scratch"
    codes, repeated, different = set(), False, []
    for mode in MODES:
        expected = subprocess.run([reference, a, b, *options, *mode], capture_output=True, timeout=300)
        codes.add(expected.returncode)
        if mode == ["--json", "--summary"] and expected.returncode != 2:
            repeated = b'"duplicateKeys": 0' not in expected.stdout
        for limit in limits:
            extra = ["--max-memory", limit, "--temp-dir", scratch]
            got = subprocess.run([drift, a, b, *options, *mode, *extra], capture_output=True, timeout=300)
            if (got.returncode, got.stdout, got.stderr) != (expected.returncode, expected.stdout, expected.stderr):
                different.append((seed, mode, limit))
    a.unlink(missing_ok=True)
    b.unlink(missing_ok=True)
    return codes, repeated, different


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--drift", required=True, type=lambda p: pathlib.Path(p).resolve())
    parser.add_argument("--reference", type=lambda p: pathlib.Path(p).resolve())
    parser.add_argument("--pairs", default=1000, type=int)
    parser.add_argument("--seed", default=1, type=int)
    parser.add_argument("--jobs", default=4, type=int)
    parser.add_argument("--stop-after", default=0, type=int, help="stop once this many pairs differ")
    options = parser.parse_args()
    reference = options.reference or options.drift

    results = []
    with tempfile.TemporaryDirectory() as tmp:
        folder = pathlib.Path(tmp)
        (folder / "scratch").mkdir()
        seeds = list(range(options.seed, options.seed + options.pairs))
        with ThreadPoolExecutor(options.jobs) as pool:
            for start in range(0, len(seeds), 200):
                batch = seeds[start : start + 200]
                results += pool.map(lambda s: run_pair(reference, options.drift, folder, s), batch)
                if options.stop_after and sum(bool(d) for _, _, d in results) >= options.stop_after:
                    break
        left_behind = list((folder / "scratch").iterdir())

    different = [d for _, _, ds in results for d in ds]
    for seed, mode, limit in different[:5]:
        print(f"DIFFERENT: seed {seed} with {' '.join(mode)} --max-memory {limit}")
    print(
        f"{len(results)} pairs from seed {options.seed}, {len(results) * len(MODES) * 3} comparisons: "
        f"{len(different)} different. "
        f"{sum(r for _, r, _ in results)} pairs had repeated keys, "
        f"{sum(2 in c for c, _, _ in results)} were refused. "
        f"{len(left_behind)} temporary files left behind."
    )
    sys.exit(1 if different or left_behind else 0)


if __name__ == "__main__":
    main()
