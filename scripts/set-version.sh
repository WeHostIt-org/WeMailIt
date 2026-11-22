#!/bin/sh
# Sets the version that the server, the desktop app and the engine report, in
# the checkout it runs in (CI and the image build; never commit the result):
#   scripts/set-version.sh 1.4.2
# Changes the workspace version in Cargo.toml, the three wemailit-* entries in
# Cargo.lock (so `cargo build --locked` still accepts it) and the desktop
# app's tauri.conf.json. An empty version changes nothing.
set -eu
version=${1:-}
if [ -z "$version" ]; then
  exit 0
fi
case $version in
  *[!0-9A-Za-z.+-]* | [!0-9]*)
    echo "not a version: $version" >&2
    exit 1
    ;;
esac

# [workspace.package] is the only table in Cargo.toml with a bare `version =`.
sed -i '/^\[workspace\.package\]/,/^\[/ s/^version = ".*"/version = "'"$version"'"/' Cargo.toml
grep -q '^version = "'"$version"'"$' Cargo.toml || {
  echo "Cargo.toml: the workspace version was not found" >&2
  exit 1
}

# Cargo.lock: the `version` line right after each `name = "wemailit-..."`.
sed -i '/^name = "wemailit-/{n;s/^version = ".*"/version = "'"$version"'"/;}' Cargo.lock

conf=apps/desktop/src-tauri/tauri.conf.json
if [ -f "$conf" ]; then
  # The top-level "version" is the first one in the file.
  sed -i '0,/"version": *"[^"]*"/ s//"version": "'"$version"'"/' "$conf"
  grep -q '"version": "'"$version"'"' "$conf" || {
    echo "$conf: the version was not found" >&2
    exit 1
  }
fi
echo "version set to $version"
