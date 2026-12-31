#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export R_LIBS_USER="$PWD/target/R"
mkdir -p "$R_LIBS_USER"
export MAKEFLAGS="${MAKEFLAGS:--j4}"
if ! command -v pkg-config >/dev/null; then
    export PATH="$PWD/target/pkgconf/bin:$PATH"
fi
# A minimal macOS R install may have Homebrew Abseil but no pkg-config.
if ! command -v pkg-config >/dev/null && ! Rscript -e 'quit(status=!requireNamespace("s2", quietly=TRUE))'; then
    archive=target/pkgconf-2.4.3.tar.xz
    curl -fsSL --retry 3 "https://distfiles.ariadne.space/pkgconf/${archive##*/}" -o "$archive"
    echo "51203d99ed573fa7344bf07ca626f10c7cc094e0846ac4aa0023bd0c83c25a41  $archive" | shasum -a 256 -c -
    tar -xJf "$archive" -C target
    prefix="$PWD/target/pkgconf"
    (cd target/pkgconf-2.4.3 && ./configure --prefix="$prefix" && make && make install)
    ln -sf pkgconf "$prefix/bin/pkg-config"
fi
if command -v brew >/dev/null; then
    export PKG_CONFIG_PATH="$(brew --prefix)/lib/pkgconfig:${PKG_CONFIG_PATH:-}"
fi
Rscript -e '
needed <- c("h3r", "s2")
missing <- needed[!vapply(needed, requireNamespace, logical(1), quietly=TRUE)]
if (length(missing)) install.packages(missing, repos="https://cloud.r-project.org")
stopifnot(all(vapply(needed, requireNamespace, logical(1), quietly=TRUE)))'
