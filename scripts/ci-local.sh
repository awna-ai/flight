#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export GIT_NO_REPLACE_OBJECTS=1
export LC_ALL=C

cleanup() {
    rm -rf "${tmp:-}"
}
tmp=
trap cleanup EXIT

usage() {
    echo 'usage: scripts/ci-local.sh [--list]' >&2
    exit 2
}
listing=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        --list) listing=1; shift ;;
        *) usage ;;
    esac
done

if [ "$listing" -eq 0 ]; then
    if [ -e .gitleaksignore ] || [ -e .gitleaks.toml ]; then
        echo 'ci-local: the working tree holds a gitleaks control file; this repo uses none' >&2
        exit 1
    fi
    tmp=$(mktemp -d)
    git ls-files -z --cached --others --exclude-standard | tr '[:upper:]' '[:lower:]' > "$tmp/paths"
    while IFS= read -r -d '' path; do
        case "${path##*/}" in
            .gitleaksignore | .gitleaks.toml | .git*[!\ -~]*)
                echo 'ci-local: the working tree holds a gitleaks control file; this repo uses none' >&2
                exit 1
                ;;
        esac
    done < "$tmp/paths"
    for path in .[!.]* ..?* *; do
        [ -e "$path" ] || continue
        printf '%s\0' "$path"
    done | tr '[:upper:]' '[:lower:]' > "$tmp/root-paths"
    while IFS= read -r -d '' path; do
        case "$path" in
            .gitleaksignore | .gitleaks.toml | .git*[!\ -~]*)
                echo 'ci-local: the working tree holds a gitleaks control file; this repo uses none' >&2
                exit 1
                ;;
        esac
    done < "$tmp/root-paths"
    git rev-list --all --objects | tr '[:upper:]' '[:lower:]' > "$tmp/history-paths"
    while IFS=' ' read -r _object path; do
        case "${path##*/}" in
            .gitleaksignore | .gitleaks.toml | .git*[!\ -~]*)
                echo 'ci-local: the history holds a gitleaks control file; this repo uses none' >&2
                exit 1
                ;;
        esac
    done < "$tmp/history-paths"
    git log --all --root -m --format= --name-only -z | tr '[:upper:]' '[:lower:]' > "$tmp/history-touched-paths"
    while IFS= read -r -d '' path; do
        case "${path##*/}" in
            .gitleaksignore | .gitleaks.toml | .git*[!\ -~]*)
                echo 'ci-local: the history holds a gitleaks control file; this repo uses none' >&2
                exit 1
                ;;
        esac
    done < "$tmp/history-touched-paths"
fi

# Exit 75 means this host cannot run the gate, so a remote gate moves on to a Mac.
# --list runs nothing, so it lists as before.
if [ "$listing" -eq 0 ]; then
    host=$(uname -s)
    if [ "$host" != Darwin ]; then
        reason=''
        for tool in shellcheck gitleaks cargo; do
            if ! command -v "$tool" > /dev/null 2>&1; then
                reason="$tool is missing"
                break
            fi
        done
        if [ -z "$reason" ]; then
            # This is the path term-check.sh reads.
            terms=${FLIGHT_TERMS_FILE:-${XDG_CONFIG_HOME:-${HOME:-}/.config}/flight-dev/terms.txt}
            if [ ! -f "$terms" ] || [ ! -r "$terms" ]; then
                reason="no term list at $terms"
            elif [ -z "$(sed -e 's/\r$//' -e 's/[[:space:]]*$//' \
                -e '/^[[:space:]]*#/d' -e '/^$/d' "$terms")" ]; then
                reason="the term list at $terms is empty"
            fi
        fi
        if [ -n "$reason" ]; then
            printf 'ci-local: this %s host cannot run the gate: %s; exit 75, so a Mac runs it\n' \
                "$host" "$reason" >&2
            exit 75
        fi
    fi
fi

skipped=0
missing() {
    if [ "$listing" -eq 0 ] && [ "${FLIGHT_STRICT:-}" = 1 ]; then
        printf 'ci-local: %s is missing (FLIGHT_STRICT=1)\n' "$1" >&2
        exit 1
    fi
    printf 'ci-local: %s is missing, skipping %s\n' "$1" "$2"
    skipped=$((skipped + 1))
}
# Print a step, then run it unless --list asked only for the steps.
run() {
    printf '%s\n' "$*"
    if [ "$listing" -eq 0 ]; then
        "$@"
    fi
}
echo 'refuse .gitleaksignore and .gitleaks.toml in the tree and the history'

