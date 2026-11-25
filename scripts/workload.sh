#!/bin/sh
set -eu
rounds="${1:-100}"
i=0
while [ "$i" -lt "$rounds" ]; do
  cargo run --release --quiet -- shape 'office العربية 中文 á אבג contextual text' 96 >/dev/null
  i=$((i + 1))
done
echo "completed=$rounds oracle=structural-cold-reference"
