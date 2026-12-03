#!/bin/sh
set -eu
cargo run --quiet -- shape 'office العربية 中文' 72
cargo run --quiet -- hit 'left אבג right' 80 35 0
cargo run --quiet -- select 'left אבג right' 80 0 0 70 0
cargo run --quiet -- edit 'office אב' 0 1 O 60
cargo run --quiet -- annotate 'abcd' 2 4 include 2:2:2:X 3:5:5:Y
cargo run --quiet -- annotate 'cd cd' 0 2 exclude 2:0:2:
