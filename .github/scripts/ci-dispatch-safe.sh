#!/usr/bin/env bash
# Parses ci.yml and checks the workflow before dispatch.
# Needs mikefarah yq v4 and jq on PATH.
#
# Usage: bash .github/scripts/ci-dispatch-safe.sh <workflow file>
set -euo pipefail
export LC_ALL=C

if [[ $# != 1 || ! -f $1 || ! -r $1 ]]; then
  echo 'ci-dispatch: line 0: cannot read workflow' >&2
  exit 1
fi

refuse() {
  echo "ci-dispatch: $1" >&2
  exit 1
}

if ! command -v yq >/dev/null || ! command -v jq >/dev/null; then
  refuse 'tool missing'
fi
version=$(yq --version 2>/dev/null) || refuse 'yaml parse'
[[ $version == 'yq (https://github.com/mikefarah/yq/) version v4.'* ]] || refuse 'tool missing'

# Count keys on the original YAML nodes before JSON can collapse duplicates.
if ! result=$(
  yq -o=json '
    {
      "duplicate": ([... | select(kind == "map") |
        (keys | length) != (keys | unique | length)] | any),
      "workflow": explode(.)
    }
  ' 2>/dev/null < "$1" |
  jq -ers '
    def scopes:
      ["actions", "artifact-metadata", "attestations", "checks", "code-quality",
       "contents", "deployments", "discussions", "id-token", "issues", "packages",
       "pages", "pull-requests", "security-events", "statuses", "vulnerability-alerts"];

    def job_problem:
      .key as $job | .value |
      if type != "object" then "job shape"
      elif has("permissions") then
        .permissions |
        if type != "object" then "permissions spelling"
        else
          to_entries[] |
          if (.key | IN(scopes[])) | not then "permissions spelling"
          elif .value == "write" then
            if $job != "coverage-upload" or .key != "id-token" then "write scope" else empty end
          elif .value != "read" and .value != "none" then "permissions spelling"
          else empty end
        end
      else empty end;

    def check:
      if any(.. | (strings, (objects | keys_unsorted[])); test("(^|[^A-Za-z0-9_])secrets([^A-Za-z0-9_]|$)"))
        then "secrets"
      elif type != "object" or .permissions != {"contents":"read"} then "top-level permissions"
      elif has("jobs") | not then "ok"
      elif (.jobs | type) != "object" then "job shape"
      else first(.jobs | to_entries[] | job_problem) // "ok" end;

    if length != 1 or .[0].workflow == null then "yaml documents"
    elif .[0].duplicate then "duplicate key"
    else .[0].workflow | check end
  ' 2>/dev/null
); then
  refuse 'yaml parse'
fi
[[ $result == ok ]] || refuse "$result"
