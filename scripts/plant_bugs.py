#!/usr/bin/env python3
"""Put bugs into the sort and merge on purpose, and check that they are caught.

A test that has never failed proves little. Each bug below is applied to a copy
of the source, built, and run against the unchanged build with
compare_modes.py, or against disk_full.py. Every one has to fail.

    python3 scripts/plant_bugs.py
"""

import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
FILE = "src/external.rs"

# (what is wrong, which check, [(a line as it is, the line with the bug)])
BUGS = [
    (
        'equal keys leave the merge in the wrong order',
        "compare",
        [('.then(other.run.cmp(&self.run))', '.then(self.run.cmp(&other.run))')],
    ),
    (
        'the sort within a run forgets the order rows were read',
        "compare",
        [('.then(x.cmp(&y))', '')],
    ),
    (
        'a repeated key keeps its first row, not its last',
        "compare",
        [('std::mem::swap(row, &mut self.ahead);', 'if !repeated { std::mem::swap(row, &mut self.ahead); }')],
    ),
    (
        'zero bytes in a key are not escaped',
        "compare",
        [('if byte == 0 {\n                out.push(255);', 'if byte == 0 && false {\n                out.push(255);')],
    ),
    (
        'a merge pass drops the runs left over',
        "compare",
        [('runs.segments().chunks(at_once)', 'runs.segments().chunks_exact(at_once)')],
    ),
    (
        'rows still in memory are not written at the end of a file',
        "compare",
        [('sorter.spill(&mut out).map_err(|e| temp_error(&e))?;', 'sorter.starts.clear(); sorter.rows.clear();')],
    ),
    (
        'keys repeated only in the second file are not reported',
        "compare",
        [('|| (in_after && a_key == Some(true))', '|| false')],
    ),
    (
        'a character cut by the block edge is lost',
        "compare",
        [('self.partial = filled - whole;', 'self.partial = 0;')],
    ),
    (
        'items that are not stored are not counted',
        "compare",
        [('self.count += 1;\n        if self.count <= self.keep {', 'if self.count < self.keep {\n            self.count += 1;')],
    ),
    (
        "errors storing the report are ignored",
        "disk",
        [
            ("report.changed.push(&Change {", "let _ = report.changed.push(&Change {"),
            ("fields,\n                    })?;", "fields,\n                    });"),
            ("        self.out.flush()\n    }", "        let _ = self.out.flush();\n        Ok(())\n    }"),
        ],
    ),
]


def build(tree):
    env = {**os.environ, "CARGO_TARGET_DIR": str(tree / "target")}
    subprocess.run(["cargo", "build", "--release", "--quiet", "-j", "4"], cwd=tree, env=env, check=True)
    return tree / "target/release/drift"


def main():
    with tempfile.TemporaryDirectory() as tmp:
        tree = pathlib.Path(tmp) / "tree"
        tree.mkdir()
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copy(ROOT / name, tree / name)
        shutil.copytree(ROOT / "src", tree / "src")
        source = (tree / FILE).read_text()

        good = pathlib.Path(tmp) / "good"
        shutil.copy(build(tree), good)

        missed = []
        for number, (what, check, changes) in enumerate(BUGS, 1):
            broken = source
            for line, bug in changes:
                assert broken.count(line) == 1, f"bug {number} no longer matches the source: {line!r}"
                broken = broken.replace(line, bug)
            (tree / FILE).write_text(broken)
            drift = build(tree)
            if check == "compare":
                command = ["compare_modes.py", "--reference", good, "--drift", drift, "--pairs", "3000", "--stop-after", "1"]
            else:
                command = ["disk_full.py", "--drift", drift]
            done = subprocess.run([sys.executable, ROOT / "scripts" / command[0], *command[1:]], capture_output=True, text=True)
            said = next((l for l in done.stdout.splitlines() if l.startswith(("DIFFERENT", "PROBLEM"))), "")
            caught = done.returncode == 1 and said
            if not caught:
                missed.append(what)
            print(f"{number:>2}. {'caught' if caught else 'MISSED'}: {what}")
            print(f"      {said[:110]}", flush=True)

    print(f"{len(BUGS) - len(missed)} of {len(BUGS)} planted bugs caught")
    sys.exit(1 if missed else 0)


if __name__ == "__main__":
    main()
