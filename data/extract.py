"""Rebuild the two extracts from the three raw snapshots in MANIFEST.md."""

import csv
import gzip
import hashlib
import sys
from pathlib import Path

base = Path(__file__).parent


def verified(path, digest):
    if hashlib.sha256(Path(path).read_bytes()).hexdigest() != digest:
        raise ValueError(f"source snapshot changed: {path}")
    return open(path, newline="", encoding="utf-8")


calls, offices, stations = sys.argv[1:]
with verified(
    offices, "fab33279eed711d6b9a9b0e628832c489aa29e2e6cf77b29e937a0d6578c3094"
) as f:
    locations = {r["CERT"]: r for r in csv.DictReader(f)}
    assert len(locations) == 4187
with (
    verified(
        calls, "fefcfe6c3dc66a1372f05e7043cce60dcf2e94c190dac19b9bf28d6f773e4ea8"
    ) as f,
    (base / "banks.csv").open("w", newline="") as out,
):
    writer = csv.writer(out, lineterminator="\n")
    writer.writerow(["cert", "name", "state", "lat", "lon", "weight"])
    for r in csv.DictReader(f):
        loc = locations.get(r["CERT"], {})
        writer.writerow(
            [
                r["CERT"],
                r["NAME"],
                r["STALP"],
                loc.get("LATITUDE"),
                loc.get("LONGITUDE"),
                r["ASSET"],
            ]
        )
with verified(
    stations, "c0269123866a93632092b211a78aa8263a48ebcf8636e361b80351d1b6822056"
) as f:
    rows = ["station,lat,lon\n"]
    for line in f:
        rows.append(f"{line[:11]},{line[12:20].strip()},{line[21:30].strip()}\n")
    (base / "stations.csv.gz").write_bytes(
        gzip.compress("".join(rows).encode(), mtime=0)
    )
