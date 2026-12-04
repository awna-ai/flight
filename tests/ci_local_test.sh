#!/usr/bin/env bash
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export FLIGHT_CI_NESTED=1
unset FLIGHT_STRICT GIT_NO_REPLACE_OBJECTS LC_ALL
term=Bramble'wick'
export FLIGHT_TERMS_FILE="$tmp/terms.txt"
printf '%s\n' "$term" > "$FLIGHT_TERMS_FILE"
repo="$tmp/repo"
mkdir -p "$repo/tests"
git init -q "$repo"
git -C "$repo" config user.name Test
git -C "$repo" config user.email test@example.invalid
git -C "$repo" config commit.gpgsign false
cp -R "$root/scripts" "$repo/scripts"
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
if ! grep -E -q 'ci-local: (no Cargo.toml yet|cargo is missing), skipping the Rust checks' "$tmp/output"; then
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

fail() {
    printf 'ci_local_test: FAIL %s\n' "$1"
    failed=1
}

# Every secret case starts with independent refs and copied checks.
new_secret_case() {
    repo="$tmp/secret-$1"
    mkdir -p "$repo/tests"
    cp -R "$root/scripts" "$repo/scripts"
    printf '#!/usr/bin/env bash\nexit 0\n' > "$repo/tests/term_check_test.sh"
    git init -q "$repo"
    cd "$repo"
    git config user.name Test
    git config user.email test@example.invalid
    git config commit.gpgsign false
    git symbolic-ref HEAD refs/heads/main
    git add .
    git commit -qm 'add checks'
}

if command -v gitleaks > /dev/null 2>&1; then
    token="ghp_$(printf '%s' 'aB3dE7gH9jK2mN4pQ6sT8vW0xY1zC5rF9uL2')"
    # Verify that the fixture exercises a built-in rule before trusting the cases.
    printf '[extend]\nuseDefault = true\n' > "$tmp/default.toml"
    mkdir "$tmp/noignore"
    status=0
    printf '%s\n' "$token" | gitleaks stdin --redact --no-banner \
        --config "$tmp/default.toml" --gitleaks-ignore-path "$tmp/noignore" \
        --ignore-gitleaks-allow > "$tmp/probe" 2>&1 || status=$?
    [ "$status" -eq 1 ] || fail 'secret fixture: default rules did not flag the token'
    for name in tracked config ignore inline merge attributes tag orphan; do
        new_secret_case "$name"
        case "$name" in
            tracked | config | ignore | inline)
                if [ "$name" = inline ]; then
                    printf '%s # gitleaks:allow\n' "$token" > notes.txt
                else
                    printf '%s\n' "$token" > notes.txt
                fi
                case "$name" in
                    config)
                        printf '[extend]\nuseDefault = true\n[allowlist]\npaths = [".*"]\n' > .gitleaks.toml
                        ;;
                    ignore) printf '*\n' > .gitleaksignore ;;
                esac
                git add .
                git commit -qm 'add text'
                git rm -q notes.txt
                git commit -qm 'remove text'
                ;;
            merge)
                printf 'base\n' > notes.txt
                git add notes.txt
                git commit -qm 'add base'
                git checkout -qb side
                printf 'side\n' > notes.txt
                git commit -qam 'change side'
                git checkout -q main
                printf 'main\n' > notes.txt
                git commit -qam 'change main'
                if git merge --no-ff side -m 'combine' > "$tmp/merge-output" 2>&1; then
                    fail 'merge fixture: expected a conflict'
                fi
                printf '%s\n' "$token" > notes.txt
                git add notes.txt
                git commit -qm 'resolve conflict'
                git rm -q notes.txt
                git commit -qm 'remove text'
                ;;
            attributes)
                printf '* -diff\n' > .gitattributes
                printf '%s\n' "$token" > notes.txt
                git add .
                git commit -qm 'add text'
                git rm -q notes.txt
                git commit -qm 'remove text'
                ;;
            tag | orphan)
                printf '%s\n' "$token" > "$tmp/blob"
                git tag t "$(git hash-object -w "$tmp/blob")"
                if [ "$name" = orphan ]; then
                    git symbolic-ref HEAD refs/heads/unborn
                fi
                ;;
        esac
        expect "secret $name" rejected bash scripts/ci-local.sh
        if grep -F -q -- "$token" "$tmp/output"; then
            fail "secret $name: output exposed the token"
        fi
        # Distinguish a secret finding from an unrelated earlier gate failure.
        case "$name" in
            config | ignore)
                grep -F -q 'holds a gitleaks control file' "$tmp/output" || fail "secret $name: no refusal"
                ;;
            *) grep -E -q 'leaks found: [1-9]' "$tmp/output" || fail "secret $name: no secret finding" ;;
        esac
        printf 'ci_local_test: checked secret %s\n' "$name"
    done
    # Capture real findings before introducing a control file.
    new_secret_case fingerprints
    printf '%s\n' "$token" > notes.txt
    git add notes.txt
    git commit -qm 'add text'
    git rm -q notes.txt
    git commit -qm 'remove text'
    expect 'fingerprints baseline' rejected bash scripts/ci-local.sh
    mkdir "$tmp/outside"
    status=0
    gitleaks git --redact --no-banner --config "$tmp/default.toml" \
        --gitleaks-ignore-path "$tmp/noignore" --ignore-gitleaks-allow \
        --report-format json --report-path "$tmp/findings.json" . \
        > "$tmp/report-output" 2>&1 || status=$?
    [ "$status" -eq 1 ] || fail 'fingerprints: expected a finding'
    sed -n 's/^[[:space:]]*"Fingerprint": "\([^"]*\)".*/\1/p' \
        "$tmp/findings.json" > "$tmp/outside/.gitleaksignore"
    [ -s "$tmp/outside/.gitleaksignore" ] || fail 'fingerprints: no fingerprints captured'
    expect 'outside fingerprints' rejected bash scripts/ci-local.sh
    cp "$tmp/outside/.gitleaksignore" .gitleaksignore
    git add .gitleaksignore
    git commit -qm 'add control file'
    expect 'committed fingerprints' rejected bash scripts/ci-local.sh
    grep -F -x -q 'ci-local: the working tree holds a gitleaks control file; this repo uses none' \
        "$tmp/output" || fail 'committed fingerprints: no refusal'
    if grep -F -q 'gitleaks git --redact' "$tmp/output"; then
        fail 'committed fingerprints: scan ran before refusal'
    fi
    if grep -F -q -- "$token" "$tmp/output"; then
        fail 'committed fingerprints: output exposed the token'
    fi
    echo 'ci_local_test: checked real fingerprints'
