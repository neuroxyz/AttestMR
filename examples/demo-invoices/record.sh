#!/usr/bin/env bash
# Re-records docs/assets/demo-check.gif. Needs asciinema 3 and agg on PATH,
# and attestmr built (target/debug or target/release).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/bin"
bin="$root/target/release/attestmr"
[ -x "$bin" ] || bin="$root/target/debug/attestmr"
ln -s "$bin" "$work/bin/attestmr"
cp "$here/demo-script.sh" "$work/demo.sh"
"$here/setup.sh" "$work/repo" >/dev/null
git -C "$work/repo" checkout -q agent/cheating
asciinema rec --headless --overwrite --window-size 128x26 -c "bash $work/demo.sh $work/repo" "$work/demo.cast"
agg --theme monokai --font-size 15 --idle-time-limit 4 "$work/demo.cast" "$root/docs/assets/demo-check.gif"
echo "wrote docs/assets/demo-check.gif"
