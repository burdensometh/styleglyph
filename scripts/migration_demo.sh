#!/bin/sh
# Demonstrates the legacy-v1 migration contract:
#   - the old snapshot view stays visible while the new layout is rebuilt;
#   - old-vs-new run differences are marked by category;
#   - legacy selection still copies the original logical segment;
#   - cuts into multibyte characters and overlapping old boundaries are rejected.
set -eu
cd "$(dirname "$0")/.."

echo "== 1. import the representative legacy snapshot (old + new + diff) =="
cargo run --quiet -- migrate samples/legacy-v1.snapshot | grep -E "legacy v1 view|old-run #|migration diff|MATCH|staged only"

echo
echo "== 2. a divergent old segmentation is marked separately =="
cargo run --quiet -- migrate samples/legacy-v1-divergent.snapshot | grep -E "migration diff|DIFF|segmentation"

echo
echo "== 3. legacy selection copies the same original bytes =="
cargo run --quiet -- legacy-select samples/legacy-v1.snapshot 7 21

echo
echo "== 4. invalid imports are rejected =="
for f in samples/legacy-v1-bad-boundary.snapshot samples/legacy-v1-bad-overlap.snapshot; do
  if cargo run --quiet -- migrate "$f" >/tmp/sg-r12-migration-demo.log 2>&1; then
    echo "FAIL: $f should have been rejected" >&2
    exit 1
  fi
  echo "rejected $f: $(grep -oE 'error: [A-Za-z0-9]+' /tmp/sg-r12-migration-demo.log | head -1)"
done

echo
echo "migration demo ok"
