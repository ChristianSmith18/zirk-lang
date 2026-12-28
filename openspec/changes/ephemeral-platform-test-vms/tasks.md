## 1. Terraform

- [x] 1.1 Add `infra/README.md`, the `.example` settings, and ignore rules for state, plans, settings, and results; verify with `git check-ignore` on each private file name
- [x] 1.2 Add the `project-services`, `network`, and `results-bucket` modules; verify with `terraform validate` that the network has no inbound rule and the bucket blocks public access and expires objects
- [x] 1.3 Add the `test-vm` module with provider-enforced deletion, disk auto-delete, no automatic restart, labels on machine and disk, and an account limited to its own instance and the bucket; verify with `terraform validate`
- [x] 1.4 Add `envs/tests` with `systems` empty by default; verify with a mocked `terraform test` that the default plans no machine and that both systems plan two machines with the deletion limit
- [x] 1.5 Add `scripts/terraform.sh`, which runs the pinned Docker image with a short-lived token; verify `fmt -check` and `validate` through it

## 2. Work inside the machines

- [ ] 2.1 Add `guest/suite.sh` and `guest/nextest.toml` with the steps, the tests that run alone, the retry, and the summary; verify with ShellCheck and in the first run
- [ ] 2.2 Add `guest/linux.sh`: pinned tools, ordinary user, time limit, upload, self-deletion, and power-off fallback; verify with ShellCheck and in the first run
- [ ] 2.3 Add `guest/windows.ps1` with the same duties, the MSVC environment, and the scheduled task; verify that it parses in PowerShell, and leave execution to task 4.4

## 3. Local command

- [x] 3.1 Add `scripts/platform-tests.sh` with `setup`, `run`, `follow`, `status`, and `stop`, explicit project and account, cost confirmation, and `--dry-run`; verify with a fake `gcloud` that missing settings, an active run, and a refused confirmation create nothing
- [x] 3.2 Make `run` wait, download results, remove the machines, and exit with failure when a step failed or is missing; verify with the fake `gcloud`, including a run picked up later with `follow`
- [x] 3.3 Document setup, daily use, cost, and how to confirm nothing is left in `infra/README.md`

## 4. First real use (needs the owner's approval)

- [x] 4.1 Get the owner's project, billing, approval to copy the code there, and approval of the cost; record only the decision, not the identifiers
- [x] 4.2 Apply the base; verify that `status` reports no machine or disk
- [ ] 4.3 Verify that a machine deletes itself without the local command, and that an unauthenticated request for the bucket is denied
- [ ] 4.4 Run both systems on the commit agreed with the hardening work; verify that both summaries name it and that `status` is clean afterwards
- [ ] 4.5 Update the durations and the cost in `infra/README.md` from the measured run, and hand each platform failure to the work that owns it
