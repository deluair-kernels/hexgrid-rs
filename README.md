# hexgrid-rs

Index Arrow coordinates, cover polygons and aggregate Parquet records on H3 or S2 grids. The Rust library returns unsigned 64-bit cell IDs. The CLI processes one Parquet file at a time.

## Parquet CLI

Build with `cargo build --release --locked`. Use a new output path for every command.

```sh
target/release/hexgrid h3 index 9 points.parquet indexed.parquet
target/release/hexgrid h3 rollup 6 indexed.parquet totals.parquet
target/release/hexgrid h3 disk 2 indexed.parquet neighborhoods.parquet
target/release/hexgrid s2 fill-column 16 overlap areas.parquet covers.parquet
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

Missing, non-finite or out-of-range coordinates yield nulls. Latitude must be within ±90° and longitude within ±180°. Nulls propagate through row-wise operations. Compaction skips nulls and duplicates. Rollups skip null cells and null weights, use unit weights when the column is absent and reject non-finite sums. Invalid cell IDs or hierarchy directions return errors. A cell ID carries no separate grid tag, so keep the grid consistent across commands.

## Rust

Use `hexgrid-core` from `crates/hexgrid-core` with `arrow-array` 57.3.3.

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

Call `update` once per batch. Discard the accumulator on error. For geometry inputs, `Grid::fill` accepts a `geo::Polygon<f64>` and `Grid::fill_column` accepts an Arrow `StringArray`.

## Algorithms and limits

- [H3](https://github.com/HydroniumLabs/h3o) uses h3o for icosahedral indexing, pentagon-aware traversal, compaction and polygon tiling. The three modes use ContainsCentroid, ContainsBoundary and Covers. H3 compaction requires a single input resolution. Polygon edges follow the tiler's longitude/latitude model and transmeridian heuristic.
- [S2](https://github.com/yjh0502/rust-s2) projects a unit vector onto its dominant cube face. For each face coordinate u, compute r = √(1 + 3|u|) and s = r/2 for u ≥ 0, otherwise s = 1 − r/2. Quantize with min(2³⁰ − 1, floor(2³⁰s)). AArch64 NEON handles u and v together. Other architectures use scalar arithmetic. An 8 KiB Hilbert lookup table consumes five levels per step. The level marker is bit 2(30 − level), counting from zero.
- S2 coverage descends from six faces. Gnomonic projection gives a planar point-in-polygon test for minor great-circle arcs. Clipping each boundary chord against the cell's four inward planes detects edge crossings and rings inside a cell. Full coverage requires strict interior containment. Overlap includes contact with an eight-machine-epsilon tolerance on unit-vector dot products. Vertices must lie in the open hemisphere around the exterior vertex mean. Geometry uses floating point.
- S2 disks use breadth-first edge traversal. S2 compaction normalizes mixed-level unions. Neither grid has constant cell area. Use cell-specific areas for density calculations.
- CLI batches hold up to 65,536 rows. Expansion and coverage have a 10 million cell budget per batch. H3 uses conservative size estimates and may reject smaller results. Compaction retains the input set in memory. Rollups retain one compensated sum and count per group. The CLI supports uncompressed, Snappy, Zstandard and gzip Parquet.

## Local verification

Run `scripts/verify.sh` with Rust, rustfmt, Clippy, Clang, uv and a system IANA `zone.tab`. The benchmark requires an h3 Python wheel that ships `libh3.a` and `h3api.h`. The script rejects hosted workflows and tracked runner artifacts, checks formatting and lints, builds and tests in release mode, checks Parquet results and regenerates [results.json](benchmarks/results.json).

## Coordinate indexing benchmark

[Measured on Apple M5 Max](benchmarks/results.json) with 214,016 points per run. Each median uses nine timed runs after one warmup. Ratios divide the reference median by the Rust median.

| Grid | Rust ms | C ms | Python ms | Rust M points/s | vs C | vs Python |
|---|---:|---:|---:|---:|---:|---:|
| H3 9 | 30.660 | 33.282 | 57.383 | 6.98 | 1.09× | 1.87× |
| S2 16 | 2.362 | 2.648 | 12.003 | 90.59 | 1.12× | 5.08× |

The input repeats 418 public-domain IANA time-zone coordinates 512 times. This measures a warm single-threaded workload. Process startup, file I/O and checksum comparisons are outside the timers. Rust includes Arrow validation and output allocation. C reuses its output buffer. Clang compiles the reference at `-O3` and links the wheel's prebuilt H3 library. Python uses h3-py integer calls for H3 and vectorized NumPy for S2.

Every output ID is compared with h3-py or s2sphere before results are saved. The JSON records the shared modulo-2⁶⁴ sum, output digest, input file digest, samples and tool versions. These measurements do not predict throughput for large GPS traces, polygon fills or Parquet processing.
