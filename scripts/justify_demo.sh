#!/bin/sh
set -eu
# Justified layout demo: plain surplus distribution over ordinary spaces,
# then markup-derived Name (@mention) and inline-code (`backtick`) regions
# that keep their natural glyph width.
cargo run --quiet -- justify 'aa bb cc dd' 64 plain
cargo run --quiet -- justify 'hello @Alice use `a b` with @Bob now' 96 markup
cargo run --quiet -- justify "$(cat samples/justified.txt)" 96 markup
