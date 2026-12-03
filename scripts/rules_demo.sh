#!/bin/sh
set -eu
# Exercise configurable one-to-many and many-to-one replacement rules.
cargo run --quiet -- rshape 'ff æ ø and fi' 40 samples/rules.txt
