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
  BEGIN {
    split("actions artifact-metadata attestations checks code-quality contents deployments " \
          "discussions id-token issues packages pages pull-requests security-events statuses " \
          "vulnerability-alerts", scopes)
    for (i in scopes) {
      allowed["      " scopes[i] ": read"] = 1
      allowed["      " scopes[i] ": none"] = 1
    }
  }

  function refuse(rule) {
    failed = 1
    printf "ci-dispatch: line %d: %s\n", NR, rule
    exit 1
  }

  /(^|[^A-Za-z0-9_])secrets([^A-Za-z0-9_]|$)/ { refuse("secrets") }
  /^[[:space:]]*$/ { next }

  {
    indent = match($0, /[^[:space:]]/) - 1
    if (indent <= owner) in_block = 0
  }
  /^[[:space:]]*#/ { next }
  /\\[xuU]/ { refuse("yaml escape") }
  !in_block {
    if (/\\[[:space:]]*$/) refuse("yaml escape")
    if (/^[[:space:]]*(-[[:space:]]+)?[&*][A-Za-z0-9_-]/ ||
        /:[[:space:]]+[&*][A-Za-z0-9_-]/ ||
        /(\[|[{,])[[:space:]]*[&*][A-Za-z0-9_-]/ ||
        /(^|[[:space:]{,])<<[[:space:]]*:/)
      refuse(job_permissions && indent > 4 ? "permissions spelling" : "yaml anchor")

    if (/:[[:space:]]+[|>][-+0-9]*[[:space:]]*$/) {
      in_block = 1
      owner = match($0, /^[[:space:]]*-[[:space:]]+/) ? RLENGTH : indent
    } else if (/^[[:space:]]*-[[:space:]]+[|>][-+0-9]*[[:space:]]*$/) {
      in_block = 1
      owner = indent
    }
  }

  {
    if (indent < 4) job = ""
    if (indent <= 4) job_permissions = 0
  }
  job_permissions {
    if ($0 == "      id-token: write") {
      if (job != "coverage-upload" || ++writes != 1) refuse("write scope")
    } else if (!($0 in allowed)) {
      refuse("permissions spelling")
    }
  }
  /(^|[^A-Za-z0-9_-])permissions([^A-Za-z0-9_-]|$)/ {
    if ($0 == "    permissions:" && jobs && job != "")
      job_permissions = 1
    else if ($0 != "permissions:")
      refuse("permissions spelling")
  }

  /^[^[:space:]]/ {
    jobs = /^jobs:[[:space:]]*$/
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

  END {
    if (failed) exit 1
    if (reads != 1) refuse("top-level permissions")
    if (writes != 1) refuse("coverage-upload permission")
  }
' 2>/dev/null < "$1"); then
  echo "${problem:-ci-dispatch: line 0: workflow check failed}" >&2
  exit 1
fi
