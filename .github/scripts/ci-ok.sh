#!/usr/bin/env bash
# Checks the required jobs against the change filter.
#
# Usage: CODE=true RESULTS='success success' bash .github/scripts/ci-ok.sh
set -euo pipefail

echo "code: $CODE, job results: $RESULTS"
case "$CODE" in
  true|false) ;;
  *) exit 1 ;;
esac
read -r -a jobs <<< "${RESULTS//$'\n'/ }"
(( ${#jobs[@]} > 0 )) || exit 1
for result in "${jobs[@]}"; do
  case "$result" in
    success) ;;
    skipped) [[ $CODE == false ]] || exit 1 ;;
    *) exit 1 ;;
  esac
done
