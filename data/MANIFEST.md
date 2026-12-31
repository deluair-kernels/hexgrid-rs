# Data snapshots

All row counts exclude headers. Retrieved or read on 2026-12-31. Coordinates are decimal degrees.

| Committed file | Rows | Columns | SHA-256 of committed bytes |
|---|---:|---:|---|
| `stations.csv.gz` | 133,041 | 3 | `48f97b9096716471ee82237cea9de58cbcb060317af3391257ae33b6a08f4da8` |
| `banks.csv` | 4,267 | 6 | `23e6b5ea1a9e61ee8b2cfdf2c2a00696d20f0f27f26d2a621a7542ebaefce526` |

## Raw inputs

- [NOAA NCEI GHCN-Daily station inventory](https://www.ncei.noaa.gov/pub/data/ghcn/daily/ghcnd-stations.txt), HTTP Last-Modified 2026-12-11 12:05:17 GMT. 133,041 fixed-width records, 9 fields per [layout](https://www.ncei.noaa.gov/pub/data/ghcn/daily/readme.txt). SHA-256 `c0269123866a93632092b211a78aa8263a48ebcf8636e361b80351d1b6822056`. Keep ID, latitude and longitude in file order, including colocated stations. No date or activity filter.
- FDIC Call Report panel supplied at `/tmp/sota-data/fdic_call_2026q3.csv`, REPDTE 20260930 throughout, 4,267 rows × 65 columns. SHA-256 `fefcfe6c3dc66a1372f05e7043cce60dcf2e94c190dac19b9bf28d6f773e4ea8`. The staged file is the source of record. Its original export query was unavailable. Keep CERT, NAME, STALP and ASSET (thousands of dollars) as cert, name, state and weight.
- [FDIC BankFind Suite locations CSV query](https://api.fdic.gov/banks/locations?fields=CERT,UNINUM,MAINOFF,LATITUDE,LONGITUDE,RUNDATE&filters=MAINOFF%3A1&limit=10000&sort_by=UNINUM&sort_order=ASC&format=csv), RUNDATE 12/25/2026, 4,187 rows × 7 columns. SHA-256 `fab33279eed711d6b9a9b0e628832c489aa29e2e6cf77b29e937a0d6578c3094`. Left join on unique CERT and keep LATITUDE and LONGITUDE as lat and lon. Of 4,267 reports, 4,172 matched and 95 have blank coordinates. Main-office locations postdate the reports. Assigning assets to the office does not locate customers or branches.

## Rebuild

`python3 data/extract.py /tmp/sota-data/fdic_call_2026q3.csv locations.csv ghcnd-stations.txt` checks the three source hashes before extraction. The public links change over time. Use the pinned extracts for verification. Gzip headers and compression may differ between Python and zlib releases. The uncompressed numerical inputs also have a byte digest in the benchmark results.
