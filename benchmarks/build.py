"""Build the C reference from a checksum-pinned upstream H3 release."""

import hashlib
import platform
import subprocess as sp
import tarfile
from pathlib import Path

SHA = "0da8a392a6ff77e76b60e6a331a49497d0935b6b7b6899da7a3e2786139b0441"
URL = "https://codeload.github.com/uber/h3/tar.gz/refs/tags/v4.5.0"


def build(tmp):
    archive = Path("target/h3-4.5.0.tar.gz")
    if not archive.exists() or hashlib.sha256(archive.read_bytes()).hexdigest() != SHA:
        sp.run(["curl", "-fsSL", "--retry", "3", URL, "-o", archive], check=True)
    if hashlib.sha256(archive.read_bytes()).hexdigest() != SHA:
        raise ValueError("H3 source digest mismatch")
    base = Path("h3-4.5.0/src/h3lib")
    with tarfile.open(archive) as tar:
        for member in tar:
            if member.isfile() and Path(member.name).is_relative_to(base):
                tar.extract(member, tmp, filter="data")
    src = tmp / base
    inc = src / "include"
    h = (inc / "h3api.h.in").read_text()
    for part, value in zip(("MAJOR", "MINOR", "PATCH"), "450"):
        h = h.replace(f"@H3_VERSION_{part}@", value)
    (inc / "h3api.h").write_text(h)
    cpu = (
        "-mcpu=native"
        if platform.machine() in ("arm64", "aarch64")
        else "-march=native"
    )
    flags = ["-std=gnu11", "-O3", cpu, "-flto", "-ffp-contract=off", "-pthread"]
    sp.run(
        [
            "clang",
            *flags,
            "-I",
            inc,
            "benchmarks/reference.c",
            *sorted((src / "lib").glob("*.c")),
            "-lm",
            "-o",
            tmp / "reference",
        ],
        check=True,
    )
    return {"url": URL, "sha256": SHA, "flags": flags}
