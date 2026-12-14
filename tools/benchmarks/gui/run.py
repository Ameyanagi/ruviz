#!/usr/bin/env python3
"""Compare fresh plot draws with cached redraws in native release windows."""

from __future__ import annotations

import argparse
import json
import math
import os
import platform
import subprocess
from datetime import datetime, timezone
from pathlib import Path
from statistics import median

ROOT = Path(__file__).resolve().parents[3]
HOSTS = ("gpui", "iced", "egui")
CASES = ("cached", "serial", "paced", "reactive")
# (elapsed ns, producer count, installed base generation, core render ns)
Sample = tuple[int, int, int, int]


def percentile(values: list[int], p: float) -> float | None:
    """Nearest rank in milliseconds. No interval is meaningful for one sample."""
    if not values:
        return None
    return sorted(values)[math.ceil(len(values) * p) - 1] / 1e6


def summarize(rows: list[Sample]) -> dict:
    if len(rows) < 2 or rows[-1][0] <= rows[0][0]:
        raise ValueError("need at least two draws over a nonzero duration")
    if any(any(after < before for before, after in zip(a[:3], b[:3]))
           for a, b in zip(rows, rows[1:])):
        raise ValueError("time, update count and base generation must never go backwards")
    # The first row is the last warm-up paint. Count transitions after that
    # baseline, including gaps and zero-progress runs in the elapsed time.
    seconds = (rows[-1][0] - rows[0][0]) / 1e9
    gaps = [b[0] - a[0] for a, b in zip(rows, rows[1:])]
    fresh = [b for a, b in zip(rows, rows[1:]) if a[2] != b[2]]
    fresh_gaps = [b[0] - a[0] for a, b in zip(fresh, fresh[1:])]
    # Boundary intervals are lower bounds. Keep them out of percentiles but
    # include them in the longest gap so a frozen start or end is visible.
    boundaries = [rows[0][0], *(row[0] for row in fresh), rows[-1][0]]
    longest = max(b - a for a, b in zip(boundaries, boundaries[1:]))
    render = [row[3] for row in fresh]
    inputs = rows[-1][1] - rows[0][1]
    return {
        "seconds": seconds,
        "inputs": inputs,
        "inputs_hz": inputs / seconds,
        "draws": len(gaps),
        "draws_hz": len(gaps) / seconds,
        "fresh": len(fresh),
        "fresh_hz": len(fresh) / seconds,
        "draw_p95_ms": percentile(gaps, 0.95),
        "draw_p99_ms": percentile(gaps, 0.99),
        "fresh_p50_ms": percentile(fresh_gaps, 0.5),
        "fresh_p95_ms": percentile(fresh_gaps, 0.95),
        "longest_gap_ms": longest / 1e6,
        "render_p50_ms": percentile(render, 0.5),
        "render_p95_ms": percentile(render, 0.95),
    }


def aggregate(runs: list[dict]) -> list[dict]:
    """Give each repetition equal weight, preserving the worst observed stall."""
    groups = {}
    for run in runs:
        groups.setdefault((run["host"], run["case"]), []).append(run)
    summary = []
    for (host, case), group in groups.items():
        row = {
            "host": host, "case": case, "size": group[0]["size"],
            "repeats": len(group),
            "longest_gap_ms": max(r["longest_gap_ms"] for r in group),
        }
        for metric in ("inputs_hz", "draws_hz", "fresh_hz", "draw_p95_ms", "draw_p99_ms",
                       "fresh_p50_ms", "fresh_p95_ms", "render_p50_ms", "render_p95_ms"):
            values = [r[metric] for r in group]
            # Do not silently omit a frozen run with no complete intervals.
            row[metric] = None if None in values else median(values)
        summary.append(row)
    return summary


def print_row(row: dict) -> None:
    width, height = row["size"]
    p95 = row["fresh_p95_ms"]
    wait = f"{p95:6.2f}" if p95 is not None else "     -"
    gap = f"{row['longest_gap_ms']:7.2f}" if row["case"] != "cached" else "      -"
    print(
        f"{row['host']:6} {row['case']:9} {width:4}x{height:<5} {row['inputs_hz']:8.1f}"
        f" {row['draws_hz']:8.1f} {row['fresh_hz']:8.1f}       {wait}      {gap}", flush=True,
    )


