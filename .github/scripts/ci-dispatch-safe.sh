#!/usr/bin/env bash
# Checks the dispatch rules for the layout of ci.yml.
#
# Usage: bash .github/scripts/ci-dispatch-safe.sh <workflow file>
set -euo pipefail
export LC_ALL=C

if [[ $# != 1 || ! -f $1 || ! -r $1 ]]; then
  echo 'ci-dispatch: line 0: cannot read workflow' >&2
  exit 1
fi

if ! problem=$(awk '
  function refuse(rule) {
    failed = 1
    printf "ci-dispatch: line %d: %s\n", NR, rule
    exit 1
  }

  /^[[:space:]]*(#|$)/ { next }
  /(^|[^A-Za-z0-9_])secrets([^A-Za-z0-9_]|$)/ { refuse("secrets") }

  {
    indent = match($0, /[^[:space:]]/)
    if (/^[[:space:]]*permissions:/) {
      scope_indent = indent
      in_scope = 1
    } else if (indent <= scope_indent) {
      in_scope = 0
    }
    if (in_scope && (/:[[:space:]]*[>|!&*]/ || /^[[:space:]]*[>|!&*]/))
      refuse("permissions spelling")
  }

  /^[^[:space:]]/ {
    jobs = /^jobs:[[:space:]]*$/
    job = ""
    permissions = /^permissions:/
    if (permissions && ($0 != "permissions:" || ++blocks != 1))
      refuse("top-level permissions")
  }
  permissions && /^[[:space:]]/ {
    if ($0 != "  contents: read" || ++reads != 1)
      refuse("top-level permissions")
  }

  jobs && /^  [A-Za-z0-9_-]+:/ {
    job = $1
    sub(/:.*/, "", job)
  }
  /:[[:space:]]*["'\'']?write/ {
    if (job != "coverage-upload" || !/^[[:space:]]*id-token: write[[:space:]]*$/ || ++writes != 1)
      refuse("write scope")
  }

  END {
    if (failed) exit 1
    if (reads != 1) refuse("top-level permissions")
    if (writes != 1) refuse("coverage-upload permission")
  }
' 2>/dev/null < "$1"); then
  echo "${problem:-ci-dispatch: line 0: workflow check failed}" >&2
  exit 1
fi
