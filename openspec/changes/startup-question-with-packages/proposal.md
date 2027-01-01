## Why

An application names its resources in `.zkinit` so that the program asks for them once. A package has its own approvals, so a program that uses a framework still asks again, later and one by one, for the same resources: the listener that the framework opens, the variable that it reads.

## What Changes

- The question of the start also shows which packages will use each resource.
- Approving it approves those exact resources for those packages too.
- A resource that no manifest names is still asked for when it is used, under the name of the package.

Christian approved it on 2027-01-01.

## Impact

- The resources that travel in the program, the text of the question and the handbook. The records, `inspect` and `history` do not change. `revoke` can also take back the approvals of one package.