def git(*args: str) -> str | None:
    """Also allow running the harness from an unpacked source archive."""
    try:
        return subprocess.check_output(
            ["git", *args], cwd=ROOT, text=True, stderr=subprocess.DEVNULL,
        ).strip()
    except (FileNotFoundError, subprocess.CalledProcessError):
        return None


def build(hosts: list[str]) -> dict[str, Path]:
    binaries = {}
    env = os.environ.copy()
    env.setdefault("CARGO_TARGET_DIR", str(ROOT / "target/gui-bench"))
    for workspace, group in [("gui", ["iced", "egui"]), ("gpui", ["gpui"])]:
        selected = [name for name in group if name in hosts]
        if not selected:
            continue
        command = [
            "cargo", "build", "--release", "--locked", "--message-format=json-render-diagnostics",
            "--manifest-path", f"adapters/{workspace}/Cargo.toml",
        ]
        for name in selected:
            command.extend(["-p", f"ruviz-{name}", "--bench", f"{name}_frame_pacing"])
        output = subprocess.check_output(command, cwd=ROOT, text=True, env=env)
        for line in output.splitlines():
            artifact = json.loads(line)
            if artifact.get("executable") and artifact["target"]["kind"] == ["bench"]:
                host = artifact["target"]["name"].removesuffix("_frame_pacing")
                binaries[host] = Path(artifact["executable"])
    if set(hosts) - binaries.keys():
        raise RuntimeError(f"missing benchmark binaries for {set(hosts) - binaries.keys()}")
    return binaries


def run_case(binary: Path, case: str, args: argparse.Namespace) -> tuple[list[int], list[Sample]]:
    env = os.environ.copy()
    env.update(
        RUVIZ_FRAME_CASE=case,
        RUVIZ_FRAME_WARMUP=str(args.warmup),
        RUVIZ_FRAME_SECONDS=str(args.seconds),
        RUVIZ_FRAME_HZ=str(args.hz),
        RUVIZ_FRAME_WIDTH=str(args.width),
        RUVIZ_FRAME_HEIGHT=str(args.height),
        RUVIZ_FRAME_SCALE=str(args.scale or 1.0),
        RUVIZ_ICED_UPLOAD=args.iced_upload,
        RUVIZ_EGUI_RENDERER=args.egui_renderer,
        ICED_BACKEND="wgpu",
    )
    env.pop("ICED_PRESENT_MODE", None)
    env.pop("RUVIZ_FRAME_NO_VSYNC", None)
    if args.no_vsync:
        env["RUVIZ_FRAME_NO_VSYNC"] = "1"
    run = subprocess.run(
        [binary], cwd=ROOT, check=True, env=env, stdout=subprocess.PIPE, text=True,
        timeout=args.warmup + args.seconds + 25,
    )
    size = []
    rows: list[Sample] = []
    for line in run.stdout.splitlines():
        if line.startswith("RUVIZ_SIZE "):
            size = list(map(int, line.split()[1:]))
        elif line.startswith("RUVIZ_PAINT "):
            at, inputs, frame, render = map(int, line.split()[1:])
            rows.append((at, inputs, frame, render))
    if len(size) != 2 or min(size) <= 0:
        raise RuntimeError("no valid plot size reported; keep the benchmark window visible")
    return size, rows