if command -v shellcheck > /dev/null 2>&1; then
    echo 'shellcheck --norc scripts/*.sh tests/*.sh'
    if [ "$listing" -eq 0 ]; then
        shellcheck --norc scripts/*.sh tests/*.sh
    fi
else
    missing shellcheck 'the shell checks'
fi

run bash tests/term_check_test.sh
if [ "${FLIGHT_CI_NESTED:-}" != 1 ]; then
    run bash tests/ci_local_test.sh
else
    echo 'ci-local: nested run, skipping tests/ci_local_test.sh'
    skipped=$((skipped + 1))
fi
echo 'bash scripts/term-check.sh'
if [ "$listing" -eq 0 ]; then
    term_status=0
    term_output=$(bash scripts/term-check.sh) || term_status=$?
    printf '%s\n' "$term_output"
    if [ "$term_status" -ne 0 ]; then
        exit "$term_status"
    fi
    if [[ "$term_output" == *", skipped" ]]; then
        skipped=$((skipped + 1))
    fi
fi

if command -v gitleaks > /dev/null 2>&1; then
    if [ "$listing" -eq 0 ]; then
        printf '[extend]\nuseDefault = true\n' > "$tmp/gitleaks.toml"
        mkdir "$tmp/noignore"
    fi
    leak_flags=(--config "${tmp:-<tmp>}/gitleaks.toml"
        --gitleaks-ignore-path "${tmp:-<tmp>}/noignore" --ignore-gitleaks-allow)
    if [ "$listing" -eq 1 ] || [ -n "$(git rev-list -n 1 --all)" ]; then
        run gitleaks git --redact --no-banner "${leak_flags[@]}" .
        echo "{ git log --all --format=%B; git for-each-ref refs/tags --format='%(contents)'; } | gitleaks stdin --redact --no-banner --config <tmp>/gitleaks.toml --gitleaks-ignore-path <tmp>/noignore --ignore-gitleaks-allow"
        if [ "$listing" -eq 0 ]; then
            { git log --all --format=%B; git for-each-ref refs/tags --format='%(contents)'; } | (cd "$tmp/noignore" && gitleaks stdin --redact --no-banner "${leak_flags[@]}")
        fi
        echo 'git rev-list --all --objects | git cat-file --batch | gitleaks stdin --redact --no-banner --config <tmp>/gitleaks.toml --gitleaks-ignore-path <tmp>/noignore --ignore-gitleaks-allow'
        if [ "$listing" -eq 0 ]; then
            git rev-list --all --objects --no-object-names \
                | git cat-file --batch-check='%(objecttype) %(objectname)' \
                | awk '$1 == "blob" { print $2 }' \
                | git cat-file --batch='' \
                | (cd "$tmp/noignore" && gitleaks stdin --redact --no-banner "${leak_flags[@]}")
        fi
    fi
    echo 'gitleaks dir --redact --no-banner --config <tmp>/gitleaks.toml --gitleaks-ignore-path <tmp>/noignore --ignore-gitleaks-allow <tmp>'
    if [ "$listing" -eq 0 ]; then
        mkdir "$tmp/tree"
        git ls-files -z --cached --others --exclude-standard > "$tmp/paths"
        while IFS= read -r -d '' path; do
            if [ -f "$path" ]; then
                printf '%s\0' "$path"
            fi
        done < "$tmp/paths" | tar --null -T - -cf - | tar -xf - -C "$tmp/tree"
        if [ -e "$tmp/tree/.gitleaksignore" ] || [ -e "$tmp/tree/.gitleaks.toml" ]; then
            echo 'ci-local: the working tree holds a gitleaks control file; this repo uses none' >&2
            exit 1
        fi
        gitleaks dir --redact --no-banner "${leak_flags[@]}" "$tmp/tree"
    fi
else
    missing gitleaks 'the secret scan'
fi

if command -v cargo > /dev/null 2>&1; then
    if [ -f Cargo.toml ]; then
        run cargo fmt --all --check
        run cargo clippy --all-targets --locked -- -D warnings
        run cargo install --locked --quiet --git https://github.com/awna-ai/radio --rev 09f499a6519ea4c0e92340d861a7ad294849c689 radio --root target/test-radio
        export FLIGHT_TEST_RADIO="$PWD/target/test-radio/bin/radio"
        run cargo test --locked
    else
        echo 'ci-local: no Cargo.toml yet, skipping the Rust checks'
        skipped=$((skipped + 1))
    fi
else
    missing cargo 'the Rust checks'
fi

if [ "$listing" -eq 1 ]; then
    exit 0
fi
if [ "$skipped" -eq 0 ]; then
    echo 'ci-local: all passed'
else
    printf 'ci-local: all passed, %s skipped\n' "$skipped"
fi
