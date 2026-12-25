#!/usr/bin/env bash
# Packs the riscv64 run suite on Linux or checks it on the guest runner.
#
# Usage: bash .github/scripts/riscv64-bundle.sh pack <cargo json> <tar path>
#        bash .github/scripts/riscv64-bundle.sh check <tar path>
set -euo pipefail

pack() {
  local run
  run=$(jq -rs 'map(select(.reason == "compiler-artifact" and .target.name == "run"
    and .target.kind == ["test"] and .executable != null) | .executable)
    | if length == 1 then .[0] else error("expected one run test executable") end' "$1") || exit 1
  mkdir -p target/guest
  cp -- "$run" target/guest/run
  printf 'sha=%s\nworkspace=%s\nimage=%s\nimage-version=%s\n' \
    "$GITHUB_SHA" "$GITHUB_WORKSPACE" "${ImageOS:?missing ImageOS}" \
    "${ImageVersion?missing ImageVersion}" > target/guest/BUNDLE
  cat target/guest/BUNDLE
  local files=(target/guest/run target/guest/BUNDLE target/sysroot/ld
    target/sysroot/rt/riscv64gc-linux target/sysroot/sysroot/riscv64gc-linux)
  find "${files[@]}" \( -type f -o -type l \) -print0 > target/guest/files
  xargs -0 sha256sum < target/guest/files > target/guest/SHA256SUMS
  tar -cf "$2" "${files[@]}" target/guest/SHA256SUMS
}

check() {
  tar -xf "$1"
  cat target/guest/BUNDLE
  echo "runner image: ${ImageOS:?missing ImageOS} ${ImageVersion?missing ImageVersion}"
  grep -Fx "sha=$GITHUB_SHA" target/guest/BUNDLE
  grep -Fx "workspace=$GITHUB_WORKSPACE" target/guest/BUNDLE
  grep -Fx "image=$ImageOS" target/guest/BUNDLE
  sha256sum --check --strict target/guest/SHA256SUMS
}

case "$1" in
  pack) pack "$2" "$3" ;;
  check) check "$2" ;;
  *) exit 1 ;;
esac
