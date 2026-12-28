#!/usr/bin/env bash
# Prints the build matrix for .github/workflows/build.yml as JSON.
# Pull requests build only for arm, unless they change a dependency or the build
# itself; those are the likeliest to break a single platform.
# Usage: ci-platforms.sh <github-event-name>   (PRs need the merge commit's parents)
set -euo pipefail
cd "$(dirname "$0")/.."
all='[
  {"name": "linux-arm64",    "os": "ubuntu-24.04-arm", "triplet": "arm64-linux-dynamic-release", "coverage": true},
  {"name": "macos-arm64",    "os": "macos-15",         "triplet": "arm64-osx-dynamic-release"},
  {"name": "windows-arm64",  "os": "windows-11-arm",   "triplet": "arm64-windows-release"},
  {"name": "linux-x86_64",   "os": "ubuntu-24.04",     "triplet": "x64-linux-dynamic-release"},
  {"name": "windows-x86_64", "os": "windows-2025",     "triplet": "x64-windows-release"}
]'
filter='.'
if [[ "${1:?event name}" == "pull_request" ]]; then
  changed="$(git diff --name-only HEAD^1 HEAD -- \
    Cargo.lock ':(glob)**/Cargo.toml' vcpkg.json vcpkg-triplets rust-toolchain.toml \
    .github/workflows/build.yml scripts packaging)"
  if [[ -z "$changed" ]]; then
    filter='map(select(.name | endswith("-arm64")))'
  fi
fi
jq -c "$filter" <<<"$all"
