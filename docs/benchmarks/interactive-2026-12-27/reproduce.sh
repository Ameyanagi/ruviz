#!/usr/bin/env bash
# Run from the repository root with all three commits available locally.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=$(mktemp -d)
echo "Saving binaries, captures and timings in $out"
revisions=(602c2e8 f8b544e b257ac9)
for rev in "${revisions[@]}"; do
    dir="$out/$rev"
    mkdir -p "$dir/source" "$dir/src"
    git archive "$rev" Cargo.toml Cargo.lock README.md scripts/generate_gallery.rs src |
        tar -xf - -C "$dir/source"
    cp "$here/probe.rs" "$dir/src/main.rs"
    cp "$dir/source/Cargo.lock" "$dir/Cargo.lock"
    cat > "$dir/Cargo.toml" <<'TOML'
[package]
name = "render-probe"
version = "0.1.0"
edition = "2024"

[dependencies]
ruviz = { path = "source" }

[profile.release]
lto = true
codegen-units = 1
TOML
    (
        cd "$dir"
        rustc --version
        cargo build --release --target-dir target
        target/release/render-probe capture
    )
done

python3 - "$out" "${revisions[@]}" <<'PY'
import csv
import itertools
import statistics
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

out = Path(sys.argv[1])
revisions = sys.argv[2:]
order = list(itertools.permutations(revisions)) * 4
for workload in ("original", "visible"):
    samples = defaultdict(list)
    with (out / f"{workload}.csv").open("w", newline="") as file:
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(["round", "position", "commit", "initial_points",
                         *[f"frame_{i}_ns" for i in range(1, 14)]])
        for run, builds in enumerate(order, 1):
            for position, rev in enumerate(builds, 1):
                probe = out / rev / "target/release/render-probe"
                for line in subprocess.check_output([probe, workload], text=True).splitlines():
                    points, *times = map(int, line.split(","))
                    writer.writerow([run, position, rev, points, *times])
                    samples[points, rev].extend(times)

    print(workload, "initial points, commit, median (µs), p95 (µs)")
    for (points, rev), times in sorted(samples.items()):
        p95 = statistics.quantiles(times, n=100, method="inclusive")[94]
        print(f"{points}, {rev}, {statistics.median(times)/1000:.1f}, {p95/1000:.1f}")
PY
