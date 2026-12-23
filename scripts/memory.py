#!/usr/bin/env python3
"""Measure peak memory, time and temporary disk, in memory and with --max-memory.

Makes pairs of CSV files of each size in --work (deleted afterwards), compares
them with the full JSON report, checks that every mode printed the same bytes,
and draws docs/img/memory.svg. Linux only: it needs GNU time and /proc.

    python3 scripts/memory.py --drift target/release/drift --work /some/big/disk

--check is the short form CI runs. It caps the address space and requires that
the in-memory mode fails under the cap while --max-memory gives the right answer
under the same cap.
"""

import argparse
import hashlib
import json
import os
import pathlib
import resource
import subprocess
import sys
import tempfile
import threading
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
UNITS = {"K": 1 << 10, "M": 1 << 20, "G": 1 << 30}
REGIONS = ["north", "south", "east", "west"]
STATES = ["pending", "paid", "shipped"]


def size(text):
    return int(text[:-1]) * UNITS[text[-1]]


def write_pair(folder, rows):
    """Two exports of the same table in different row orders.

    In the second, 1 row in 100 has a new status, 1 in 200 is gone and as many
    are new. Rows are written in a scrambled order without holding them all.
    """

    def line(i, state):
        return f"{i},{REGIONS[i % 4]},{state},{i * 7919 % 100000 / 100:.2f},order {i % 1000} of batch {i % 97}\n"

    def scrambled(count, step):
        # step is prime and larger than count, so this visits every id once.
        return ((k * step + 11) % count for k in range(count))

    paths = folder / "before.csv", folder / "after.csv"
    for path, step, is_after in ((paths[0], 1_000_000_007, False), (paths[1], 998_244_353, True)):
        with open(path, "w", newline="") as out:
            out.write("id,region,status,total,note\n")
            block = []
            for i in scrambled(rows, step):
                if is_after and i % 200 == 7:
                    continue
                state = STATES[(i + (is_after and i % 100 == 1)) % 3]
                block.append(line(i, state))
                if len(block) == 10_000:
                    out.write("".join(block))
                    block = []
            if is_after:
                block += [line(i, "new") for i in range(rows, rows + rows // 200)]
            out.write("".join(block))
    return paths


def temp_bytes(pid, temp):
    """Bytes held in drift's unnamed temporary files right now."""
    total = 0
    try:
        for fd in os.listdir(f"/proc/{pid}/fd"):
            link = f"/proc/{pid}/fd/{fd}"
            if os.readlink(link).startswith(str(temp)):
                total += os.stat(link).st_size
    except OSError:
        pass  # the process or the file has just gone
    return total


def run(command, cap=None, gnu_time=None, temp=None):
    """Run drift, hashing its output without storing it."""

    def limit():
        if cap:
            resource.setrlimit(resource.RLIMIT_AS, (cap, cap))

    with tempfile.NamedTemporaryFile("r") as measured:
        wrapped = [gnu_time, "-f", "%M %e", "-o", measured.name, *command] if gnu_time else command
        process = subprocess.Popen(wrapped, stdout=subprocess.PIPE, stderr=subprocess.PIPE, preexec_fn=limit)
        peak_temp = [0]

        def watch():
            children = f"/proc/{process.pid}/task/{process.pid}/children"
            while process.poll() is None:
                try:
                    pids = open(children).read().split() if gnu_time else [process.pid]
                except OSError:
                    pids = []
                for pid in pids:
                    peak_temp[0] = max(peak_temp[0], temp_bytes(pid, temp))
                time.sleep(0.05)

        watcher = threading.Thread(target=watch) if temp else None
        if watcher:
            watcher.start()
        digest, length = hashlib.sha256(), 0
        while chunk := process.stdout.read(1 << 20):
            digest.update(chunk)
            length += len(chunk)
        errors = process.stderr.read().decode(errors="replace")
        code = process.wait()
        if watcher:
            watcher.join()
        result = {"code": code, "sha256": digest.hexdigest(), "report_bytes": length, "errors": errors.strip()}
        if gnu_time:
            kib, seconds = measured.read().split()[-2:]
            result.update(peak_mb=int(kib) / 1024, seconds=float(seconds), temp_mb=peak_temp[0] / 2**20)
    return result


def check(drift, work):
    with tempfile.TemporaryDirectory(dir=work) as tmp:
        folder = pathlib.Path(tmp)
        a, b = write_pair(folder, 400_000)
        command = [drift, a, b, "--key", "id", "--json"]
        bounded = [*command, "--max-memory", "64M", "--temp-dir", folder]
        cap = size("160M")
        free = run(command)
        capped = run(command, cap=cap)
        outside = run(bounded, cap=cap)
    print(f"400,000 rows, in memory, no cap: exit {free['code']}, {free['report_bytes']} bytes of report")
    print(f"in memory, address space capped at 160 MB: exit {capped['code']}: {capped['errors'][:80]}")
    print(f"--max-memory 64M, capped at 160 MB: exit {outside['code']}, same report: {outside['sha256'] == free['sha256']}")
    good = free["code"] == 1 and capped["code"] not in (0, 1) and outside["code"] == 1 and outside["sha256"] == free["sha256"]
    sys.exit(0 if good else 1)


def figure(results, limits, cap):
    modes = ["in memory", *[f"--max-memory {m}" for m in limits]]
    colours = ["#ab1a39", "#2b47d6", "#1c7c54", "#8a5a00"]
    width, height, top, bottom = 1000, 560, 150, 70
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" '
        'font-family="system-ui, Segoe UI, Arial, sans-serif" font-size="15" fill="#15233b">',
        f'<rect width="{width}" height="{height}" fill="#fff"/>',
        '<text x="40" y="36" font-size="23" font-weight="700">Comparing two large CSV files: peak memory and time</text>',
        f'<text x="40" y="62" fill="#53617a">Full JSON report, one machine, one run each, byte-identical output. Every run was capped at {cap} of address space.</text>',
    ]
    x = 40
    for mode, colour in zip(modes, colours):
        out.append(f'<rect x="{x}" y="80" width="14" height="14" fill="{colour}"/><text x="{x + 20}" y="92">{mode}</text>')
        x += 40 + 8 * len(mode) + 20
    panels = (("peak_mb", "Peak memory, MB (log scale)", 50, True), ("seconds", "Seconds", 540, False))
    import math

    for key, title, left, log in panels:
        wide = 420
        values = [r[key] for _, _, _, runs in results for r in runs if r["code"] == 1]
        ceiling = max(values) * (2 if log else 1.15)
        floor = 4
        scale = (lambda v: math.log(v / floor) / math.log(ceiling / floor)) if log else (lambda v: v / ceiling)
        base = height - bottom
        out.append(f'<text x="{left}" y="128" font-weight="700">{title}</text>')
        out.append(f'<path d="M{left} {base}H{left + wide}" stroke="#15233b"/>')
        group = wide / len(results)
        bar = (group - 24) / len(modes)
        for g, (rows, pair_mb, _, runs) in enumerate(results):
            gx = left + g * group + 12
            for i, r in enumerate(runs):
                bx = gx + i * bar
                if r["code"] != 1:
                    out.append(
                        f'<text transform="translate({bx + bar / 2 + 4:.1f},{base - 8}) rotate(-90)" fill="{colours[i]}" '
                        f'font-size="14">did not finish</text>'
                    )
                    continue
                tall = max(2, scale(r[key]) * (base - top))
                out.append(f'<rect x="{bx + 1:.1f}" y="{base - tall:.1f}" width="{bar - 2:.1f}" height="{tall:.1f}" fill="{colours[i]}"/>')
                label = f"{r[key]:,.0f}" if r[key] >= 10 else f"{r[key]:.1f}"
                out.append(
                    f'<text x="{bx + bar / 2:.1f}" y="{base - tall - 5:.1f}" text-anchor="middle" font-size="12">{label}</text>'
                )
            middle = gx + (group - 24) / 2
            out.append(f'<text x="{middle:.1f}" y="{base + 22}" text-anchor="middle">{rows / 1e6:g}M rows</text>')
            out.append(f'<text x="{middle:.1f}" y="{base + 42}" text-anchor="middle" fill="#53617a">{pair_mb:,.0f} MB of CSV</text>')
    out.append("</svg>")
    return "\n".join(out) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--drift", required=True, type=lambda p: pathlib.Path(p).resolve())
    parser.add_argument("--work", type=lambda p: pathlib.Path(p).resolve(), help="where the large files go")
    parser.add_argument("--rows", default="1000000,10000000,40000000")
    parser.add_argument("--limits", default="64M,256M")
    parser.add_argument("--cap", default="12G", help="address space allowed to every run")
    parser.add_argument("--check", action="store_true")
    options = parser.parse_args()
    if options.check:
        check(options.drift, options.work)

    gnu_time = "/usr/bin/time"
    limits = options.limits.split(",")
    results = []
    for rows in map(int, options.rows.split(",")):
        with tempfile.TemporaryDirectory(dir=options.work) as tmp:
            folder = pathlib.Path(tmp)
            a, b = write_pair(folder, rows)
            pair_mb = (a.stat().st_size + b.stat().st_size) / 2**20
            temp = folder / "temp"
            temp.mkdir()
            command = [str(options.drift), str(a), str(b), "--key", "id", "--json"]
            runs = []
            for limit in [None, *limits]:
                extra = ["--max-memory", limit, "--temp-dir", str(temp)] if limit else []
                runs.append(run([*command, *extra], size(options.cap), gnu_time, temp if limit else None))
                r = runs[-1]
                print(
                    f"{rows:>10,} rows {pair_mb:>7,.0f} MB  {limit or 'in memory':>9}: exit {r['code']}  "
                    f"peak {r['peak_mb']:>8,.1f} MB  {r['seconds']:>7.2f} s  temp {r['temp_mb']:>7,.0f} MB  "
                    f"report {r['report_bytes']:,} B  {r['sha256'][:12]}",
                    flush=True,
                )
                if r["code"] != 1:
                    print("    " + r["errors"][:200])
            assert not list(temp.iterdir()), "temporary files left behind"
            results.append((rows, pair_mb, limits, runs))

    finished = [{r["sha256"] for r in runs if r["code"] == 1} for *_, runs in results]
    assert all(len(f) == 1 for f in finished), "the modes disagree"
    assert all(r["code"] == 1 for *_, runs in results for r in runs[1:]), "a bounded run failed"
    print("every finished run of each size printed the same bytes")
    (ROOT / "docs/img/memory.svg").write_text(figure(results, limits, options.cap.replace("G", " GB")))
    print("wrote docs/img/memory.svg")
    print(json.dumps([{"rows": n, "csv_mb": mb, "runs": runs} for n, mb, _, runs in results]))


if __name__ == "__main__":
    main()
