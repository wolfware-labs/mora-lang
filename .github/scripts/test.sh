#!/usr/bin/env bash
# Checks CI decisions and the guest bundle with local fixtures.
#
# Usage: bash .github/scripts/test.sh
set -euo pipefail

scripts=$(cd -- "$(dirname -- "$0")" && pwd)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/mora-ci.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
cd "$tmp"
failed=0

expect() {
  local name=$1 wanted=$2 actual=0
  shift 2
  "$@" > case.out 2> case.err || actual=$?
  cat case.out case.err > case.log
  if [[ $actual == "$wanted" ]]; then
    echo "ok $name"
  else
    echo "FAIL $name (expected $wanted, got $actual)"
    cat case.log
    failed=1
  fi
}

results() {
  expect "$1" "$2" env CODE="$3" RESULTS="$4" bash "$scripts/ci-ok.sh"
}

results 'code passed' 0 true 'success success'
results 'code skipped' 1 true 'success skipped'
results 'code failed' 1 true 'success failure'
results 'code cancelled' 1 true 'success cancelled'
results 'docs passed' 0 false 'success success'
results 'docs skipped' 0 false 'success skipped'
results 'docs failed' 1 false 'success failure'
results 'missing decision' 1 '' success
results 'wrong case' 1 TRUE success
results 'no results' 1 true ''
results 'blank results' 1 false $' \t '
results 'unknown result' 1 false 'success unknown'
results 'newline failure' 1 true $'success\nfailure'

caller="$scripts/../workflows/dependabot-ci.yml"
# The caller's permissions and missing secrets key are the cap on dispatched
# Dependabot runs: an edit to the caller must edit this copy too.
cat > expected-caller <<'YAML'
# Dispatched by dependabot-fuzz-lock.yml after its commit. A commit made with
# the built-in token only starts pull_request runs that wait for approval and
# would run ci.yml without this cap; this dispatched run is the CI. It calls
# ci.yml with the cap below: GitHub never lets a called workflow raise these
# permissions or read a secret the caller does not pass. Do not add a secrets
# key or widen this. ci-ok passes only on ci.yml's own ci-ok verdict.
name: dependabot-ci

on:
  workflow_dispatch:

permissions: {}

jobs:
  ci:
    uses: ./.github/workflows/ci.yml
    permissions:
      contents: read
      id-token: write

  ci-ok:
    needs: ci
    if: always()
    runs-on: ubuntu-latest
    timeout-minutes: 5
    permissions: {}
    steps:
      - name: Check ci.yml's verdict
        env:
          OK: ${{ needs.ci.outputs.ok }}
        run: test "$OK" = true
YAML
expect 'dependabot-ci.yml is pinned' 0 cmp -s expected-caller "$caller"

guard="$scripts/ci-dispatch-safe.sh"
expect 'ci.yml is safe to dispatch' 0 bash "$guard" "$scripts/../workflows/ci.yml"
expect 'missing workflow' 1 bash "$guard" missing.yml

dispatch_case() {
  local name=$1 wanted=$2
  shift 2
  printf '%s\n' "$@" > workflow.yml
  expect "$name" "$wanted" bash "$guard" workflow.yml
}

