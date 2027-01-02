# infra

Temporary Linux (x86 and ARM) and Windows machines in Google Cloud that test one local commit and delete themselves. Design and reasons: [`openspec/changes/ephemeral-platform-test-vms`](../openspec/changes/ephemeral-platform-test-vms/design.md).

| Folder | Contents |
|---|---|
| `scripts/platform-tests.sh` | The command for daily use |
| `scripts/terraform.sh` | Terraform from its Docker image, with the configured project and account |
| `guest/` | What runs inside the machines: one startup script per system, and the shared `suite.sh` |
| `terraform/modules/` | APIs, network, private bucket, test machine |
| `terraform/envs/tests/` | The only environment; its state lives in a bucket |

## Setup, once

Needs `gcloud` with an account that owns the project, and Docker.

```sh
cp infra/settings.env.example infra/settings.env   # then set the project and the account
infra/scripts/platform-tests.sh setup
```

This creates a network, a private bucket, a service account for Linux and another for Windows, and the bucket of the Terraform state. It creates no machine. The scripts never use the project or the account that `gcloud` has active.

## Test a commit

```sh
infra/scripts/platform-tests.sh run HEAD
```

It shows the commit, the project, and the maximum cost, and asks before it copies anything. Uncommitted changes are not included. `--only linux`, `--only linux-arm`, or `--only windows` tests one system, or two when repeated, `--filter 'test(gc)'` runs the tests that match a [nextest filter](https://nexte.st/docs/filtersets/), `--kit FILE` also runs the `waits.sh` of that `.tar.gz` on the ARM machine once its suite ends, with Docker and nothing else running (results in `waits/`), `--kit-program cases.sh` runs another program of the kit instead (results in `cases/`), `--kit-only` skips the tests and uses only that machine, for 60 minutes at most, and `--dry-run` changes nothing.

Results arrive in `infra/results/<run>/<system>/`: one log per step, `junit.xml`, `summary.tsv`, `flaky.txt`, and the optimized compiler with its runtime in `build/`. The command fails when a step failed or did not run. A machine stops early, before the long steps, when its tools or a small compiled program fail.

If the command is interrupted, the machines go on. `infra/scripts/platform-tests.sh follow <run>` picks the run up again.

A full run took 69 minutes on 28 December 2026: 42 on Linux and 69 on Windows, of which the tests took 29 and 45. That is about USD 1.15 at list price for both machines. When many tests fail it takes longer, because each failure runs twice.

## Check that nothing is left

```sh
infra/scripts/platform-tests.sh status
```

It asks Google Cloud, not Terraform. It succeeds only when no machine and no disk exist. `infra/scripts/platform-tests.sh stop` deletes both, and any code still in the bucket.

Four things end a machine, each without the others: it deletes itself when it finishes; it powers off if that is refused; Google Cloud deletes it after 150 minutes; and `run` removes it when the results arrive.

## Where the code goes

`run` uploads the commit without history to the private bucket. Each machine deletes its copy from the bucket as soon as it has read it, and results are deleted there once downloaded. If that fails, code expires after one day and results after three. The machines accept no inbound connection, and each one can reach only its own folders in the bucket.

In a shared project, its owners and any account with storage permissions on the whole project can read the bucket meanwhile.

## Checks without cloud access

```sh
infra/scripts/terraform.sh check
infra/scripts/tests/platform-tests.test.sh
```
