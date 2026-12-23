#!/usr/bin/env python3
"""Time two builds of drift on files where every key appears twice.

Prints the times and draws them as docs/img/scaling.svg.

    python3 scripts/scaling.py --old path/to/old/drift --new target/release/drift
"""

import argparse
import pathlib
import subprocess
import tempfile
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
SIZES = [25_000, 50_000, 100_000, 200_000]


def seconds(build, path, expected):
    """Best of three runs, or one run when a single run is already slow."""
    times = []
    for _ in range(3):
        started = time.perf_counter()
        done = subprocess.run([build, path, path, "--key", "id", "--summary", "--no-color"], capture_output=True, check=True)
        times.append(time.perf_counter() - started)
        assert expected in done.stdout.decode(), done.stdout.decode()
        if times[-1] > 10:
            break
    return min(times)


def figure(rows):
    width, height, left, right, top, bottom = 1000, 520, 90, 190, 90, 70
    highest = max(max(old, new) for _, _, old, new in rows)
    ceiling = next(step for step in (10, 20, 50, 100, 200, 500, 1000, 5000) if step >= highest)
    x = lambda n: left + (width - left - right) * n / SIZES[-1]
    y = lambda s: height - bottom - (height - top - bottom) * s / ceiling
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" '
        'font-family="system-ui, Segoe UI, Arial, sans-serif" font-size="17" fill="#15233b">',
        f'<rect width="{width}" height="{height}" fill="#fff"/>',
        f'<text x="{left}" y="34" font-size="23" font-weight="700">Time to compare two files where every key appears twice</text>',
        f'<text x="{left}" y="60" fill="#53617a">Seconds, by rows in each file. Release builds, same machine, same output.</text>',
    ]
    for i in range(6):
        value = ceiling * i / 5
        out.append(f'<path d="M{left} {y(value):.1f}H{width - right}" stroke="#d7dee9"/>')
        out.append(f'<text x="{left - 12}" y="{y(value) + 6:.1f}" text-anchor="end" fill="#53617a">{value:g}</text>')
    for n, *_ in rows:
        out.append(f'<text x="{x(n):.1f}" y="{height - bottom + 28}" text-anchor="middle" fill="#53617a">{n:,}</text>')
    out.append(f'<text x="{(left + width - right) / 2}" y="{height - 14}" text-anchor="middle" fill="#53617a">rows</text>')
    for column, colour, name, lift in ((2, "#ab1a39", "before the fix", -12), (3, "#2b47d6", "after the fix", -12)):
        points = [(x(row[0]), y(row[column]), row[column]) for row in rows]
        line = " ".join(f"{px:.1f},{py:.1f}" for px, py, _ in points)
        out.append(f'<polyline points="{line}" fill="none" stroke="{colour}" stroke-width="3"/>')
        for px, py, value in points:
            out.append(f'<circle cx="{px:.1f}" cy="{py:.1f}" r="5" fill="{colour}"/>')
            # The smallest old times sit on top of the new ones, so label only the new there.
            if column == 3 or value > ceiling / 20:
                out.append(f'<text x="{px:.1f}" y="{py + lift:.1f}" text-anchor="middle" fill="{colour}">{value:.2f}</text>')
        px, py, _ = points[-1]
        out.append(f'<text x="{px + 16:.1f}" y="{py + 6:.1f}" fill="{colour}" font-weight="700">{name}</text>')
    out.append("</svg>")
    return "\n".join(out) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--old", required=True, type=lambda p: pathlib.Path(p).resolve())
    parser.add_argument("--new", required=True, type=lambda p: pathlib.Path(p).resolve())
    options = parser.parse_args()

    rows, unique = [], []
    with tempfile.TemporaryDirectory() as tmp:
        for n in SIZES:
            twice, once = pathlib.Path(tmp) / "twice.csv", pathlib.Path(tmp) / "once.csv"
            twice.write_text("id,v\n" + "".join(f"{i // 2},{i % 7}\n" for i in range(n)))
            once.write_text("id,v\n" + "".join(f"{i},{i % 7}\n" for i in range(n)))
            note = f"{n // 2} duplicate key(s)"
            rows.append((n, "twice", seconds(options.old, twice, note), seconds(options.new, twice, note)))
            unique.append((n, seconds(options.old, once, "rows"), seconds(options.new, once, "rows")))

    print("rows      every key twice: before  after     unique keys: before  after")
    for (n, _, old, new), (_, old_once, new_once) in zip(rows, unique):
        print(f"{n:>7}   {old:>24.2f} s {new:>6.2f} s   {old_once:>18.2f} s {new_once:>5.2f} s")
    (ROOT / "docs/img/scaling.svg").write_text(figure(rows))
    print("wrote docs/img/scaling.svg")


if __name__ == "__main__":
    main()
