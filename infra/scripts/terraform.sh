#!/usr/bin/env bash
# Runs Terraform from its official Docker image on infra/terraform/envs/tests, with the project
# and account of infra/settings.env and a token that lasts about an hour.
#
#   infra/scripts/terraform.sh init | plan | apply | output ...
#   infra/scripts/terraform.sh check     formatting, validation, and tests; no cloud access
set -euo pipefail

IMAGE="hashicorp/terraform:1.17.3"
INFRA="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ROOT=/infra/terraform/envs/tests

[[ $# -ge 1 ]] || { sed -n '2,6p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }

if [[ "$1" == check ]]; then
    # A separate data directory keeps the configured backend of real runs untouched.
    exec docker run --rm -v "$INFRA:/infra" -e TF_DATA_DIR=/tmp/terraform -w "$ROOT" --entrypoint sh "$IMAGE" -ec '
        terraform fmt -check -recursive /infra/terraform
        terraform init -backend=false -input=false >/dev/null
        terraform validate
        terraform test'
fi

# shellcheck source=/dev/null
[[ ! -f "$INFRA/settings.env" ]] || . "$INFRA/settings.env"
: "${ZIRK_GCP_PROJECT:?set it in infra/settings.env}" "${ZIRK_GCP_ACCOUNT:?set it in infra/settings.env}"
GOOGLE_OAUTH_ACCESS_TOKEN="$(gcloud auth print-access-token --account "$ZIRK_GCP_ACCOUNT" --quiet </dev/null)"
export GOOGLE_OAUTH_ACCESS_TOKEN TF_VAR_project_id="$ZIRK_GCP_PROJECT"

if [[ "$1" == init ]]; then
    shift
    set -- init -input=false -reconfigure -backend-config="bucket=$ZIRK_GCP_PROJECT-zirk-tfstate" "$@"
fi

# The token goes in by name, so it never shows up in the process list.
exec docker run --rm -i -v "$INFRA:/infra" -w "$ROOT" \
    -e GOOGLE_OAUTH_ACCESS_TOKEN -e TF_VAR_project_id "$IMAGE" "$@"