def main(argv: list[str] | None = None) -> dict:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--frameworks", nargs="+", choices=HOSTS, default=list(HOSTS))
    parser.add_argument("--cases", nargs="+", choices=(*CASES, "core"), default=list(CASES))
    parser.add_argument("--width", type=int, default=640, help="logical pixels")
    parser.add_argument("--height", type=int, default=360, help="logical pixels")
    parser.add_argument("--scale", type=float, help="core scale, inferred from GUI or 1 when alone")
    parser.add_argument("--display-hz", type=float, help="known panel refresh for reporting only")
    parser.add_argument("--warmup", type=float, default=1.0)
    parser.add_argument("--seconds", type=float, default=5.0)
    parser.add_argument("--hz", type=float, default=144.0, help="paced producer rate")
    parser.add_argument("--repeats", type=int, default=1)
    parser.add_argument("--no-vsync", action="store_true", help="Iced and egui diagnostic only")
    parser.add_argument("--iced-upload", choices=("background", "redraw"), default="background")
    parser.add_argument("--egui-renderer", choices=("glow", "wgpu"), default="glow")
    parser.add_argument("--output", type=Path, default=ROOT / "generated/gui/frame-pacing.json")
    parser.add_argument("--raw-dir", type=Path, help="also write per-paint samples as CSV")
    args = parser.parse_args(argv)
    if not all(x is None or (math.isfinite(x) and x > 0) for x in (
        args.width, args.height, args.scale, args.warmup, args.seconds, args.hz, args.repeats,
        args.display_hz,
    )):
        parser.error("all numeric settings must be finite and positive")
    if args.no_vsync and "gpui" in args.frameworks:
        parser.error("use --frameworks iced egui for the --no-vsync diagnostic")

    if len(set(args.cases)) != len(args.cases) or len(set(args.frameworks)) != len(args.frameworks):
        parser.error("specify each framework and case once")
    # Run the windowless reference last so it can match the first native image.
    cases = sorted(args.cases, key=lambda case: case == "core")
    binaries = build(args.frameworks[:1] if cases == ["core"] else args.frameworks)
    results = []
    dirty = git("status", "--porcelain", "--untracked-files=normal")
    report = {
        "started_utc": datetime.now(timezone.utc).isoformat(),
        "platform": platform.platform(),
        "rust": subprocess.check_output(["rustc", "-V"], text=True, cwd=ROOT).strip(),
        "commit": git("rev-parse", "HEAD"),
        "dirty": bool(dirty) if dirty is not None else None,
        "profile": "release, default adapter features, CPU plot rasterization",
        "display_hz": args.display_hz,
        "logical_size": [args.width, args.height],
        "points": 2048,
        "target_input_hz": args.hz,
        "warmup_seconds": args.warmup,
        "vsync_requested": not args.no_vsync,
        "iced_upload": args.iced_upload,
        "egui_renderer": args.egui_renderer,
        "freshness": "installed base generation changes observed at draw, before scanout",
        "runs": results,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    print("Draws are native paint callbacks before scanout. Fresh counts new plot bases.")
    header = "host   case      backing       input/s  draw/s   fresh/s   fresh p95 ms   max gap ms"
    print(header, flush=True)
    for repeat in range(args.repeats):
        offset = repeat % len(args.frameworks)
        order = args.frameworks[offset:] + args.frameworks[:offset]
        for case in cases:
            for host in (order if case != "core" else args.frameworks[:1]):
                size, rows = run_case(binaries[host], case, args)
                if args.scale is None:
                    args.scale = min(size[0] / args.width, size[1] / args.height)
                if results and results[0]["size"] != size:
                    raise ValueError(f"unequal backing sizes: {results[0]['size']} vs {size}")
                name = host if case != "core" else "core"
                row = {"host": name, "case": case, "repeat": repeat + 1, "size": size, **summarize(rows)}
                results.append(row)
                print_row(row)
                if args.raw_dir:
                    args.raw_dir.mkdir(parents=True, exist_ok=True)
                    path = args.raw_dir / f"{name}-{case}-{repeat + 1}.csv"
                    path.write_text(
                        "elapsed_ns,producer_updates,base_generation,core_ns\n"
                        + "".join(f"{t},{n},{f},{r}\n" for t, n, f, r in rows)
                    )
                args.output.write_text(json.dumps(report, indent=2) + "\n")
    report["summary"] = aggregate(results)
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    if args.repeats > 1:
        print(f"\nMedian of {args.repeats} runs, retaining the worst gap.\n{header}")
        for row in report["summary"]:
            print_row(row)
    if args.display_hz and any(
        r["host"] != "core" and r["draws_hz"] > args.display_hz * 1.1 for r in results
    ):
        print("Some hosts issued more draw callbacks than the panel can display.")
    return report


if __name__ == "__main__":
    main()
