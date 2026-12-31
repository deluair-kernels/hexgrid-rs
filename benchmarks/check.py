# /// script
# requires-python = ">=3.11"
# dependencies = ["h3==4.5.1","numpy==2.6.0","pyarrow==27.0.0","s2sphere==0.2.5"]
# ///
"""Run native kernels, independent grid checks and Parquet round trips."""

import csv
import hashlib
import json
import os
import platform
import shutil
import statistics
import subprocess as sp
import tempfile
import time
import tomllib
from datetime import UTC, datetime
from pathlib import Path

import h3
import h3.api.basic_int as h
import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq
import s2sphere as s
from build import build

STATIONS = Path("data/stations.csv.gz")
BANKS = Path("data/banks.csv")
ZONE = Path("/usr/share/zoneinfo/zone.tab")
LOOKUP = np.array(s.LOOKUP_POS, dtype=np.uint64)
BIN = Path("target/release/hexgrid")


def degrees(text):
    split = 3 if len(text) in (5, 7) else 4
    value = int(text[1:split]) + int(text[split : split + 2]) / 60
    return (value + int(text[split + 2 :] or 0) / 3600) * (-1 if text[0] == "-" else 1)


def coordinates():
    for line in ZONE.read_text().splitlines():
        if line and not line.startswith("#"):
            pair = line.split()[1]
            k = max(pair.rfind("+"), pair.rfind("-"))
            yield degrees(pair[:k]), degrees(pair[k:])


def numpy_s2(lat, lon, level):
    a, b = np.radians(lat), np.radians(lon)
    r = np.cos(a)
    x, y, z = r * np.cos(b), r * np.sin(b), np.sin(a)
    axis = np.where(
        (abs(x) > abs(y)) & (abs(x) > abs(z)), 0, np.where(abs(y) > abs(z), 1, 2)
    )
    denom = np.choose(axis, [x, y, z])
    f = axis + 3 * (denom < 0)
    u = np.choose(f, [y, -x, -x, z, z, -y]) / denom
    v = np.choose(f, [z, z, -y, y, -x, -x]) / denom

    def quant(t):
        root = np.sqrt(1 + 3 * abs(t))
        return np.minimum(
            np.where(t < 0, 2 - root, root) * (1 << 29), (1 << 30) - 1
        ).astype(np.uint64)

    i, j = quant(u), quant(v)
    state = f.astype(np.uint64) & 1
    pos = f.astype(np.uint64) << 61
    for shift in range(28, -1, -4):
        bits = LOOKUP[((i >> shift & 15) << 6) | ((j >> shift & 15) << 2) | state]
        pos |= (bits >> 2) << (2 * shift + 1)
        state = bits & 3
    bit = 1 << (60 - 2 * level)
    return (pos & ((1 << 64) - bit)) | bit


def oracle(grid, points, level):
    if grid == "h3":
        return [h.latlng_to_cell(a, b, level) for a, b in points]
    return [
        s.CellId.from_lat_lng(s.LatLng.from_degrees(a, b)).parent(level).id()
        for a, b in points
    ]


def native(exe, grid, level, path, threads):
    dest = path.with_suffix(".out")
    ns = sp.check_output([exe, grid, str(level), path, dest, str(threads)], text=True)
    return np.fromfile(dest, dtype=np.uint64), list(map(int, ns.split()))


def r_kernel(grid, level, path):
    dest = path.with_suffix(".txt")
    ns = sp.check_output(
        ["Rscript", "benchmarks/reference.R", grid, str(level), path, dest], text=True
    )
    tokens = dest.read_text().splitlines()
    ids = np.array(
        [int(t.ljust(16, "0") if grid == "s2" else t, 16) for t in tokens],
        dtype=np.uint64,
    )
    return ids, list(map(int, ns.split()))


def sha(data):
    return hashlib.sha256(data).hexdigest()


