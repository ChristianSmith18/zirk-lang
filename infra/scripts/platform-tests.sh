#!/usr/bin/env bash
# Tests a local commit on temporary Linux (x86 and ARM) and Windows machines in Google Cloud.
#
#   platform-tests.sh setup                     creates what stays between runs; no machines
#   platform-tests.sh run COMMIT [options]      tests a commit, brings the results, cleans up
#       --only SYSTEM           linux, linux-arm, or windows; repeat it for two of them
#       --filter EXPRESSION     only the tests that match a nextest filter
#       --kit FILE              then runs waits.sh of this .tar.gz on the linux-arm machine
#       --kit-program NAME      another program of the kit, such as cases.sh
#       --kit-only              only the kit, on that machine, without the tests of Zirk
#       --yes                   does not ask about the cost
#       --dry-run               shows what it would do and changes nothing
#   platform-tests.sh status                    machines, disks, and files that exist now
#   platform-tests.sh follow RUN                waits for a run that already started, then does the same
#   platform-tests.sh stop                      deletes the machines and any code left in the bucket
#
# A run survives this command: if it is interrupted, the machines finish, upload their results,
# and delete themselves. Use `follow` later.
set -euo pipefail

INFRA="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TERRAFORM="${ZIRK_TERRAFORM:-$INFRA/scripts/terraform.sh}"
SETTINGS="${ZIRK_SETTINGS:-$INFRA/settings.env}"
RESULTS="${ZIRK_RESULTS:-$INFRA/results}"
POLL="${ZIRK_POLL_SECONDS:-60}"
LABEL="labels.purpose=zirk-platform-tests"
API="https://storage.googleapis.com/storage/v1/b"
# Matches max_minutes in terraform/envs/tests/variables.tf.
MAX_MINUTES=150
KIT_MINUTES=60

die() { echo "error: $*" >&2; exit 1; }
usage() { sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }

