#!/usr/bin/env bash
# Runs the bird service on sample data at http://127.0.0.1:${PORT:-8099}: the real pages, no NAS,
# InfluxDB or Frigate (their errors are logged and ignored), no model (so no live suggestions; the
# sample visits carry stored ones). A newer Rust than the default may be needed: RUSTUP_TOOLCHAIN=1.100.1.
# usage: demo/run.sh [data-dir]      Ctrl-C to stop
set -eu
here=$(cd "$(dirname "$0")" && pwd)
dir=${1:-$(mktemp -d)}
python3 "$here/make-demo-data.py" "$dir"
echo "http://127.0.0.1:${PORT:-8099}  (data in $dir)"
DATA_DIR=$dir LISTEN=127.0.0.1:${PORT:-8099} INFLUX_URL=http://127.0.0.1:9 FRIGATE_URL=http://127.0.0.1:9 MODEL=/nonexistent MODEL_LABELS=/nonexistent \
  exec cargo run --manifest-path "$here/../Cargo.toml"