def measure(tmp, lat, lon, grid, level, threads):
    path = tmp / "points"
    np.stack([lat, lon]).tofile(path)
    expected = np.array(oracle(grid, zip(lat, lon), level), dtype=np.uint64)
    samples, parity = {}, {}

    def check(name, ids, ns):
        assert len(ns) == 9 and min(ns) > 0
        assert ids.shape == expected.shape and ids.dtype == expected.dtype
        errors = np.maximum(ids, expected) - np.minimum(ids, expected)
        parity[name] = {
            "mismatches": int(np.count_nonzero(errors)),
            "max_abs_error": int(errors.max()),
            "checksum_u64": str(int(ids.sum(dtype=np.uint64))),
            "checksum_delta": int(ids.sum(dtype=np.uint64))
            - int(expected.sum(dtype=np.uint64)),
            "ids_sha256": sha(ids.tobytes()),
        }
        np.testing.assert_array_equal(ids, expected, err_msg=name)
        samples[name] = ns

    for n in sorted({1, threads}):
        for engine, exe in [
            ("rust", "target/release/hexgrid-bench"),
            ("clang", tmp / "reference"),
        ]:
            check(f"{engine}_{n}", *native(exe, grid, level, path, n))

    pt = []
    for _ in range(10):
        start = time.perf_counter_ns()
        if grid == "s2":
            py = numpy_s2(lat, lon, level)
        else:
            py = np.fromiter(
                (h.latlng_to_cell(a, b, level) for a, b in zip(lat, lon)),
                np.uint64,
                len(lat),
            )
        pt.append(time.perf_counter_ns() - start)
        np.testing.assert_array_equal(py, expected)
    check("python", py, pt[1:])
    if shutil.which("Rscript"):
        check("r", *r_kernel(grid, level, path))
    med = {k: statistics.median(v) / 1e6 for k, v in samples.items()}
    return {
        "level": level,
        "rows": len(lat),
        "distinct_cells": int(np.unique(expected).size),
        "samples_ns": samples,
        "median_ms": med,
        "speedup": {
            f"rust_{n}": {
                k: med[k] / med[f"rust_{n}"]
                for k in (f"clang_{n}", "python", "r")
                if k in med
            }
            for n in sorted({1, threads})
        },
        "oracle": "h3.api.basic_int" if grid == "h3" else "s2sphere",
        "inputs_soa_sha256": sha(path.read_bytes()),
        "parity": parity,
        "empirical": empirical(tmp, grid, level, expected),
    }


def empirical(tmp, grid, level, expected):
    # Test real gzip CSV -> Arrow -> Parquet including row order across batches.
    out = tmp / f"{grid}-stations.parquet"
    sp.run([BIN, grid, "index", str(level), STATIONS, out], check=True)
    np.testing.assert_array_equal(pq.read_table(out)["cell"].to_numpy(), expected)

    with BANKS.open(newline="") as f:
        banks = list(csv.DictReader(f))
    parent_level = 5 if grid == "h3" else 10
    indexed, totals = tmp / f"{grid}-banks.parquet", tmp / f"{grid}-totals.parquet"
    sp.run([BIN, grid, "index", str(level), BANKS, indexed], check=True)
    sp.run([BIN, grid, "rollup", str(parent_level), indexed, totals], check=True)
    cells = pq.read_table(indexed)["cell"].to_pylist()
    groups = {}
    assert len(cells) == len(banks)
    for bank, cell in zip(banks, cells):
        if not bank["lat"]:
            assert cell is None
            continue
        point = (float(bank["lat"]), float(bank["lon"]))
        assert cell == oracle(grid, [point], level)[0]
        parent = (
            h.cell_to_parent(cell, parent_level)
            if grid == "h3"
            else s.CellId(cell).parent(parent_level).id()
        )
        count, amount = groups.get(parent, (0, 0))
        groups[parent] = count + 1, amount + int(bank["weight"])
    rows = pq.read_table(totals).to_pylist()
    assert rows == [
        {"cell": c, "count": n, "sum": total}
        for c, (n, total) in sorted(groups.items())
    ]
    largest = max(rows, key=lambda r: r["count"])
    return {
        "banks": len(banks),
        "matched": sum(r["count"] for r in rows),
        "assets_thousands": sum(int(r["sum"]) for r in rows),
        "parent_level": parent_level,
        "occupied_parents": len(rows),
        "busiest_parent_hex": format(largest["cell"], "x"),
        "busiest_count": largest["count"],
        "busiest_assets_thousands": int(largest["sum"]),
        "max_abs_group_error": max(abs(r["sum"] - groups[r["cell"]][1]) for r in rows),
    }


def check_text(tmp, grid, level):
    with BANKS.open(newline="") as stream:
        bank = next(csv.DictReader(stream))
    lat, lon = float(bank["lat"]), float(bank["lon"])
    cid = oracle(grid, [(lat, lon)], level)[0]
    records = [
        {"lat": lat, "lon": lon, "weight": bank["weight"], "name": bank["name"]},
        {"lat": "NaN", "lon": lon, "weight": "NA"},
        {"lat": None, "lon": lon},
        {"lat": lat, "lon": 181},
        {"lat": lat},
    ]
    for ext, body in [
        ("json", json.dumps(records)),
        ("jsonl", "\n".join(map(json.dumps, records))),
        (
            "csv",
            "lat,lon,weight,name\n"
            + f'{lat},{lon},{bank["weight"]},"A, B"\nNaN,1,NA,\nNULL,1,,\n0,181,,\n1,,,\n',
        ),
    ]:
        src = tmp / f"points.{ext}"
        src.write_text(body)
        dst = tmp / f"{grid}-{ext}.parquet"
        sp.run([BIN, grid, "index", str(level), src, dst], check=True)
        table = pq.read_table(dst).to_pydict()
        assert table["cell"] == [cid, None, None, None, None]
        assert table["weight"] == [float(bank["weight"])] + [None] * 4
        assert table["name"][0] == ("A, B" if ext == "csv" else bank["name"])

    src = tmp / "ids.jsonl"
    src.write_text(
        "\n".join(
            json.dumps({"cell": c, "weight": w})
            for c, w in [(cid, 1e16), (str(cid), 1), (cid, -1e16), (cid, "NaN")]
        )
    )
    dest = tmp / f"{grid}-text-totals.parquet"
    sp.run([BIN, grid, "rollup", str(level), src, dest], check=True)
    assert pq.read_table(dest).to_pydict() == {
        "cell": [cid],
        "count": [3],
        "sum": [1.0],
    }
    snapshot = dest.read_bytes()
    assert sp.run(
        [BIN, grid, "rollup", str(level), src, dest], check=False, capture_output=True
    ).returncode
    assert dest.read_bytes() == snapshot

    bad = tmp / "bad.parquet"
    for ext, body in [
        ("csv", "lat,lon,lat\n1,2,3"),
        ("csv", "lat,lon\n1,2\ninvalid,3"),
        ("jsonl", '{"lat":1,"lon":2}\n{"new":1}'),
    ]:
        src = tmp / f"bad.{ext}"
        src.write_text(body)
        assert sp.run(
            [BIN, grid, "index", str(level), src, bad], check=False, capture_output=True
        ).returncode
        assert not bad.exists()


