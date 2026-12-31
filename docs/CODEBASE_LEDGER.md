# Codebase ledger

## Implementation

| Path | Responsibility |
|---|---|
| `crates/hexgrid-core/src/lib.rs` | Arrow validity, dynamic 1,024-row work distribution, hierarchy, bounded expansions, mixed-depth normalization and checked counts with Neumaier sums |
| `crates/hexgrid-core/src/projection.rs` | S2 face selection, paired NEON division and quantization, scalar fallback and five-level Hilbert transitions specialized by depth |
| `crates/hexgrid-core/src/fill.rs` | WKT, topology checks, H3 tiling, S2 minor-arc clipping and in-place edge partitioning during Hilbert descent |
| `crates/hexgrid-cli/src/input.rs` | CSV, JSON object streams, JSON arrays, gzip and Parquet to Arrow batches |
| `crates/hexgrid-cli/src/main.rs` | Schema checks, create-new output, Parquet writing, cross-batch grouping and cleanup after errors |
| `data/MANIFEST.md`, `data/extract.py` | Source provenance, snapshot hashes, office join and station extraction |
| `benchmarks/kernel.rs`, `reference.c`, `reference.R` | Timers inside each process, with warmup and repeatability checks |
| `benchmarks/build.py`, `setup-r.sh` | Digest-checked H3 source build and local R dependencies |
| `benchmarks/check.py`, `report.py` | Python timings, independent ID and group comparisons, file round trips, JSON output and README table generation |

## Verification on 2026-12-31

Run `./scripts/verify.sh`. [Measurements](../benchmarks/results.json) include individual samples, host details and versions. The local gate checks for tracked runner files and hosted workflows, runs formatting and release Clippy with warnings denied, builds and tests the workspace, then runs the comparisons.

- Arrow tests cover sliced validity bitmaps, NaN, ranges, depth and expansion limits, all S2 faces, cancellation across batches, non-finite weights and overflow. Mixed-depth H3 tests merge children and grandchildren of all 12 base pentagons. AArch64 tests compare NEON and scalar quantization around grid boundaries.
- Polygon checks cover the antimeridian with and without holes, a polar cap, invalid topology, null WKT rows and subcell overlap. H3 center membership is compared with h3-py. S2 center, full and overlap are compared with convex half-space and separating-axis tests using s2sphere.
- File checks cover quoted CSV, missing JSON keys, exact integer and decimal-string IDs, schema errors, existing-output protection and removal of incomplete outputs. IANA coordinates exercise every supported level plus disk, children, compaction, parent and rollup operations.
- The full NOAA inventory replaces the repeated time-zone timing fixture. Every station ID is compared across engines and through the gzip CSV to Parquet path. FDIC comparisons check each matched office ID and each group’s count and asset sum against Python using integer weights.

## Dependency change

Both crates use Arrow 60.3.0. The CLI uses Parquet 60.3.0, removing the transitive thrift 0.23.0 dependency flagged by [GHSA-jx7g-767m-86hp](https://github.com/advisories/GHSA-jx7g-767m-86hp). Rust consumers passing arrays across the library boundary need the same major version of arrow-array.

## Limits

Timings apply to the indexing kernels on this host. S2’s C baseline is a local implementation. R uses s2 and h3r. The scalar fallback has no separate host timing. H3 containment inherits h3o’s longitude model. S2 polygons must fit the vertex-mean hemisphere. The predicates use floating point and cannot guarantee exact boundary decisions for degenerate rings. Compaction and JSON arrays require memory proportional to the input. Only the CLI and Arrow library are shipped. There is no loadable DuckDB or GDAL extension.
