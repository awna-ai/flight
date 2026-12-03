#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export FLIGHT_CI_NESTED=1
unset FLIGHT_STRICT
term=Bramble'wick'
export FLIGHT_TERMS_FILE="$tmp/terms.txt"
printf '%s\n' "$term" > "$FLIGHT_TERMS_FILE"
repo="$tmp/repo"
mkdir -p "$repo/tests"
git init -q "$repo"
git -C "$repo" config user.name Test
git -C "$repo" config user.email test@example.invalid
git -C "$repo" config commit.gpgsign false
if [ -d "$root/scripts" ]; then
    cp -R "$root/scripts" "$repo/scripts"
fi
cp "$root/tests/term_check_test.sh" "$repo/tests/term_check_test.sh"
git -C "$repo" add .
git -C "$repo" commit -qm 'add checks'
cd "$repo"
failed=0
expect() {
    local name=$1 expected=$2 status=0
    shift 2
    "$@" > "$tmp/output" 2>&1 || status=$?
    if { [ "$expected" = clean ] && [ "$status" -ne 0 ]; } ||
        { [ "$expected" = rejected ] && [ "$status" -eq 0 ]; }; then
        printf 'ci_local_test: FAIL %s: unexpected exit %s\n' "$name" "$status"
        failed=1
    fi
    if grep -F -i -q -- "$term" "$tmp/output"; then
        printf 'ci_local_test: FAIL %s: output exposed a private term\n' "$name"
        failed=1
    fi
}
expect clean clean bash scripts/ci-local.sh
if ! grep -F -q 'ci-local: no Cargo.toml yet, skipping the Rust checks' "$tmp/output"; then
    echo 'ci_local_test: FAIL clean: expected diagnostic absent'
    failed=1
fi
if command -v cargo > /dev/null 2>&1 && command -v gitleaks > /dev/null 2>&1 &&
    command -v shellcheck > /dev/null 2>&1; then
    expect strict clean env FLIGHT_STRICT=1 bash scripts/ci-local.sh
else
    echo 'ci_local_test: strict case skipped (cargo, gitleaks or shellcheck is missing)'
fi
printf '%s\n' "$term" > notes.txt
git add notes.txt
git commit -qm 'add text'
expect content rejected bash scripts/ci-local.sh
if ! grep -F -q 'names a private term' "$tmp/output"; then
    echo 'ci_local_test: FAIL content: expected diagnostic absent'
    failed=1
fi
if [ "$failed" -ne 0 ]; then
    exit 1
fi
echo 'ci_local_test: all passed'