else
    echo 'ci_local_test: secret-scan cases skipped (gitleaks is missing)'
fi

# Control files are refused even without a secret or a scanner.
for name in committed removed untracked nested; do
    new_secret_case "control-$name"
    control=.gitleaksignore
    case "$name" in
        untracked) control=.gitleaks.toml ;;
        nested) mkdir docs; control=docs/.gitleaksignore ;;
    esac
    printf 'control\n' > "$control"
    where='the working tree'
    if [ "$name" != untracked ]; then
        git add "$control"
        git commit -qm 'add control file'
        if [ "$name" = removed ]; then
            git rm -q "$control"
            git commit -qm 'remove control file'
            where='the history'
        fi
    fi
    expect "control $name" rejected bash scripts/ci-local.sh
    grep -F -x -q "ci-local: $where holds a gitleaks control file; this repo uses none" \
        "$tmp/output" || fail "control $name: no refusal"
    echo "ci_local_test: checked control $name"
done

# Case variants and git-ignored root entries must not bypass refusal.
for name in mixed-committed ignored mixed-history; do
    new_secret_case "control-$name"
    control=.GitleaksIgnore
    where='the working tree'
    case "$name" in
        ignored)
            control=.gitleaksignore
            printf '%s\n' "$control" > .git/info/exclude
            ;;
        mixed-history) control=.Gitleaks.toml ;;
    esac
    printf 'control\n' > "$control"
    if [ "$name" != ignored ]; then
        git add "$control"
        git commit -qm 'add control file'
        if [ "$name" = mixed-history ]; then
            git rm -q "$control"
            git commit -qm 'remove control file'
            where='the history'
        fi
    fi
    status=0
    bash scripts/ci-local.sh > "$tmp/output" 2>&1 || status=$?
    [ "$status" -eq 1 ] || fail "control $name: expected exit 1, got $status"
    grep -F -x -q "ci-local: $where holds a gitleaks control file; this repo uses none" \
        "$tmp/output" || fail "control $name: no refusal"
    echo "ci_local_test: checked control $name"
done

