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
  "$@" > case.log 2>&1 || actual=$?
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

exit "$failed"