read_only=$'permissions:\n  contents: read'
upload=$'jobs:\n  coverage-upload:\n    permissions:\n      id-token: write'
dispatch_case 'minimal dispatch' 0 "$read_only" "$upload"
dispatch_case 'comment about writes' 0 "$read_only" "$upload" '  # write scopes stay in coverage-upload'
dispatch_case 'secret in expression' 1 "$read_only" "$upload" "    env: \${{ secrets.TOKEN }}"
cp case.log output
expect 'dispatch error names the rule' 0 grep -Fx 'ci-dispatch: secrets' output
expect 'dispatch error omits the rejected value' 1 grep -F TOKEN output
dispatch_case 'secrets by index' 1 "$read_only" "$upload" "    env: \${{ secrets['TOKEN'] }}"
dispatch_case 'secrets in JSON' 1 "$read_only" "$upload" "    env: \${{ toJSON(secrets) }}"
dispatch_case 'inherited secrets' 1 "$read_only" "$upload" '    secrets: inherit'
dispatch_case 'trailing comment about secrets' 0 "$read_only" "$upload" '    name: upload # secrets'
dispatch_case 'word containing secrets' 0 "$read_only" "$upload" '    name: no_secrets'
dispatch_case 'second upload write' 1 "$read_only" "$upload" '      id-token: write'
dispatch_case 'second job writes' 1 "$read_only" "$upload" '  other:' '    permissions:' '      id-token: write'
dispatch_case 'wrong upload scope' 1 "$read_only" "$upload" '      contents: write'
dispatch_case 'job write-all' 1 "$read_only" "$upload" '  other:' '    permissions: write-all'
dispatch_case 'inline write' 1 "$read_only" "$upload" '  other:' '    permissions: { contents: write }'
dispatch_case 'single-quoted write' 1 "$read_only" "$upload" '  other:' '    permissions:' "      contents: 'write'"
dispatch_case 'double-quoted write' 1 "$read_only" "$upload" '  other:' '    permissions:' '      contents: "write"'
dispatch_case 'quoted inline write' 1 "$read_only" "$upload" '  other:' "    permissions: { contents: 'write' }"
dispatch_case 'folded block scope' 1 "$read_only" "$upload" '  other:' '    permissions:' '      contents: >-' '        write'
dispatch_case 'literal block scope' 1 "$read_only" "$upload" '  other:' '    permissions:' '      contents: |' '        write'
dispatch_case 'tagged scope' 1 "$read_only" "$upload" '  other:' '    permissions:' '      contents: !!str write'
dispatch_case 'anchored scope' 1 "$read_only" "$upload" '  other:' '    permissions:' '      contents: &scope write'
dispatch_case 'aliased scope' 1 "$read_only" "$upload" '  other:' '    permissions:' '      contents: *scope'
dispatch_case 'aliased permissions' 1 "$read_only" "$upload" '  other:' '    permissions: *perms'
dispatch_case 'tag in inline permissions' 1 "$read_only" "$upload" '  other:' '    permissions: { contents: !!str write }'
dispatch_case 'tagged upload scope' 0 "$read_only" 'jobs:' '  coverage-upload:' '    permissions:' '      id-token: !!str write'
dispatch_case 'anchor before scope key' 0 "$read_only" "$upload" '  other:' '    permissions:' '' '# comment' '      &key contents: read'
dispatch_case 'block scalar outside permissions' 0 "$read_only" "$upload" '  other:' '    permissions:' '      contents: read' '    steps:' '      - run: |' '          echo ok'
dispatch_case 'unknown key in permissions' 1 "$read_only" "$upload" '  other:' '    permissions:' '      foo: read'
cp case.err output
expect 'permissions error gives only the rule' 0 cmp -s output <(echo 'ci-dispatch: permissions spelling')
dispatch_case 'scope not in the list' 1 "$read_only" "$upload" '  other:' '    permissions:' '      admin: read'
dispatch_case 'trailing comment on a scope' 0 "$read_only" "$upload" '  other:' '    permissions:' '      contents: read # note'
dispatch_case 'trailing space on a scope' 0 "$read_only" "$upload" '  other:' '    permissions:' '      contents: read '
dispatch_case 'quoted scope key' 0 "$read_only" "$upload" '  other:' '    permissions:' '      "contents": read'
dispatch_case 'scope indented too deep' 0 "$read_only" "$upload" '  other:' '    permissions:' '        contents: read'
dispatch_case 'flow map with unlisted scope' 1 "$read_only" "$upload" '  other:' '    permissions: { admin: read }'
dispatch_case 'empty job permissions' 0 "$read_only" "$upload" '  other:' '    permissions: {}'
dispatch_case 'job read-all' 1 "$read_only" "$upload" '  other:' '    permissions: read-all'
dispatch_case 'quoted permissions key' 0 "$read_only" "$upload" '  other:' '    "permissions":' '      contents: read'
dispatch_case 'flow-style job permissions' 0 "$read_only" "$upload" '  other: { permissions: { contents: read } }'
dispatch_case 'permissions below job level' 0 "$read_only" "$upload" '  other:' '    steps:' '      - with:' '          permissions:' '            contents: read'
dispatch_case 'upload write below job level' 0 "$read_only" 'jobs:' '  coverage-upload:' '    steps:' '      - with:' '          permissions:' '            id-token: write'
dispatch_case 'listed scopes read and none' 0 "$read_only" "$upload" '  other:' '    permissions:' '      contents: read' '      pull-requests: none'
dispatch_case 'comment inside permissions' 0 "$read_only" "$upload" '  other:' '    permissions:' '      # why' '      contents: read'
dispatch_case 'escaped permissions key' 0 "$read_only" "$upload" '  other:' '    "perm\u0069ssions":' '      contents: read'
dispatch_case 'escaped secrets value' 1 "$read_only" "$upload" '  other:' '    env:' "      T: \"\${{ se\\u0063rets.T }}\""
dispatch_case 'hex escape' 0 "$read_only" "$upload" '  other:' '    name: "a\x41"'
dispatch_case 'long unicode escape' 0 "$read_only" "$upload" '  other:' '    name: "a\U00000041"'
dispatch_case 'line ending in a backslash' 0 "$read_only" "$upload" '  other:' "    name: \"perm\\" '      issions"'
dispatch_case 'merge key copies the upload job' 1 "$read_only" 'jobs:' '  coverage-upload: &cu' '    permissions:' '      id-token: write' '  evil:' '    <<: *cu' '    steps:' '      - run: ./x'
dispatch_case 'job alias' 1 "$read_only" "$upload" '  other: *cu'
dispatch_case 'anchor on a job key' 0 "$read_only" 'jobs:' '  coverage-upload: &cu' '    permissions:' '      id-token: write'
dispatch_case 'anchor on a list item' 0 "$read_only" "$upload" '  other:' '    steps:' '      - &step run: ./x'
dispatch_case 'alias in a flow map' 1 "$read_only" "$upload" '  other:' '    env: { A: *x }'
dispatch_case 'merge key in a flow map' 1 "$read_only" "$upload" '  other:' '    env: { <<: *x }'
dispatch_case 'merge after an explicit write' 1 "$read_only" "$upload" '  base: &r' '    permissions:' '      contents: read' '  other:' '    permissions:' '      contents: write' '    <<: *r'
cp case.log output
expect 'merge key gives only the rule' 0 cmp -s output <(echo 'ci-dispatch: merge key')
dispatch_case 'inline merge map' 1 "$read_only" "$upload" '  other:' '    <<: { permissions: { contents: write } }'
dispatch_case 'merge-first alias' 1 "$read_only" "$upload" '  base: &r' '    permissions:' '      contents: read' '  other:' '    <<: *r' '    permissions:' '      contents: write'
dispatch_case 'quoted merge key' 1 "$read_only" "$upload" '  other:' '    "<<": {}'
dispatch_case 'merge tag on a different key' 1 "$read_only" "$upload" '  other:' '    !!merge label: {}'
dispatch_case 'uppercase secrets context' 1 "$read_only" "$upload" "    env: \${{ SECRETS.T }}"
dispatch_case 'capitalized secrets context' 1 "$read_only" "$upload" "    env: \${{ Secrets.T }}"
dispatch_case 'capitalized secrets key' 1 "$read_only" "$upload" '    Secrets: inherit'
cp case.log output
expect 'secrets takes precedence over key spelling' 0 cmp -s output <(echo 'ci-dispatch: secrets')
dispatch_case 'capitalized permissions key' 1 "$read_only" "$upload" '  other:' '    Permissions: write-all'
cp case.log output
expect 'key spelling gives only the rule' 0 cmp -s output <(echo 'ci-dispatch: key spelling')
dispatch_case 'uppercase permissions key' 1 "$read_only" "$upload" '  other:' '    PERMISSIONS:' '      contents: write'
dispatch_case 'escaped capitalized permissions key' 1 "$read_only" "$upload" '  other:' '    "\u0050ermissions": write-all'
dispatch_case 'top-level capitalized permissions' 1 "$read_only" 'Permissions: write-all' "$upload"
dispatch_case 'run block with backslashes and symbols' 0 "$read_only" "$upload" '  other:' '    steps:' '      - run: |' "          grep '\.md' list \\" '            && ls *.rs &' '          cmd &>/dev/null' '          cat <<EOF' '          &x *y <<: z' '          EOF'
dispatch_case 'plain run string with symbols' 0 "$read_only" "$upload" '  other:' '    steps:' '      - run: ls *.rs && make & wait'
dispatch_case 'sibling key after a block is structure' 1 "$read_only" "$upload" '  other:' '    steps:' '      - run: |' '          echo ok' '        name: *x'
dispatch_case 'secrets in a run block comment' 1 "$read_only" "$upload" '  other:' '    steps:' '      - run: |' "          # \${{ secrets.T }}" '          echo ok'
dispatch_case 'secrets in a YAML comment' 0 "$read_only" "$upload" '  # uses secrets.T'
dispatch_case 'comment without secrets' 0 "$read_only" "$upload" '  # build everything' '  other:' '    steps:' '      - run: |' '          # no tokens here' '          echo ok'
dispatch_case 'no upload write' 1 "$read_only" 'jobs:' '  coverage-upload:'
dispatch_case 'only write in wrong job' 1 "$read_only" 'jobs:' '  other:' '    permissions:' '      id-token: write'
dispatch_case 'write outside jobs' 1 "$read_only" 'jobs:' '  coverage-upload:' 'env:' '  id-token: write'
dispatch_case 'missing permissions' 1 "$upload"
dispatch_case 'inline permissions' 1 'permissions: read-all' "$upload"
dispatch_case 'missing read scope' 1 'permissions:' "$upload"
dispatch_case 'extra read scope' 1 "$read_only" '  actions: read' "$upload"
dispatch_case 'duplicate permissions' 1 "$read_only" "$read_only" "$upload"
dispatch_case 'wrong read scope' 1 'permissions:' '  actions: read' "$upload"
dispatch_case 'top-level write' 1 'permissions:' '  contents: write' "$upload"
dispatch_case 'two YAML documents' 1 "$read_only" "$upload" '---' "$read_only"
dispatch_case 'duplicate env key' 1 "$read_only" "$upload" '    env:' '      A: one' '      A: two'
dispatch_case 'string job' 1 "$read_only" "$upload" '  other: run'
dispatch_case 'list jobs' 1 "$read_only" 'jobs: []'
dispatch_case 'secrets in a folded block' 1 "$read_only" "$upload" '    steps:' '      - run: >-' "          echo \${{ secrets.T }}"

