#!/bin/sh
set -eu
cargo run --quiet -- shape 'office العربية 中文' 72
cargo run --quiet -- hit 'left אבג right' 80 35 0
cargo run --quiet -- select 'left אבג right' 80 0 0 70 0
cargo run --quiet -- edit 'office אב' 0 1 O 60
cargo run --quiet -- migrate samples/legacy-v1.snapshot
cargo run --quiet -- legacy-select samples/legacy-v1.snapshot 7 21