def integration(tmp, grid, points):
    def run(op, *args):
        dest = tmp / f"{grid}-{op}.parquet"
        dest.unlink(missing_ok=True)
        sp.run([BIN, grid, op, *map(str, args), dest], check=True)
        return pq.read_table(dest).to_pydict()

    def source(**cols):
        path = tmp / "in.parquet"
        pq.write_table(pa.table(cols), path)
        return path

    def cells(ids):
        return source(cell=pa.array(ids, type=pa.uint64()))

    coords = [
        *points,
        (90.0, 0.0),
        (-90.0, 0.0),
        (0.0, 180.0),
        (0.0, -180.0),
        (0.0, 45.0),
        (0.0, -45.0),
    ]
    lat, lon = map(list, zip(*coords))
    path = source(lat=lat + [None, 91.0, float("nan")], lon=lon + [0.0] * 3)
    for level in range(16 if grid == "h3" else 31):
        assert (
            run("index", level, path)["cell"]
            == oracle(grid, coords, level) + [None] * 3
        ), (grid, level)
    for codec in ["NONE", "snappy", "zstd", "gzip"]:
        pq.write_table(pa.table({"lat": lat, "lon": lon}), path, compression=codec)
        assert run("index", 5, path)["cell"] == oracle(grid, coords, 5)

    cid = oracle(grid, points[:1], 5)[0]
    ids = [cid, None]
    if grid == "h3":
        ids.append(h.get_pentagons(5)[0])
    for cell in filter(None, ids):
        path = cells([cell, None])
        children, null = run("children", 7, path)["cells"]
        assert null is None
        if grid == "h3":
            expected = h.cell_to_children(cell, 7)
            disk = set(h.grid_disk(cell, 2))
        else:
            expected = [c.id() for c in s.CellId(cell).children(7)]
            disk = {cell}
            for _ in range(2):
                disk |= {n.id() for c in disk for n in s.CellId(c).get_edge_neighbors()}
        assert sorted(children) == sorted(expected)
        assert set(run("disk", 2, path)["cells"][0]) == disk
        path = cells(children + [None, children[0]])
        assert run("compact", path)["cell"] == [cell]
        assert run("parent", 5, path)["cell"] == [cell] * len(children) + [None, cell]
        path = source(
            cell=pa.array(children, type=pa.uint64()), weight=[1.0] * len(children)
        )
        assert run("rollup", 5, path) == {
            "cell": [cell],
            "count": [len(children)],
            "sum": [float(len(children))],
        }
    a, b = points[0]

    def square(d):
        return [(a - d, b - d), (a - d, b + d), (a + d, b + d), (a + d, b - d)]

    def ring(d):
        return "(" + ",".join(f"{y} {x}" for x, y in square(d) + square(d)[:1]) + ")"

    level = 7 if grid == "h3" else 11
    shape = f"POLYGON ({ring(0.2)},{ring(0.05)})"
    full, center, overlap = [
        set(run("fill", level, mode, shape)["cell"])
        for mode in ("full", "center", "overlap")
    ]
    assert full and full < center < overlap
    rows = run("fill-column", level, "center", source(polygon=[shape, None]))
    assert rows["cells"] == [sorted(center), None]
    repeated = source(
        cell=pa.array([cid] * 65537 + [None, cid], type=pa.uint64()),
        weight=[1.0] * 65538 + [None],
    )
    assert run("rollup", 5, repeated) == {
        "cell": [cid],
        "count": [65537],
        "sum": [65537.0],
    }
    middle = oracle(grid, points[:1], level)[0]
    assert middle not in overlap
    assert run("fill", level, "overlap", f"POLYGON ({ring(0.000001)})")["cell"] == [
        middle
    ]
    if grid == "h3":
        assert center == set(
            h.polygon_to_cells(h.LatLngPoly(square(0.2), square(0.05)), level)
        )
    else:
        # Independent convex half-space and separating-axis checks.
        def vertices(d):
            return [s.LatLng.from_degrees(*xy).to_point() for xy in square(d)]

        def normals(ring):
            return [x.cross_prod(y) for x, y in zip(ring, ring[1:] + ring[:1])]

        def inside(v, ring):
            return all(n.dot_prod(v) > 0 for n in normals(ring))

        def separated(x, y):
            return any(all(n.dot_prod(v) < 0 for v in y) for n in normals(x))

        def intersects(x, y):
            return not (separated(x, y) or separated(y, x))

        outer, hole = vertices(0.2), vertices(0.05)
        coverer = s.RegionCoverer()
        coverer.min_level = coverer.max_level = level
        bounds = s.LatLngRect.from_point_pair(
            s.LatLng.from_degrees(a - 0.3, b - 0.3),
            s.LatLng.from_degrees(a + 0.3, b + 0.3),
        )
        expected_center, expected_full, expected_overlap = set(), set(), set()
        for key in coverer.get_covering(bounds):
            cell = s.Cell(key)
            corners = [cell.get_vertex(i) for i in range(4)]
            midpoint = cell.get_center()
            if inside(midpoint, outer) and not inside(midpoint, hole):
                expected_center.add(key.id())
            if all(inside(v, outer) for v in corners) and not intersects(corners, hole):
                expected_full.add(key.id())
            if intersects(corners, outer) and not all(inside(v, hole) for v in corners):
                expected_overlap.add(key.id())
        assert (center, full, overlap) == (
            expected_center,
            expected_full,
            expected_overlap,
        )


