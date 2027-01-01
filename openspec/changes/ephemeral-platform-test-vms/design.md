## Context

See proposal.md for the motivation. Facts that shape the approach:

- `ci.yml` is the executable reference for the toolchain: LLVM 20.1.8, Rust 1.97.1, Python 3.14 for the HTTP/3 peer, and on Windows a third-party LLVM build plus the MSVC tools.
- In the successful run of 27 December 2026, on four-core runners, the workspace test step took 76 minutes on Linux and 85 on Windows. It uses `--test-threads=1` because LLVM keeps process-wide state, so extra cores do not help as it stands.
- A `target/` directory reaches 9 to 29 GB.
- The repository is public, the revision under test may not be, and the cloud project may be shared.
- `git archive` of the tree is about 180 MB compressed, of which about 7 MB remain without `releases/`.

## Goals / Non-Goals

**Goals:** no path that leaves a machine billing unnoticed; the same checks as CI where the platform matters; a layout that reads like the owner's other Terraform projects.

**Non-Goals:** a permanent runner, a shared service for other people, or prebuilt machine images.

## Decisions

### Google Cloud
The owner chose it. It also fits best: a VM accepts `max_run_duration` with `instance_termination_action = "DELETE"`, enforced by the platform for ordinary machines. Price does not separate the clouds. Comparable 8-vCPU Linux machines list at USD 0.363 (Google Cloud), 0.357 (AWS), and 0.344 (Azure) per hour. The Windows licence adds USD 0.368 per hour on both Google Cloud and Azure.

### Layout
```
infra/
  README.md
  settings.env.example
  scripts/     terraform.sh  platform-tests.sh  tests/
  guest/       linux.sh  windows.ps1  suite.sh  nextest.toml
  terraform/
    modules/   project-services  network  results-bucket  test-vm
    envs/tests/  versions, variables, main, outputs, tests/
```
This follows the owner's reference: small modules, one root per environment, a GCS backend, Terraform through its Docker image, and a README that states what exists. Unlike the reference, nothing in Git names a project or an account, because this repository is public: one git-ignored `settings.env` holds both, and the scripts pass them to Terraform, state bucket included.

### Permanent base, temporary machines
The network, one service account for each system, and the bucket stay between runs and cost almost nothing. Machines come from a `systems` variable that defaults to empty. A plain `apply` therefore creates none, and also removes any left over. Recreating accounts and bindings on every run was rejected: Google Cloud takes minutes to propagate them.

### Four independent stops
1. The machine deletes itself after uploading results, on success or failure. Its account can manage only that instance.
2. If that call fails, it powers off, which ends compute and licence charges.
3. `max_run_duration` deletes it at 150 minutes. This needs neither the guest nor the Mac.
4. The local command applies an empty `systems` when results arrive.

The guest stops the suite 10 minutes before the limit so partial logs still get out. Boot disks are deleted with their machine, and automatic restart is off so a crash cannot repeat the run. `status` lists machines and disks by label through `gcloud`, not through Terraform state.

### Machine size
`c3d-standard-8` (8 vCPU, 32 GB) with a 100 GB balanced disk for each system. Memory leaves room for eight tests that each compile and link. Four vCPUs cost half per hour but would take close to twice as long, so a run would cost about the same. The type is a variable, since a new project may lack C3D quota. Spot machines are left out at first: an interruption loses the run, and the Windows licence is not discounted.

### One process per test
`cargo nextest` gives every test its own process, which removes the shared LLVM state and allows eight at a time. The tests that measure time or depend on tight deadlines ran alone until 31 December 2026, which cost each machine over three minutes; the Mac runs them next to the others without failures, and so do the machines now. Corpus tests that start four workers count as four. A test that hangs is ended.

A failed test is retried once and reported as flaky, never as a plain pass. Loopback tests reserve a port, release it, and use it later, so another process can take it. Documentation tests run separately, because nextest does not cover them.

Order: build, interpreter harness, link check, Clippy, workspace tests, documentation tests, HTTP/3 runtime tests, HTTP/3 peer script, optimized build. A failed step does not stop the later ones, except the tools and the link check: without them the long steps would only cost money. Formatting and licences are skipped because they do not depend on the platform.

### Private transfer
The local command exports the commit with `git archive`, without history and without `releases/`, and uploads one copy for each machine. A machine deletes its copy as soon as it has read it, before it installs anything, so the code stays in the bucket for a few minutes whatever happens later. The local command deletes the results once it has downloaded them. Expiry, one day for code and three for results, only covers a failure of both.

The bucket has uniform access, public access prevention, and no soft delete. Its policy replaces the default one, which lets every project editor and viewer read it. Project owners and accounts with storage roles on the whole project can still read it, so a shared project needs the owner's consent first. The machines have their own network with no inbound rule, so there is no SSH or RDP. They hold a temporary address only to download tools. A `git bundle` over SSH was considered; it would need an open tunnel and a Mac that stays awake.

### Tests run as an ordinary user
Linux uses a normal account, because root bypasses the permission checks under test. Windows uses a new local administrator through a scheduled task, like GitHub's runners, instead of the system account. Its password is random, stays on the machine, and disappears with it.

### Pinned downloads
Every tool has a fixed version and a SHA-256, as in CI. The Visual Studio installer has no stable digest, so its Microsoft signature is checked instead.

### Explicit identity
Scripts require the project and the account in a git-ignored settings file and pass both to every `gcloud` call. The active `gcloud` configuration is never used, so a run cannot land in another project by accident. Terraform receives a short-lived token from that account.

## Risks / Trade-offs

- [Parallel tests show failures that serial CI does not] → Timing tests run alone, one retry, and flaky tests are listed separately.
- [Windows setup took 4 minutes in the first run] → Accepted for now. A saved image would cost storage every month; revisit if runs become frequent.
- [A new project has a low CPU quota, or a trial account that cannot create Windows machines] → A failed creation removes whatever was created, and the machine type is a variable.
- [Self-deletion lacks a permission in practice] → The other three stops remain; the first run confirms it.
- [Unpublished code leaves the Mac] → It needs the owner's explicit approval, and leaves the bucket within minutes.
- [Third-party LLVM build on Windows] → The same accepted risk as CI, with the same digest.

## Migration Plan

Write and validate everything without creating resources. After the owner approves the project and the cost, apply the base, then run Linux alone to confirm self-deletion, then both systems. To roll back, run `terraform destroy` and delete `infra/`.