tool_failure() {
  local name=$1 rule=$2 search=$3
  expect "$name" 1 env PATH="$search" "$BASH" "$guard" "$scripts/../workflows/ci.yml"
  cp case.log output
  expect "$name gives only the rule" 0 cmp -s output <(echo "ci-dispatch: $rule")
}

mkdir broken-yq broken-jq no-yq wrong-yq
printf '%s\n' '#!/usr/bin/env bash' 'echo marker >&2' 'exit 2' > broken-jq/jq
cat > broken-yq/yq <<'SH'
#!/usr/bin/env bash
if [[ $1 == --version ]]; then
  echo 'yq (https://github.com/mikefarah/yq/) version v4.0.0'
  exit 0
fi
echo marker >&2
exit 2
SH
printf '%s\n' '#!/usr/bin/env bash' 'echo "yq 3.4.3"' > wrong-yq/yq
chmod +x broken-yq/yq broken-jq/jq wrong-yq/yq
ln -s "$(command -v jq)" no-yq/jq
tool_failure 'yq failed' 'yaml parse' "$tmp/broken-yq:$PATH"
tool_failure 'jq failed' 'yaml parse' "$tmp/broken-jq:$PATH"
tool_failure 'yq missing' 'tool missing' "$tmp/no-yq"
tool_failure 'wrong yq' 'tool missing' "$tmp/wrong-yq:$PATH"

