#!/usr/bin/env bash
# Checks platform-tests.sh against fake cloud commands. It contacts nothing.
set -euo pipefail

SCRIPT="$(cd "$(dirname "$0")/.." && pwd)/platform-tests.sh"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
mkdir "$WORK/bin"
export FAKE="$WORK" ZIRK_SETTINGS="$WORK/settings.env" ZIRK_RESULTS="$WORK/results" ZIRK_POLL_SECONDS=0
export ZIRK_TERRAFORM="$WORK/bin/terraform" PATH="$WORK/bin:$PATH"

cat >"$WORK/bin/gcloud" <<'F'
#!/usr/bin/env bash
echo "gcloud $*" >>"$FAKE/calls"
case "$*" in
*print-access-token*) echo token ;;
*"instances list"*) cat "$FAKE/machines" 2>/dev/null || true ;;
esac
F
cat >"$WORK/bin/terraform" <<'F'
#!/usr/bin/env bash
echo "terraform $*" >>"$FAKE/calls"
[[ "$*" != *systems=* || ! -f "$FAKE/apply-fails" ]]
F
# The bucket: `objects` lists the names, and every object contains its line of `contents`.
cat >"$WORK/bin/curl" <<'F'
#!/usr/bin/env bash
echo "curl $*" >>"$FAKE/calls"
out="" url="" method=GET
while [[ $# -gt 0 ]]; do
    case "$1" in
    -o) out="$2"; shift ;;
    -X) method="$2"; shift ;;
    -T) method=PUT; shift ;;
    -H | --retry | --connect-timeout) shift ;;
    https://*) url="$1" ;;
    esac
    shift
done
case "$method $url" in
"GET "*"?prefix=results"*) python3 -c '
import json, sys
print(json.dumps({"items": [{"name": n.strip()} for n in open(sys.argv[1])]}))' "$FAKE/objects" ;;
"GET "*"?prefix="*) echo '{}' ;;
"GET "*alt=media)
    name="${url##*%2F}"; name="${name%%\?*}"
    cp "$FAKE/content/$name" "$out" ;;
