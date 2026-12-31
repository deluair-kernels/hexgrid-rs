#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
shopt -s nullglob dotglob
workflows=(.github/workflows/*.{yml,yaml})
if (( ${#workflows[@]} )); then
    echo "Hosted workflows are prohibited" >&2
    exit 1
fi
if git ls-files | grep -E '(^|/)(\.status|\.prompt\.txt|\.runner\.sh|\.run\.log|\.events\.jsonl|\.last\.md|[^/]*\.DONE)$|(^|/)(target|__pycache__)/|\.(log|dta|pyc)$|^\.github/workflows/.*\.ya?ml$'; then
    echo "Tracked workflow or runner artifact" >&2
    exit 1
fi
export RUSTFLAGS="-C target-cpu=native"
export R_LIBS_USER="$PWD/target/R"
if command -v Rscript >/dev/null; then
    benchmarks/setup-r.sh
fi
cargo fmt --all --check
cargo clippy --locked --release --workspace --all-targets -- -D warnings
cargo build --locked --release --workspace
cargo test --locked --release --workspace
uv run --python 3.12 --script benchmarks/check.py
python3 benchmarks/report.py