version=1:8.2.2+ds-0ubuntu1
index=http://archive.ubuntu.com/ubuntu
offered="$scripts/qemu-user-offered.sh"
echo " qemu-user | $version | $index noble/universe amd64 Packages" > versions
expect 'exact package' 0 bash "$offered" versions "$version"
printf ' qemu-user | %s | %s noble/universe amd64 Packages\n' \
  "$version.20" "$index" "$version.16" "$index" > versions
expect 'version prefix' 1 bash "$offered" versions "$version"
echo " qemu | $version | $index noble/universe amd64 Packages" > versions
expect 'different package' 1 bash "$offered" versions "$version"
echo " qemu | $version | $index noble/universe Sources" > versions
expect 'source package' 1 bash "$offered" versions "$version"
echo " qemu-user | $version | $index noble/universe Sources" > versions
expect 'source index' 1 bash "$offered" versions "$version"
expect 'missing file' 1 bash "$offered" missing "$version"

export GITHUB_SHA=abc GITHUB_WORKSPACE="$PWD" ImageOS=ubuntu24 ImageVersion=1
bundle="$scripts/riscv64-bundle.sh"
archive="$PWD/guest.tar"
mkdir -p target/sysroot/{ld/bin,rt/riscv64gc-linux,sysroot/riscv64gc-linux}
echo linker > target/sysroot/ld/bin/lld
ln -s lld target/sysroot/ld/bin/ld.lld
echo runtime > target/sysroot/rt/riscv64gc-linux/runtime
echo libc > target/sysroot/sysroot/riscv64gc-linux/libc.a
echo runner > 'run suite'
chmod +x 'run suite'
echo '{"reason":"compiler-artifact","target":{"kind":["bin"],"name":"run"},"executable":"bin"}' > zero
echo '{"reason":"compiler-artifact","target":{"kind":["test"],"name":"run"},"executable":"run suite"}' > runner.json
echo '{"reason":"compiler-artifact","target":{"kind":["test"],"name":"ui"},"executable":"ui"}' >> zero
echo '{"reason":"compiler-artifact","target":{"kind":["test"],"name":"run"},"executable":null}' >> zero
cat zero runner.json > one
cat runner.json runner.json > two

