#!/usr/bin/env bash
# Checks whether apt offers the pinned qemu-user binary package.
#
# Usage: bash .github/scripts/qemu-user-offered.sh <madison file> <version>
set -euo pipefail

[[ $# == 2 && -f $1 && -n $2 ]] || exit 1
awk -F'|' -v version="$2" '
  {for (i = 1; i <= 3; i++) gsub(/^ +| +$/, "", $i)}
  $1 == "qemu-user" && $2 == version && $3 ~ / Packages$/ {found = 1}
  END {exit !found}' "$1" || exit 1
