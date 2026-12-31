# /// script
# requires-python = ">=3.11"
# dependencies = ["h3==4.5.1","numpy==2.6.0","pyarrow==27.0.0","s2sphere==0.2.5"]
# ///
"""Run native kernels, independent grid checks and Parquet round trips."""

import hashlib
import json
import platform
import statistics
import subprocess as sp
import tempfile
import time
from pathlib import Path

import h3
import h3.api.basic_int as h
import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq
import s2sphere as s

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


def native(exe, grid, level, path):
    dest = path.with_suffix(".out")
    ns = sp.check_output([exe, grid, str(level), path, dest], text=True)
    times = list(map(int, ns.split()))
    assert len(times) == 9 and min(times) > 0
    return np.fromfile(dest, dtype=np.uint64), times


def measure(tmp, points, grid, level):
    path = tmp / "points"
    lat, lon = np.tile(np.array(points).T, (1, 512))
    np.stack([lat, lon]).tofile(path)
    rust, rt = native("target/release/hexgrid-bench", grid, level, path)
    c, ct = native(tmp / "reference", grid, level, path)
    expected = np.tile(np.array(oracle(grid, points, level), dtype=np.uint64), 512)
    for ids in [rust, c]:
        np.testing.assert_array_equal(ids, expected)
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
    samples = {"rust": rt, "c": ct, "python": pt[1:]}
    med = {k: statistics.median(v) for k, v in samples.items()}
    return {
        "level": level,
        "rows": len(lat),
        "samples_ns": samples,
        "median_ns": med,
        "speedup": {k: med[k] / med["rust"] for k in ("python", "c")},
        "checksum_u64": str(int(expected.sum(dtype=np.uint64))),
        "ids_sha256": hashlib.sha256(expected.tobytes()).hexdigest(),
    }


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
    points = list(coordinates())
    root = Path(h3.__file__).parent

    def version(*args):
        return sp.check_output(args, text=True).splitlines()[0]

    results = {
        "host": platform.platform(),
        "cpu": version("sysctl", "-n", "machdep.cpu.brand_string")
        if platform.system() == "Darwin"
        else platform.processor() or platform.machine(),
        "rustc": version("rustc", "-V"),
        "clang": version("clang", "--version"),
        "python": platform.python_version(),
        "numpy": np.__version__,
        "pyarrow": pa.__version__,
        "h3_versions": h3.versions(),
        "s2sphere": s.__version__,
        "source": str(ZONE),
        "source_sha256": hashlib.sha256(ZONE.read_bytes()).hexdigest(),
        "source_rows": len(points),
        "warmups": 1,
    }
    with tempfile.TemporaryDirectory() as d:
        tmp = Path(d)
        lib = root.parent / "lib/libh3.a"
        sp.run(
            [
                "clang",
                "-std=c11",
                "-O3",
                "-ffp-contract=off",
                "-I",
                root / "_cy",
                "benchmarks/reference.c",
                lib,
                "-lm",
                "-o",
                tmp / "reference",
            ],
            check=True,
        )
        for grid, level in [("h3", 9), ("s2", 16)]:
            integration(tmp, grid, points)
            results[grid] = measure(tmp, points, grid, level)
            print(grid, results[grid]["median_ns"], results[grid]["speedup"])
    Path("benchmarks/results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    main()