expect 'no runner' 1 bash "$bundle" pack zero "$archive"
expect 'two runners' 1 bash "$bundle" pack two "$archive"
expect 'missing image' 1 env ImageOS= bash "$bundle" pack one "$archive"
expect 'pack one runner' 0 bash "$bundle" pack one "$archive"
mkdir unpacked
cd unpacked
expect 'check bundle' 0 bash "$bundle" check "$archive"
expect 'runner executable' 0 test -x target/guest/run
expect 'linker symlink' 0 test -L target/sysroot/ld/bin/ld.lld
expect 'linker destination' 0 test "$(readlink target/sysroot/ld/bin/ld.lld)" = lld
expect 'no self checksum' 1 grep -F SHA256SUMS target/guest/SHA256SUMS
expect 'different commit' 1 env GITHUB_SHA=def bash "$bundle" check "$archive"
expect 'different workspace' 1 env GITHUB_WORKSPACE=other bash "$bundle" check "$archive"
expect 'different image' 1 env ImageOS=other bash "$bundle" check "$archive"
expect 'new image version' 0 env ImageVersion=2 bash "$bundle" check "$archive"
if [[ -f target/guest/run ]]; then
  echo changed >> target/guest/run
  tar -cf damaged.tar target/guest target/sysroot
  expect 'changed runner' 1 bash "$bundle" check damaged.tar
fi

