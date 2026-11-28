#!/usr/bin/env sh
# Regenerates api/openapi.json from the server code (utoipa).
# Run from anywhere; on Windows use Git Bash (PowerShell 5.1 redirection would
# write UTF-16). `cargo test` fails while the committed file is stale.
set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

tmp="api/openapi.json.tmp"
# A failed run (for example while another cargo command holds the build lock
# or, on Windows, a running wemailit-server.exe cannot be replaced) leaves no
# half-written file behind; the committed file is left as it was.
trap 'rm -f "$tmp"' EXIT
cargo run --quiet -p wemailit-server -- --print-openapi > "$tmp"
mv "$tmp" api/openapi.json
echo "wrote api/openapi.json"
