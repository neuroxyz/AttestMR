#!/bin/sh
# Clones the corpus at its pinned commits into bench/.cache and builds the
# injected and clean merge requests for seeds 1-3.
set -eu
cd "$(dirname "$0")/.."
cargo run --release -q -p attestmr-bench -- fetch
cargo run --release -q -p attestmr-bench -- inject --seeds 1,2,3 "$@"
