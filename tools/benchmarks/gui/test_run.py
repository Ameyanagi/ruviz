"""Deterministic tests for the native probe statistics. No window is opened."""

import csv
import io
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

from tools.benchmarks.gui import compare, run
from tools.benchmarks.gui.run import aggregate, summarize


MS = 1_000_000


class FramePacingTests(unittest.TestCase):
    def test_comparison_runs_every_configuration_once_per_repeat(self):
        def fake_case(_binary, case, args):
            updates = int(case != "cached")
            return [args.width, args.height], [
                (0, 0, 1, MS), (4_000 * MS, updates, 1 + updates, MS),
            ]

        with (
            tempfile.TemporaryDirectory() as temp,
            patch.object(run, "build", return_value={k: k for k in run.HOSTS}),
            patch.object(run, "run_case", side_effect=fake_case),
            patch.object(run, "git", return_value=None),
            patch.object(run, "subprocess") as process,
            redirect_stdout(io.StringIO()),
        ):
            process.check_output.return_value = "rustc"
            compare.main(["--display-scale", "1", "--display-hz", "144", "--output-dir", temp])
            with (Path(temp) / "runs.csv").open(newline="") as f:
                rows = list(csv.DictReader(f))

        keys = {
            (r["width_px"], r["height_px"], r["host"], r["mode"], r["case"],
             r["vsync_requested"], r["producer_target_hz"], r["repeat"])
            for r in rows
        }
        self.assertEqual(len(keys), len(rows))
        self.assertEqual(len(rows), 159)
        self.assertEqual({r["height_px"] for r in rows}, {"360", "720", "1080"})
        for row in rows:
            if row["host"] == "gpui":
                self.assertEqual(row["vsync_requested"], "on")
            if row["case"] == "core":
                self.assertEqual(row["vsync_requested"], "")
            if row["case"] not in ("paced", "reactive"):
                self.assertEqual(row["producer_target_hz"], "")
            if row["case"] == "cached":
                self.assertEqual(row["fresh"], "0")
                self.assertEqual(row["fresh_p95_ms"], "")

    def test_repeated_runs_preserve_stalls_and_separate_hosts_and_cases(self):
        def sample(host, case, times):
            measurements = summarize([(t * MS, i, i, MS) for i, t in enumerate(times)])
            return {"host": host, "case": case, "size": [640, 360], **measurements}

        summary = aggregate([
            sample("iced", "paced", [0, 10, 20]),
            sample("egui", "paced", [0, 8, 16]),
            sample("iced", "reactive", [0, 50, 100]),
            sample("iced", "paced", [0, 1000]),
            sample("iced", "paced", [0, 20, 40]),
        ])
        self.assertEqual([r["repeats"] for r in summary], [3, 1, 1])
        self.assertEqual([r["fresh_hz"] for r in summary], [50, 125, 20])
        self.assertEqual(summary[0]["longest_gap_ms"], 1000)
        self.assertIsNone(summary[0]["fresh_p95_ms"])

    def test_cached_draws_never_count_as_new_bases(self):
        result = summarize([(t * MS, 0, 1, MS) for t in (100, 120, 140, 160)])
        self.assertEqual(result["draws_hz"], 50)
        self.assertEqual(result["fresh_hz"], 0)
        self.assertEqual(result["longest_gap_ms"], 60)
        self.assertIsNone(result["fresh_p95_ms"])
        self.assertIsNone(result["render_p50_ms"])

    def test_skipped_generations_count_only_once_and_repeats_do_not_count(self):
        result = summarize([
            (10 * MS, 80, 50, MS),
            (20 * MS, 82, 53, 2 * MS),
            (30 * MS, 83, 53, 9 * MS),
            (40 * MS, 85, 53, 7 * MS),
            (50 * MS, 86, 55, 4 * MS),
        ])
        self.assertEqual(result["inputs_hz"], 150)
        self.assertEqual(result["draws_hz"], 100)
        self.assertEqual(result["fresh_hz"], 50)
        self.assertEqual(result["render_p50_ms"], 2)
        self.assertEqual(result["render_p95_ms"], 4)
        self.assertEqual(result["fresh_p95_ms"], 30)

    def test_stalls_at_either_edge_are_visible(self):
        for times, longest in [((1, 2, 3, 100), 97), ((1, 90, 91, 92), 89)]:
            with self.subTest(times=times):
                result = summarize([
                    (t * MS, i, min(i, 2), MS) for i, t in enumerate(times)
                ])
                self.assertEqual(result["fresh_p95_ms"], 1)
                self.assertEqual(result["longest_gap_ms"], longest)

    def test_a_single_change_is_a_rate_but_has_no_complete_interval(self):
        result = summarize([(0, 0, 1, 0), (100 * MS, 14, 2, MS), (1000 * MS, 144, 2, MS)])
        self.assertEqual(result["fresh_hz"], 1)
        self.assertEqual(result["inputs_hz"], 144)
        self.assertIsNone(result["fresh_p95_ms"])
        self.assertEqual(result["longest_gap_ms"], 900)

    def test_timestamp_resolution_can_merge_nearby_paints(self):
        result = summarize([(0, 0, 1, 0), (0, 0, 1, 0), (MS, 1, 2, MS)])
        self.assertEqual(result["draws"], 2)
        self.assertEqual(result["fresh"], 1)

    def test_rejects_bad_sample_windows(self):
        for rows in ([], [(0, 0, 1, 0)], [(0, 0, 1, 0), (0, 1, 2, 0)],
                     [(0, 0, 2, 0), (1, 1, 1, 0)],
                     [(0, 2, 1, 0), (1, 1, 2, 0)],
                     [(0, 0, 1, 0), (3, 1, 2, 0), (2, 1, 2, 0)]):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                summarize(rows)


if __name__ == "__main__":
    unittest.main()
