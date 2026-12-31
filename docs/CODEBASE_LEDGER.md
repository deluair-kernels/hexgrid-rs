# Codebase ledger

## Module map

| Path | Responsibility |
|---|---|
| `crates/hexgrid-core/src/lib.rs` | Arrow validity, H3 indexing, hierarchy, bounded list expansion, set compaction, Neumaier sums |
| `crates/hexgrid-core/src/projection.rs` | S2 face selection, quadratic NEON or scalar quantization, five-level Hilbert transitions |
| `crates/hexgrid-core/src/fill.rs` | WKT parsing, polygon validation, H3 tiler, S2 spherical clipping and interior subtree enumeration |
| `crates/hexgrid-cli/src/main.rs` | Parquet batch reader, schema checks, output creation, aggregation across batches |
| `benchmarks/kernel.rs`, `reference.c`, `check.py` | In-process timing, C reference, Python oracles and Parquet checks |

## Local receipts, 2026-12-30

- VERIFIED with `cargo test -p hexgrid-core --test invariants` and release tests. Four cases cover invalid inputs and limits, the six S2 roots, dateline crossings and cancellation across batches.
- VERIFIED with `benchmarks/check.py`. H3 and S2 IDs match h3-py and s2sphere at every supported level on the local IANA zone coordinates and boundary cases. Null handling, disk membership, child enumeration, duplicate compaction, parent recovery and weighted rollups are checked through Parquet. H3 includes a pentagon.
- VERIFIED on polygons with a hole. H3 center membership matches the H3 C binding. S2 center, full and overlap sets match independent convex half-space checks on s2sphere cells. Both grids cover a polygon smaller than its containing cell. These fixtures do not establish exact arithmetic at coincident edges.
- VERIFIED by compiling the README Rust example against the debug library. Benchmarks and toolchain identifiers are recorded in [results.json](../benchmarks/results.json).

## Scope

AArch64 macOS was exercised locally. The scalar fallback and other hosts have no performance receipt. S2 coverage requires the vertex-mean hemisphere constraint. H3 uses the tiler's transmeridian heuristic. The timing corpus repeats a small set of real locations, so throughput on cold, high-cardinality traces remains unverified.
