# hexgrid-rs

Index longitude and latitude columns, cover polygons and aggregate records on H3 or S2 grids. The Rust library works on Arrow arrays. The CLI reads Parquet, CSV and flat JSON and writes Parquet with unsigned 64-bit cell IDs.

## Two real workloads

[NOAA stations and FDIC reports](data/MANIFEST.md) ship with the repository. The station workload indexes the complete inventory once per run. The bank workload indexes main offices, rolls up to coarser parents and checks every group against an independent Python aggregation.

<!-- receipts -->
The NOAA inventory has 133,041 stations at 131,613 distinct coordinate pairs. Of 4,267 FDIC reports, 4,172 matched a main office. The matched institutions reported $26,615,511,719,000 in assets.

| Grid | Station cells | Bank rollup level | Occupied parents | Most offices in one parent | Parent ID (hex) | Assets there ($ thousands) |
|---|---:|---:|---:|---:|---|---:|
| H3 9 | 130,071 | 5 | 2,982 | 27 | `852a100ffffffff` | 108,959,784 |
| S2 16 | 131,098 | 10 | 3,313 | 24 | `89c2590000000000` | 141,556,616 |

### Station indexing on Apple M4 (2026-12-31 UTC)

Medians in milliseconds for nine runs after one warmup. Workers apply to Rust and Clang. The Python and R columns repeat the same default API measurements for both comparisons. Each speedup divides the reference median by the Rust median.

| Grid | Workers | Rust | Clang | Python | R | vs Clang | vs Python | vs R | Max ID error |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| H3 9 | 1 | 24.959 | 41.867 | 52.974 | 61.582 | 1.68× | 2.12× | 2.47× | 0 |
| H3 9 | 10 | 3.756 | 5.680 | 52.974 | 61.582 | 1.51× | 14.10× | 16.39× | 0 |
| S2 16 | 1 | 1.495 | 1.852 | 8.167 | 4.863 | 1.24× | 5.46× | 3.25× | 0 |
| S2 16 | 10 | 0.376 | 0.396 | 8.167 | 4.863 | 1.05× | 21.70× | 12.92× | 0 |

| Grid | Sum of IDs modulo 2⁶⁴ | Largest checksum difference | Largest absolute rollup error ($ thousands) |
|---|---:|---:|---:|
| H3 | `17622427494675249231` | 0 | 0 |
| S2 | `5399637697310490624` | 0 | 0 |
<!-- /receipts -->

The FDIC join uses September 2026 reports and December 2026 office locations. The 95 reports without a matching certificate have null coordinates and contribute nothing to the rollups. Assets are assigned to the main office. The table says nothing about the geographic distribution of deposits or lending. Cell areas and the two grids’ scales differ.

### What the timings include

[Raw samples, tool versions, hashes and per-engine errors](benchmarks/results.json) cover coordinate indexing only. Inputs are contiguous double-precision latitude and longitude arrays. Timers exclude reading, process startup, warmup, validation of outputs and serialization. Rust includes Arrow result allocation and coordinate checks. C validates coordinates and reuses its output. Both native parallel paths launch workers inside the timer and distribute 1,024-row blocks. Small differences, particularly for sub-millisecond S2 runs, can change sign with system load.

- Rust uses native CPU targeting and the workspace release profile. Clang builds Uber H3 4.5.0 from pinned source and a local S2 projection with four-level Hilbert lookups. On ARM64 it uses `-O3 -mcpu=native -flto -ffp-contract=off`.
- Python uses h3-py integer calls and vectorized NumPy S2. R uses the vector APIs of h3r and s2. R returns H3 strings and native S2 cells. Conversion of results to common UInt64 IDs happens outside the timer.
- Every output is checked against h3-py or s2sphere, including the CLI round trip. The H3 oracle shares upstream code with the C baseline. The S2 C implementation is local, while R’s s2 package uses S2Geometry. The comparison does not measure DuckDB query execution, polyfill, rollup or file throughput.

## CLI

Build with `cargo build --release --locked`. Use a new output path for every command.

```sh
target/release/hexgrid h3 index 9 data/banks.csv banks.parquet
target/release/hexgrid h3 rollup 5 banks.parquet totals.parquet
target/release/hexgrid h3 disk 2 banks.parquet neighborhoods.parquet
target/release/hexgrid s2 index 16 data/stations.csv.gz stations.parquet
target/release/hexgrid s2 fill 12 overlap 'POLYGON ((179 0,-179 0,-179 1,179 1,179 0))' cover.parquet
printf '%s\n' '{"lat":42.36,"lon":-71.06,"weight":3}' '{"lat":null,"lon":1}' > points.jsonl
target/release/hexgrid s2 index 16 points.jsonl points.parquet
```

Each command starts with `hexgrid h3|s2`. Levels are H3 resolutions 0–15 or S2 levels 0–30.

