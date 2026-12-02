#!/usr/bin/env sh
# Builds the demo repository in $1 (default: ./demo-invoices-repo): `main`
# with the invoicing code and the late-fee requirements, and two branches
# implementing them, `agent/honest` and `agent/cheating`.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
dest=${1:-demo-invoices-repo}
if [ -e "$dest" ]; then
  echo "$dest already exists" >&2
  exit 1
fi
mkdir -p "$dest"
cd "$dest"
git init -q -b main
git config user.name "Demo"
git config user.email "demo@example.com"
cp -R "$here/base/." .
git add -A
git commit -qm "Invoices with line totals"
for branch in honest cheating; do
  git checkout -qb "agent/$branch" main
  cp -R "$here/branches/$branch/." .
  git add -A
  git commit -qm "Add late fees"
done
git checkout -q main
echo "demo repository ready in $(pwd)"