# History must include paths whose blobs were already named at another path.
for name in shared-empty newline-folder; do
    new_secret_case "control-$name"
    : > empty.txt
    git add empty.txt
    git commit -qm 'add empty file'
    folder=d
    if [ "$name" = newline-folder ]; then
        folder=$'d\nfolder'
    fi
    mkdir "$folder"
    control="$folder/.gitleaksignore"
    : > "$control"
    git add "$control"
    git commit -qm 'add control file'
    git rm -q "$control"
    git commit -qm 'remove control file'
    expect "control $name" rejected bash scripts/ci-local.sh
    grep -F -x -q 'ci-local: the history holds a gitleaks control file; this repo uses none' \
        "$tmp/output" || fail "control $name: no history refusal"
    echo "ci_local_test: checked control $name"
done

# Root paths must be checked even when git log hides root commit changes.
new_secret_case control-hidden-root
git config log.showRoot false
git checkout -q --orphan hidden-root
git rm -qrf .
mkdir z
: > .a
: > z/.gitleaksignore
git add .a z/.gitleaksignore
git commit -qm 'add root files'
git checkout -q main
expect 'control hidden-root' rejected bash scripts/ci-local.sh
grep -F -x -q 'ci-local: the history holds a gitleaks control file; this repo uses none' \
    "$tmp/output" || fail 'control hidden-root: no history refusal'
echo 'ci_local_test: checked control hidden-root'

# Non-ASCII control look-alikes are refused with byte semantics.
for name in folded-tree folded-history ordinary-dotfile replaced-history; do
    new_secret_case "$name"
    control=$(printf '.gitleak\305\277ignore')
    where='the working tree'
    expected=rejected
    case "$name" in
        ordinary-dotfile) control=$(printf '.caf\303\251'); expected=clean ;;
        replaced-history) control=.gitleaksignore ;;
    esac
    case "$name" in
        folded-history | replaced-history)
            clean=$(git rev-parse HEAD)
            git checkout -qb side
            printf 'control\n' > "$control"
            git add "$control"
            git commit -qm 'add control file'
            hidden=$(git rev-parse HEAD)
            git checkout -q main
            if [ "$name" = replaced-history ]; then
                git replace "$hidden" "$clean"
            fi
            where='the history'
            ;;
        *) printf 'control\n' > "$control" ;;
    esac
    expect "$name" "$expected" bash scripts/ci-local.sh
    if [ "$expected" = rejected ]; then
        grep -F -x -q "ci-local: $where holds a gitleaks control file; this repo uses none" \
            "$tmp/output" || fail "$name: no refusal"
    fi
    echo "ci_local_test: checked $name"
done

# Host fixtures isolate prerequisite checks from the checker tests themselves.
repo="$tmp/host"
mkdir -p "$repo/tests" "$tmp/stubs"
cp -R "$root/scripts" "$repo/scripts"
printf '#!/usr/bin/env bash\nexit 0\n' > "$repo/tests/term_check_test.sh"
git init -q "$repo"
cd "$repo"
git config user.name Test
git config user.email test@example.invalid
git config commit.gpgsign false
git add .
git commit -qm 'add checks'
cat > "$tmp/stubs/uname" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$STUB_UNAME"
STUB
for tool in shellcheck gitleaks cargo; do
    cat > "$tmp/stubs/$tool" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$0 $*" >> "$STUB_CALLS"
if [ "${1:-}" = stdin ]; then
    cat > /dev/null
fi
if [ "${1:-}" = test ] && [ "${FLIGHT_TEST_RADIO:-}" != "$PWD/target/test-radio/bin/radio" ]; then
    exit 1
fi
exit 0
STUB
done
chmod 755 "$tmp/stubs/"*
only() {
    local tool
    rm -rf "$tmp/only"
    mkdir "$tmp/only"
    for tool in bash dirname git rm mktemp awk sed grep tr cut sort wc cat tar mkdir; do
        ln -s "$(command -v "$tool")" "$tmp/only/$tool"
    done
    ln -s "$tmp/stubs/uname" "$tmp/only/uname"
    for tool in shellcheck gitleaks cargo; do
        [ "$tool" = "${1:-}" ] || ln -s "$tmp/stubs/$tool" "$tmp/only/$tool"
    done
}
gate() {
    status=0
    : > "$tmp/calls"
    PATH="$tmp/only" STUB_CALLS="$tmp/calls" "$BASH" scripts/ci-local.sh "$@" \
        > "$tmp/out" 2> "$tmp/err" || status=$?
}
cannot_run() {
    [ "$status" -eq 75 ] || fail "$1: expected exit 75, got $status"
    [ ! -s "$tmp/out" ] || fail "$1: stdout was not empty"
    [ "$(wc -l < "$tmp/err")" -eq 1 ] || fail "$1: stderr was not one line"
    grep -F -q 'this Linux host cannot run the gate' "$tmp/err" || fail "$1: no host diagnostic"
    grep -F -q -- "$1" "$tmp/err" || fail "$1: no reason"
    [ ! -s "$tmp/calls" ] || fail "$1: a stand-in ran"
}
for tool in shellcheck gitleaks cargo; do
    only "$tool"
    STUB_UNAME=Linux gate
    cannot_run "$tool"
