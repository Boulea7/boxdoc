#!/usr/bin/env bash
# Build the `stress` example as a static binary and import it as a one-file
# image named boxdoc-stress:test. No registry access needed (works offline/CI).
set -euo pipefail
cd "$(dirname "$0")/.."
target=$(rustc -vV | sed -n 's/^host: //p')
RUSTFLAGS="-C target-feature=+crt-static" \
  cargo build --release --example stress --target "$target"
dir=$(mktemp -d)
cp "target/$target/release/examples/stress" "$dir/stress"
tar -C "$dir" -c stress | docker import --change 'ENTRYPOINT ["/stress"]' - boxdoc-stress:test
rm -rf "$dir"
echo "built boxdoc-stress:test"
