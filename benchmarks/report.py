"""Render only the marked README section from a completed run."""

import json
from pathlib import Path
from statistics import median

data = json.loads(Path("benchmarks/results.json").read_text())
grids = ("h3", "s2")
banks = data["h3"]["empirical"]
lines = [
    (
        f"The NOAA inventory has {data['h3']['rows']:,} stations at "
        f"{data['distinct_coordinates']:,} distinct coordinate pairs. "
        f"Of {banks['banks']:,} FDIC reports, {banks['matched']:,} matched a main office. "
        f"The matched institutions reported ${banks['assets_thousands'] * 1000:,} in assets."
    ),
    "",
    "| Grid | Station cells | Bank rollup level | Occupied parents | Most offices in one parent | Parent ID (hex) | Assets there ($ thousands) |",
    "|---|---:|---:|---:|---:|---|---:|",
]
for g in grids:
    row = data[g]
    e = row["empirical"]
    lines.append(
        f"| {g.upper()} {row['level']} | {row['distinct_cells']:,} | {e['parent_level']} | "
        f"{e['occupied_parents']:,} | {e['busiest_count']} | `{e['busiest_parent_hex']}` | "
        f"{e['busiest_assets_thousands']:,} |"
    )

lines += [
    "",
    f"### Station indexing on {data['cpu']} ({data['utc'][:10]} UTC)",
    "",
    (
        "Medians in milliseconds for nine runs after one warmup. Workers apply to Rust and Clang. "
        "The Python and R columns repeat the same default API measurements for both comparisons. "
        "Each speedup divides the reference median by the Rust median."
    ),
    "",
    "| Grid | Workers | Rust | Clang | Python | R | vs Clang | vs Python | vs R | Max ID error |",
    "|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|",
]
for g in grids:
    row = data[g]
    med = row["median_ms"]
    for engine, samples in row["samples_ns"].items():
        assert len(samples) == 9 and median(samples) / 1e6 == med[engine]
        assert row["parity"][engine]["checksum_delta"] == 0
    assert len({v["ids_sha256"] for v in row["parity"].values()}) == 1
    for rust, ratios in row["speedup"].items():
        n = rust.split("_")[1]
        refs = [f"clang_{n}", "python", "r"]
        times = [f"{med[k]:.3f}" if k in med else "—" for k in [rust, *refs]]
        speeds = [f"{ratios[k]:.2f}×" if k in ratios else "—" for k in refs]
        error = max(
            row["parity"][k]["max_abs_error"] for k in [rust, *refs] if k in med
        )
        lines.append(
            f"| {g.upper()} {row['level']} | {n} | "
            + " | ".join(times + speeds)
            + f" | {error} |"
        )

lines += [
    "",
    "| Grid | Sum of IDs modulo 2⁶⁴ | Largest checksum difference | Largest absolute rollup error ($ thousands) |",
    "|---|---:|---:|---:|",
]
for g in grids:
    p = list(data[g]["parity"].values())
    lines.append(
        f"| {g.upper()} | `{p[0]['checksum_u64']}` | {max(abs(x['checksum_delta']) for x in p)} | "
        f"{data[g]['empirical']['max_abs_group_error']:g} |"
    )

readme = Path("README.md")
before, rest = readme.read_text().split("<!-- receipts -->")
_, after = rest.split("<!-- /receipts -->")
readme.write_text(
    before + "<!-- receipts -->\n" + "\n".join(lines) + "\n<!-- /receipts -->" + after
)
