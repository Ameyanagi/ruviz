"""Repeat the native frame-pacing comparison and export one CSV row per run."""

from __future__ import annotations

import argparse
import csv
import math
from collections.abc import Iterator
from pathlib import Path

from tools.benchmarks.gui import run


def suites(scale: float) -> list[tuple[str, list[str]]]:
    """Share GPUI and core references between the two Iced/egui configurations."""

    def size(width: int, height: int) -> list[str]:
        return ["--width", str(round(width / scale)), "--height", str(round(height / scale))]

    small = size(640, 360)
    medium = size(1280, 720)
    large = size(1920, 1080)
    both = ["--frameworks", "iced", "egui"]
    alternate = ["--iced-upload", "redraw", "--egui-renderer", "wgpu"]
    continuous = ["--cases", "paced"]
    all_cases = ["--cases", *run.CASES]
    unsynced = both + continuous + ["--no-vsync"]
    native_open = both + ["--no-vsync", "--cases", "paced", "reactive"] + medium
    stress = unsynced + small + ["--hz", "240"]
    return [
        ("native-default", all_cases + ["core"] + medium),
        ("native-wgpu", both + all_cases + alternate + medium),
        ("large-wgpu", continuous + ["core"] + large + alternate),
        ("small-wgpu", continuous + ["core"] + small + alternate),
        ("native-open", native_open),
        ("native-open-wgpu", native_open + alternate),
        ("small-open", unsynced + small),
        ("small-open-wgpu", unsynced + small + alternate),
        ("small-default", both + continuous + small),
        ("large-default", both + continuous + large),
        ("large-open", unsynced + large),
        ("large-open-wgpu", unsynced + large + alternate),
        ("headroom-wgpu", stress + alternate),
        ("headroom-glow", stress),
    ]


def records(name: str, report: dict) -> Iterator[dict]:
    modes = {
        "gpui": "image", "iced": report["iced_upload"],
        "egui": report["egui_renderer"], "core": "cpu",
    }
    sync = "on" if report["vsync_requested"] else "off"
    for result in report["runs"]:
        row = result.copy()
        width, height = row.pop("size")
        host, case = row.pop("host"), row.pop("case")
        yield {
            "suite": name, "host": host, "mode": modes[host], "case": case,
            "repeat": row.pop("repeat"), "width_px": width, "height_px": height,
            "vsync_requested": sync if host != "core" else None,
            "producer_target_hz": report["target_input_hz"] if case in ("paced", "reactive") else None,
            **{k: round(v, 6) if isinstance(v, float) else v for k, v in row.items()},
        }


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--display-hz", type=float, help="known panel refresh for reporting only")
    parser.add_argument("--display-scale", type=float, default=2, help="physical pixels per logical pixel")
    parser.add_argument("--output-dir", type=Path, default=run.ROOT / "generated/gui/comparison")
    args = parser.parse_args(argv)
    if not math.isfinite(args.display_scale) or args.display_scale <= 0:
        parser.error("--display-scale must be finite and positive")

    common = ["--warmup", "1", "--seconds", "4", "--repeats", "3"]
    if args.display_hz is not None:
        common += ["--display-hz", str(args.display_hz)]
    rows = []
    sizes = {}
    for name, settings in suites(args.display_scale):
        print(f"Running {name}", flush=True)
        report = run.main(common + settings + [
            "--output", str(args.output_dir / f"{name}.json"),
            "--raw-dir", str(args.output_dir / name),
        ])
        logical = tuple(report["logical_size"])
        actual = report["runs"][0]["size"]
        if sizes.setdefault(logical, actual) != actual:
            raise ValueError("plot backing size changed between suites, keep windows on one display")
        rows.extend(records(name, report))
    output = args.output_dir / "runs.csv"
    with output.open("w", newline="", encoding="utf-8") as f:
        writer = csv.DictWriter(f, fieldnames=list(rows[0]), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    print(f"Wrote {len(rows)} runs to {output}")


if __name__ == "__main__":
    main()