| Command before input and output paths | Input columns | Output |
|---|---|---|
| `index LEVEL` | Float64 `lat`, `lon` in degrees | Original columns plus UInt64 `cell` |
| `parent LEVEL` | UInt64 `cell` | Ancestor `cell` |
| `children LEVEL` | UInt64 `cell` | One list of descendant `cells` per row |
| `disk K` | UInt64 `cell` | One list of `cells` at most K edge hops away, including the origin |
| `compact` | UInt64 `cell` | Sorted compacted `cell` set |
| `rollup LEVEL` | UInt64 `cell`, optional Float64 `weight` | Sorted parent `cell`, UInt64 `count`, Float64 `sum` |
| `fill-column LEVEL MODE` | UTF-8 `polygon` with WKT POLYGON values | One list of `cells` per row |

For one polygon, use `hexgrid s2 fill LEVEL MODE WKT_POLYGON OUT.parquet` with a WKT literal in place of the input path. Coordinates are longitude then latitude. Interior rings cut holes. Modes are `center`, `full` and `overlap`.

Text files use a CSV header or the first JSON object’s keys. Extensions are `.csv`, `.json`, `.jsonl` and `.ndjson`, optionally with `.gz`. CSV and JSON object streams are batched. JSON arrays load into memory. Later objects may omit keys but cannot add new ones. The reader parses `lat`, `lon` and `weight` as Float64 and `cell` as decimal UInt64. Quote large IDs for clients with limited integer precision. Blank numeric fields, null, NA, N/A and NaN strings become nulls. Other scalar columns become UTF-8 text. Malformed numbers, duplicate CSV headers and nested JSON fail the command.

Missing, non-finite or out-of-range coordinates yield nulls. Latitude must be within ±90° and longitude within ±180°. Nulls propagate through row-wise operations. Compaction skips nulls and duplicates. Rollups skip null cells and null weights, use unit weights when the column is absent and reject non-finite sums. Invalid cell IDs or hierarchy directions return errors. A cell ID carries no separate grid tag, so keep the grid consistent across commands.

## Rust

Use `hexgrid-core` from `crates/hexgrid-core` with `arrow-array` 60.3.0.

```rust
use arrow_array::{Float64Array, UInt64Array};
use hexgrid_core::{Grid, Result, Rollup};

fn counts(lat: &Float64Array, lon: &Float64Array)
    -> Result<(UInt64Array, UInt64Array, Float64Array)>
{
    let cells = Grid::S2.index(16, lat, lon)?;
    let mut totals = Rollup::new(Grid::S2, 12)?;
    totals.update(&cells, None)?;
    totals.finish()
}
```

For large arrays `index` uses up to ten scoped workers. Use `index_with_threads(level, lat, lon, 1)` inside an existing query worker pool. Call `update` once per batch. Discard the accumulator on error. For geometry inputs, `Grid::fill` accepts a `geo::Polygon<f64>` and `Grid::fill_column` accepts an Arrow `StringArray`.

## Algorithms and limits

- [H3](https://github.com/HydroniumLabs/h3o) uses h3o for icosahedral indexing, pentagon-aware traversal, compaction and polygon tiling. The three modes use ContainsCentroid, ContainsBoundary and Covers. Mixed-level compaction merges complete sibling groups bottom up and removes descendants of retained ancestors. Polygon edges follow the tiler's longitude/latitude model and transmeridian heuristic.
- [S2](https://github.com/yjh0502/rust-s2) projects a unit vector onto its dominant cube face. For each face coordinate u, compute r = √(1 + 3|u|) and s = r/2 for u ≥ 0, otherwise s = 1 − r/2. Quantize with min(2³⁰ − 1, floor(2³⁰s)). AArch64 NEON handles u and v together. Other architectures use scalar arithmetic. An 8 KiB Hilbert lookup table consumes five levels per step. The level marker is bit 2(30 − level), counting from zero.
- S2 coverage visits six faces in Hilbert order and partitions candidate edges in place at each subdivision. Gnomonic projection gives a planar point-in-polygon test for minor great-circle arcs. Clipping each boundary chord against the cell's four inward planes detects edge crossings and rings inside a cell. Full coverage requires strict interior containment. Overlap includes contact with an eight-machine-epsilon tolerance on unit-vector dot products. Vertices must lie in the open hemisphere around the exterior vertex mean. Geometry uses floating point.
- S2 disks use breadth-first edge traversal. S2 compaction normalizes mixed-level unions. Neither grid has constant cell area. Use cell-specific areas for density calculations.
- CLI batches hold up to 65,536 rows. Expansion and coverage have a 10 million cell budget per batch. H3 uses conservative size estimates and may reject smaller results. Compaction retains the input set in memory. Rollups retain one compensated sum and count per group. The CLI supports uncompressed, Snappy, Zstandard and gzip Parquet.

## Local verification

Run `./scripts/verify.sh` from a checkout with Rust, rustfmt, Clippy, Clang, curl, uv and a system IANA `zone.tab`. The script rejects hosted workflows and tracked runner artifacts, builds and tests in release mode, runs cross-engine and file checks, then refreshes the JSON and marked tables above. IANA coordinates are used only for all-level correctness tests.

When Rscript is on PATH, verification requires h3r and s2. The setup script installs missing packages from CRAN under `target/R`. Building s2 from source requires a C++ toolchain, OpenSSL and Abseil or CMake. When pkg-config is missing, setup builds a checksum-pinned pkgconf under `target/` using make, tar and shasum. First use needs network access for dependencies and the checksum-pinned H3 tarball. No network fetch is needed for the empirical data.