esac
F
chmod +x "$WORK"/bin/*

fail() { echo "FAILED: $*" >&2; cat "$WORK/output" "$WORK/calls" >&2 || true; exit 1; }
reset() {
    rm -rf "$WORK/calls" "$WORK/machines" "$WORK/apply-fails" "$WORK/content" "$WORK/results"
    touch "$WORK/calls" "$WORK/objects"
    printf 'ZIRK_GCP_PROJECT=example\nZIRK_GCP_ACCOUNT=me@example.com\n' >"$WORK/settings.env"
    mkdir "$WORK/content"
    printf 'build\ntests\n' >"$WORK/content/planned.txt"
    printf 'build\tpass\t60\ntests\tpass\t60\n' >"$WORK/content/summary.tsv"
    echo complete >"$WORK/content/done"
}
try() { "$SCRIPT" "$@" >"$WORK/output" 2>&1 </dev/null; }
created() { grep -q 'systems=' "$WORK/calls"; }
# The run name has the time in it, so the listing is written once the upload shows it.
serve() {
    (
        for _ in $(seq 200); do
            run="$(sed -nE 's|.*source/([a-z0-9-]+)/linux/source.*|\1|p' "$WORK/calls" | head -1)"
            [[ -z "$run" ]] || { for f in "$@"; do echo "results/$run/linux/$f"; done >"$WORK/objects"; exit; }
            sleep 0.05
        done
    ) &
}

reset; rm "$WORK/settings.env"
try run HEAD --yes && fail "ran without settings"
grep -q ZIRK_GCP_PROJECT "$WORK/output" || fail "did not name the missing setting"
[[ ! -s "$WORK/calls" ]] || fail "contacted the cloud without settings"

reset
try run HEAD && fail "ran without confirmation"
created && fail "created machines without confirmation"

reset; echo "xotl-test-linux-old us-central1-a RUNNING" >"$WORK/machines"
try run HEAD --yes && fail "ran beside an active run"
created && fail "created machines beside an active run"
grep -q xotl-test-linux-old "$WORK/output" || fail "did not show the active machine"
try status && fail "status succeeded with a machine left"

# Machines are named xotl-test-*; the ones of earlier versions are zirk-test-*.
for prefix in xotl zirk; do
    reset; rm -f "$WORK/objects"; touch "$WORK/objects"
    echo "$prefix-test-linux-old-run us-central1-a RUNNING" >"$WORK/machines"
    (sleep 0.5; printf 'results/old-run/linux/%s\n' planned.txt summary.tsv "done" >"$WORK/objects"; : >"$WORK/machines") &
    try follow old-run || fail "did not follow the machine $prefix-test-linux-old-run"
done

reset
try run HEAD --dry-run || fail "dry run failed"
[[ ! -s "$WORK/calls" ]] || fail "the dry run contacted the cloud"

reset; mkdir "$WORK/kit"; touch "$WORK/kit/waits.sh" "$WORK/kit/other"
tar czf "$WORK/kit.tar.gz" -C "$WORK/kit" . ; tar czf "$WORK/bad.tar.gz" -C "$WORK/kit" other
try run HEAD --dry-run --kit "$WORK/kit.tar.gz" || fail "refused a good kit"
try run HEAD --dry-run --kit "$WORK/bad.tar.gz" && fail "accepted a kit without waits.sh"
try run HEAD --dry-run --only linux --kit "$WORK/kit.tar.gz" && fail "accepted a kit without its machine"
try run HEAD --dry-run --kit "$WORK/kit.tar.gz" --kit-program cases.sh && fail "accepted a kit without its program"
try run HEAD --dry-run --kit "$WORK/kit.tar.gz" --kit-program ../waits.sh && fail "accepted a program outside the kit"
try run HEAD --dry-run --kit-only && fail "accepted only the kit, without a kit"
try run HEAD --dry-run --kit-only --only windows --kit "$WORK/kit.tar.gz" && fail "sent the kit to another machine"
try run HEAD --dry-run --kit-only --kit "$WORK/kit.tar.gz" || fail "refused to run only the kit"
grep -qx 'Systems  linux-arm' "$WORK/output" || fail "only the kit used other machines"
grep -q '^Limit    60 minutes, about USD 0.40' "$WORK/output" || fail "only the kit did not have its own limit"

reset
try status || fail "status failed with nothing left"

reset; serve planned.txt summary.tsv "done"
try run HEAD --only linux --yes || fail "a passing run failed"
[[ "$(grep -c '^terraform apply' "$WORK/calls")" == 2 ]] || fail "machines were not removed afterwards"
grep -q 'X DELETE.*results%2F' "$WORK/calls" || fail "results were left in the bucket"
grep -q -- '--account me@example.com' "$WORK/calls" || fail "the account was not explicit"
grep -q token "$WORK/calls" && grep -q 'Bearer token' "$WORK/calls" && fail "the token is visible in a command line"

reset
printf 'results/old-run/linux/%s\n' planned.txt summary.tsv "done" >"$WORK/objects"
try follow old-run || fail "could not pick up a run that already finished"
created && fail "following a run created machines"

reset; printf 'build\tpass\t60\n' >"$WORK/content/summary.tsv"; echo timeout >"$WORK/content/done"
serve planned.txt summary.tsv "done"
try run HEAD --only linux --yes && fail "a partial run passed"
grep -q 'tests *not run' "$WORK/output" || fail "the missing step was not reported"

reset; : >"$WORK/objects"
try run HEAD --only linux --yes && fail "a run without results passed"
grep -q 'gone without a complete result' "$WORK/output" || fail "did not notice the machines were gone"

reset
printf 'results/old-run/linux/%s\n' "done" ../../../escaped >"$WORK/objects"
try follow old-run && fail "accepted a name outside the results folder"
grep -q 'unexpected name' "$WORK/output" || fail "did not name the unexpected object"
[[ ! -e "$WORK/escaped" && ! -e "$WORK/results/old-run/linux/done" ]] || fail "downloaded beside an unexpected name"

reset; touch "$WORK/apply-fails"
try run HEAD --only linux --yes && fail "a failed creation passed"
[[ "$(grep -c '^terraform apply' "$WORK/calls")" == 2 ]] || fail "a failed creation was not cleaned up"

echo "ok"
