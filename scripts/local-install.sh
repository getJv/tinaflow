#!/usr/bin/env bash
set -euo pipefail

workflow_file="release-deb.yml"
default_target="prerelease"

usage() {
    cat <<'EOF'
Usage: ./scripts/local-install.sh [options]

Build, download, verify, install, and set up a Tinaflow prerelease package.

Options:
  --tag <tag>   Prerelease channel or exact tag to use (default: prerelease)
  --force       Build even when a matching prerelease already exists
  --no-setup    Do not run `tinaflow setup` after installation
  --dry-run     Show what would happen without changing anything
  --help        Show this help
EOF
}

log() {
    printf '%s\n' "$*"
}

fail() {
    printf 'Error: %s\n' "$*" >&2
    exit 1
}

require_command() {
    local command_name="$1"
    if ! command -v "$command_name" >/dev/null 2>&1; then
        fail "Missing required command '$command_name'."
    fi
}

is_exact_version_tag() {
    [[ $1 =~ ^v?[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$ ]]
}

normalized_exact_tag() {
    if [[ $1 == v* ]]; then
        printf '%s\n' "$1"
    else
        printf 'v%s\n' "$1"
    fi
}

channel_identifier() {
    local channel
    channel=$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]' | sed 's/[^a-z0-9.-]/-/g')
    channel=${channel//-/.}
    if [[ -z $channel || $channel == "prerelease" ]]; then
        channel="rc"
    fi
    printf '%s\n' "$channel"
}

matches_channel_tag() {
    local candidate="$1"
    local channel="$2"
    local rest version_part after_dash identifier run_number

    [[ $candidate == v*-* ]] || return 1
    rest=${candidate#v}
    version_part=${rest%%-*}
    after_dash=${rest#*-}
    identifier=${after_dash%.*}
    run_number=${after_dash##*.}

    [[ $version_part =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || return 1
    [[ $after_dash == *.* ]] || return 1
    [[ $run_number =~ ^[0-9]+$ ]] || return 1
    [[ $identifier == "$channel" ]]
}

find_matching_release() {
    local repo="$1"
    local main_sha="$2"
    local exact_tag="$3"
    local channel="$4"
    local target_input="$5"
    local releases tag_name target_commitish

    matching_release=""
    if ! releases=$(gh api "repos/$repo/releases?per_page=30" \
        --jq '.[] | select(.draft == false and .prerelease == true) | [.tag_name, .target_commitish] | @tsv'); then
        fail "Unable to list GitHub releases for $repo."
    fi

    while IFS=$'\t' read -r tag_name target_commitish; do
        [[ $target_commitish == "$main_sha" ]] || continue
        if [[ -n $exact_tag ]]; then
            if [[ $tag_name == "$exact_tag" ]]; then
                matching_release="$tag_name"
                return 0
            fi
        elif [[ $tag_name == "$target_input" ]] || matches_channel_tag "$tag_name" "$channel"; then
            matching_release="$tag_name"
            return 0
        fi
    done <<< "$releases"

    return 1
}

run_list_for_main() {
    local repo="$1"

    run_list=""
    if ! run_list=$(gh run list \
        --repo "$repo" \
        --workflow "$workflow_file" \
        --branch main \
        --limit 20 \
        --json databaseId,headSha,status \
        --jq '.[] | [.databaseId, .headSha, .status] | @tsv'); then
        fail "Unable to list $workflow_file workflow runs for $repo."
    fi
}

find_active_run() {
    local repo="$1"
    local main_sha="$2"
    local runs run_id head_sha status

    active_run_id=""
    run_list_for_main "$repo"
    runs="$run_list"
    while IFS=$'\t' read -r run_id head_sha status; do
        if [[ $head_sha == "$main_sha" && ( $status == "queued" || $status == "in_progress" ) ]]; then
            active_run_id="$run_id"
            return 0
        fi
    done <<< "$runs"

    return 1
}

latest_run_for_main() {
    local repo="$1"
    local main_sha="$2"
    local runs run_id head_sha status

    latest_run_id=""
    run_list_for_main "$repo"
    runs="$run_list"
    while IFS=$'\t' read -r run_id head_sha status; do
        if [[ $head_sha == "$main_sha" ]]; then
            latest_run_id="$run_id"
            return 0
        fi
    done <<< "$runs"

    return 1
}

wait_for_new_run() {
    local repo="$1"
    local main_sha="$2"
    local previous_run_id="$3"
    local deadline=$((SECONDS + 120))

    new_run_id=""
    while (( SECONDS < deadline )); do
        if latest_run_for_main "$repo" "$main_sha" && [[ $latest_run_id != "$previous_run_id" ]]; then
            new_run_id="$latest_run_id"
            return 0
        fi
        sleep 2
    done

    return 1
}

wait_for_matching_release() {
    local repo="$1"
    local main_sha="$2"
    local exact_tag="$3"
    local channel="$4"
    local target_input="$5"
    local attempt

    attempt=0
    while (( attempt < 15 )); do
        attempt=$((attempt + 1))
        if find_matching_release "$repo" "$main_sha" "$exact_tag" "$channel" "$target_input"; then
            return 0
        fi
        sleep 2
    done

    return 1
}

target_input="$default_target"
force=false
run_setup=true
dry_run=false

while (($#)); do
    case "$1" in
        --tag)
            if (($# < 2)); then
                fail "--tag requires a value."
            fi
            target_input="$2"
            shift 2
            ;;
        --force)
            force=true
            shift
            ;;
        --no-setup)
            run_setup=false
            shift
            ;;
        --dry-run)
            dry_run=true
            shift
            ;;
        --help|-h)
            usage
            exit 0
            ;;
        *)
            fail "Unknown option '$1'. Use --help for usage."
            ;;
    esac
done

[[ -n $target_input ]] || fail "--tag must not be empty."

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo_root=$(cd -- "$script_dir/.." && pwd)
cd "$repo_root"

for command_name in gh sha256sum apt sudo pkill mktemp; do
    require_command "$command_name"
done

if ! gh auth status >/dev/null 2>&1; then
    fail "GitHub CLI is not authenticated. Run 'gh auth login' first."
fi

if ! repo=$(gh repo view --json nameWithOwner --jq .nameWithOwner); then
    fail "Unable to determine the GitHub repository. Run this script from a Tinaflow checkout."
fi

if ! main_sha=$(gh api "repos/$repo/commits/main" --jq .sha); then
    fail "Unable to resolve the latest commit on main."
fi
[[ $main_sha =~ ^[0-9a-f]{40}$ ]] || fail "GitHub returned an unexpected main commit '$main_sha'."

exact_tag=""
channel=""
if is_exact_version_tag "$target_input"; then
    exact_tag=$(normalized_exact_tag "$target_input")
else
    channel=$(channel_identifier "$target_input")
fi

release_tag=""
if [[ $force == false ]] && find_matching_release "$repo" "$main_sha" "$exact_tag" "$channel" "$target_input"; then
    release_tag="$matching_release"
    log "Prerelease $release_tag already matches main; skipping the build."
fi

run_id=""
if [[ -z $release_tag ]] && find_active_run "$repo" "$main_sha"; then
    run_id="$active_run_id"
    log "Attaching to release build run $run_id for the current main commit."
fi

if [[ $dry_run == true ]]; then
    log "Dry run: no build, download, installation, or setup commands will run."
    if [[ -n $release_tag ]]; then
        log "Would download and install prerelease $release_tag."
    elif [[ -n $run_id ]]; then
        log "Would watch release build run $run_id, then download and install its prerelease."
    else
        log "Would dispatch $workflow_file with tag '$target_input' on main, wait for it, then download and install its prerelease."
    fi
    if [[ $run_setup == true ]]; then
        log "Would run 'tinaflow setup' after installation."
    else
        log "Would skip 'tinaflow setup'."
    fi
    exit 0
fi

if [[ -z $release_tag && -z $run_id ]]; then
    previous_run_id=""
    if latest_run_for_main "$repo" "$main_sha"; then
        previous_run_id="$latest_run_id"
    fi
    log "Dispatching $workflow_file for '$target_input' on main."
    gh workflow run "$workflow_file" --repo "$repo" --ref main -f "tag=$target_input"
    if ! wait_for_new_run "$repo" "$main_sha" "$previous_run_id"; then
        fail "Timed out waiting for the release build run to appear."
    fi
    run_id="$new_run_id"
fi

if [[ -z $release_tag ]]; then
    log "Waiting for release build run $run_id to finish."
    if ! gh run watch "$run_id" --repo "$repo" --exit-status; then
        fail "Release build run $run_id failed or was cancelled."
    fi
    if ! wait_for_matching_release "$repo" "$main_sha" "$exact_tag" "$channel" "$target_input"; then
        fail "The release build finished, but no matching prerelease was found."
    fi
    release_tag="$matching_release"
fi

tmp_dir=$(mktemp -d)
cleanup() {
    rm -rf "$tmp_dir"
}
trap cleanup EXIT

log "Downloading and verifying prerelease $release_tag."
gh release download "$release_tag" \
    --repo "$repo" \
    --dir "$tmp_dir" \
    --pattern '*.deb' \
    --pattern 'SHA256SUMS'

shopt -s nullglob
deb_files=("$tmp_dir"/*.deb)
shopt -u nullglob
if (( ${#deb_files[@]} != 1 )); then
    fail "Expected exactly one .deb asset in $release_tag, found ${#deb_files[@]}."
fi

if ! (cd "$tmp_dir" && sha256sum -c SHA256SUMS); then
    fail "Checksum verification failed for $release_tag."
fi

log "Stopping any running Tinaflow daemon."
pkill -f '(^|/)tinaflow daemon( |$)' 2>/dev/null || true

log "Installing ${deb_files[0]}."
sudo apt install --reinstall -y "${deb_files[0]}"

if [[ $run_setup == true ]]; then
    log "Running tinaflow setup."
    tinaflow setup
else
    log "Skipping tinaflow setup."
fi

log "Tinaflow prerelease $release_tag installed."
