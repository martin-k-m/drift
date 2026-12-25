#!/usr/bin/env python3
"""Check that two builds of drift print the same bytes and exit the same way.

Random pairs of files with many repeated keys go to both builds, once for each
output mode. Use it to show that a change meant to alter only speed did that.

Two intended differences are allowed, both in text output only. It spells out a
line break in a cell as \\n, where older builds printed it raw, so the old build's
copy of the one such cell value used here is rewritten that way. And a change
between a line break and a typed \\n doubles the typed backslash, where older
builds printed both sides alike, so that one line of the new output is undone.

    python3 scripts/compare_builds.py --old path/to/old/drift --new target/release/drift
"""

import argparse
import pathlib
import random
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

MODES = [["--no-color"], ["--json"], ["--summary", "--no-color"], ["--json", "--summary"], ["--quiet"]]
VALUES = ["", "a", "b", "1", "1.0", "2.5", "NaN", " x ", "x,y", 'say "hi"', "line\nbreak", "line\\nbreak", "é", "漢字", "a · b"]


def field(value):
    if any(c in value for c in ',"\n\r'):
        return '"' + value.replace('"', '""') + '"'
    return value


def table(rng, header, rows):
    lines = [",".join(field(v) for v in row) or '""' for row in [header, *rows]]
    return "\n".join(lines) + "\n"


def make_case(seed):
    """Two files and the options to compare them with, all decided by the seed."""
    rng = random.Random(seed)
    columns = ["id", "part", "v", "w"][: rng.randint(1, 4)]
    keys = columns[:2] if len(columns) > 1 and rng.random() < 0.3 else ["id"]
    # Mostly small files, some with thousands of rows.
    size = rng.randint(0, 3000) if rng.random() < 0.02 else rng.randint(0, 60)
    # Few different ids for many rows means most keys repeat.
    ids = [str(i) for i in range(max(1, int(size * rng.choice([0.02, 0.2, 0.5, 1.0, 3.0]))))]
    if rng.random() < 0.3:
        ids += rng.sample(VALUES, 3)

    def row():
        return [rng.choice(ids) if c == "id" else rng.choice(VALUES) for c in columns]

    before = [row() for _ in range(size)]
    after = [list(r) for r in before if rng.random() > 0.1]
    for r in after:
        for i, column in enumerate(columns):
            if column not in keys and rng.random() < 0.15:
                r[i] = rng.choice(VALUES)
    after += [row() for _ in range(rng.randint(0, 8))]
    if rng.random() < 0.5:
        rng.shuffle(after)

    options = ["--key", ",".join(keys)]
    others = [c for c in columns if c not in keys]
    if others and rng.random() < 0.15:
        options += ["--ignore", rng.choice(others)]
    if rng.random() < 0.15:
        options += ["--epsilon", "0.5"]
    if rng.random() < 0.02:
        options = ["--key", "nothing"]  # both builds must refuse the same way
    return table(rng, columns, before), table(rng, columns, after), options


def spell_out_line_break(text):
    """The old build's text output as a build that escapes cells would print it."""
    return text.replace(b"line\nbreak", b"line\\nbreak")


def undo_doubled_backslash(text):
    """A change between a line break and a typed \\n, as older builds printed it."""
    same = "line\\nbreak → line\\nbreak\n"
    for pair in ("line\\nbreak → line\\\\nbreak\n", "line\\\\nbreak → line\\nbreak\n"):
        text = text.replace(pair.encode(), same.encode())
    return text


def run_pair(old, new, folder, seed):
    before, after, options = make_case(seed)
    a, b = folder / f"{seed}-a.csv", folder / f"{seed}-b.csv"
    a.write_bytes(before.encode())
    b.write_bytes(after.encode())
    results = {}
    repeated, codes = 0, set()
    for mode in MODES:
        for name, build in (("old", old), ("new", new)):
            done = subprocess.run([build, a, b, *options, *mode], capture_output=True, timeout=300)
            stdout = done.stdout
            if name == "old" and "--json" not in mode:
                stdout = spell_out_line_break(stdout)
            if name == "new" and "--json" not in mode:
                stdout = undo_doubled_backslash(stdout)
            results[name] = (done.returncode, stdout, done.stderr)
        if results["old"] != results["new"]:
            return seed, mode, 0, codes
        codes.add(results["new"][0])
        if mode == ["--json", "--summary"] and results["new"][0] != 2:
            line = next(l for l in results["new"][1].decode().splitlines() if "duplicateKeys" in l)
            repeated = int(line.split(":")[1].strip(" ,"))
    a.unlink()
    b.unlink()
    return seed, None, repeated, codes


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--old", required=True, type=lambda p: pathlib.Path(p).resolve())
    parser.add_argument("--new", required=True, type=lambda p: pathlib.Path(p).resolve())
    parser.add_argument("--pairs", default=1000, type=int)
    parser.add_argument("--seed", default=1, type=int)
    options = parser.parse_args()

    with tempfile.TemporaryDirectory() as tmp:
        folder = pathlib.Path(tmp)
        seeds = range(options.seed, options.seed + options.pairs)
        with ThreadPoolExecutor(4) as pool:
            results = list(pool.map(lambda s: run_pair(options.old, options.new, folder, s), seeds))

    different = [(seed, mode) for seed, mode, _, _ in results if mode]
    for seed, mode in different[:5]:
        print(f"DIFFERENT: seed {seed} with {' '.join(mode)}")
    print(
        f"{options.pairs} pairs from seed {options.seed}, {options.pairs * len(MODES)} comparisons: "
        f"{len(different)} different. "
        f"{sum(1 for r in results if r[2])} pairs had repeated keys (up to {max(r[2] for r in results)} in one pair), "
        f"{sum(1 for r in results if 2 in r[3])} were refused."
    )
    sys.exit(1 if different else 0)


if __name__ == "__main__":
    main()
