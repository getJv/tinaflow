#!/usr/bin/env bash
set -euo pipefail

repo_root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
script_under_test="$repo_root/scripts/local-install.sh"
test_root=$(mktemp -d)
original_path="$PATH"
case_dir=""
case_status=0
tests_passed=0
tests_failed=0

cleanup_all() {
    local tmpdirs_file path
    for tmpdirs_file in "$test_root"/*/state/tmpdirs; do
        [[ -e $tmpdirs_file ]] || continue
        while IFS= read -r path; do
            if [[ -n $path ]]; then
                rm -rf "$path"
            fi
        done < "$tmpdirs_file"
    done
    rm -rf "$test_root"
}
trap cleanup_all EXIT

write_stubs() {
    local bin_dir="$1"

    cat > "$bin_dir/gh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
{
    printf 'gh'
    printf ' %q' "$@"
    printf '\n'
} >> "$FAKE_LOG"

if [[ $1 == "auth" && $2 == "status" ]]; then
    exit 0
fi

if [[ $1 == "repo" && $2 == "view" ]]; then
    printf '%s\n' "$FAKE_REPO"
    exit 0
fi

if [[ $1 == "api" ]]; then
    case "$2" in
        "repos/$FAKE_REPO/commits/main")
            printf '%s\n' "$FAKE_MAIN_SHA"
            ;;
        "repos/$FAKE_REPO/releases?per_page=30")
            if [[ -f "$FAKE_STATE/release_ready" ]]; then
                printf '%s\t%s\n' "$(cat "$FAKE_STATE/release_tag")" "$FAKE_MAIN_SHA"
            fi
            ;;
        *)
            printf 'unexpected gh api target: %s\n' "$2" >&2
            exit 1
            ;;
    esac
    exit 0
fi

if [[ $1 == "run" && $2 == "list" ]]; then
    if [[ -f "$FAKE_STATE/triggered" ]]; then
        printf '456\t%s\tin_progress\n' "$FAKE_MAIN_SHA"
    elif [[ -f "$FAKE_STATE/active_run" ]]; then
        printf '%s\t%s\tin_progress\n' "$(cat "$FAKE_STATE/active_run")" "$FAKE_MAIN_SHA"
    fi
    exit 0
fi

if [[ $1 == "run" && $2 == "watch" ]]; then
    if [[ -f "$FAKE_STATE/watch_fail" ]]; then
        exit 1
    fi
    touch "$FAKE_STATE/release_ready"
    exit 0
fi

if [[ $1 == "workflow" && $2 == "run" ]]; then
    touch "$FAKE_STATE/triggered"
    exit 0
fi

if [[ $1 == "release" && $2 == "download" ]]; then
    dir=""
    shift 2
    while (($#)); do
        case "$1" in
            --dir)
                dir="$2"
                shift 2
                ;;
            *)
                shift
                ;;
        esac
    done
    [[ -n $dir ]] || exit 1
    printf 'fake package\n' > "$dir/tinaflow_test.deb"
    printf '%s  %s\n' \
        '0000000000000000000000000000000000000000000000000000000000000000' \
        'tinaflow_test.deb' > "$dir/SHA256SUMS"
    exit 0
fi

printf 'unexpected gh invocation: %s\n' "$*" >&2
exit 1
EOF

    cat > "$bin_dir/sha256sum" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
{
    printf 'sha256sum'
    printf ' %q' "$@"
    printf '\n'
} >> "$FAKE_LOG"
if [[ -f "$FAKE_STATE/sha_fail" ]]; then
    printf 'checksum mismatch\n' >&2
    exit 1
fi
printf 'tinaflow_test.deb: OK\n'
EOF

    cat > "$bin_dir/sudo" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
{
    printf 'sudo'
    printf ' %q' "$@"
    printf '\n'
} >> "$FAKE_LOG"
exec "$@"
EOF

    cat > "$bin_dir/apt" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
{
    printf 'apt'
    printf ' %q' "$@"
    printf '\n'
} >> "$FAKE_LOG"
EOF

    cat > "$bin_dir/pkill" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
{
    printf 'pkill'
    printf ' %q' "$@"
    printf '\n'
} >> "$FAKE_LOG"
EOF

    cat > "$bin_dir/tinaflow" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
{
    printf 'tinaflow'
    printf ' %q' "$@"
    printf '\n'
} >> "$FAKE_LOG"
EOF

    cat > "$bin_dir/mktemp" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
if [[ ${1:-} != "-d" ]]; then
    exec /usr/bin/mktemp "$@"
fi
path=$(/usr/bin/mktemp -d)
printf '%s\n' "$path" >> "$FAKE_STATE/tmpdirs"
printf '%s\n' "$path"
EOF

    chmod +x "$bin_dir/gh" "$bin_dir/sha256sum" "$bin_dir/sudo" \
        "$bin_dir/apt" "$bin_dir/pkill" "$bin_dir/tinaflow" "$bin_dir/mktemp"
}

make_case() {
    local name="$1"
    case_dir="$test_root/$name"
    mkdir -p "$case_dir/bin" "$case_dir/state"
    : > "$case_dir/log"
    : > "$case_dir/state/tmpdirs"
    printf '%s\n' 'v0.2.0-rc.7' > "$case_dir/state/release_tag"
    write_stubs "$case_dir/bin"
}

invoke_case() {
    set +e
    env \
        PATH="$case_dir/bin:$original_path" \
        FAKE_LOG="$case_dir/log" \
        FAKE_STATE="$case_dir/state" \
        FAKE_REPO='getJv/tinaflow' \
        FAKE_MAIN_SHA='0123456789abcdef0123456789abcdef01234567' \
        "$script_under_test" "$@" > "$case_dir/stdout" 2> "$case_dir/stderr"
    case_status=$?
    set -e
}

record_result() {
    local ok="$1"
    local label="$2"
    if [[ $ok == true ]]; then
        printf 'ok - %s\n' "$label"
        tests_passed=$((tests_passed + 1))
    else
        printf 'not ok - %s\n' "$label"
        tests_failed=$((tests_failed + 1))
        printf '%s\n' '--- stdout ---'
        cat "$case_dir/stdout"
        printf '%s\n' '--- stderr ---'
        cat "$case_dir/stderr"
        printf '%s\n' '--- command log ---'
        cat "$case_dir/log"
    fi
}

assert_status() {
    local expected="$1"
    local label="$2"
    local result=false
    if (( case_status == expected )); then
        result=true
    fi
    record_result "$result" "$label"
}

assert_log_contains() {
    local needle="$1"
    local label="$2"
    local result=false
    if grep -Fq -- "$needle" "$case_dir/log"; then
        result=true
    fi
    record_result "$result" "$label"
}

assert_log_not_contains() {
    local needle="$1"
    local label="$2"
    local result=true
    if grep -Fq -- "$needle" "$case_dir/log"; then
        result=false
    fi
    record_result "$result" "$label"
}

assert_stdout_contains() {
    local needle="$1"
    local label="$2"
    local result=false
    if grep -Fq -- "$needle" "$case_dir/stdout"; then
        result=true
    fi
    record_result "$result" "$label"
}

assert_tmpdirs_removed() {
    local label="$1"
    local path
    local result=true
    while IFS= read -r path; do
        if [[ -n $path && -d $path ]]; then
            result=false
        fi
    done < "$case_dir/state/tmpdirs"
    record_result "$result" "$label"
}

make_case help
invoke_case --help
assert_status 0 'help exits successfully'
assert_stdout_contains 'Usage: ./scripts/local-install.sh' 'help prints usage'
assert_log_not_contains 'gh auth status' 'help does not contact GitHub'

make_case skip-build
touch "$case_dir/state/release_ready"
invoke_case
assert_status 0 'skip-build exits successfully'
assert_log_not_contains 'gh workflow run' 'skip-build does not dispatch a workflow'
assert_log_not_contains 'gh run watch' 'skip-build does not watch a run'
assert_log_contains 'gh release download' 'skip-build downloads the existing release'
assert_log_contains 'sha256sum -c SHA256SUMS' 'skip-build verifies SHA256SUMS'
assert_log_contains 'sudo apt install --reinstall' 'skip-build reinstalls the package'
assert_log_contains 'tinaflow setup' 'skip-build runs setup'
assert_tmpdirs_removed 'skip-build removes its temporary directory'

make_case attach-run
printf '%s\n' '123' > "$case_dir/state/active_run"
invoke_case
assert_status 0 'attach-run exits successfully'
assert_log_not_contains 'gh workflow run' 'attach-run does not dispatch a workflow'
assert_log_contains 'gh run watch 123' 'attach-run watches the active run'
assert_log_contains 'gh release download' 'attach-run downloads the completed release'

make_case trigger-run
invoke_case
assert_status 0 'trigger-run exits successfully'
assert_log_contains 'gh workflow run release-deb.yml' 'trigger-run dispatches the workflow'
assert_log_contains 'gh run watch 456' 'trigger-run watches the new run'
assert_log_contains 'gh release download' 'trigger-run downloads the completed release'

make_case force-build
touch "$case_dir/state/release_ready"
invoke_case --force
assert_status 0 'force-build exits successfully'
assert_log_contains 'gh workflow run release-deb.yml' '--force dispatches despite a matching release'

make_case workflow-failure
printf '%s\n' '123' > "$case_dir/state/active_run"
touch "$case_dir/state/watch_fail"
invoke_case
assert_status 1 'workflow failure exits non-zero'
assert_log_contains 'gh run watch 123' 'workflow failure watches the active run'
assert_log_not_contains 'gh release download' 'workflow failure does not download assets'
assert_log_not_contains 'sudo apt install' 'workflow failure does not install'

make_case checksum-failure
touch "$case_dir/state/release_ready" "$case_dir/state/sha_fail"
invoke_case
assert_status 1 'checksum failure exits non-zero'
assert_log_contains 'sha256sum -c SHA256SUMS' 'checksum failure runs checksum verification'
assert_log_not_contains 'sudo apt install' 'checksum failure does not install'
assert_tmpdirs_removed 'checksum failure removes its temporary directory'

make_case no-setup
touch "$case_dir/state/release_ready"
invoke_case --no-setup
assert_status 0 '--no-setup exits successfully'
assert_log_not_contains 'tinaflow setup' '--no-setup skips setup'

make_case dry-run
invoke_case --dry-run
assert_status 0 '--dry-run exits successfully'
assert_stdout_contains 'Dry run:' '--dry-run explains the plan'
assert_log_not_contains 'gh workflow run' '--dry-run does not dispatch'
assert_log_not_contains 'gh run watch' '--dry-run does not watch a run'
assert_log_not_contains 'gh release download' '--dry-run does not download'
assert_log_not_contains 'sudo apt install' '--dry-run does not install'

make_case literal-channel-tag
touch "$case_dir/state/release_ready"
printf '%s\n' 'prerelease' > "$case_dir/state/release_tag"
invoke_case
assert_status 0 'literal channel tag exits successfully'
assert_log_contains 'gh release download prerelease' 'literal channel tag downloads its release'

make_case custom-channel
touch "$case_dir/state/release_ready"
printf '%s\n' 'v0.2.0-beta.9' > "$case_dir/state/release_tag"
invoke_case --tag beta
assert_status 0 'custom channel exits successfully'
assert_log_contains 'gh release download v0.2.0-beta.9' 'custom channel downloads its release'

make_case exact-tag
touch "$case_dir/state/release_ready"
printf '%s\n' 'v0.3.0-rc.1' > "$case_dir/state/release_tag"
invoke_case --tag 0.3.0-rc.1
assert_status 0 'exact tag exits successfully'
assert_log_contains 'gh release download v0.3.0-rc.1' 'exact tag adds the v prefix'

printf '%s\n' "Passed: $tests_passed; failed: $tests_failed"
if (( tests_failed > 0 )); then
    exit 1
fi