def main():
    if not __debug__:
        raise RuntimeError("Parity checks require Python assertions")

    def version(*args):
        return sp.check_output(args, text=True).splitlines()[0]

    threads = min(10, os.cpu_count() or 1)
    digests = {str(p): sha(p.read_bytes()) for p in [STATIONS, BANKS]}
    for digest in digests.values():
        assert digest in Path("data/MANIFEST.md").read_text()
    points = list(coordinates())
    locations = np.loadtxt(STATIONS, delimiter=",", skiprows=1, usecols=(1, 2))
    lat, lon = np.ascontiguousarray(locations.T)
    assert locations.shape == (133041, 2)
    results = {
        "utc": datetime.now(UTC).isoformat(),
        "host": platform.platform(),
        "cpu": version("sysctl", "-n", "machdep.cpu.brand_string")
        if platform.system() == "Darwin"
        else platform.processor() or platform.machine(),
        "logical_cpus": os.cpu_count(),
        "ram_bytes": int(version("sysctl", "-n", "hw.memsize"))
        if platform.system() == "Darwin"
        else None,
        "parallel_workers": threads,
        "rustc": version("rustc", "-V"),
        "rust_crates": {
            pkg["name"]: pkg["version"]
            for pkg in tomllib.loads(Path("Cargo.lock").read_text())["package"]
            if pkg["name"] in {"h3o", "s2", "arrow-array", "parquet", "geo"}
        },
        "release_profile": tomllib.loads(Path("Cargo.toml").read_text())["profile"][
            "release"
        ],
        "zone_tab_sha256": sha(ZONE.read_bytes()),
        "zone_rows": len(points),
        "parallel_block_rows": 1024,
        "rustflags": os.getenv("RUSTFLAGS", ""),
        "clang": version("clang", "--version"),
        "python": platform.python_version(),
        "numpy": np.__version__,
        "pyarrow": pa.__version__,
        "h3_versions": h3.versions(),
        "s2sphere": s.__version__,
        "data_sha256": digests,
        "distinct_coordinates": len(set(zip(lat, lon))),
        "warmups": 1,
        "runs": 9,
    }
    if shutil.which("Rscript"):
        results["R"] = version("Rscript", "--version")
        results["R_packages"] = {
            pkg: version("Rscript", "-e", f'cat(as.character(packageVersion("{pkg}")))')
            for pkg in ("h3r", "h3lib", "s2")
        }
    with tempfile.TemporaryDirectory() as d:
        tmp = Path(d)
        results["h3_build"] = build(tmp)
        for grid, level in [("h3", 9), ("s2", 16)]:
            integration(tmp, grid, points)
            check_text(tmp, grid, level)
            results[grid] = measure(tmp, lat, lon, grid, level, threads)
            print(grid, results[grid]["median_ms"], results[grid]["speedup"])
    Path("benchmarks/results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
