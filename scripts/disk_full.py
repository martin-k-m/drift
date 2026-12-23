#!/usr/bin/env python3
"""Make --max-memory run out of disk, and check that it says so.

Every run must end one of two ways: the right report, or exit code 2 with the
reason and no report. Either way no temporary file may be left.

Two ways to fill the disk:

* a limit on the size of any one file (works anywhere on Unix, no root);
* a real small filesystem, given with --small-dir, for "No space left on device".

    python3 scripts/disk_full.py --drift target/release/drift
    sudo mount -t tmpfs -o size=8m tmpfs /mnt/small
    python3 scripts/disk_full.py --drift target/release/drift --small-dir /mnt/small
"""

import argparse
import pathlib
import resource
import signal
import subprocess
import sys
import tempfile


def write_pair(folder, rows, change_all):
    """With change_all every row differs, so the report outgrows the sorted runs."""
    columns = [f"column_number_{i}" for i in range(8)]
    header = "id," + ",".join(columns) + "\n"
    for name, value in (("before.csv", "a"), ("after.csv", "b" if change_all else "a")):
        with open(folder / name, "w", newline="") as out:
            out.write(header)
            for i in range(rows):
                out.write(f"{i * 7919 % rows}," + ",".join([value] * len(columns)) + "\n")
    return folder / "before.csv", folder / "after.csv"


def outcome(drift, a, b, temp, mode, file_limit=None):
    def limit():
        if file_limit:
            # Ignored, the signal becomes an ordinary "File too large" error.
            signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
            resource.setrlimit(resource.RLIMIT_FSIZE, (file_limit, file_limit))

    command = [drift, a, b, "--key", "id", *mode, "--max-memory", "256k", "--temp-dir", temp]
    return subprocess.run(command, capture_output=True, preexec_fn=limit, timeout=300)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--drift", required=True, type=lambda p: pathlib.Path(p).resolve())
    parser.add_argument("--small-dir", type=lambda p: pathlib.Path(p).resolve(), help="a small filesystem to fill")
    options = parser.parse_args()

    problems, counts = [], {"right report": 0, "clean refusal": 0}

    def judge(name, done, expected, reason, temp):
        left = list(temp.iterdir())
        if left:
            problems.append(f"{name}: left {len(left)} files")
        if (done.returncode, done.stdout) == (expected.returncode, expected.stdout):
            counts["right report"] += 1
        elif done.returncode == 2 and reason in done.stderr and b"temporary file in" in done.stderr and not done.stdout:
            counts["clean refusal"] += 1
        else:
            problems.append(f"{name}: exit {done.returncode}, {len(done.stdout)} bytes out, {done.stderr[:200]!r}")

    with tempfile.TemporaryDirectory() as tmp:
        folder = pathlib.Path(tmp)
        temp = folder / "temp"
        temp.mkdir()

        for change_all in (False, True):
            a, b = write_pair(folder, 20_000, change_all)
            for mode in (["--json"], ["--no-color"]):
                expected = subprocess.run([options.drift, a, b, "--key", "id", *mode], capture_output=True)
                for kib in (1, 16, 200, 600, 900, 1200, 1500, 2000, 3000, 5000, 8000, 100_000):
                    done = outcome(options.drift, a, b, temp, mode, kib * 1024)
                    name = f"file limit {kib} KiB {mode[0]} change_all={change_all}"
                    judge(name, done, expected, b"File too large", temp)
        print(f"file size limit: {counts}")

        if options.small_dir:
            counts.update({"right report": 0, "clean refusal": 0})
            small = options.small_dir
            for change_all in (False, True):
                for rows in range(5_000, 90_001, 5_000):
                    a, b = write_pair(folder, rows, change_all)
                    expected = subprocess.run([options.drift, a, b, "--key", "id", "--json"], capture_output=True)
                    done = outcome(options.drift, a, b, small, ["--json"])
                    judge(f"{rows} rows change_all={change_all}", done, expected, b"No space left on device", small)
            print(f"full filesystem: {counts}")
            if not all(counts.values()):
                problems.append("the sizes did not reach both outcomes; use a filesystem of about 8 MB")

    for problem in problems[:10]:
        print("PROBLEM:", problem)
    print(f"{len(problems)} problems")
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