[[ $# -ge 1 ]] || usage
# shellcheck source=/dev/null
[[ ! -f "$SETTINGS" ]] || . "$SETTINGS"
[[ -n "${ZIRK_GCP_PROJECT:-}" ]] || die "ZIRK_GCP_PROJECT is not set; copy infra/settings.env.example to infra/settings.env"
[[ -n "${ZIRK_GCP_ACCOUNT:-}" ]] || die "ZIRK_GCP_ACCOUNT is not set; copy infra/settings.env.example to infra/settings.env"
BUCKET="$ZIRK_GCP_PROJECT-zirk-platform-tests"
STATE_BUCKET="$ZIRK_GCP_PROJECT-zirk-tfstate"

gc() {
    gcloud "$@" --project "$ZIRK_GCP_PROJECT" --billing-project "$ZIRK_GCP_PROJECT" \
        --account "$ZIRK_GCP_ACCOUNT" --quiet </dev/null
}

# The header goes through a file descriptor, so the token never shows up in the process list.
gcs() {
    local token
    token="$(gcloud auth print-access-token --account "$ZIRK_GCP_ACCOUNT" --quiet </dev/null)" || return 1
    curl -sS --connect-timeout 20 --retry 3 -H @<(printf 'Authorization: Bearer %s\n' "$token") "$@"
}

machines() { gc compute instances list --filter="$LABEL" --format="value(name,zone.basename(),status,creationTimestamp)"; }
disks() { gc compute disks list --filter="$LABEL" --format="value(name,zone.basename(),sizeGb)"; }

objects() { # PREFIX: names, one per line; nothing when the bucket does not exist
    gcs "$API/$BUCKET/o?prefix=$1" | python3 -I -c '
import json, sys
data = json.load(sys.stdin)
error = data.get("error")
if error and error["code"] != 404:
    sys.exit("could not list the bucket: " + error["message"])
for item in data.get("items", []):
    print(item["name"])'
}

encoded() { python3 -I -c 'import sys, urllib.parse; print(urllib.parse.quote(sys.argv[1], safe=""))' "$1"; }

delete_objects() { # PREFIX
    local names name
    names="$(objects "$1")" || return 1
    [[ -n "$names" ]] || return 0
    while IFS= read -r name; do
        gcs -f -o /dev/null -X DELETE "$API/$BUCKET/o/$(encoded "$name")" || echo "could not delete $name" >&2
    done <<<"$names"
}

remove_machines() { "$TERRAFORM" apply -input=false -auto-approve -no-color >/dev/null; }

status() {
    local vms volumes files
    vms="$(machines)" || die "could not list the machines"
    volumes="$(disks)" || die "could not list the disks"
    files="$(objects "")" || die "could not list the bucket"
    if [[ -n "$files" ]]; then
        printf 'Files in the private bucket (they expire on their own):\n%s\n' "$files"
    fi
    if [[ -z "$vms$volumes" ]]; then
        echo "No machine or disk exists."
        return 0
    fi
    printf 'STILL THERE\nmachines:\n%s\ndisks:\n%s\n' "${vms:-none}" "${volumes:-none}"
    return 1
}

fetch() { # RUN
    local names name file
    names="$(objects "results/$1/")" || die "could not list the results"
    [[ -n "$names" ]] || die "there are no results for $1"
    # The names come from the machines, so they must not lead outside the results folder.
    while IFS= read -r name; do
        [[ "$name" =~ ^results/$1/(linux|linux-arm|windows)(/[A-Za-z0-9_-][A-Za-z0-9._-]*)+$ ]] ||
            die "unexpected name in the bucket: $(printf '%q' "$name"); nothing was downloaded"
    done <<<"$names"
    while IFS= read -r name; do
        file="$RESULTS/${name#results/}"
        mkdir -p "$(dirname "$file")"
        gcs -f -o "$file" "$API/$BUCKET/o/$(encoded "$name")?alt=media" || die "could not download $name; nothing was deleted"
    done <<<"$names"
    delete_objects "results/$1/"
    echo "Results: $RESULTS/$1"
}

report() { # RUN SYSTEM...: fails unless every planned step of every system passed
    local run="$1" system dir step line failed=0
    shift
    [[ ! -f "$RESULTS/$run/commit.txt" ]] || printf '\nCommit %s\n' "$(cat "$RESULTS/$run/commit.txt")"
    for system in "$@"; do
        dir="$RESULTS/$run/$system"
        printf '\n%s: %s\n' "$system" "$(cat "$dir/done" 2>/dev/null || echo "no result")"
        [[ "$(cat "$dir/done" 2>/dev/null)" == complete ]] || failed=1
        if [[ ! -f "$dir/planned.txt" ]]; then
            echo "  no step ran"
            failed=1
            continue
        fi
        while IFS= read -r step; do
            line="$(awk -F'\t' -v s="$step" '$1 == s { printf "%-8s %d min", $2, ($3 + 30) / 60 }' "$dir/summary.tsv" 2>/dev/null || true)"
            printf '  %-16s %s\n' "$step" "${line:-not run}"
            [[ "$line" == pass* ]] || failed=1
        done <"$dir/planned.txt"
        if [[ -s "$dir/flaky.txt" ]]; then
            echo "  flaky, passed only on the second attempt:"
            sed 's/^/  /' "$dir/flaky.txt"
        fi
    done
    return "$failed"
}

setup() {
    local code
    code="$(gcs -o /dev/null -w '%{http_code}' "$API/$STATE_BUCKET")"
    if [[ "$code" == 404 ]]; then
        gcs -f -o /dev/null -X POST -H 'Content-Type: application/json' \
            "https://storage.googleapis.com/storage/v1/b?project=$ZIRK_GCP_PROJECT" -d '{
                "name": "'"$STATE_BUCKET"'", "location": "us-central1",
                "labels": {"purpose": "zirk-platform-tests"}, "versioning": {"enabled": true},
                "iamConfiguration": {"publicAccessPrevention": "enforced", "uniformBucketLevelAccess": {"enabled": true}}}'
    elif [[ "$code" != 200 ]]; then
        die "could not read the state bucket (HTTP $code)"
    fi
    "$TERRAFORM" init
    "$TERRAFORM" apply -input=false -auto-approve -no-color
}

run() {
    local commit="" filter="" kit="" program=waits.sh kit_only=false yes=false dry=false
    local minutes=$MAX_MINUTES
    local sha systems=() run system json existing answer cents=0
    while [[ $# -gt 0 ]]; do
        case "$1" in
        --only)
            [[ "${2:-}" =~ ^(linux|linux-arm|windows)$ ]] || usage
            [[ " ${systems[*]-} " == *" $2 "* ]] || systems+=("$2")
            shift 2
            ;;
        --filter) filter="${2:?}"; shift 2 ;;
        --kit) kit="${2:?}"; shift 2 ;;
        --kit-program) program="${2:?}"; shift 2 ;;
        --kit-only) kit_only=true; shift ;;
        --yes) yes=true; shift ;;
        --dry-run) dry=true; shift ;;
        -*) usage ;;
        *) [[ -z "$commit" ]] || usage; commit="$1"; shift ;;
        esac
    done
    [[ -n "$commit" ]] || usage
    sha="$(git -C "$INFRA" rev-parse --verify --quiet "$commit^{commit}")" || die "$commit is not a commit of this repository"
    if $kit_only; then
        [[ -n "$kit" ]] || die "--kit-only needs --kit"
        [[ ${#systems[@]} -gt 0 ]] || systems=(linux-arm)
        [[ "${systems[*]}" == linux-arm ]] || die "--kit-only uses only the linux-arm machine"
        minutes=$KIT_MINUTES
    fi
    [[ ${#systems[@]} -gt 0 ]] || systems=(linux linux-arm windows)
    [[ -n "$kit" || "$program" == waits.sh ]] || die "--kit-program needs --kit"
    if [[ -n "$kit" ]]; then
        [[ "$program" =~ ^[a-z0-9][a-z0-9-]*\.sh$ ]] || die "$program is not the name of a program of a kit"
        [[ " ${systems[*]} " == *" linux-arm "* ]] || die "--kit needs the linux-arm machine"
        tar tzf "$kit" 2>/dev/null | grep -xE "(\./)?${program%.sh}\.sh" >/dev/null || die "$kit is not a .tar.gz with $program"
    fi
    run="$(date -u +%Y%m%d-%H%M%S)-${sha:0:8}"
    for system in "${systems[@]}"; do
        case "$system" in windows) cents=$((cents + 190)) ;; *) cents=$((cents + 100)) ;; esac
    done
    cents=$((cents * minutes / MAX_MINUTES))

    echo "Commit   $sha $(git -C "$INFRA" log -1 --format=%s "$sha")"
    echo "Systems  ${systems[*]}"
    if $kit_only; then
        echo "Kit      $kit, $program, without the tests"
    elif [[ -n "$kit" ]]; then
        echo "Kit      $kit, $program"
    fi
    echo "Project  $ZIRK_GCP_PROJECT, as $ZIRK_GCP_ACCOUNT"
    echo "Limit    $minutes minutes, about USD $((cents / 100)).$((cents % 100 / 10))0 at most at list price"
    if $dry; then
        echo "Dry run: nothing was changed."
        return 0
    fi
    existing="$(machines)" || die "could not list the machines"
    [[ -z "$existing" ]] || die "a run is still active:
$existing"
    if ! $yes; then
        printf 'Copy this commit to the project and create the machines? Type yes: '
        read -r answer || answer=""
        [[ "$answer" == yes ]] || die "not confirmed; nothing was created"
    fi

    local work
    work="$(mktemp -d)"
    # shellcheck disable=SC2064
    trap "rm -rf '$work'" EXIT
    # Without history, and without the old release packages, which weigh 25 times the rest.
    git -C "$INFRA/.." archive --format=tar "$sha" -- . ':(exclude)releases' | gzip >"$work/source.tar.gz"
    # Each machine deletes its own copy as soon as it has read it.
    for system in "${systems[@]}"; do
        gcs -f -o /dev/null -T "$work/source.tar.gz" \
            "https://storage.googleapis.com/$BUCKET/source/$run/$system/source.tar.gz" || {
            delete_objects "source/$run/" || true
            die "could not upload the source"
        }
    done
    if [[ -n "$kit" ]] && ! gcs -f -o /dev/null -T "$kit" \
        "https://storage.googleapis.com/$BUCKET/source/$run/linux-arm/kit.tar.gz"; then
        delete_objects "source/$run/" || true
        die "could not upload the kit"
    fi
    mkdir -p "$RESULTS/$run"
    echo "$sha" >"$RESULTS/$run/commit.txt"

    json="$(printf ',"%s"' "${systems[@]}")"
    json="[${json:1}]"
    if ! "$TERRAFORM" apply -input=false -auto-approve -no-color \
        -var "systems=$json" -var "run_id=$run" -var "test_filter=$filter" -var "max_minutes=$minutes" \
        -var "kit_program=$program" -var "kit_only=$kit_only"; then
        echo "The machines could not be created; removing what was." >&2
        remove_machines || true
        delete_objects "source/$run/" || true
        status || true
        exit 1
    fi
    echo "Run $run started. It goes on even if this command stops; then use: $0 follow $run"

    follow "$run" "${systems[@]}"
}

# Waits for a run, brings its results, removes what is left, and reports. It can start at any time.
follow() { # RUN SYSTEM...
    local run="$1" system pending found alive misses=0 delay=0
    shift
    while sleep "$delay"; do
        delay="$POLL"
        # A failed query is not an answer: the network may be down or the computer just woke up.
        if ! found="$(objects "results/$run/")" || ! alive="$(machines)"; then
            continue
        fi
        pending=""
        for system in "$@"; do
            grep -qx "results/$run/$system/done" <<<"$found" || pending="$pending $system"
        done
        [[ -n "$pending" ]] || break
        if [[ -z "$alive" ]]; then
            misses=$((misses + 1))
            if [[ "$misses" -ge 2 ]]; then
                echo "The machines are gone without a complete result:$pending" >&2
                break
            fi
        fi
    done

    delete_objects "source/$run/" || true
    (fetch "$run") || true
    remove_machines || echo "Terraform could not clean up; run: $0 stop" >&2
    local result=0
    report "$run" "$@" || result=1
    echo
    status || result=1
    return "$result"
}

command="$1"
shift
case "$command" in
setup) setup ;;
run) run "$@" ;;
status) status ;;
follow)
    [[ $# -eq 1 && "$1" =~ ^[a-z0-9-]+$ ]] || usage
    found="$(objects "results/$1/" && machines)" || die "could not look up the run"
    systems=()
    for system in linux linux-arm windows; do
        ! grep -qE "^results/$1/$system/|^(xotl|zirk)-test-$system-$1" <<<"$found" || systems+=("$system")
    done
    [[ ${#systems[@]} -gt 0 ]] || die "nothing is left of $1; look in $RESULTS/$1"
    follow "$1" "${systems[@]}"
    ;;
stop)
    remove_machines
    delete_objects source/
    status
    ;;
*) usage ;;
esac