cd "$tmp"
sync="$scripts/fuzz-lock-sync.sh"
echo old > before
echo new > after
expect 'same lock' 0 bash "$sync" changed before before
cp case.log output
expect 'no change reported' 0 grep -Fx changed=false output
expect 'new lock' 0 bash "$sync" changed before after
cp case.log output
expect 'change reported' 0 grep -Fx changed=true output
expect 'missing lock' 2 bash "$sync" changed missing after
cp case.log output
expect 'no decision on error' 1 grep '^changed=' output

expect 'unknown lock command' 1 bash "$sync" other

mkdir bin lock empty extra linked large wrong suffix
ln -s lock linkdir
cat > bin/gh <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
echo "$*" >> gh.log
case "$*" in
  'api graphql --input '*)
    cp -- "$4" request.json
    echo "$FAKE_GH_GRAPHQL_REPLY"
    exit "$FAKE_GH_GRAPHQL_EXIT" ;;
  'api repos/'*/commits/*)
    echo "$FAKE_GH_HEAD_REPLY"
    if [[ -n ${FAKE_GH_HEAD_STDERR-} ]]; then
      echo "$FAKE_GH_HEAD_STDERR" >&2
    fi
    exit "$FAKE_GH_HEAD_EXIT" ;;
  'api repos/'*/contents/*)
    echo "$FAKE_GH_BLOB_REPLY"
    exit "$FAKE_GH_BLOB_EXIT" ;;
  *) exit 2 ;;
esac
EOF
chmod +x bin/gh
export PATH="$tmp/bin:$PATH"
export BRANCH=dependabot/cargo/x REPO=owner/repo
export HEAD_SHA=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
oid=bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb
printf '%s\n' '# This file is automatically @generated by Cargo.' 'version = 4' > lock/Cargo.lock
cp lock/Cargo.lock extra/
touch extra/.other
ln -s ../lock/Cargo.lock linked/Cargo.lock
cp lock/Cargo.lock large/
truncate -s 1048577 large/Cargo.lock
echo 'other header' > wrong/Cargo.lock
echo '# This file is automatically @generated by Cargo. extra' > suffix/Cargo.lock
blob=$(git hash-object lock/Cargo.lock)
headline='build(deps): rebuild fuzz/Cargo.lock from Cargo.lock [dependabot skip]'
parents="[{\"sha\":\"$HEAD_SHA\"}]"
files='[{"filename":"fuzz/Cargo.lock","status":"modified"}]'

head_reply() {
  jq -nc --arg sha "$1" --argjson parents "$2" --arg message "$3" --argjson files "$4" \
    '{sha: $sha, parents: $parents, commit: {message: $message}, files: $files}'
}

export FAKE_GH_GRAPHQL_REPLY="{\"data\":{\"createCommitOnBranch\":{\"commit\":{\"oid\":\"$oid\"}}}}"
FAKE_GH_HEAD_REPLY=$(head_reply "$oid" "$parents" "$headline" "$files")
export FAKE_GH_HEAD_REPLY
export FAKE_GH_BLOB_REPLY="{\"sha\":\"$blob\"}"
export FAKE_GH_GRAPHQL_EXIT=0 FAKE_GH_HEAD_EXIT=0 FAKE_GH_BLOB_EXIT=0

commit_lock() {
  local name=$1 wanted=$2 dir=$3
  shift 3
  : > gh.log
  : > request.json
  expect "$name" "$wanted" env "$@" bash "$sync" commit "$dir"
  cp case.log output
}

commit_lock 'commit the lock' 0 lock
expect 'unwrapped base64' 0 jq -e '.variables.input.fileChanges.additions[0].contents | test("\n") | not' request.json
expect 'one API call' 0 test "$(wc -l < gh.log)" -eq 1
expect 'mutation from file' 0 grep '^api graphql --input ' gh.log
expect 'no dispatch in commit' 1 grep 'workflow run' gh.log
expect 'commit target and message' 0 env HEADLINE="$headline" jq -e '
  (.query | contains("createCommitOnBranch")) and
  (.variables.input | .expectedHeadOid == env.HEAD_SHA and
    .branch == {repositoryNameWithOwner: env.REPO, branchName: env.BRANCH} and
    .message.headline == env.HEADLINE and
    (.fileChanges | keys == ["additions"] and
      (.additions | length == 1 and .[0].path == "fuzz/Cargo.lock")))' request.json
expect_lock_bytes() {
  local result=0
  jq -er '.variables.input.fileChanges.additions[0].contents' request.json |
    base64 -d | cmp "$2/Cargo.lock" - || result=$?
  expect "$1" 0 test "$result" -eq 0
}
expect_lock_bytes 'exact lock bytes' lock

refuse_lock() {
  local name=$1 check=$2
  shift 2
  commit_lock "$name" 1 "$@"
  echo "fuzz-lock: refused by the $check check;" \
    "run cargo xtask fuzz-lock and push it with [dependabot skip] in the message," \
    "then start CI with gh workflow run dependabot-ci.yml --ref <branch>" > expected-error
  cp case.err refusal
  expect "$name reports the check and repair on stderr" 0 cmp -s expected-error refusal
  expect "$name never echoes the input" 0 cmp -s expected-error output
  expect "$name before any API call" 0 test ! -s gh.log
}

refuse_lock 'missing artifact' 'artifact entries' empty
refuse_lock 'artifact folder symlink' 'artifact folder' linkdir
refuse_lock 'extra text after header' 'lock header' suffix
refuse_lock 'extra hidden entry' 'artifact entries' extra
refuse_lock 'lock symlink' 'lock file' linked
refuse_lock 'oversize lock' 'lock size' large
refuse_lock 'wrong header' 'lock header' wrong
refuse_lock 'main branch' 'branch' lock BRANCH=main
refuse_lock 'another ecosystem' 'branch' lock BRANCH=dependabot/npm/x
refuse_lock 'space in branch' 'branch' lock 'BRANCH=dependabot/cargo/a b'
refuse_lock 'short SHA' 'head sha' lock HEAD_SHA="${HEAD_SHA:1}"
refuse_lock 'uppercase SHA' 'head sha' lock HEAD_SHA="${HEAD_SHA^^}"
refuse_lock 'empty repository' 'repository' lock REPO=
refuse_lock 'empty owner' 'repository' lock REPO=/repo
refuse_lock 'extra path component' 'repository' lock REPO=owner/repo/path

truncate -s 1048576 large/Cargo.lock
commit_lock 'maximum lock fits in a request file' 0 large
expect_lock_bytes 'maximum lock bytes' large

plus_branch=dependabot/cargo/wasi-0.11.1+wasi-snapshot-preview1
commit_lock 'branch with build metadata' 0 lock BRANCH="$plus_branch"
expect 'commit preserves plus' 0 env BRANCH="$plus_branch" jq -e \
  '.variables.input.branch.branchName == env.BRANCH' request.json

export FAKE_GH_GRAPHQL_EXIT=1
commit_lock 'lost reply on branch with build metadata' 0 lock BRANCH="$plus_branch"
expect 'read-back encodes plus' 0 grep -Fx \
  "api repos/$REPO/commits/dependabot%2Fcargo%2Fwasi-0.11.1%2Bwasi-snapshot-preview1" gh.log
commit_lock 'lost reply after commit' 0 lock
expect 'read branch by encoded name' 0 grep -Fx "api repos/$REPO/commits/dependabot%2Fcargo%2Fx" gh.log
expect 'read blob at returned head' 0 grep -Fx "api repos/$REPO/contents/fuzz/Cargo.lock?ref=$oid" gh.log
expect 'confirmed head' 0 grep -F "the rebuild commit is on $BRANCH as $oid" output
expect 'read-back needs just the commit and blob' 0 test "$(wc -l < gh.log)" -eq 3
commit_lock 'recovered headline with a body' 0 lock \
  FAKE_GH_HEAD_REPLY="$(head_reply "$oid" "$parents" "$headline"$'\n\nbody' "$files")"
export FAKE_GH_GRAPHQL_EXIT=0 FAKE_GH_GRAPHQL_REPLY='{"errors":[{"message":"stale head"}]}'
commit_lock 'already committed on rerun' 0 lock
expect 'rerun confirms head' 0 grep -F "the rebuild commit is on $BRANCH as $oid" output
commit_lock 'invalid mutation oid' 0 lock FAKE_GH_GRAPHQL_REPLY='{"data":{"createCommitOnBranch":{"commit":{"oid":"bad"}}}}'
expect 'invalid oid requires read-back' 0 grep -F '/commits/' gh.log

repair_lock() {
  commit_lock "$1" 1 lock "${@:2}"
  expect "$1 names dispatch recovery" 0 grep -F "gh workflow run dependabot-ci.yml --ref $BRANCH" output
  echo "fuzz-lock: no rebuild commit on $BRANCH after $HEAD_SHA;" \
    "run cargo xtask fuzz-lock and push it with [dependabot skip] in the message," \
    "then start CI with gh workflow run dependabot-ci.yml --ref $BRANCH" > expected-error
  expect "$1 prints only the repair line" 0 cmp -s expected-error output
  expect "$1 makes no dispatch" 1 grep 'workflow run' gh.log
}

export FAKE_GH_GRAPHQL_EXIT=1
repair_lock 'invalid head SHA' FAKE_GH_HEAD_REPLY="$(head_reply bad "$parents" "$headline" "$files")"
other_parent="[{\"sha\":\"$oid\"}]"
repair_lock 'different parent' FAKE_GH_HEAD_REPLY="$(head_reply "$oid" "$other_parent" "$headline" "$files")"
two_parents="[{\"sha\":\"$HEAD_SHA\"},{\"sha\":\"$oid\"}]"
repair_lock 'two parents' FAKE_GH_HEAD_REPLY="$(head_reply "$oid" "$two_parents" "$headline" "$files")"
extra_files='[{"filename":"fuzz/Cargo.lock","status":"modified"},{"filename":".github/workflows/ci.yml","status":"modified"}]'
repair_lock 'recovered tip changes another file' FAKE_GH_HEAD_REPLY="$(head_reply "$oid" "$parents" "$headline" "$extra_files")"
repair_lock 'recovered tip with another message' FAKE_GH_HEAD_REPLY="$(head_reply "$oid" "$parents" 'chore: something else' "$files")"
repair_lock 'recovered tip without files' FAKE_GH_HEAD_REPLY="$(head_reply "$oid" "$parents" "$headline" '[]')"
repair_lock 'recovered tip with another path' \
  FAKE_GH_HEAD_REPLY="$(head_reply "$oid" "$parents" "$headline" '[{"filename":"Cargo.lock","status":"modified"}]')"
repair_lock 'recovered tip with added lock' \
  FAKE_GH_HEAD_REPLY="$(head_reply "$oid" "$parents" "$headline" '[{"filename":"fuzz/Cargo.lock","status":"added"}]')"
repair_lock 'missing commit message' FAKE_GH_HEAD_REPLY="$(jq -c 'del(.commit.message)' <<< "$FAKE_GH_HEAD_REPLY")"
repair_lock 'wrong message type' FAKE_GH_HEAD_REPLY="$(jq -c '.commit.message = ["private"]' <<< "$FAKE_GH_HEAD_REPLY")"
repair_lock 'wrong files type' FAKE_GH_HEAD_REPLY="$(head_reply "$oid" "$parents" "$headline" '{"private":true}')"
repair_lock 'different lock' "FAKE_GH_BLOB_REPLY={\"sha\":\"$oid\"}"
repair_lock 'head read failed' FAKE_GH_HEAD_EXIT=1 FAKE_GH_HEAD_STDERR=read-back-marker
expect 'head read failed hides gh errors' 1 grep -F read-back-marker output
repair_lock 'blob read failed' FAKE_GH_BLOB_EXIT=1

exit "$failed"
