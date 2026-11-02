#!/bin/sh
set -eu

demo_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo_root=$(CDPATH= cd -- "$demo_dir/../.." && pwd)
zirk_bin=${ZIRK_BIN:-"$repo_root/target/debug/zirk"}
if [ ! -x "$zirk_bin" ]; then
    printf '%s\n' "zirk executable not found at $zirk_bin; run cargo build -p zirk-cli first" >&2
    exit 1
fi

demo_root=$(mktemp -d "${TMPDIR:-/tmp}/zirk-signed-decorator.XXXXXX")
trap 'rm -rf "$demo_root"' EXIT HUP INT TERM
umask 077

mkdir -p "$demo_root/config/zirk" "$demo_root/registry"
cp -R "$demo_dir/producer" "$demo_root/producer"
cp -R "$demo_dir/consumer" "$demo_root/consumer"

CARGO_TARGET_DIR="$demo_root/keygen-target" cargo run --quiet \
    --locked --manifest-path "$demo_dir/keygen/Cargo.toml" -- "$demo_root/release.pk8" \
    > "$demo_root/public.b64"

python3 - "$demo_root" <<'PY'
import base64
import json
from pathlib import Path
import sys

root = Path(sys.argv[1]).resolve()
registry = (root / "registry").resolve()
identity = registry.as_uri().rstrip("/")
public_key = (root / "public.b64").read_text(encoding="ascii").strip()
if len(base64.b64decode(public_key, validate=True)) != 32:
    raise SystemExit("key helper did not produce a 32-byte Ed25519 public key")
(root / "config/zirk/registries.conf").write_text(
    f'demo = "{registry}"\n', encoding="utf-8"
)
trust = {
    "schema_version": 1,
    "registries": {
        "demo": {
            "identity": identity,
            "endpoint": str(registry),
            "trusted_keys": [
                {
                    "key_id": "demo-release",
                    "public_key": public_key,
                    "package_prefixes": ["acme."],
                    "valid_from_unix": 0,
                    "expires_at_unix": None,
                    "revoked_at_unix": None,
                }
            ],
        }
    },
}
(root / "config/zirk/registry-trust.json").write_text(
    json.dumps(trust, indent=2) + "\n", encoding="utf-8"
)
PY

export XDG_CONFIG_HOME="$demo_root/config"
(
    cd "$demo_root/producer"
    "$zirk_bin" package create --output "$demo_root/producer.zpkg"
    "$zirk_bin" package verify "$demo_root/producer.zpkg"
    "$zirk_bin" publish --registry demo --key-id demo-release --signing-key "$demo_root/release.pk8"
)

rm -rf "$demo_root/producer/src"
(
    cd "$demo_root/consumer"
    "$zirk_bin" install
    "$zirk_bin" run src/main.zrk
)