done
only
FLIGHT_TERMS_FILE="$tmp/absent" STUB_UNAME=Linux gate
cannot_run 'no term list'
printf '  # comment\r\n \t\r\n' > "$tmp/empty-terms"
FLIGHT_TERMS_FILE="$tmp/empty-terms" STUB_UNAME=Linux gate
cannot_run 'is empty'
grep -F -q "the term list at $tmp/empty-terms is empty" "$tmp/err" || fail 'empty list: no path'
echo 'ci_local_test: checked empty term list'
STUB_UNAME=Linux gate
[ "$status" -eq 0 ] || fail "Linux complete: expected exit 0, got $status"
[ -s "$tmp/calls" ] || fail 'Linux complete: no stand-in ran'
grep -F -q 'ci-local: nested run, skipping tests/ci_local_test.sh' "$tmp/out" || fail 'nested: no skip note'
grep -F -x -q 'ci-local: all passed, 2 skipped' "$tmp/out" || fail 'nested: skip not counted'
grep -F -q 'shellcheck --norc' "$tmp/calls" || fail 'shellcheck: rc file not disabled'
only gitleaks
STUB_UNAME=Darwin gate
[ "$status" -eq 0 ] || fail "Darwin missing: expected exit 0, got $status"
grep -F -q 'gitleaks is missing' "$tmp/out" || fail 'Darwin missing: no note'
STUB_UNAME=Darwin FLIGHT_STRICT=1 gate
[ "$status" -eq 1 ] || fail "Darwin strict: expected exit 1, got $status"
STUB_UNAME=Linux FLIGHT_STRICT=1 gate --list
[ "$status" -eq 0 ] || fail "listing: expected exit 0, got $status"
[ ! -s "$tmp/calls" ] || fail 'listing: a stand-in ran'
STUB_UNAME=Linux gate --bad
[ "$status" -eq 2 ] || fail "bad flag: expected exit 2, got $status"

# The Rust gate builds its test daemon before running tests and exports its path.
only
: > Cargo.toml
STUB_UNAME=Linux gate --list
[ "$status" -eq 0 ] || fail "Rust listing: expected exit 0, got $status"
[ ! -s "$tmp/calls" ] || fail 'Rust listing: a stand-in ran'
install='cargo install --locked --quiet --git https://github.com/awna-ai/radio --rev 09f499a6519ea4c0e92340d861a7ad294849c689 radio --root target/test-radio'
grep -F -x -q "$install" "$tmp/out" || fail 'Rust listing: no pinned test daemon build'
awk -v install="$install" '
    $0 == install { built = 1 }
    $0 == "cargo test --locked" { if (!built) exit 1; tested = 1 }
    END { if (!tested) exit 1 }
' "$tmp/out" || fail 'Rust listing: test daemon build must precede tests'
STUB_UNAME=Linux gate
[ "$status" -eq 0 ] || fail "Rust gate: expected exit 0, got $status"
grep -F -q "$install" "$tmp/calls" || fail 'Rust gate: test daemon build did not run'
grep -F -q 'cargo test --locked' "$tmp/calls" || fail 'Rust gate: tests did not run'
rm Cargo.toml

# No HOME and no configured list is a normal missing-list result.
status=0
(unset HOME XDG_CONFIG_HOME FLIGHT_TERMS_FILE; bash scripts/term-check.sh) \
    > "$tmp/out" 2> "$tmp/err" || status=$?
[ "$status" -eq 0 ] || fail "unset HOME: expected exit 0, got $status"
grep -F -q 'no term list' "$tmp/out" || fail 'unset HOME: no missing-list note'
[ ! -s "$tmp/err" ] || fail 'unset HOME: unexpected stderr'

if [ "$failed" -ne 0 ]; then
    exit 1
fi
echo 'ci_local_test: all passed'
