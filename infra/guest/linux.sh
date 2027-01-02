#!/usr/bin/env bash
# Startup script of the temporary Linux machines. Runs as root, once, and always ends by
# uploading what there is and deleting the machine.
set -uo pipefail

LLVM=20
LLVM_KEY_SHA=8b2a587ffd672c4687e7581dad4b2f6c1bb2ad6b480cd9771ba2ff48e0b8c75d
METADATA=http://metadata.google.internal/computeMetadata/v1
GCS=https://storage.googleapis.com

meta() { curl -sf --retry 5 --retry-all-errors -H "Metadata-Flavor: Google" "$METADATA/$1"; }
token() { meta instance/service-accounts/default/token | sed -E 's/.*"access_token" *: *"([^"]+)".*/\1/'; }

ZIRK_WORK=/srv/zirk
ZIRK_SYSTEM="$(meta instance/attributes/zirk-system)"
ZIRK_BUCKET="$(meta instance/attributes/zirk-bucket)"
RUN="$(meta instance/attributes/zirk-run)"
ZIRK_PREFIX="results/$RUN/$ZIRK_SYSTEM"
ZIRK_FILTER="$(meta instance/attributes/zirk-filter)"
PROGRAM="$(meta instance/attributes/zirk-kit)"
ONLY="$(meta instance/attributes/zirk-only)"
LLVM_SYS_201_PREFIX=/usr/lib/llvm-$LLVM
MINUTES="$(meta instance/attributes/zirk-minutes)"
export ZIRK_WORK ZIRK_SYSTEM ZIRK_BUCKET ZIRK_PREFIX ZIRK_FILTER LLVM_SYS_201_PREFIX

outcome=setup-failed
finish() {
    trap - EXIT
    set +e
    echo "finishing: $outcome"
    cp "$ZIRK_WORK/setup.log" "$ZIRK_WORK/out/setup.log"
    bash "$ZIRK_WORK/suite.sh" publish
    echo "$outcome" | bash "$ZIRK_WORK/suite.sh" put "done"
    local self
    self="projects/$(meta project/project-id)/zones/$(meta instance/zone | sed 's|.*/||')/instances/$(meta instance/name)"
    curl -sS -X DELETE -H "Authorization: Bearer $(token)" "https://compute.googleapis.com/compute/v1/$self"
    # Reached only if the deletion was refused: a machine that is off costs only its disk.
    sleep 90
    poweroff
}

if [[ -e "$ZIRK_WORK" ]]; then
    outcome=restarted
    finish
fi
mkdir -p "$ZIRK_WORK/out" "$ZIRK_WORK/src"
exec > >(tee "$ZIRK_WORK/setup.log" | tee /dev/console) 2>&1
trap finish EXIT
meta instance/attributes/zirk-suite >"$ZIRK_WORK/suite.sh"
meta instance/attributes/zirk-nextest >"$ZIRK_WORK/nextest.toml"

set -e
source_url="$GCS/$ZIRK_BUCKET/source/$RUN/$ZIRK_SYSTEM/source.tar.gz"
curl -sSf --retry 10 --retry-all-errors --retry-delay 6 -H "Authorization: Bearer $(token)" -o "$ZIRK_WORK/source.tar.gz" "$source_url"
# The code leaves the bucket as soon as it is here.
curl -sSf --retry 5 --retry-all-errors -X DELETE -H "Authorization: Bearer $(token)" "$source_url"
tar xzf "$ZIRK_WORK/source.tar.gz" -C "$ZIRK_WORK/src"

# Measurements that need the machine for themselves, when `run --kit` sent them.
kit_url="$GCS/$ZIRK_BUCKET/source/$RUN/$ZIRK_SYSTEM/kit.tar.gz"
KIT="$(mktemp -d)"
code="$(curl -sS --retry 5 --retry-all-errors -H "Authorization: Bearer $(token)" -o "$KIT/kit.tar.gz" -w '%{http_code}' "$kit_url")"
case "$code" in
200) curl -sSf --retry 5 --retry-all-errors -X DELETE -H "Authorization: Bearer $(token)" "$kit_url" ;;
404) KIT="" ;;
*) echo "could not read the kit (HTTP $code)"; exit 1 ;;
esac

export DEBIAN_FRONTEND=noninteractive
systemctl stop unattended-upgrades apt-daily.timer apt-daily-upgrade.timer || true
apt=(apt-get -o DPkg::Lock::Timeout=300 -o Acquire::Retries=4 -y)
if [[ "$ONLY" == kit ]]; then
    [[ -n "$KIT" ]]
    "${apt[@]}" update
    set +e
    outcome=complete
else
    curl -sSfL --retry 5 -o /etc/apt/keyrings/llvm.asc https://apt.llvm.org/llvm-snapshot.gpg.key
    echo "$LLVM_KEY_SHA  /etc/apt/keyrings/llvm.asc" | sha256sum --check --strict
    # shellcheck source=/dev/null
    codename="$(. /etc/os-release && echo "$VERSION_CODENAME")"
    echo "deb [signed-by=/etc/apt/keyrings/llvm.asc] https://apt.llvm.org/$codename/ llvm-toolchain-$codename-$LLVM main" \
        >/etc/apt/sources.list.d/llvm.list
    "${apt[@]}" update
    "${apt[@]}" install build-essential pkg-config git unzip zlib1g-dev libzstd-dev libxml2-dev libffi-dev \
        clang-$LLVM clangd-$LLVM lldb-$LLVM lld-$LLVM llvm-$LLVM-dev libpolly-$LLVM-dev

    # An ordinary user: root skips the permission checks that the tests exercise.
    useradd --create-home --shell /bin/bash zirk
    chown -R zirk:zirk "$ZIRK_WORK"
    set +e

    # Stop ten minutes before Google Cloud deletes the machine, so partial results get out.
    left=$((MINUTES * 60 - 600 - $(cut -d. -f1 /proc/uptime)))
    timeout --kill-after=30 "$left" runuser -u zirk -- env HOME=/home/zirk USER=zirk LOGNAME=zirk bash "$ZIRK_WORK/suite.sh"
    case $? in
    0) outcome=complete ;;
    124 | 137) outcome="timeout" ;;
    *) outcome=suite-failed ;;
    esac
fi

# After the suite, so that nothing else uses the processors.
measure() {
    "${apt[@]}" install docker.io && tar xzf "$KIT/kit.tar.gz" -C "$KIT" && bash "$KIT/$PROGRAM"
}
if [[ -n "$KIT" ]]; then
    step="${PROGRAM%.sh}"
    mkdir -p "$ZIRK_WORK/out/logs" "$ZIRK_WORK/out/$step"
    echo "$step" >>"$ZIRK_WORK/out/planned.txt"
    left=$((MINUTES * 60 - 600 - $(cut -d. -f1 /proc/uptime)))
    if [[ "$left" -gt 0 ]]; then
        started=$SECONDS result=pass
        export -f measure
        export KIT PROGRAM
        timeout --kill-after=30 "$left" bash -c "$(declare -p apt); set -o pipefail; measure" \
            >"$ZIRK_WORK/out/logs/$step.log" 2>&1 </dev/null || result=fail
        printf '%s\t%s\t%s\n' "$step" "$result" "$((SECONDS - started))" >>"$ZIRK_WORK/out/summary.tsv"
        cp "$KIT"/out/* "$ZIRK_WORK/out/$step/"
    fi
fi
