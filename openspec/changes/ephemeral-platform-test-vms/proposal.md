## Why

A local revision can only be tested on macOS arm64. Linux and Windows results come from GitHub Actions, which needs the code pushed to a public repository and takes about 1 h 35 min on Linux and 2 h on Windows. Revisions that are not ready to publish therefore reach their first Linux or Windows run too late.

## What Changes

- Add `infra/`, with Terraform for Google Cloud and the scripts that drive it.
- One command tests one local commit on a Linux x86_64 VM and a Windows x86_64 VM at the same time, then brings back logs, a pass or fail summary per step, and optimized builds of `zirk` with its runtime library.
- Machines exist only while they work. Each deletes itself when it finishes, and Google Cloud deletes it at a fixed time limit even if the run hangs, the connection drops, or the Mac sleeps.
- One command shows whether anything is still running or still stored, asking Google Cloud directly instead of trusting local state.
- The code travels through a private bucket in the owner's project. Nothing is pushed to GitHub. State, credentials, and settings stay out of git.
- The test suite runs several test processes at once, instead of one test at a time.

Out of scope: replacing GitHub Actions, Linux aarch64, macOS machines, signed or published releases, and creating the Google Cloud project or its billing.

Public impact: none on language documentation, syntax examples, normative semantics, feature status, limitations, or roadmap. `../zirk-lang-site` needs no update. A run from this tool does not by itself change a published platform status; that still follows the `target-matrix` evidence rules.

## Capabilities

### New Capabilities
- `platform-test-runs`: testing a local revision on temporary Linux and Windows machines, with bounded lifetime, private transfer, and retrievable results.

### Modified Capabilities

None. `target-matrix` keeps continuous integration as the authoritative evidence.

## Impact

- New: `infra/` (Terraform modules, one environment, scripts, README). Compiler, runtime, and `ci.yml` do not change.
- Needs on the Mac: `gcloud` and Docker, both already installed. Terraform runs from its official Docker image.
- Needs from the owner: a Google Cloud project with billing, permission to copy the unpublished code to a private bucket there, and approval of the cost before the first machine is created.
- Cost, at `us-central1` list prices read on 28 December 2026: about USD 1.15 per hour with both machines on. A run is expected to take 60 to 90 minutes, so about USD 1.15 to 1.75. The 150-minute limit caps it near USD 2.90. Durations are estimates until the first run.
